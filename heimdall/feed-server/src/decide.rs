//! Decision support and the human-gated workflow, served, and the relay that lets a
//! signed-in user reach them through the gateway. [RF-CA-10] [RF-H-4] [NFR-AI-1]
//!
//! ## Options
//! [`REQUEST_OPTIONS`] asks Mimir for ranked options over the part of the picture the
//! caller may read: the prompt holds only the entities whose marking the caller's
//! clearance dominates, so nothing above it reaches the model or any citation. The
//! response is refused whole if one option cites nothing or cites what that picture
//! does not hold; no option is an explicit `insufficient-evidence`; and Mimir
//! unreachable, refusing or not configured is an explicit `unavailable`, while fusion
//! and picture reads carry on. Every request records its lineage in the service's
//! ledger — prompt id and version, a digest of the picture the prompt held, how many
//! entities it held, the model and Mimir's audit sequence for the call — and the
//! response's id is that entry's sequence. Options are advisory by construction:
//! nothing here acts on one. [AC-RF-CA-10a] [AC-RF-CA-10b] [AC-RF-CA-10c]
//! [AC-RF-CA-10d] [AC-RF-CA-10e]
//!
//! ## Workflow
//! A proposal is built from an offered option (by response id and rank) or from a
//! rationale and citations that resolve in the picture the proposer may read. It is
//! marked with the join of the markings of what it cites, and only callers cleared for
//! that marking see it, decide it or execute it. Whoever proposed an action cannot
//! decide it, and cannot execute it. The workflow keeps its own sealed ledger
//! (`workflow/audit.ledger`) and in-flight state (`workflow/workflow.state`). [RF-H-4]
//!
//! ## Execution
//! The deployment's connectors ([`heimdall_connector::Connectors`]) say how each action
//! type is carried out: as a note on the tracks it cites, shown with them in the
//! picture; or as a signed order to one receiver, handed off or driving equipment
//! directly. A type with no connector fails closed at execution, audited, and stays
//! authorised. A proposal for a type with a connector carries the parameters it
//! declares, checked then, again before sending, and by the receiver. The order goes
//! out with no lock held, after the workflow has saved that it is executing; a lost
//! answer leaves the action executing, and executing it again asks for the same order's
//! receipt. [`HOLD_ORDERS`] stops every order at once ([`crate::hold::OrderHold`]).
//! [FR-H-5]
//!
//! ## Relay
//! [`RELAY`] carries a request for a user the gateway signed in. Only a peer whose
//! roles policy permits to `Relay` may send one; the request is then authorised and
//! audited for `user:<subject>` with the user's roles, at the meet of the user's
//! clearance and the clearance the channel certified for the gateway, so relaying
//! never raises what may be read. A relayed decision must say how the user stepped
//! up at the gateway, and the ledger records it. Ingest is never relayed.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use audit_writer::LedgerStore;
use governance::{AuditContext, GovContext, Outcome};
use heimdall_connector::{Connector, Connectors, Mode, Sender};
use heimdall_decision_support::{
    request_strict_options, CitationKind, GroundedOption, OptionProvider, OptionsLineage,
    OptionsVerdict,
};
use heimdall_picture::{EntityId, Picture, TrackedEntity};
use heimdall_store::{DurableWorkflow, StoreError};
use heimdall_workflow::{
    ActionTypeCatalog, Actuator, DispatchActuator, EffectError, Effector, Execution,
    ProposedAction, WorkflowState,
};
use policy::{dominates, join, meet, Clearance, Marking, Purpose, Role};
use pq_mtls::{Authorization, WorkloadIdentity};
use pqc_agility::{OsRng, Rng};
use service_runtime::json::{self, Json};
use service_runtime::marking::{band, open_marking, parse_marking};
use service_runtime::mesh::certified_clearance;

use crate::hold::OrderHold;
use crate::{outcome, FeedService, READ_PICTURE};

/// The method a cleared caller asks for options with: `{"decisionPoint": "..."}`.
pub const REQUEST_OPTIONS: &str = "RequestOptions";
/// The method a caller lists the workflows it may see with (empty payload).
pub const LIST_WORKFLOWS: &str = "ListWorkflows";
/// The method an action is proposed with: `{"actionType", "options", "rank"}` or
/// `{"actionType", "rationale", "citations": [...]}`; either with the `"params"` the
/// type's connector declares.
pub const PROPOSE_ACTION: &str = "ProposeAction";
/// The method a proposed action is authorised or denied with: `{"id", "approve"}`.
pub const DECIDE_ACTION: &str = "DecideAction";
/// The method an authorised action is executed with: `{"id"}`.
pub const EXECUTE_ACTION: &str = "ExecuteAction";
/// The method every outgoing order is held or let go with: `{"hold": true|false}`.
pub const HOLD_ORDERS: &str = "HoldOrders";
/// The method the gateway relays a signed-in user's request with.
pub const RELAY: &str = "Relay";

/// The policy action an options request is authorised as.
pub const ACTION_REQUEST_OPTIONS: &str = "RequestOptions";
/// The policy action a workflow listing is authorised as.
pub const ACTION_READ_WORKFLOWS: &str = "ReadWorkflows";
/// The policy action a proposal is authorised as.
pub const ACTION_PROPOSE: &str = "ProposeAction";
/// The policy action a decision is authorised as.
pub const ACTION_DECIDE: &str = "DecideAction";
/// The policy action an execution is authorised as.
pub const ACTION_EXECUTE: &str = "ExecuteAction";
/// The policy action holding or releasing orders is authorised as.
pub const ACTION_HOLD: &str = "HoldOrders";
/// The policy action a relayed request is authorised as, for the relaying peer.
pub const ACTION_RELAY: &str = "Relay";

/// The longest decision point or rationale accepted, in characters.
pub const MAX_TEXT_CHARS: usize = 2_000;
/// The most citations a manual proposal may carry.
pub const MAX_CITATIONS: usize = 32;
/// How many offered option sets are kept for proposals, newest first.
pub const OFFERED_CAPACITY: usize = 256;

/// The most notes shown with one entity, newest first.
pub const MAX_NOTES: usize = 8;

/// The parameter a proposal's marking is kept under.
const PARAM_MARKING: &str = "_marking";
/// The parameter the option a proposal was built from is kept under.
const PARAM_OPTION: &str = "_option";

/// Builds the Mimir option provider for one request, given the marking of the
/// picture the prompt holds. [VLD-ANB-MIDGARD-0034]
pub type OptionsProviderFactory =
    Arc<dyn Fn(Marking) -> Box<dyn OptionProvider + Send> + Send + Sync>;

/// Who a request is for: a certified workload, or a user the gateway relays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    /// The principal audited and recorded: the workload's id, or `user:<subject>`.
    pub subject: String,
    /// The roles policy is checked against.
    pub roles: BTreeSet<Role>,
    /// The clearance the caller reads at.
    pub clearance: Clearance,
    /// The workload that relayed the request, if any.
    pub relayed_by: Option<String>,
    /// How a relayed user stepped up at the gateway, if they did.
    pub step_up: Option<String>,
}

impl Caller {
    /// A certified workload calling for itself, at the clearance its channel was
    /// authorised at.
    pub fn direct(peer: &WorkloadIdentity, authorization: &Authorization) -> Self {
        Self {
            subject: peer.id.0.clone(),
            roles: peer.roles.clone(),
            clearance: certified_clearance(authorization),
            relayed_by: None,
            step_up: None,
        }
    }

    fn context(&self, purpose: &Purpose) -> GovContext {
        GovContext {
            subject: self.subject.clone(),
            roles: self.roles.clone(),
            clearance: self.clearance.clone(),
            purpose: purpose.clone(),
        }
    }

    /// The audit context a request is recorded with: who relayed it.
    fn audit(&self) -> AuditContext {
        AuditContext {
            source: self.relayed_by.as_ref().map(|r| format!("relay:{r}")),
            ..AuditContext::default()
        }
    }
}

/// One offered option set, kept so a proposal can be built from it.
struct Offered {
    id: String,
    options: Vec<(GroundedOption, Marking)>,
}

/// The service's decision-support and workflow state.
#[derive(Default)]
pub(crate) struct Decide {
    options: OnceLock<OptionsProviderFactory>,
    offered: Mutex<VecDeque<Offered>>,
    workflow: Mutex<Option<DurableWorkflow>>,
    catalog: OnceLock<ActionTypeCatalog>,
    connectors: OnceLock<(Connectors, Option<Sender>)>,
    hold: OnceLock<Arc<OrderHold>>,
}

/// Carries out a note: whether the tracks it cites are still in the picture was asked
/// just before. The note itself is the executed action; a picture read shows it.
struct NoteEffector(Result<String, String>);

impl Effector for NoteEffector {
    fn effect(&mut self, _: &Execution) -> Result<String, EffectError> {
        self.0.clone().map_err(EffectError::Rejected)
    }
}

/// Sends an order, unless orders are held, up to the moment it would be written.
struct OrderEffector {
    sender: Sender,
    connector: Connector,
    hold: Option<Arc<OrderHold>>,
}

impl Effector for OrderEffector {
    fn effect(&mut self, execution: &Execution) -> Result<String, EffectError> {
        let free = || match self.hold.as_ref().and_then(|h| h.held_by()) {
            Some(who) => Err(held(&who)),
            None => Ok(()),
        };
        free().map_err(EffectError::NotSent)?;
        let marking = marking_spec(&action_marking(&execution.action));
        // And again once the channel is open, as the order is about to be written: opening
        // it can take seconds, and a hold set meanwhile must stop the order.
        self.sender
            .send(&self.connector, execution, &marking, &free)
    }
}

fn held(who: &str) -> String {
    format!("every order is held by {who}; someone else must release them")
}

/// The entities a set of citations names, by entity or track.
fn cited_entities(citations: &[String]) -> BTreeSet<String> {
    citations
        .iter()
        .map(|raw| heimdall_decision_support::Citation::parse(raw))
        .filter(|c| matches!(c.kind, CitationKind::Entity | CitationKind::Track))
        .map(|c| c.id)
        .collect()
}

/// The parameters a proposal gives: text, numbers and truth values, as text.
fn given_params(body: &Json) -> Result<BTreeMap<String, String>, String> {
    let fields = match body.get("params") {
        None | Some(Json::Null) => return Ok(BTreeMap::new()),
        Some(Json::Obj(fields)) => fields,
        Some(_) => return Err("'params' must be an object".into()),
    };
    let mut out = BTreeMap::new();
    for (name, value) in fields {
        let value = match value {
            Json::Str(s) => s.clone(),
            Json::Int(i) => i.to_string(),
            Json::Num(n) => n.to_string(),
            _ => return Err(format!("parameter '{name}' must be text or a number")),
        };
        if out.insert(name.clone(), value).is_some() {
            return Err(format!("parameter '{name}' is given twice"));
        }
    }
    Ok(out)
}

/// A marking as `BAND[:COMPARTMENT,...]`, the form `--feed-markings` takes.
pub fn marking_spec(m: &Marking) -> String {
    let mut s = band(m.level).to_string();
    if !m.compartments.is_empty() {
        s.push(':');
        s.push_str(
            &m.compartments
                .iter()
                .map(|c| c.0.as_str())
                .collect::<Vec<_>>()
                .join(","),
        );
    }
    s
}

/// The part of `picture` a reader at `clearance` may read: its layers, and the
/// entities whose marking the clearance dominates. [AC-RF-CA-10d]
pub fn readable_picture(picture: &Picture, clearance: &Clearance) -> Picture {
    let mut readable = Picture::new();
    for layer in picture.layers() {
        readable.ensure_layer(layer.clone());
    }
    for entity in picture
        .entities()
        .filter(|e| dominates(clearance, &e.marking))
    {
        readable.upsert_entity(entity.clone());
    }
    readable
}

/// The marking of what a set of citations rests on in `picture`: the join of the
/// markings of the entities cited, and of every entity a cited feed contributed to.
/// `None` if a citation does not resolve.
fn cited_marking<'a>(
    picture: &Picture,
    citations: impl Iterator<Item = &'a str>,
) -> Option<Marking> {
    let mut marking = open_marking();
    for raw in citations {
        let c = heimdall_decision_support::Citation::parse(raw);
        match c.kind {
            CitationKind::Entity | CitationKind::Track => {
                let e = picture.entity(&EntityId(c.id.clone()))?;
                marking = join(&marking, &e.marking);
            }
            CitationKind::Feed => {
                let fed: Vec<&TrackedEntity> = picture
                    .entities()
                    .filter(|e| e.sources.contains(&c.id))
                    .collect();
                if fed.is_empty() {
                    return None;
                }
                for e in fed {
                    marking = join(&marking, &e.marking);
                }
            }
            CitationKind::Unknown => return None,
        }
    }
    Some(marking)
}

fn marking_json(m: &Marking) -> Json {
    Json::obj(vec![
        ("band", Json::s(band(m.level))),
        (
            "compartments",
            Json::Arr(m.compartments.iter().map(|c| Json::s(&c.0)).collect()),
        ),
    ])
}

fn int(v: u64) -> Json {
    Json::Int(i64::try_from(v).unwrap_or(i64::MAX))
}

/// The lineage as one line for the ledger: everything a response is reconstructed
/// from. [AC-RF-CA-10e]
fn lineage_line(l: &OptionsLineage, decision_point: &str) -> String {
    let mut line = format!(
        "prompt={}@{};picture={};entities={};decision-point={}",
        l.prompt_id,
        l.prompt_version,
        l.picture_digest,
        l.entities,
        digest(decision_point.as_bytes()),
    );
    if let Some(m) = &l.model {
        line.push_str(&format!(";model={};mimir-seq={}", m.model_id, m.audit_seq));
    }
    line
}

fn lineage_json(l: &OptionsLineage, audit_seq: u64) -> Json {
    Json::obj(vec![
        ("prompt", Json::s(l.prompt_id)),
        ("promptVersion", Json::s(&l.prompt_version)),
        ("picture", Json::s(&l.picture_digest)),
        ("entities", int(l.entities as u64)),
        (
            "model",
            l.model
                .as_ref()
                .map_or(Json::Null, |m| Json::s(&m.model_id)),
        ),
        (
            "mimirAuditSeq",
            l.model.as_ref().map_or(Json::Null, |m| int(m.audit_seq)),
        ),
        ("auditSeq", int(audit_seq)),
    ])
}

fn digest(bytes: &[u8]) -> String {
    format!("sha256:{}", hex(&pqc_agility::sha256(bytes)[..8]))
}

/// `bytes` as lower-case hex.
fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// A text field of a request body: present, not blank, at most [`MAX_TEXT_CHARS`].
fn text_field<'a>(body: &'a Json, key: &str) -> Result<&'a str, String> {
    let v = body
        .str_field(key)
        .ok_or_else(|| format!("'{key}' is required"))?;
    if v.trim().is_empty() {
        return Err(format!("'{key}' is empty"));
    }
    if v.chars().count() > MAX_TEXT_CHARS {
        return Err(format!(
            "'{key}' is longer than {MAX_TEXT_CHARS} characters"
        ));
    }
    Ok(v)
}

fn parse_object(body: &[u8]) -> Result<Json, String> {
    let text = std::str::from_utf8(body).map_err(|_| "the request is not UTF-8".to_string())?;
    let v = json::parse(text).map_err(|e| format!("the request: {e}"))?;
    if !matches!(v, Json::Obj(_)) {
        return Err("the request is not a JSON object".into());
    }
    Ok(v)
}

/// A fresh workflow ticket: `wf-` and 12 random hex digits.
fn ticket() -> String {
    let mut bytes = [0u8; 6];
    OsRng.fill(&mut bytes);
    format!("wf-{}", hex(&bytes))
}

impl<S: LedgerStore + Send + 'static> FeedService<S> {
    /// Ask Mimir through `factory` for options from now on. Without it, an options
    /// request is answered `unavailable`. Set once; a second call is ignored.
    pub fn set_options_provider(&self, factory: OptionsProviderFactory) {
        let _ = self.decide.options.set(factory);
    }

    /// Serve the human-gated workflow over `workflow`, with `catalog` saying which
    /// action types may be proposed. Without it, workflow requests are refused.
    pub fn set_workflow(&self, workflow: DurableWorkflow, catalog: ActionTypeCatalog) {
        let _ = self.decide.catalog.set(catalog.clone());
        *self.workflow() = Some(workflow.with_catalog(catalog));
    }

    /// Carry authorised actions out as `connectors` say, sending orders through
    /// `sender`. Without it every execution fails closed. Set once; a second call is
    /// ignored. [RF-H-4]
    pub fn set_connectors(&self, connectors: Connectors, sender: Option<Sender>) {
        let _ = self.decide.connectors.set((connectors, sender));
    }

    /// Let [`HOLD_ORDERS`] hold and release every outgoing order through `hold`. Set
    /// once; a second call is ignored. [RF-H-4]
    pub fn set_order_hold(&self, hold: Arc<OrderHold>) {
        let _ = self.decide.hold.set(hold);
    }

    fn connector(&self, action_type: &str) -> Option<&Connector> {
        self.decide.connectors.get()?.0.get(action_type)
    }

    fn workflow(&self) -> MutexGuard<'_, Option<DurableWorkflow>> {
        let (guard, poisoned) = service_runtime::sync::recover_noting(
            &self.decide.workflow,
            "workflow",
            &self.metrics,
            &crate::logger(),
        );
        if poisoned {
            crate::record_recovery(&mut self.governance(), "workflow", (self.clock)());
        }
        guard
    }

    fn offered(&self) -> MutexGuard<'_, VecDeque<Offered>> {
        service_runtime::sync::recover_noting(
            &self.decide.offered,
            "offered-options",
            &self.metrics,
            &crate::logger(),
        )
        .0
    }

    /// Authorise `caller` for `action` and audit it; on refusal, the reply to send.
    fn admit(&self, method: &str, caller: &Caller, action: &str, now: u64) -> Result<u64, Vec<u8>> {
        match self.governance().authorize_with(
            &caller.context(&self.purpose),
            &self.resource,
            action,
            now,
            caller.audit(),
        ) {
            Ok(d) if d.permitted => Ok(d.audit_seq),
            Ok(_) => Err(self.reply(
                method,
                outcome::DENIED,
                &format!("policy does not permit this caller to {action}"),
            )),
            Err(_) => Err(self.reply(method, outcome::FAILED, "the request could not be audited")),
        }
    }

    /// A relayed request: see the module docs.
    pub fn relay(
        &self,
        peer: &WorkloadIdentity,
        authorization: &Authorization,
        body: &[u8],
    ) -> Vec<u8> {
        let now = (self.clock)();
        let relay = Caller::direct(peer, authorization);
        if let Err(reply) = self.admit(RELAY, &relay, ACTION_RELAY, now) {
            return reply;
        }
        let envelope = match parse_object(body).and_then(|b| relayed(&b, &relay)) {
            Ok(e) => e,
            Err(e) => return self.reply(RELAY, outcome::MALFORMED, &e),
        };
        let (caller, method, payload) = envelope;
        let payload = payload.as_bytes();
        match method.as_str() {
            READ_PICTURE => self.read_picture_as(&caller, payload),
            REQUEST_OPTIONS => self.request_options_as(&caller, payload),
            LIST_WORKFLOWS => self.list_workflows_as(&caller, payload),
            PROPOSE_ACTION => self.propose_as(&caller, payload),
            DECIDE_ACTION => self.decide_as(&caller, payload),
            EXECUTE_ACTION => self.execute_as(&caller, payload),
            HOLD_ORDERS => self.hold_orders_as(&caller, payload),
            other => self.reply(
                RELAY,
                outcome::MALFORMED,
                &format!("'{other}' cannot be relayed"),
            ),
        }
    }

    /// Options for `caller` over the part of the picture it may read. See the module
    /// docs. [RF-CA-10]
    pub fn request_options_as(&self, caller: &Caller, body: &[u8]) -> Vec<u8> {
        let now = (self.clock)();
        if let Err(reply) = self.admit(REQUEST_OPTIONS, caller, ACTION_REQUEST_OPTIONS, now) {
            return reply;
        }
        let decision_point = match parse_object(body)
            .and_then(|b| text_field(&b, "decisionPoint").map(str::to_string))
        {
            Ok(d) => d,
            Err(e) => return self.reply(REQUEST_OPTIONS, outcome::MALFORMED, &e),
        };
        // The prompt holds only what the caller may read; the lock is not held while
        // the model answers. [AC-RF-CA-10d]
        let readable = readable_picture(self.state().picture(), &caller.clearance);
        let Some(factory) = self.decide.options.get().cloned() else {
            return self.unavailable(caller, now, "decision support is not configured", &readable);
        };
        let marking = readable
            .entities()
            .fold(open_marking(), |m, e| join(&m, &e.marking));
        let provider = factory(marking);
        let strict = match request_strict_options(&readable, &decision_point, &*provider) {
            Ok(strict) => strict,
            Err(e) => return self.unavailable(caller, now, &e.to_string(), &readable),
        };
        let line = lineage_line(&strict.lineage, &decision_point);
        let (status, audit_outcome, reason) = match &strict.verdict {
            OptionsVerdict::Offered(_) => ("options", Outcome::Info, None),
            OptionsVerdict::InsufficientEvidence { .. } => (
                "insufficient-evidence",
                Outcome::Info,
                Some("insufficient-evidence"),
            ),
            OptionsVerdict::Rejected { reason, .. } => {
                ("rejected", Outcome::Refused, Some(*reason))
            }
        };
        let seq = match self.governance().record_event_with(
            &caller.subject,
            &format!("RequestOptions: {status}"),
            "heimdall-options",
            now,
            AuditContext {
                outcome: audit_outcome,
                reason: reason.map(str::to_string),
                target: Some(line),
                ..caller.audit()
            },
        ) {
            Ok(seq) => seq,
            Err(_) => {
                return self.reply(
                    REQUEST_OPTIONS,
                    outcome::FAILED,
                    "the options' lineage could not be recorded",
                )
            }
        };
        let id = format!("opt-{seq}");
        let lineage = lineage_json(&strict.lineage, seq);
        let body = match strict.verdict {
            OptionsVerdict::Offered(advisory) => {
                let options: Vec<(GroundedOption, Marking)> = advisory
                    .grounded
                    .into_iter()
                    .map(|g| {
                        let m =
                            cited_marking(&readable, g.citations().iter().map(|c| c.raw.as_str()))
                                .unwrap_or_else(|| caller_marking(&caller.clearance));
                        (g, m)
                    })
                    .collect();
                let json_options = options
                    .iter()
                    .map(|(g, m)| {
                        Json::obj(vec![
                            ("rank", int(u64::from(g.rank()))),
                            ("title", Json::s(g.title())),
                            ("summary", Json::s(g.summary())),
                            (
                                "citations",
                                Json::Arr(g.citations().iter().map(|c| Json::s(&c.raw)).collect()),
                            ),
                            ("expectedEffect", Json::s(g.expected_effect())),
                            (
                                "risks",
                                Json::Arr(g.risks().iter().map(|r| Json::s(r)).collect()),
                            ),
                            ("marking", marking_json(m)),
                        ])
                    })
                    .collect();
                let mut offered = self.offered();
                if offered.len() >= OFFERED_CAPACITY {
                    offered.pop_back();
                }
                offered.push_front(Offered {
                    id: id.clone(),
                    options,
                });
                Json::obj(vec![
                    ("status", Json::s("options")),
                    ("id", Json::s(&id)),
                    ("advisory", Json::Bool(true)),
                    ("options", Json::Arr(json_options)),
                    ("lineage", lineage),
                ])
            }
            OptionsVerdict::InsufficientEvidence { reason } => Json::obj(vec![
                ("status", Json::s("insufficient-evidence")),
                ("id", Json::s(&id)),
                ("reason", Json::s(&reason)),
                ("lineage", lineage),
            ]),
            OptionsVerdict::Rejected { reason, detail, .. } => Json::obj(vec![
                ("status", Json::s("rejected")),
                ("id", Json::s(&id)),
                ("reason", Json::s(reason)),
                ("detail", Json::s(&detail)),
                ("lineage", lineage),
            ]),
        };
        self.reply(REQUEST_OPTIONS, outcome::ACCEPTED, &body.encode())
    }

    /// Record and answer an options request Mimir could not serve. [AC-RF-CA-10c]
    fn unavailable(&self, caller: &Caller, now: u64, reason: &str, readable: &Picture) -> Vec<u8> {
        let recorded = self.governance().record_event_with(
            &caller.subject,
            "RequestOptions: unavailable",
            "heimdall-options",
            now,
            AuditContext {
                outcome: Outcome::Failed,
                reason: Some("unavailable".into()),
                target: Some(format!("entities={}", readable.entity_count())),
                ..caller.audit()
            },
        );
        let Ok(seq) = recorded else {
            return self.reply(
                REQUEST_OPTIONS,
                outcome::FAILED,
                "the options request could not be recorded",
            );
        };
        let body = Json::obj(vec![
            ("status", Json::s("unavailable")),
            ("id", Json::s(&format!("opt-{seq}"))),
            ("reason", Json::s(reason)),
        ]);
        self.reply(REQUEST_OPTIONS, outcome::ACCEPTED, &body.encode())
    }

    /// The workflows `caller` is cleared to see, as JSON. [RF-H-4]
    pub fn list_workflows_as(&self, caller: &Caller, _body: &[u8]) -> Vec<u8> {
        let now = (self.clock)();
        if let Err(reply) = self.admit(LIST_WORKFLOWS, caller, ACTION_READ_WORKFLOWS, now) {
            return reply;
        }
        let workflow = self.workflow();
        let Some(wf) = workflow.as_ref() else {
            return self.not_served(LIST_WORKFLOWS);
        };
        let engine = wf.engine();
        let rows: Vec<Json> = engine
            .records()
            .iter()
            .filter(|(_, r)| visible(&r.action, &caller.clearance))
            .map(|(id, r)| {
                let (state, executor, result) = match &r.state {
                    WorkflowState::Proposed => ("proposed", None, None),
                    WorkflowState::Authorised { .. } => ("authorised", None, None),
                    WorkflowState::Executing { actor, .. } => ("executing", Some(actor), None),
                    WorkflowState::Denied { .. } => ("denied", None, None),
                    WorkflowState::Executed { actor, outcome } => {
                        ("executed", Some(actor), Some(outcome))
                    }
                };
                Json::obj(vec![
                    ("id", Json::s(id)),
                    ("actionType", Json::s(&r.action.action_type)),
                    ("class", Json::s(r.action.class().label())),
                    ("rationale", Json::s(&r.action.rationale)),
                    (
                        "citations",
                        Json::Arr(r.action.citations.iter().map(|c| Json::s(c)).collect()),
                    ),
                    ("state", Json::s(state)),
                    (
                        "params",
                        Json::Obj(
                            r.action
                                .params
                                .iter()
                                .filter(|(k, _)| !k.starts_with('_'))
                                .map(|(k, v)| (k.clone(), Json::s(v)))
                                .collect(),
                        ),
                    ),
                    (
                        "mode",
                        self.connector(&r.action.action_type)
                            .map_or(Json::Null, |c| Json::s(c.mode.label())),
                    ),
                    (
                        "authorisedUntil",
                        engine
                            .authorisation_window(id)
                            .map_or(Json::Null, |(_, end)| int(end)),
                    ),
                    (
                        "expired",
                        Json::Bool(
                            matches!(r.state, WorkflowState::Authorised { .. })
                                && engine.expired(id, &now.to_string()),
                        ),
                    ),
                    (
                        "proposer",
                        engine.proposer_of(id).map_or(Json::Null, Json::Str),
                    ),
                    (
                        "decidedBy",
                        engine.decider_of(id).map_or(Json::Null, Json::Str),
                    ),
                    ("executedBy", executor.map_or(Json::Null, |a| Json::s(a))),
                    ("outcome", result.map_or(Json::Null, |o| Json::s(o))),
                    (
                        "option",
                        r.action
                            .params
                            .get(PARAM_OPTION)
                            .map_or(Json::Null, |o| Json::s(o)),
                    ),
                    ("marking", marking_json(&action_marking(&r.action))),
                    (
                        "auditSeqs",
                        Json::Arr(r.audit_seqs.iter().map(|s| int(*s)).collect()),
                    ),
                ])
            })
            .collect();
        drop(workflow);
        let held_by = self.decide.hold.get().and_then(|h| h.held_by());
        let body = Json::obj(vec![
            ("workflows", Json::Arr(rows)),
            ("ordersHeldBy", held_by.map_or(Json::Null, Json::Str)),
            ("actionTypes", self.action_types()),
        ]);
        self.reply(LIST_WORKFLOWS, outcome::ACCEPTED, &body.encode())
    }

    /// The action types that may be proposed, and for each how it is carried out, by whom
    /// and with what parameters; `mode` is null for one nothing carries out. [RF-H-4]
    fn action_types(&self) -> Json {
        let catalog = self.decide.catalog.get().cloned().unwrap_or_default();
        Json::Arr(
            catalog
                .entries()
                .map(|(action_type, class)| {
                    let connector = self.connector(action_type);
                    let receiver = connector.and_then(|c| c.route.as_ref());
                    Json::obj(vec![
                        ("actionType", Json::s(action_type)),
                        ("class", Json::s(class.label())),
                        (
                            "mode",
                            connector.map_or(Json::Null, |c| Json::s(c.mode.label())),
                        ),
                        (
                            "receiver",
                            receiver.map_or(Json::Null, |r| Json::s(&r.server)),
                        ),
                        (
                            "params",
                            connector.map_or(Json::Obj(Vec::new()), |c| c.params.to_json()),
                        ),
                    ])
                })
                .collect(),
        )
    }

    /// Propose an action for `caller`. See the module docs. [RF-H-4]
    pub fn propose_as(&self, caller: &Caller, body: &[u8]) -> Vec<u8> {
        let now = (self.clock)();
        if let Err(reply) = self.admit(PROPOSE_ACTION, caller, ACTION_PROPOSE, now) {
            return reply;
        }
        let body = match parse_object(body) {
            Ok(b) => b,
            Err(e) => return self.reply(PROPOSE_ACTION, outcome::MALFORMED, &e),
        };
        let action_type = match text_field(&body, "actionType") {
            Ok(t) => t.to_string(),
            Err(e) => return self.reply(PROPOSE_ACTION, outcome::MALFORMED, &e),
        };
        let id = ticket();
        let built = match body.str_field("options") {
            Some(offered_id) => {
                self.proposal_from_option(caller, &id, &action_type, offered_id, &body)
            }
            None => self.proposal_from_citations(caller, &id, &action_type, &body),
        };
        let mut action = match built {
            Ok(a) => a,
            Err((code, e)) => return self.reply(PROPOSE_ACTION, code, &e),
        };
        let params = given_params(&body).and_then(|given| {
            match self.connector(&action_type) {
                Some(c) => c.params.check(&given)?,
                None if given.is_empty() => {}
                None => return Err(format!("'{action_type}' takes no parameters")),
            }
            Ok(given)
        });
        match params {
            // No declared name starts with `_`, so a proposer cannot set the marking.
            Ok(given) => action.params.extend(given),
            Err(e) => return self.reply(PROPOSE_ACTION, outcome::MALFORMED, &e),
        }
        if self
            .connector(&action_type)
            .is_some_and(|c| c.mode == Mode::Note)
            && cited_entities(&action.citations).is_empty()
        {
            return self.reply(
                PROPOSE_ACTION,
                outcome::REFUSED,
                "a note cites the entity or track it is on",
            );
        }
        let mut workflow = self.workflow();
        let Some(wf) = workflow.as_mut() else {
            return self.not_served(PROPOSE_ACTION);
        };
        match wf.propose(&caller.subject, action, &now.to_string()) {
            Ok(()) => {
                let body = Json::obj(vec![("id", Json::s(&id)), ("state", Json::s("proposed"))]);
                self.reply(PROPOSE_ACTION, outcome::ACCEPTED, &body.encode())
            }
            Err(e) => self.workflow_error(PROPOSE_ACTION, e),
        }
    }

    fn proposal_from_option(
        &self,
        caller: &Caller,
        id: &str,
        action_type: &str,
        offered_id: &str,
        body: &Json,
    ) -> Result<ProposedAction, (u8, String)> {
        let rank = body
            .get("rank")
            .and_then(Json::as_i64)
            .and_then(|r| u32::try_from(r).ok())
            .ok_or((
                outcome::MALFORMED,
                "'rank' must be a whole number".to_string(),
            ))?;
        let offered = self.offered();
        let unknown = || {
            (
                outcome::REFUSED,
                format!("no option {rank} of '{offered_id}' is held: ask for options again"),
            )
        };
        let set = offered
            .iter()
            .find(|o| o.id == offered_id)
            .ok_or_else(unknown)?;
        let (option, marking) = set
            .options
            .iter()
            .find(|(g, _)| g.rank() == rank)
            .ok_or_else(unknown)?;
        // An option is visible only to callers cleared for what it cites.
        if !dominates(&caller.clearance, marking) {
            return Err(unknown());
        }
        Ok(
            ProposedAction::from_course_of_action(id, action_type, option)
                .with_param(PARAM_MARKING, marking_spec(marking))
                .with_param(PARAM_OPTION, format!("{offered_id}#{rank}")),
        )
    }

    fn proposal_from_citations(
        &self,
        caller: &Caller,
        id: &str,
        action_type: &str,
        body: &Json,
    ) -> Result<ProposedAction, (u8, String)> {
        let rationale = text_field(body, "rationale").map_err(|e| (outcome::MALFORMED, e))?;
        let citations: Vec<String> = match body.get("citations") {
            Some(Json::Arr(items)) => items
                .iter()
                .map(|c| c.as_str().map(str::to_string))
                .collect::<Option<_>>()
                .ok_or((
                    outcome::MALFORMED,
                    "'citations' must be strings".to_string(),
                ))?,
            _ => {
                return Err((
                    outcome::MALFORMED,
                    "'citations' is required: a proposal cites its evidence".into(),
                ))
            }
        };
        if citations.is_empty() || citations.len() > MAX_CITATIONS {
            return Err((
                outcome::MALFORMED,
                format!("a proposal cites between 1 and {MAX_CITATIONS} items"),
            ));
        }
        let readable = readable_picture(self.state().picture(), &caller.clearance);
        let marking = cited_marking(&readable, citations.iter().map(String::as_str)).ok_or((
            outcome::REFUSED,
            "a citation does not resolve in the picture you may read".to_string(),
        ))?;
        Ok(ProposedAction::new(id, action_type, rationale)
            .with_citations(citations)
            .with_param(PARAM_MARKING, marking_spec(&marking)))
    }

    /// Authorise or deny a proposed action for `caller`. [RF-H-4] [NFR-AI-1]
    pub fn decide_as(&self, caller: &Caller, body: &[u8]) -> Vec<u8> {
        let now = (self.clock)();
        if let Err(reply) = self.admit(DECIDE_ACTION, caller, ACTION_DECIDE, now) {
            return reply;
        }
        let (id, approve) = match parse_object(body).and_then(|b| {
            let id = text_field(&b, "id")?.to_string();
            match b.get("approve") {
                Some(Json::Bool(a)) => Ok((id, *a)),
                _ => Err("'approve' must be true or false".to_string()),
            }
        }) {
            Ok(v) => v,
            Err(e) => return self.reply(DECIDE_ACTION, outcome::MALFORMED, &e),
        };
        // The gateway checks the user's one-time code before it relays a decision;
        // one relayed without saying so is refused here too.
        if caller.relayed_by.is_some() && caller.step_up.is_none() {
            return self.reply(
                DECIDE_ACTION,
                outcome::DENIED,
                "a relayed decision needs the user to step up at the gateway",
            );
        }
        let mut workflow = self.workflow();
        let Some(wf) = workflow.as_mut() else {
            return self.not_served(DECIDE_ACTION);
        };
        if !wf
            .engine()
            .record(&id)
            .is_some_and(|r| visible(&r.action, &caller.clearance))
        {
            return self.reply(
                DECIDE_ACTION,
                outcome::REFUSED,
                &format!("unknown action '{id}'"),
            );
        }
        if let Err(e) = wf.authorise(&id, &caller.subject, approve, &now.to_string()) {
            return self.workflow_error(DECIDE_ACTION, e);
        }
        drop(workflow);
        let decision = if approve { "authorise" } else { "deny" };
        let recorded = self.governance().record_event_with(
            &caller.subject,
            &format!("DecideAction: {decision}"),
            &format!("workflow:{id}"),
            now,
            AuditContext {
                approval_id: Some(id.clone()),
                approver: Some(caller.subject.clone()),
                reason: caller.step_up.as_ref().map(|s| format!("step-up:{s}")),
                ..caller.audit()
            },
        );
        let state = if approve { "authorised" } else { "denied" };
        let message = Json::obj(vec![
            ("id", Json::s(&id)),
            ("state", Json::s(state)),
            ("auditSeq", recorded.map_or(Json::Null, int)),
        ]);
        self.reply(DECIDE_ACTION, outcome::ACCEPTED, &message.encode())
    }

    /// Execute an authorised action for `caller`, as its type's connector says. See the
    /// module docs. [RF-H-4] [FR-H-5]
    pub fn execute_as(&self, caller: &Caller, body: &[u8]) -> Vec<u8> {
        let now = (self.clock)();
        if let Err(reply) = self.admit(EXECUTE_ACTION, caller, ACTION_EXECUTE, now) {
            return reply;
        }
        let id = match parse_object(body).and_then(|b| text_field(&b, "id").map(str::to_string)) {
            Ok(id) => id,
            Err(e) => return self.reply(EXECUTE_ACTION, outcome::MALFORMED, &e),
        };
        let catalog = self.decide.catalog.get().cloned().unwrap_or_default();

        // Under the lock: every gate, and the executing state saved.
        let execution = {
            let mut workflow = self.workflow();
            let Some(wf) = workflow.as_mut() else {
                return self.not_served(EXECUTE_ACTION);
            };
            let Some(record) = wf
                .engine()
                .record(&id)
                .filter(|r| visible(&r.action, &caller.clearance))
            else {
                return self.reply(
                    EXECUTE_ACTION,
                    outcome::REFUSED,
                    &format!("unknown action '{id}'"),
                );
            };
            let connector = self.connector(&record.action.action_type);
            let leaves = connector.is_some_and(|c| c.mode != Mode::Note);
            let via = connector.map(Connector::via).unwrap_or_default();
            if let (true, Some(who)) = (leaves, self.decide.hold.get().and_then(|h| h.held_by())) {
                return self.reply(EXECUTE_ACTION, outcome::REFUSED, &held(&who));
            }
            match wf.begin_execution(&caller.subject, &id, &via, &now.to_string()) {
                Ok(e) => e,
                Err(e) => return self.workflow_error(EXECUTE_ACTION, e),
            }
        };

        // With no lock held: an order waits on another system.
        let mut actuator = DispatchActuator::new().with_catalog(catalog);
        if let Some(effector) = self.effector(&execution.action) {
            actuator.register(execution.action.action_type.clone(), effector);
        }
        let result = actuator.actuate(&execution);

        let mut workflow = self.workflow();
        let Some(wf) = workflow.as_mut() else {
            return self.not_served(EXECUTE_ACTION);
        };
        let done = (self.clock)().to_string();
        match wf.finish_execution(&caller.subject, &id, result, &done) {
            Ok(result) => {
                let body = Json::obj(vec![
                    ("id", Json::s(&id)),
                    ("state", Json::s("executed")),
                    ("outcome", Json::s(result.status.label())),
                    ("detail", Json::s(&result.detail)),
                ]);
                self.reply(EXECUTE_ACTION, outcome::ACCEPTED, &body.encode())
            }
            Err(e) => self.workflow_error(EXECUTE_ACTION, e),
        }
    }

    /// What carries `action` out, if anything does.
    fn effector(&self, action: &ProposedAction) -> Option<Box<dyn Effector>> {
        let connector = self.connector(&action.action_type)?;
        if connector.mode == Mode::Note {
            let state = self.state();
            let on: Vec<String> = cited_entities(&action.citations)
                .into_iter()
                .filter(|e| state.picture().entity(&EntityId(e.clone())).is_some())
                .collect();
            return Some(Box::new(NoteEffector(if on.is_empty() {
                Err("nothing the note cites is in the picture any more".into())
            } else {
                Ok(format!("noted on {}", on.join(", ")))
            })));
        }
        let sender = self.decide.connectors.get()?.1.clone()?;
        Some(Box::new(OrderEffector {
            sender,
            connector: connector.clone(),
            hold: self.decide.hold.get().cloned(),
        }))
    }

    /// Hold every outgoing order for `caller`, or release them. One person holds; a
    /// different one releases, stepping up at the gateway when relayed. An order already
    /// written cannot be recalled, so the answer lists what the hold may have come too late
    /// for: every action executing that the caller is cleared to see. [RF-H-4]
    pub fn hold_orders_as(&self, caller: &Caller, body: &[u8]) -> Vec<u8> {
        let now = (self.clock)();
        if let Err(reply) = self.admit(HOLD_ORDERS, caller, ACTION_HOLD, now) {
            return reply;
        }
        let hold = match parse_object(body).map(|b| b.get("hold").cloned()) {
            Ok(Some(Json::Bool(h))) => h,
            Ok(_) => {
                return self.reply(
                    HOLD_ORDERS,
                    outcome::MALFORMED,
                    "'hold' must be true or false",
                )
            }
            Err(e) => return self.reply(HOLD_ORDERS, outcome::MALFORMED, &e),
        };
        let Some(control) = self.decide.hold.get() else {
            return self.not_served(HOLD_ORDERS);
        };
        if !hold && caller.relayed_by.is_some() && caller.step_up.is_none() {
            return self.reply(
                HOLD_ORDERS,
                outcome::DENIED,
                "a relayed release needs the user to step up at the gateway",
            );
        }
        let changed = if hold {
            control.hold(&caller.subject).map(|()| true)
        } else {
            control.release(&caller.subject)
        };
        let event = match &changed {
            Ok(true) if hold => "HoldOrders: hold",
            Ok(true) => "HoldOrders: release",
            Ok(false) => "HoldOrders: release refused",
            Err(_) => "HoldOrders: not saved",
        };
        let recorded = self.governance().record_event_with(
            &caller.subject,
            event,
            "workflow:orders",
            now,
            AuditContext {
                reason: caller.step_up.as_ref().map(|s| format!("step-up:{s}")),
                ..caller.audit()
            },
        );
        match (changed, recorded) {
            (Ok(true), Ok(_)) => {
                let by = control.held_by().map_or(Json::Null, Json::Str);
                // Read after the hold took effect. An order passes its last check only while
                // its action is already executing, so one that slipped past is in here.
                let executing = self.executing(&caller.clearance);
                let body = Json::obj(vec![
                    ("ordersHeldBy", by),
                    (
                        "executing",
                        Json::Arr(executing.into_iter().map(Json::Str).collect()),
                    ),
                ]);
                self.reply(HOLD_ORDERS, outcome::ACCEPTED, &body.encode())
            }
            (Ok(false), _) => self.reply(
                HOLD_ORDERS,
                outcome::REFUSED,
                "you set this hold: someone else must release it",
            ),
            (Err(e), _) => self.reply(
                HOLD_ORDERS,
                outcome::FAILED,
                &format!("the change was not saved: {e}"),
            ),
            (_, Err(e)) => self.reply(
                HOLD_ORDERS,
                outcome::FAILED,
                &format!("the change was not audited: {e}"),
            ),
        }
    }

    /// The tickets whose order may have left with no outcome recorded, that `clearance`
    /// may see.
    fn executing(&self, clearance: &Clearance) -> Vec<String> {
        let workflow = self.workflow();
        workflow.as_ref().map_or_else(Vec::new, |wf| {
            wf.engine()
                .records()
                .iter()
                .filter(|(_, r)| {
                    matches!(r.state, WorkflowState::Executing { .. })
                        && visible(&r.action, clearance)
                })
                .map(|(id, _)| id.clone())
                .collect()
        })
    }

    /// The notes on each entity that `clearance` may read, newest first, at most
    /// [`MAX_NOTES`] an entity: the executed actions whose type's connector is a note.
    pub(crate) fn notes(&self, clearance: &Clearance) -> BTreeMap<String, Vec<Json>> {
        let workflow = self.workflow();
        let Some(wf) = workflow.as_ref() else {
            return BTreeMap::new();
        };
        let engine = wf.engine();
        let mut made: Vec<_> = engine
            .records()
            .iter()
            .filter(|(_, r)| {
                matches!(&r.state, WorkflowState::Executed { outcome, .. }
                    if outcome.starts_with("succeeded"))
                    && self
                        .connector(&r.action.action_type)
                        .is_some_and(|c| c.mode == Mode::Note)
                    && visible(&r.action, clearance)
            })
            .collect();
        made.sort_by_key(|(_, r)| std::cmp::Reverse(r.audit_seqs.last().copied()));
        let mut notes: BTreeMap<String, Vec<Json>> = BTreeMap::new();
        for (id, r) in made {
            for entity in cited_entities(&r.action.citations) {
                let on = notes.entry(entity).or_default();
                if on.len() < MAX_NOTES {
                    on.push(Json::obj(vec![
                        ("id", Json::s(id)),
                        ("text", Json::s(&r.action.rationale)),
                        ("by", engine.proposer_of(id).map_or(Json::Null, Json::Str)),
                        ("marking", marking_json(&action_marking(&r.action))),
                    ]));
                }
            }
        }
        notes
    }

    fn not_served(&self, method: &str) -> Vec<u8> {
        self.reply(
            method,
            outcome::REFUSED,
            "this service does not serve the workflow",
        )
    }

    fn workflow_error(&self, method: &str, e: StoreError) -> Vec<u8> {
        match e {
            StoreError::Workflow(m) => self.reply(method, outcome::REFUSED, &m),
            other => self.reply(
                method,
                outcome::FAILED,
                &format!("the workflow was not persisted: {other}"),
            ),
        }
    }
}

/// The marking a proposal carries; one recorded without it is open.
fn action_marking(action: &ProposedAction) -> Marking {
    action
        .params
        .get(PARAM_MARKING)
        .and_then(|m| parse_marking(m).ok())
        .unwrap_or_else(open_marking)
}

/// Whether a reader at `clearance` may see `action`. A marking that does not parse is
/// never visible.
fn visible(action: &ProposedAction, clearance: &Clearance) -> bool {
    match action.params.get(PARAM_MARKING) {
        None => true,
        Some(m) => parse_marking(m).is_ok_and(|m| dominates(clearance, &m)),
    }
}

/// The marking a clearance reads up to.
fn caller_marking(clearance: &Clearance) -> Marking {
    Marking {
        level: clearance.level,
        compartments: clearance.compartments.clone(),
    }
}

/// The user, method and payload a relay envelope carries, for the relaying `peer`:
/// `{"user": {"subject", "roles": [...], "clearance": "BAND[:C,...]"}, "method",
/// "payload", "stepUp"?}`. The user is `user:<subject>`, at the meet of their
/// clearance and the relay's.
fn relayed(body: &Json, relay: &Caller) -> Result<(Caller, String, String), String> {
    let user = body.get("user").ok_or("'user' is required")?;
    let subject = user
        .str_field("subject")
        .ok_or("'user.subject' is required")?;
    if subject.is_empty() || subject.chars().count() > 128 || subject.chars().any(char::is_control)
    {
        return Err("'user.subject' must be 1 to 128 printable characters".into());
    }
    let roles: BTreeSet<Role> = match user.get("roles") {
        Some(Json::Arr(items)) => items
            .iter()
            .map(|r| r.as_str().map(|r| Role(r.to_string())))
            .collect::<Option<_>>()
            .ok_or("'user.roles' must be strings")?,
        _ => return Err("'user.roles' is required".into()),
    };
    let marking = parse_marking(
        user.str_field("clearance")
            .ok_or("'user.clearance' is required")?,
    )
    .map_err(|e| format!("'user.clearance': {e}"))?;
    let clearance = meet(&caller_clearance(&marking), &relay.clearance);
    let method = body
        .str_field("method")
        .ok_or("'method' is required")?
        .to_string();
    let payload = match body.get("payload") {
        None | Some(Json::Null) => String::new(),
        Some(Json::Str(s)) => s.clone(),
        Some(_) => return Err("'payload' must be a string".into()),
    };
    let step_up = match body.get("stepUp") {
        None | Some(Json::Null) => None,
        Some(Json::Str(s)) if !s.is_empty() && s.len() <= 32 => Some(s.clone()),
        Some(_) => return Err("'stepUp' must be a short string".into()),
    };
    Ok((
        Caller {
            subject: format!("user:{subject}"),
            roles,
            clearance,
            relayed_by: Some(relay.subject.clone()),
            step_up,
        },
        method,
        payload,
    ))
}

fn caller_clearance(m: &Marking) -> Clearance {
    Clearance {
        level: m.level,
        compartments: m.compartments.clone(),
    }
}
