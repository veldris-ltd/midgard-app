//! # bifrost-fleet-server — the Bifrost fleet manager as a mesh service
//!
//! Agents on each installation check in over PQ-mTLS with the version they run and
//! their health; operators read the fleet: every installation's version and liveness,
//! the drift from each channel's desired version, and whether it has converged.
//! [FR-B-3] [RC-17] [NFR-SEC-1]
//!
//! Every request is authorised and audited through the governance spine before
//! anything is read or written — a check-in as action `CheckIn`, a read as
//! `ReadFleet` — and an agent may check in only for the installation its certificate
//! names. Accepted check-ins are journalled in a sealed [`DurableFleet`], so a restart
//! recovers them. [RC-12]
//!
//! A check-in must name a channel the fleet declares (`channels.json`), and an
//! installation's channel is the one it registered on (first sight registers it on the
//! channel it reports); a report naming another is refused with [`outcome::DENIED`],
//! and the refusal is audited as `CheckIn refused: unknown channel` or `CheckIn
//! refused: channel mismatch`. Moving an installation is an operator action: the
//! [`SET_CHANNEL`] method (policy action `SetChannel`), whose payload is an encoded
//! [`ChannelAssignment`]; `bifrost-agent --set-channel` sends it. It is a mesh route
//! rather than an `mg-admin` command because the state directory is locked while the
//! service runs. [VLD-ANB-MIDGARD-0042]
//!
//! The manager drives ringed rollouts ([`bifrost_fleet::campaign`]). An operator starts
//! one with [`START_ROLLOUT`] (action `StartRollout`, payload an encoded
//! [`RolloutSpec`]) for a channel's declared version. An agent asks for its work with
//! [`FETCH_ASSIGNMENT`] (action `FetchAssignment`, empty payload) and is answered with
//! an assignment signed by this service's mesh identity, valid for the assignment TTL
//! and numbered above every one it was handed before, or with nothing. It reports what
//! it did in its next check-in, and the rollout advances a ring, completes or rolls
//! back on those reports. The kill switch ([`KILL_SWITCH`], action `KillSwitch`,
//! payload an encoded [`KillSwitchRequest`]) is engaged and cleared under dual control:
//! one operator asks, a different one approves. Every assignment handed out, every
//! reported failure, every rollout transition and every kill-switch step is audited.
//! [RF-B-2] [RF-B-3] [AC-RF-B-3d]
//!
//! The gateway relays the Bifrost console's reads with [`RELAY`], naming the user it signed
//! in. Only a peer policy permits to `Relay` may, and the read is then authorised and
//! audited as the user, by their own roles. Nothing but [`FLEET_STATUS`] is relayed: the
//! console changes nothing. See [`service_runtime::relay`]. [RC-37]
//!
//! Responses are one outcome byte ([`outcome`]) followed by UTF-8: a message, or for
//! [`FLEET_STATUS`] the fleet as JSON. A [`FETCH_ASSIGNMENT`] response is followed by
//! the signed assignment's bytes, or by nothing when there is no work.

use std::sync::{Arc, Mutex, MutexGuard};

use audit_writer::LedgerStore;
use bifrost_fleet::assignment::{self, Assignment};
use bifrost_fleet::campaign::MAX_REASON;
use bifrost_fleet::{
    AgentReport, ChannelAssignment, Control, Directive, DurableFleet, DurableFleetError,
    FleetError, InstallResult, NodeStatus, RolloutSpec, RolloutState, SwitchAction, SwitchOutcome,
};
use bifrost_rollout::VersionId;
use gateway::{Authorised, RequestHandler, Router};
use governance::{AuditContext, GovContext, Governance};
use policy::{Purpose, Resource};
use pq_mtls::IdentityCert;
use pq_mtls::{Authorization, WorkloadIdentity};
use pqc_agility::SigningKey;
use service_runtime::json::{parse, Json};
use service_runtime::mesh_context;
pub use service_runtime::relay::RELAY;
use service_runtime::relay::{relayed_by, Relayed};
use service_runtime::strict_json::{no_repeated_keys, object, only_keys};
use service_runtime::sync::{lock_resource, recover_noting, RECOVERED_POISONED_LOCK};
use telemetry::{Logger, MetricsRegistry, StdoutJsonSink};

/// The method an agent checks in with; its payload is an encoded [`AgentReport`].
pub const CHECK_IN: &str = "CheckIn";
/// The method an operator reads the fleet with; its payload is empty.
pub const FLEET_STATUS: &str = "FleetStatus";
/// The policy action a check-in is authorised as.
pub const ACTION_CHECK_IN: &str = "CheckIn";
/// The policy action a fleet read is authorised as.
pub const ACTION_READ_FLEET: &str = "ReadFleet";
/// The method an operator moves an installation to another channel with; its payload
/// is an encoded [`ChannelAssignment`]. [VLD-ANB-MIDGARD-0042]
pub const SET_CHANNEL: &str = "SetChannel";
/// The policy action a channel assignment is authorised as.
pub const ACTION_SET_CHANNEL: &str = "SetChannel";
/// The method an agent asks for its work with; its payload is empty. [RF-B-2]
pub const FETCH_ASSIGNMENT: &str = "FetchAssignment";
/// The policy action fetching an assignment is authorised as.
pub const ACTION_FETCH_ASSIGNMENT: &str = "FetchAssignment";
/// The method an operator starts a rollout with; its payload is an encoded
/// [`RolloutSpec`]. [RF-B-3]
pub const START_ROLLOUT: &str = "StartRollout";
/// The policy action starting a rollout is authorised as.
pub const ACTION_START_ROLLOUT: &str = "StartRollout";
/// The method an operator asks for, or approves, a kill-switch action with; its
/// payload is an encoded [`KillSwitchRequest`]. [AC-RF-B-3d]
pub const KILL_SWITCH: &str = "KillSwitch";
/// The policy action a kill-switch request is authorised as.
pub const ACTION_KILL_SWITCH: &str = "KillSwitch";
/// The fleet id assignments name and the journal is bound to.
pub const FLEET_ID: &str = "bifrost-fleet";
/// How long an assignment is valid by default, in seconds.
pub const DEFAULT_ASSIGNMENT_TTL: u64 = 900;

/// An operator's kill-switch request: the action and why. [AC-RF-B-3d]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KillSwitchRequest {
    /// Engage or clear.
    pub action: SwitchAction,
    /// Why; may be empty when approving.
    pub reason: String,
}

impl KillSwitchRequest {
    /// Canonical bytes: the action, then the length-prefixed reason.
    pub fn encode(&self) -> Vec<u8> {
        let mut o = vec![match self.action {
            SwitchAction::Engage => 1,
            SwitchAction::Clear => 2,
        }];
        o.extend_from_slice(&(self.reason.len() as u32).to_le_bytes());
        o.extend_from_slice(self.reason.as_bytes());
        o
    }

    /// Decode a request. Fails closed on an unknown action, truncation, trailing
    /// bytes, or a reason over [`MAX_REASON`] bytes or with a control character.
    pub fn decode(b: &[u8]) -> Result<Self, &'static str> {
        let (&tag, rest) = b.split_first().ok_or("kill switch: empty request")?;
        let action = match tag {
            1 => SwitchAction::Engage,
            2 => SwitchAction::Clear,
            _ => return Err("kill switch: unknown action"),
        };
        if rest.len() < 4 {
            return Err("kill switch: truncated");
        }
        let n = u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
        if n > MAX_REASON {
            return Err("kill switch: reason too long");
        }
        if rest.len() != 4 + n {
            return Err("kill switch: truncated or trailing bytes");
        }
        let reason =
            String::from_utf8(rest[4..].to_vec()).map_err(|_| "kill switch: invalid utf8")?;
        if reason.chars().any(char::is_control) {
            return Err("kill switch: reason has control characters");
        }
        Ok(Self { action, reason })
    }
}

/// How this service signs assignments: its own mesh certificate and key, the fleet id
/// and how long an assignment stays valid. [RF-B-2]
pub struct Assigner {
    /// The service's mesh certificate, sent with every assignment.
    pub cert: IdentityCert,
    /// The key the certificate binds.
    pub key: Arc<SigningKey>,
    /// The fleet id assignments name.
    pub fleet_id: String,
    /// How long an assignment stays valid, in seconds.
    pub ttl: u64,
}

/// The first byte of every fleet response.
pub mod outcome {
    /// Done: recorded, or the fleet follows.
    pub const ACCEPTED: u8 = 0;
    /// Refused by policy, or an agent reporting for another installation.
    pub const DENIED: u8 = 1;
    /// The payload did not decode.
    pub const MALFORMED: u8 = 2;
    /// It could not be audited or recorded; nothing was changed.
    pub const FAILED: u8 = 3;
}

/// The fleet service: durable fleet state behind the governance spine.
pub struct FleetService<S: LedgerStore> {
    fleet: Mutex<DurableFleet>,
    governance: Mutex<Governance<S>>,
    resource: Resource,
    purpose: Purpose,
    stale_after: u64,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    metrics: Arc<MetricsRegistry>,
    assigner: Assigner,
}

impl<S: LedgerStore + Send + 'static> FleetService<S> {
    /// Assemble the service. `resource` is what requests are authorised against and
    /// `purpose` the purpose they are audited under; a node that has not checked in for
    /// `stale_after` seconds of `clock` is reported stale; assignments are signed by
    /// `assigner`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        fleet: DurableFleet,
        governance: Governance<S>,
        resource: Resource,
        purpose: Purpose,
        stale_after: u64,
        clock: Arc<dyn Fn() -> u64 + Send + Sync>,
        metrics: Arc<MetricsRegistry>,
        assigner: Assigner,
    ) -> Arc<Self> {
        metrics.describe(
            "fleet_requests_total",
            "Fleet requests, by method and outcome.",
        );
        Arc::new(Self {
            fleet: Mutex::new(fleet),
            governance: Mutex::new(governance),
            resource,
            purpose,
            stale_after,
            clock,
            metrics,
            assigner,
        })
    }

    /// The router the PQ-mTLS gateway serves: [`CHECK_IN`], [`FLEET_STATUS`],
    /// [`SET_CHANNEL`], [`FETCH_ASSIGNMENT`], [`START_ROLLOUT`], [`KILL_SWITCH`] and
    /// [`RELAY`].
    pub fn router(self: &Arc<Self>) -> Router {
        let service = self.clone();
        let check_in: Arc<dyn RequestHandler> = Arc::new(Authorised(
            move |peer: &WorkloadIdentity, auth: &Authorization, body: &[u8]| {
                service.check_in(peer, auth, body)
            },
        ));
        let service = self.clone();
        let status: Arc<dyn RequestHandler> = Arc::new(Authorised(
            move |peer: &WorkloadIdentity, auth: &Authorization, _: &[u8]| {
                service.status(peer, auth)
            },
        ));
        let service = self.clone();
        let set_channel: Arc<dyn RequestHandler> = Arc::new(Authorised(
            move |peer: &WorkloadIdentity, auth: &Authorization, body: &[u8]| {
                service.set_channel(peer, auth, body)
            },
        ));
        let service = self.clone();
        let fetch: Arc<dyn RequestHandler> = Arc::new(Authorised(
            move |peer: &WorkloadIdentity, auth: &Authorization, body: &[u8]| {
                service.fetch_assignment(peer, auth, body)
            },
        ));
        let service = self.clone();
        let start: Arc<dyn RequestHandler> = Arc::new(Authorised(
            move |peer: &WorkloadIdentity, auth: &Authorization, body: &[u8]| {
                service.start_rollout(peer, auth, body)
            },
        ));
        let service = self.clone();
        let kill: Arc<dyn RequestHandler> = Arc::new(Authorised(
            move |peer: &WorkloadIdentity, auth: &Authorization, body: &[u8]| {
                service.kill_switch(peer, auth, body)
            },
        ));
        let service = self.clone();
        let relay: Arc<dyn RequestHandler> = Arc::new(Authorised(
            move |peer: &WorkloadIdentity, auth: &Authorization, body: &[u8]| {
                service.relay(peer, auth, body)
            },
        ));
        Router::new()
            .route(CHECK_IN, check_in)
            .route(FLEET_STATUS, status)
            .route(SET_CHANNEL, set_channel)
            .route(FETCH_ASSIGNMENT, fetch)
            .route(START_ROLLOUT, start)
            .route(KILL_SWITCH, kill)
            .route(RELAY, relay)
    }

    /// Record an agent's check-in from `peer`, which the channel authorised as
    /// `authorization`.
    pub fn check_in(
        &self,
        peer: &WorkloadIdentity,
        authorization: &Authorization,
        body: &[u8],
    ) -> Vec<u8> {
        let now = (self.clock)();
        let report = AgentReport::decode(body);
        // A malformed check-in is still an authenticated call, and is still audited.
        let action = if report.is_ok() {
            ACTION_CHECK_IN
        } else {
            "CheckIn:MALFORMED"
        };
        let decision = match self.governance().authorize(
            &mesh_context(peer, authorization, &self.purpose),
            &self.resource,
            action,
            now,
        ) {
            Ok(decision) => decision,
            Err(_) => {
                return self.reply(
                    CHECK_IN,
                    outcome::FAILED,
                    "the check-in could not be audited",
                )
            }
        };
        let report = match report {
            Ok(report) => report,
            Err(e) => return self.reply(CHECK_IN, outcome::MALFORMED, e),
        };
        if !decision.permitted {
            return self.reply(
                CHECK_IN,
                outcome::DENIED,
                "policy does not permit this identity to check in",
            );
        }
        if report.install_id != peer.id.0 {
            let recorded = self.governance().record_event(
                &peer.id.0,
                "CheckIn refused: reported for another installation",
                &format!("installation:{}", report.install_id),
                now,
            );
            let message = match recorded {
                Ok(_) => "an agent checks in only for its own installation",
                Err(_) => "an agent checks in only for its own installation (not audited)",
            };
            return self.reply(CHECK_IN, outcome::DENIED, message);
        }
        let install_id = report.install_id.clone();
        let reported = report.outcome;
        let (result, before, after) = {
            let mut fleet = self.fleet();
            let before = fleet.fleet().control().clone();
            let result = fleet.check_in(report, now);
            (result, before, fleet.fleet().control().clone())
        };
        match result {
            Ok(()) => {
                let mut events = Vec::new();
                if let Some(o) = reported.filter(|o| o.result != InstallResult::Installed) {
                    events.push((
                        format!("Assignment {}: {}", o.seq, o.result.name()),
                        format!("installation:{install_id}"),
                    ));
                }
                events.extend(transitions(&before, &after));
                let unaudited = self.record_all(&peer.id.0, &events, now);
                self.reply(
                    CHECK_IN,
                    outcome::ACCEPTED,
                    &format!(
                        "recorded at audit sequence {}{unaudited}",
                        decision.audit_seq
                    ),
                )
            }
            Err(DurableFleetError::Refused(refusal)) => {
                let (action, message) = match refusal {
                    FleetError::ChannelMismatch { .. } => (
                        "CheckIn refused: channel mismatch",
                        "an installation checks in only on the channel it is registered on",
                    ),
                    _ => (
                        "CheckIn refused: unknown channel",
                        "the check-in names a channel this fleet does not serve",
                    ),
                };
                let recorded = self.governance().record_event(
                    &peer.id.0,
                    action,
                    &format!("installation:{install_id}"),
                    now,
                );
                let message = match recorded {
                    Ok(_) => message.to_string(),
                    Err(_) => format!("{message} (not audited)"),
                };
                self.reply(CHECK_IN, outcome::DENIED, &message)
            }
            Err(DurableFleetError::Control(e)) => {
                self.reply(CHECK_IN, outcome::DENIED, &e.to_string())
            }
            Err(DurableFleetError::Io(e)) => self.reply(
                CHECK_IN,
                outcome::FAILED,
                &format!("the check-in was not recorded: {e}"),
            ),
        }
    }

    /// Hand the calling agent its next assignment, signed, or nothing. An agent is
    /// handed work only for the installation its certificate names, and nothing while
    /// the kill switch is engaged. Each assignment handed out is journalled under its
    /// sequence number and audited. [RF-B-2]
    pub fn fetch_assignment(
        &self,
        peer: &WorkloadIdentity,
        authorization: &Authorization,
        body: &[u8],
    ) -> Vec<u8> {
        let now = (self.clock)();
        let action = if body.is_empty() {
            ACTION_FETCH_ASSIGNMENT
        } else {
            "FetchAssignment:MALFORMED"
        };
        let decision = match self.governance().authorize(
            &mesh_context(peer, authorization, &self.purpose),
            &self.resource,
            action,
            now,
        ) {
            Ok(decision) => decision,
            Err(_) => {
                return self.reply(
                    FETCH_ASSIGNMENT,
                    outcome::FAILED,
                    "the request could not be audited",
                )
            }
        };
        if !body.is_empty() {
            return self.reply(
                FETCH_ASSIGNMENT,
                outcome::MALFORMED,
                "the request carries no payload",
            );
        }
        if !decision.permitted {
            return self.reply(
                FETCH_ASSIGNMENT,
                outcome::DENIED,
                "policy does not permit this identity to fetch assignments",
            );
        }
        let install_id = peer.id.0.clone();
        let issued = self.fleet().issue(&install_id, now, self.assigner.ttl);
        let (rollout, seq, directive) = match issued {
            Ok(Some(work)) => work,
            Ok(None) => return self.reply_bytes(FETCH_ASSIGNMENT, outcome::ACCEPTED, &[]),
            Err(e) => {
                return self.reply(
                    FETCH_ASSIGNMENT,
                    outcome::FAILED,
                    &format!("the assignment was not recorded: {e}"),
                )
            }
        };
        let what = match &directive {
            Directive::Install { version, .. } => format!("install {}", version.0),
            Directive::Revert { version } => format!("revert to {}", version.0),
        };
        let a = Assignment {
            fleet: self.assigner.fleet_id.clone(),
            install_id: install_id.clone(),
            rollout,
            seq,
            directive,
            issued: now,
            expires: now.saturating_add(self.assigner.ttl),
        };
        let signed = match assignment::sign(&a, &self.assigner.cert, &self.assigner.key) {
            Ok(signed) => signed,
            Err(e) => return self.reply(FETCH_ASSIGNMENT, outcome::FAILED, &e),
        };
        if self
            .governance()
            .record_event(
                &peer.id.0,
                &format!("Assignment {seq} issued: rollout {rollout}, {what}"),
                &format!("installation:{install_id}"),
                now,
            )
            .is_err()
        {
            // Nothing is handed out that the ledger does not hold.
            return self.reply(
                FETCH_ASSIGNMENT,
                outcome::FAILED,
                "the assignment could not be audited",
            );
        }
        self.reply_bytes(FETCH_ASSIGNMENT, outcome::ACCEPTED, &signed)
    }

    /// Start a rollout: the operator's action, audited against the channel. [RF-B-3]
    pub fn start_rollout(
        &self,
        peer: &WorkloadIdentity,
        authorization: &Authorization,
        body: &[u8],
    ) -> Vec<u8> {
        let now = (self.clock)();
        let spec = RolloutSpec::decode(body);
        let action = if spec.is_ok() {
            ACTION_START_ROLLOUT
        } else {
            "StartRollout:MALFORMED"
        };
        let decision = match self.governance().authorize(
            &mesh_context(peer, authorization, &self.purpose),
            &self.resource,
            action,
            now,
        ) {
            Ok(decision) => decision,
            Err(_) => {
                return self.reply(
                    START_ROLLOUT,
                    outcome::FAILED,
                    "the rollout could not be audited",
                )
            }
        };
        let spec = match spec {
            Ok(spec) => spec,
            Err(e) => return self.reply(START_ROLLOUT, outcome::MALFORMED, e),
        };
        if !decision.permitted {
            return self.reply(
                START_ROLLOUT,
                outcome::DENIED,
                "policy does not permit this identity to start a rollout",
            );
        }
        let result = self.fleet().start_rollout(&spec, &peer.id.0, now);
        let resource = format!("channel:{}", spec.channel);
        match result {
            Ok(id) => {
                let rings = {
                    let fleet = self.fleet();
                    fleet.fleet().control().rollouts[&id]
                        .rings
                        .iter()
                        .map(|r| r.len().to_string())
                        .collect::<Vec<_>>()
                        .join("+")
                };
                let unaudited = self.record_all(
                    &peer.id.0,
                    &[(
                        format!(
                            "StartRollout {id}: {} in rings {rings}, soak {} s, at most {} in flight",
                            spec.version.0, spec.soak, spec.max_in_flight
                        ),
                        resource,
                    )],
                    now,
                );
                self.reply(
                    START_ROLLOUT,
                    outcome::ACCEPTED,
                    &format!(
                        "rollout {id} of {} to {} started, rings {rings}{unaudited}",
                        spec.channel, spec.version.0
                    ),
                )
            }
            Err(DurableFleetError::Io(e)) => self.reply(
                START_ROLLOUT,
                outcome::FAILED,
                &format!("the rollout was not recorded: {e}"),
            ),
            Err(e) => {
                let message = match e {
                    DurableFleetError::Control(c) => c.to_string(),
                    other => other.to_string(),
                };
                let unaudited = self.record_all(
                    &peer.id.0,
                    &[(format!("StartRollout refused: {message}"), resource)],
                    now,
                );
                self.reply(
                    START_ROLLOUT,
                    outcome::DENIED,
                    &format!("{message}{unaudited}"),
                )
            }
        }
    }

    /// Ask for, or approve, a kill-switch action. The first operator's request is
    /// recorded; a different operator's carries it out. Every step is audited.
    /// [AC-RF-B-3d]
    pub fn kill_switch(
        &self,
        peer: &WorkloadIdentity,
        authorization: &Authorization,
        body: &[u8],
    ) -> Vec<u8> {
        let now = (self.clock)();
        let request = KillSwitchRequest::decode(body);
        let action = if request.is_ok() {
            ACTION_KILL_SWITCH
        } else {
            "KillSwitch:MALFORMED"
        };
        let decision = match self.governance().authorize(
            &mesh_context(peer, authorization, &self.purpose),
            &self.resource,
            action,
            now,
        ) {
            Ok(decision) => decision,
            Err(_) => {
                return self.reply(
                    KILL_SWITCH,
                    outcome::FAILED,
                    "the kill-switch request could not be audited",
                )
            }
        };
        let request = match request {
            Ok(request) => request,
            Err(e) => return self.reply(KILL_SWITCH, outcome::MALFORMED, e),
        };
        if !decision.permitted {
            return self.reply(
                KILL_SWITCH,
                outcome::DENIED,
                "policy does not permit this identity to work the kill switch",
            );
        }
        let name = request.action.name();
        let result = self
            .fleet()
            .kill_switch(request.action, &peer.id.0, &request.reason, now);
        let (code, event, message) = match result {
            Ok(SwitchOutcome::Requested) => (
                outcome::ACCEPTED,
                format!("KillSwitch {name} requested: {}", request.reason),
                format!("{name} requested; a different operator must approve it"),
            ),
            Ok(SwitchOutcome::Done { requested_by }) => (
                outcome::ACCEPTED,
                format!("KillSwitch {name} approved: requested by {requested_by}"),
                format!(
                    "the kill switch is {} (requested by {requested_by}, approved by {})",
                    if request.action == SwitchAction::Engage {
                        "engaged"
                    } else {
                        "clear"
                    },
                    peer.id.0
                ),
            ),
            Err(DurableFleetError::Io(e)) => {
                return self.reply(
                    KILL_SWITCH,
                    outcome::FAILED,
                    &format!("the kill-switch request was not recorded: {e}"),
                )
            }
            Err(e) => {
                let message = match e {
                    DurableFleetError::Control(c) => c.to_string(),
                    other => other.to_string(),
                };
                (
                    outcome::DENIED,
                    format!("KillSwitch {name} refused: {message}"),
                    message,
                )
            }
        };
        let unaudited = self.record_all(&peer.id.0, &[(event, "kill-switch".into())], now);
        self.reply(KILL_SWITCH, code, &format!("{message}{unaudited}"))
    }

    /// Record each `(action, resource)` as an event by `actor`; " (not audited)" if any
    /// could not be recorded, else "".
    fn record_all(&self, actor: &str, events: &[(String, String)], now: u64) -> &'static str {
        let mut governance = self.governance();
        let mut all = true;
        for (action, resource) in events {
            all &= governance
                .record_event(actor, action, resource, now)
                .is_ok();
        }
        if all {
            ""
        } else {
            " (not audited)"
        }
    }

    /// Move an installation to another configured channel: the operator's action, and
    /// the only way an installation's channel changes after it registers. The move is
    /// audited against the installation. [VLD-ANB-MIDGARD-0042]
    pub fn set_channel(
        &self,
        peer: &WorkloadIdentity,
        authorization: &Authorization,
        body: &[u8],
    ) -> Vec<u8> {
        let now = (self.clock)();
        let assignment = ChannelAssignment::decode(body);
        let action = if assignment.is_ok() {
            ACTION_SET_CHANNEL
        } else {
            "SetChannel:MALFORMED"
        };
        let decision = match self.governance().authorize(
            &mesh_context(peer, authorization, &self.purpose),
            &self.resource,
            action,
            now,
        ) {
            Ok(decision) => decision,
            Err(_) => {
                return self.reply(
                    SET_CHANNEL,
                    outcome::FAILED,
                    "the channel assignment could not be audited",
                )
            }
        };
        let assignment = match assignment {
            Ok(assignment) => assignment,
            Err(e) => return self.reply(SET_CHANNEL, outcome::MALFORMED, e),
        };
        if !decision.permitted {
            return self.reply(
                SET_CHANNEL,
                outcome::DENIED,
                "policy does not permit this identity to move an installation",
            );
        }
        let result = self
            .fleet()
            .assign_channel(&assignment.install_id, &assignment.channel);
        match result {
            Ok(()) => {
                let recorded = self.governance().record_event(
                    &peer.id.0,
                    &format!("SetChannel: moved to {}", assignment.channel),
                    &format!("installation:{}", assignment.install_id),
                    now,
                );
                let audited = if recorded.is_ok() {
                    ""
                } else {
                    " (not audited)"
                };
                self.reply(
                    SET_CHANNEL,
                    outcome::ACCEPTED,
                    &format!(
                        "{} moved to {} at audit sequence {}{audited}",
                        assignment.install_id, assignment.channel, decision.audit_seq
                    ),
                )
            }
            Err(DurableFleetError::Refused(e)) => {
                self.reply(SET_CHANNEL, outcome::DENIED, &e.to_string())
            }
            Err(DurableFleetError::Control(e)) => {
                self.reply(SET_CHANNEL, outcome::DENIED, &e.to_string())
            }
            Err(DurableFleetError::Io(e)) => self.reply(
                SET_CHANNEL,
                outcome::FAILED,
                &format!("the channel assignment was not recorded: {e}"),
            ),
        }
    }

    /// The fleet as JSON: channels, installations with liveness, drift, convergence.
    pub fn status(&self, peer: &WorkloadIdentity, authorization: &Authorization) -> Vec<u8> {
        self.status_as(
            &mesh_context(peer, authorization, &self.purpose),
            AuditContext::default(),
        )
    }

    /// Answer a request the gateway relays for a user it signed in. A relay policy
    /// permits is named on the user's own ledger entry; one it does not has an entry of
    /// its own. [RC-37] [NFR-SEC-1]
    pub fn relay(
        &self,
        peer: &WorkloadIdentity,
        authorization: &Authorization,
        body: &[u8],
    ) -> Vec<u8> {
        let now = (self.clock)();
        let context = mesh_context(peer, authorization, &self.purpose);
        let mut governance = self.governance();
        if !governance.permits(&context, &self.resource, RELAY) {
            let refused = governance.authorize(&context, &self.resource, RELAY, now);
            drop(governance);
            return match refused {
                Ok(_) => self.reply(
                    RELAY,
                    outcome::DENIED,
                    "policy does not permit this identity to relay requests",
                ),
                Err(_) => self.reply(RELAY, outcome::FAILED, "the request could not be audited"),
            };
        }
        let request = std::str::from_utf8(body)
            .map_err(|_| "the request is not UTF-8".to_string())
            .and_then(|t| parse(t).map_err(|e| format!("the request is not JSON: {e}")))
            .and_then(|json| Relayed::read(&json, &context.clearance))
            .and_then(|r| {
                if r.method == FLEET_STATUS {
                    Ok(r)
                } else {
                    Err("only a fleet read can be relayed".to_string())
                }
            });
        match request {
            Ok(user) => {
                drop(governance);
                self.status_as(&user.context(&self.purpose), relayed_by(&peer.id.0))
            }
            Err(e) => {
                let recorded = governance.record_event(
                    &peer.id.0,
                    "Relay: MALFORMED",
                    &self.resource.id.0,
                    now,
                );
                drop(governance);
                match recorded {
                    Ok(_) => self.reply(RELAY, outcome::MALFORMED, &e),
                    Err(_) => {
                        self.reply(RELAY, outcome::FAILED, "the request could not be audited")
                    }
                }
            }
        }
    }

    /// [`status`](Self::status) for whoever `context` names.
    fn status_as(&self, context: &GovContext, audit: AuditContext) -> Vec<u8> {
        let now = (self.clock)();
        let decision = self.governance().authorize_with(
            context,
            &self.resource,
            ACTION_READ_FLEET,
            now,
            audit,
        );
        match decision {
            Ok(d) if d.permitted => {}
            Ok(_) => {
                return self.reply(
                    FLEET_STATUS,
                    outcome::DENIED,
                    "policy does not permit this identity to read the fleet",
                )
            }
            Err(_) => {
                return self.reply(
                    FLEET_STATUS,
                    outcome::FAILED,
                    "the read could not be audited",
                )
            }
        }

        let durable = self.fleet();
        let fleet = durable.fleet();
        let channels = fleet
            .channels()
            .map(|(name, desired)| {
                Json::obj(vec![
                    ("name", Json::s(name)),
                    ("desired", Json::s(&desired.0)),
                ])
            })
            .collect();
        let installations = fleet
            .installations()
            .map(|install| {
                let last_seen = fleet.checkin(&install.id).map_or(Json::Null, |c| {
                    Json::Int(i64::try_from(c.last_seen).unwrap_or(i64::MAX))
                });
                Json::obj(vec![
                    ("id", Json::s(&install.id)),
                    ("channel", Json::s(&install.channel)),
                    ("version", Json::s(&install.version.0)),
                    (
                        "status",
                        Json::s(status_name(fleet.node_status(
                            &install.id,
                            now,
                            self.stale_after,
                        ))),
                    ),
                    ("lastSeen", last_seen),
                ])
            })
            .collect();
        let drift = fleet
            .drift()
            .iter()
            .map(|d| {
                Json::obj(vec![
                    ("installId", Json::s(&d.install_id)),
                    ("channel", Json::s(&d.channel)),
                    ("from", Json::s(&d.from.0)),
                    ("to", Json::s(&d.to.0)),
                ])
            })
            .collect();
        let control = fleet.control();
        let rollouts = control
            .rollouts
            .values()
            .map(|r| {
                let rings = r
                    .rings
                    .iter()
                    .map(|ring| Json::Arr(ring.iter().map(|m| Json::s(&m.install_id)).collect()))
                    .collect();
                let mut fields = vec![
                    ("id", Json::Int(i64::try_from(r.id).unwrap_or(i64::MAX))),
                    ("channel", Json::s(&r.channel)),
                    ("version", Json::s(&r.version.0)),
                    ("state", Json::s(r.state.name())),
                    ("ring", Json::Int(r.ring as i64)),
                    ("rings", Json::Arr(rings)),
                    ("soak", Json::Int(i64::try_from(r.soak).unwrap_or(i64::MAX))),
                    ("maxInFlight", Json::Int(i64::from(r.max_in_flight))),
                    (
                        "inFlight",
                        Json::Int(fleet.in_flight(r.id, now, None) as i64),
                    ),
                    ("startedBy", Json::s(&r.started_by)),
                ];
                if let Some(w) = fleet.waiting(r, now) {
                    fields.push(("waiting", Json::s(&w)));
                }
                if let RolloutState::RolledBack { install, reason } = &r.state {
                    fields.push(("failedInstall", Json::s(install)));
                    fields.push(("reason", Json::s(reason)));
                }
                Json::obj(fields)
            })
            .collect();
        let kill = &control.kill;
        let mut switch = vec![("engaged", Json::Bool(kill.engaged.is_some()))];
        if let Some(e) = &kill.engaged {
            switch.push(("by", Json::s(&e.by)));
            switch.push(("approvedBy", Json::s(&e.approved_by)));
            switch.push(("reason", Json::s(&e.reason)));
        }
        if let Some(r) = &kill.request {
            switch.push((
                "request",
                Json::obj(vec![
                    ("action", Json::s(r.action.name())),
                    ("by", Json::s(&r.by)),
                    ("reason", Json::s(&r.reason)),
                ]),
            ));
        }
        let seconds = |s: u64| Json::Int(i64::try_from(s).unwrap_or(i64::MAX));
        let body = Json::obj(vec![
            ("now", seconds(now)),
            ("staleAfter", seconds(self.stale_after)),
            ("channels", Json::Arr(channels)),
            ("installations", Json::Arr(installations)),
            ("drift", Json::Arr(drift)),
            ("converged", Json::Bool(fleet.is_converged())),
            ("rollouts", Json::Arr(rollouts)),
            ("killSwitch", Json::obj(switch)),
        ]);
        self.reply(FLEET_STATUS, outcome::ACCEPTED, &body.encode())
    }

    /// The governance spine, staying usable after a panic elsewhere: a recovery from
    /// poisoning is counted, logged, and recorded through the recovered guard.
    /// [VLD-ANB-MIDGARD-0030]
    fn governance(&self) -> MutexGuard<'_, Governance<S>> {
        let (mut governance, poisoned) = recover_noting(
            &self.governance,
            "fleet-governance",
            &self.metrics,
            &logger(),
        );
        if poisoned {
            record_recovery(&mut governance, "fleet-governance", (self.clock)());
        }
        governance
    }

    /// The fleet state, staying usable after a panic elsewhere: a recovery from
    /// poisoning is counted, logged, and recorded in the ledger. Every write is
    /// journalled before memory changes, so the state behind a poisoned lock is still
    /// the journalled state.
    /// [VLD-ANB-MIDGARD-0030]
    fn fleet(&self) -> MutexGuard<'_, DurableFleet> {
        let (state, poisoned) = recover_noting(&self.fleet, "fleet", &self.metrics, &logger());
        if poisoned {
            record_recovery(&mut self.governance(), "fleet", (self.clock)());
        }
        state
    }

    fn reply(&self, method: &str, code: u8, message: &str) -> Vec<u8> {
        self.reply_bytes(method, code, message.as_bytes())
    }

    fn reply_bytes(&self, method: &str, code: u8, body: &[u8]) -> Vec<u8> {
        let label = match code {
            outcome::ACCEPTED => "accepted",
            outcome::DENIED => "denied",
            outcome::MALFORMED => "malformed",
            _ => "failed",
        };
        self.metrics.inc(
            "fleet_requests_total",
            &[("method", method), ("outcome", label)],
        );
        let mut out = vec![code];
        out.extend_from_slice(body);
        out
    }
}

/// The service's structured log, on stdout for the in-enclosure collector.
fn logger() -> Logger<'static> {
    Logger::new("bifrost-fleet", &StdoutJsonSink)
}

/// The audit events for what changed between two control states: rings reached,
/// rollouts completed or rolled back. [RF-B-3]
fn transitions(before: &Control, after: &Control) -> Vec<(String, String)> {
    let mut events = Vec::new();
    for (id, r) in &after.rollouts {
        let Some(was) = before.rollouts.get(id) else {
            continue;
        };
        let resource = format!("channel:{}", r.channel);
        if r.state != was.state {
            let event = match &r.state {
                RolloutState::Completed => format!("Rollout {id} completed: {}", r.version.0),
                RolloutState::RolledBack { install, reason } => {
                    format!("Rollout {id} rolled back: {install} {reason}")
                }
                RolloutState::Active => continue,
            };
            events.push((event, resource));
        } else if r.ring != was.ring {
            events.push((format!("Rollout {id} reached ring {}", r.ring), resource));
        }
    }
    events
}

fn status_name(status: NodeStatus) -> &'static str {
    match status {
        NodeStatus::Live => "live",
        NodeStatus::Unhealthy => "unhealthy",
        NodeStatus::Stale => "stale",
        NodeStatus::Absent => "absent",
    }
}

/// Parse a channels file — each release channel's desired version — strictly:
///
/// ```json
/// { "version": 1, "channels": { "stable": "1.5.0", "edge": "1.6.0-rc.1" } }
/// ```
///
/// Unknown or repeated keys, another version, a channel name other than letters,
/// digits, `_`, `-` and `.`, and a blank or non-string version all refuse the file.
pub fn parse_channels(text: &str) -> Result<Vec<(String, VersionId)>, String> {
    let doc = parse(text).map_err(|e| format!("not JSON: {e}"))?;
    only_keys(
        object(&doc, "the file")?,
        "the file",
        &["version", "channels"],
    )?;
    match doc.get("version") {
        Some(Json::Int(1)) => {}
        Some(other) => return Err(format!("unsupported version {}", other.encode())),
        None => return Err("missing \"version\"".into()),
    }
    let channels = doc
        .get("channels")
        .ok_or_else(|| "missing \"channels\"".to_string())?;
    let entries = object(channels, "channels")?;
    no_repeated_keys(entries, "channels")?;
    entries
        .iter()
        .map(|(name, desired)| {
            if name.is_empty()
                || !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
            {
                return Err(format!(
                    "channel name \"{name}\" may contain only letters, digits, _, - and ."
                ));
            }
            match desired {
                Json::Str(v) if !v.trim().is_empty() => Ok((name.clone(), VersionId::new(v))),
                other => Err(format!(
                    "channels.{name} must be a version string, not {}",
                    other.encode()
                )),
            }
        })
        .collect()
}

/// Record in the ledger that the lock `name` was recovered after a panic poisoned it.
/// A ledger that cannot take the entry is logged; the recovery is already counted and
/// logged. [VLD-ANB-MIDGARD-0030]
fn record_recovery<S: LedgerStore>(governance: &mut Governance<S>, name: &str, now: u64) {
    if let Err(e) =
        governance.record_event("system", RECOVERED_POISONED_LOCK, &lock_resource(name), now)
    {
        logger().error(
            "poisoned lock recovery not recorded",
            &[("lock", name), ("reason", &e.to_string())],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_channels_file_is_read_strictly() {
        let channels =
            parse_channels(r#"{"version":1,"channels":{"stable":"1.5.0","edge":"1.6.0-rc.1"}}"#)
                .unwrap();
        assert_eq!(
            channels,
            [
                ("stable".to_string(), VersionId::new("1.5.0")),
                ("edge".to_string(), VersionId::new("1.6.0-rc.1")),
            ]
        );
        assert!(parse_channels(r#"{"version":1,"channels":{}}"#)
            .unwrap()
            .is_empty());

        for bad in [
            r#"{"version":2,"channels":{}}"#,
            r#"{"channels":{}}"#,
            r#"{"version":1}"#,
            r#"{"version":1,"channels":{},"extra":true}"#,
            r#"{"version":1,"channels":{"stable":"1.5.0","stable":"1.4.0"}}"#,
            r#"{"version":1,"channels":{"stable":""}}"#,
            r#"{"version":1,"channels":{"stable":150}}"#,
            r#"{"version":1,"channels":{"sta ble":"1.5.0"}}"#,
            r#"{"version":1,"channels":[]}"#,
            "not json",
        ] {
            assert!(parse_channels(bad).is_err(), "{bad}");
        }
    }
}
