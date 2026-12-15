//! The workflow engine. Drives a proposed action through propose → authorise/deny →
//! execute, sealing every transition into a PQ-signed audit chain. It classifies
//! each proposal from the deployment's [`ActionTypeCatalog`] (refusing a type the
//! catalogue does not list) and refuses to execute **any** action a human has not
//! authorised, so every execution has a recorded human decision in the lineage.
//! [FR-H-5] [NFR-AI-1] [VLD-ANB-MIDGARD-0045]

use std::collections::BTreeMap;

use audit_writer::{
    Action, Actor, AuditRecord, AuditWriter, LedgerId, LedgerStore, RecordId, Resource,
    SealedEntry, Timestamp,
};
use pqc_agility::VerifyingKey;

use crate::action::ProposedAction;
use crate::actuator::{ActuationOutcome, ActuationStatus, Actuator, ActuatorError};
use crate::catalog::{ActionTypeCatalog, DEFAULT_AUTHORISATION_TTL};
use crate::error::WorkflowError;

/// Where an action sits in its lifecycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowState {
    /// Proposed, awaiting a human decision.
    Proposed,
    /// A human authorised it (records who).
    Authorised {
        /// The authorising human.
        actor: String,
    },
    /// A human denied it (records who).
    Denied {
        /// The denying human.
        actor: String,
    },
    /// An order may have left for the effector and its outcome is not recorded yet. It
    /// is saved before anything is sent, so a crash or a lost answer leaves the action
    /// here, never `Authorised`: executing it again repeats the same order, which its
    /// receiver acts on once. [RF-H-4]
    Executing {
        /// Who first executed it.
        actor: String,
        /// Who authorised it.
        authorised_by: String,
        /// When it was authorised (Unix seconds).
        authorised_at: u64,
        /// When that authorisation ends, as it was first sent: a lifetime changed in the
        /// catalogue since must not change the order.
        expires_at: u64,
        /// Who it was sent to, and how, as the host named it.
        via: String,
    },
    /// Executed after authorisation (records who executed and the outcome).
    Executed {
        /// The executing actor.
        actor: String,
        /// The recorded outcome.
        outcome: String,
    },
}

/// One authorised action on its way to an effector. Executing the same ticket again
/// after a lost answer gives the same value, so what is sent is identical. [RF-H-4]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Execution {
    /// The action. Its id is the ticket an effector acts on at most once.
    pub action: ProposedAction,
    /// Who authorised it.
    pub authorised_by: String,
    /// Who first executed it.
    pub executed_by: String,
    /// When it was authorised (Unix seconds).
    pub authorised_at: u64,
    /// When the authorisation ends (exclusive).
    pub expires_at: u64,
}

/// A workflow's current action, state, and the audit sequence numbers of its
/// lineage (in order: proposed, [authorised|denied], [executed]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionRecord {
    /// The proposed action.
    pub action: ProposedAction,
    /// Its current state.
    pub state: WorkflowState,
    /// The audit chain sequence numbers of every transition, in order.
    pub audit_seqs: Vec<u64>,
}

/// The human-gated, audited action-workflow engine.
pub struct WorkflowEngine<S: LedgerStore> {
    writer: AuditWriter<S>,
    actions: BTreeMap<String, ActionRecord>,
    catalog: ActionTypeCatalog,
    /// Tickets being executed now, and whether this is the first time each was sent.
    in_flight: BTreeMap<String, bool>,
}

impl<S: LedgerStore> WorkflowEngine<S> {
    /// Build an engine over an audit writer (the workflow's ledger). The engine
    /// starts with an empty action-type catalogue, which refuses every proposal
    /// until [`WorkflowEngine::with_catalog`] supplies one (fail closed).
    pub fn new(writer: AuditWriter<S>) -> Self {
        Self {
            writer,
            actions: BTreeMap::new(),
            catalog: ActionTypeCatalog::new(),
            in_flight: BTreeMap::new(),
        }
    }

    /// Use `catalog` as the deployment's action-type catalogue (builder). Records
    /// already held (a restored engine) are re-classified from it, so a class read
    /// back from storage is never trusted over the catalogue's. A held record whose
    /// type the catalogue does not list keeps its class, and the actuator refuses
    /// to run it. [VLD-ANB-MIDGARD-0045]
    pub fn with_catalog(mut self, catalog: ActionTypeCatalog) -> Self {
        for r in self.actions.values_mut() {
            if let Some(class) = catalog.class_of(&r.action.action_type) {
                r.action.classify(class);
            }
        }
        self.catalog = catalog;
        self
    }

    /// The deployment's action-type catalogue.
    pub fn catalog(&self) -> &ActionTypeCatalog {
        &self.catalog
    }

    /// Propose an action. Its class is looked up in the catalogue — a type the
    /// catalogue does not list fails with [`WorkflowError::UnknownActionType`]
    /// before anything is audited — then a `propose-action` audit entry is recorded
    /// and the action parks in `Proposed`; nothing executes here. Fails if the id is
    /// reused. [VLD-ANB-MIDGARD-0045]
    pub fn propose(
        &mut self,
        proposer: &str,
        mut action: ProposedAction,
        ts: &str,
    ) -> Result<(), WorkflowError> {
        let class = self
            .catalog
            .class_of(&action.action_type)
            .ok_or_else(|| WorkflowError::UnknownActionType(action.action_type.clone()))?;
        action.classify(class);
        let id = action.id.clone();
        if self.actions.contains_key(&id) {
            return Err(WorkflowError::DuplicateAction(id));
        }
        let seq = self.audit(proposer, "propose-action", &id, ts)?;
        self.actions.insert(
            id,
            ActionRecord {
                action,
                state: WorkflowState::Proposed,
                audit_seqs: vec![seq],
            },
        );
        Ok(())
    }

    /// **The human gate.** A human authorises or denies a proposed action; the
    /// decision and its actor are audited. Only valid while the action is `Proposed`,
    /// or `Authorised` by a decision that has expired, and only by someone other than whoever proposed it: the proposer deciding their
    /// own action is [`WorkflowError::SelfDecision`], refused before anything is
    /// audited, so one person cannot carry an action from proposal to execution
    /// alone. [FR-H-5] [NFR-AI-1] [RF-H-4]
    pub fn authorise(
        &mut self,
        ticket: &str,
        human: &str,
        approve: bool,
        ts: &str,
    ) -> Result<(), WorkflowError> {
        match self.actions.get(ticket) {
            None => return Err(WorkflowError::UnknownAction(ticket.to_string())),
            Some(r) => {
                let pending = match &r.state {
                    WorkflowState::Proposed => true,
                    WorkflowState::Authorised { .. } => self.expired(ticket, ts),
                    _ => false,
                };
                if !pending || self.in_flight.contains_key(ticket) {
                    return Err(WorkflowError::NotPending(ticket.to_string()));
                }
            }
        }
        if self.proposer_of(ticket).as_deref() == Some(human) {
            return Err(WorkflowError::SelfDecision(ticket.to_string()));
        }
        let phase = if approve {
            "authorise-action"
        } else {
            "deny-action"
        };
        let seq = self.audit(human, phase, ticket, ts)?;
        let r = self.actions.get_mut(ticket).expect("checked above");
        r.state = if approve {
            WorkflowState::Authorised {
                actor: human.to_string(),
            }
        } else {
            WorkflowState::Denied {
                actor: human.to_string(),
            }
        };
        r.audit_seqs.push(seq);
        Ok(())
    }

    /// Execute an authorised action by **invoking a real [`Actuator`]** and sealing
    /// the outcome into the audit chain: [`WorkflowEngine::begin`], the actuator, then
    /// [`WorkflowEngine::finish`]. A host that must save its state before anything is
    /// sent calls the three itself. [RT-44] [RC-44] [FR-H-5] [AC-H-4]
    pub fn execute(
        &mut self,
        executor: &str,
        ticket: &str,
        actuator: &mut dyn Actuator,
        ts: &str,
    ) -> Result<ActuationOutcome, WorkflowError> {
        let execution = self.begin(executor, ticket, "", ts)?;
        let result = actuator.actuate(&execution);
        self.finish(executor, ticket, result, ts)
    }

    /// Open an execution: every gate, then a sealed `execute-action` **intent** entry,
    /// then the `Executing` state. Nothing has been sent yet.
    ///
    /// **Every action can only execute from the `Authorised` state**, informational or
    /// consequential: from `Proposed` it fails closed with
    /// [`WorkflowError::NotAuthorised`], so the sealed lineage of every execution shows
    /// a human decision; a denied or already-executed action cannot run. The action's
    /// class is not a shortcut round the gate. Whoever proposed it cannot execute it;
    /// whoever authorised it can. An authorisation older than its type's lifetime is
    /// [`WorkflowError::AuthorisationExpired`].
    ///
    /// An action already `Executing` (its outcome was lost) may be begun again, at any
    /// age: the [`Execution`] is the one first sent, and its own expiry stops a receiver
    /// that never saw it from acting on it late. `via` names who will carry it out and how;
    /// once an order may have been sent, only the same `via` may ask for its outcome
    /// ([`WorkflowError::SentElsewhere`]), so a changed configuration never has a second
    /// system act on it.
    /// [FR-H-5] [NFR-AI-1] [AC-H-4] [RF-H-4] [VLD-ANB-MIDGARD-0045]
    pub fn begin(
        &mut self,
        executor: &str,
        ticket: &str,
        via: &str,
        ts: &str,
    ) -> Result<Execution, WorkflowError> {
        let id = || ticket.to_string();
        let record = self
            .actions
            .get(ticket)
            .ok_or_else(|| WorkflowError::UnknownAction(id()))?;
        let (authorised_by, executed_by, sent) = match &record.state {
            WorkflowState::Executed { .. } => return Err(WorkflowError::AlreadyExecuted(id())),
            WorkflowState::Denied { .. } => return Err(WorkflowError::Denied(id())),
            // The core invariant: every execution requires a recorded human
            // authorisation, whatever the action's class.
            WorkflowState::Proposed => return Err(WorkflowError::NotAuthorised(id())),
            WorkflowState::Authorised { actor } => (actor.clone(), executor.to_string(), None),
            WorkflowState::Executing {
                actor,
                authorised_by,
                authorised_at,
                expires_at,
                via,
            } => (
                authorised_by.clone(),
                actor.clone(),
                Some((*authorised_at, *expires_at, via)),
            ),
        };
        if self.in_flight.contains_key(ticket) {
            return Err(WorkflowError::InFlight(id()));
        }
        // A proposer the ledger cannot name is refused too.
        if self.proposer_of(ticket).map_or(true, |p| p == executor) {
            return Err(WorkflowError::SelfExecution(id()));
        }
        let first = sent.is_none();
        let (authorised_at, expires_at) = match sent {
            Some((_, _, to)) if to != via => {
                return Err(WorkflowError::SentElsewhere {
                    ticket: id(),
                    via: to.clone(),
                })
            }
            Some((at, end, _)) => (at, end),
            None if self.expired(ticket, ts) => {
                return Err(WorkflowError::AuthorisationExpired(id()))
            }
            None => self
                .authorisation_window(ticket)
                .ok_or_else(|| WorkflowError::AuthorisationExpired(id()))?,
        };
        let action = record.action.clone();

        let seq = self.audit(executor, "execute-action", ticket, ts)?;
        let r = self.actions.get_mut(ticket).expect("checked above");
        r.audit_seqs.push(seq);
        r.state = WorkflowState::Executing {
            actor: executed_by.clone(),
            authorised_by: authorised_by.clone(),
            authorised_at,
            expires_at,
            via: via.to_string(),
        };
        self.in_flight.insert(id(), first);
        Ok(Execution {
            action,
            authorised_by,
            executed_by,
            authorised_at,
            expires_at,
        })
    }

    /// Close an execution [`WorkflowEngine::begin`] opened, sealing what came of it:
    ///
    /// - an outcome is an `actuation-succeeded` or `actuation-failed` entry, and the
    ///   action is `Executed`;
    /// - an order that may have been sent, with no outcome, is an
    ///   `actuation-unconfirmed` entry and [`WorkflowError::Unconfirmed`]: the action
    ///   stays `Executing`;
    /// - an action the actuator never sent is an `actuation-error` entry and
    ///   [`WorkflowError::Actuation`]: it returns to `Authorised`, unless an earlier
    ///   attempt may have sent it, when it stays `Executing`.
    pub fn finish(
        &mut self,
        executor: &str,
        ticket: &str,
        result: Result<ActuationOutcome, ActuatorError>,
        ts: &str,
    ) -> Result<ActuationOutcome, WorkflowError> {
        let first = self
            .in_flight
            .remove(ticket)
            .ok_or_else(|| WorkflowError::NotAuthorised(ticket.to_string()))?;
        let phase = match &result {
            Ok(o) if o.status == ActuationStatus::Succeeded => "actuation-succeeded",
            Ok(_) => "actuation-failed",
            Err(ActuatorError::Unconfirmed(_)) => "actuation-unconfirmed",
            Err(_) => "actuation-error",
        };
        let seq = self.audit(executor, phase, ticket, ts)?;
        let r = self
            .actions
            .get_mut(ticket)
            .ok_or_else(|| WorkflowError::UnknownAction(ticket.to_string()))?;
        r.audit_seqs.push(seq);
        match result {
            Ok(outcome) => {
                r.state = WorkflowState::Executed {
                    actor: executor.to_string(),
                    outcome: format!("{}: {}", outcome.status.label(), outcome.detail),
                };
                Ok(outcome)
            }
            Err(ActuatorError::Unconfirmed(m)) => Err(WorkflowError::Unconfirmed(m)),
            Err(e) => {
                if let (true, WorkflowState::Executing { authorised_by, .. }) = (first, &r.state) {
                    r.state = WorkflowState::Authorised {
                        actor: authorised_by.clone(),
                    };
                }
                Err(WorkflowError::Actuation(e.to_string()))
            }
        }
    }

    /// When `ticket`'s latest authorisation was recorded and when it ends, from the
    /// sealed ledger and the catalogue's lifetime for its type (the default when the
    /// type is no longer listed); for an action executing, the window it was sent with.
    /// `None` if it has none, or its time does not read.
    pub fn authorisation_window(&self, ticket: &str) -> Option<(u64, u64)> {
        let r = self.actions.get(ticket)?;
        if let WorkflowState::Executing {
            authorised_at,
            expires_at,
            ..
        } = &r.state
        {
            return Some((*authorised_at, *expires_at));
        }
        let at: u64 = self
            .writer
            .entries()
            .iter()
            .rev()
            .find(|e| r.audit_seqs.contains(&e.seq) && e.record.action.0 == "authorise-action")?
            .record
            .ts
            .0
            .parse()
            .ok()?;
        let ttl = self
            .catalog
            .authorisation_ttl(&r.action.action_type)
            .unwrap_or(DEFAULT_AUTHORISATION_TTL);
        Some((at, at.saturating_add(ttl)))
    }

    /// Whether `ticket`'s authorisation no longer counts at `ts` (Unix seconds). A time
    /// that does not read, on either side, counts as expired.
    pub fn expired(&self, ticket: &str, ts: &str) -> bool {
        match (self.authorisation_window(ticket), ts.parse::<u64>()) {
            (Some((_, end)), Ok(now)) => now >= end,
            _ => true,
        }
    }

    /// Who proposed `ticket`: the actor of its sealed `propose-action` entry, which
    /// is the first of its lineage. Read from the ledger, not from the record, so a
    /// restored engine knows it too.
    pub fn proposer_of(&self, ticket: &str) -> Option<String> {
        let seq = *self.actions.get(ticket)?.audit_seqs.first()?;
        self.writer
            .entries()
            .iter()
            .find(|e| e.seq == seq)
            .map(|e| e.record.actor.0.clone())
    }

    /// Who last authorised or denied `ticket`, from the sealed ledger: still the decider
    /// once someone else has executed it.
    pub fn decider_of(&self, ticket: &str) -> Option<String> {
        let r = self.actions.get(ticket)?;
        self.writer
            .entries()
            .iter()
            .rev()
            .find(|e| {
                r.audit_seqs.contains(&e.seq)
                    && matches!(
                        e.record.action.0.as_str(),
                        "authorise-action" | "deny-action"
                    )
            })
            .map(|e| e.record.actor.0.clone())
    }

    /// The current state of an action.
    pub fn state_of(&self, ticket: &str) -> Option<&WorkflowState> {
        self.actions.get(ticket).map(|r| &r.state)
    }

    /// The full record (action + state + audit lineage) for a ticket.
    pub fn record(&self, ticket: &str) -> Option<&ActionRecord> {
        self.actions.get(ticket)
    }

    /// Every in-flight workflow record, keyed by ticket. The durable store snapshots
    /// this to persist in-flight workflow state across a restart. [RC-13]
    pub fn records(&self) -> &BTreeMap<String, ActionRecord> {
        &self.actions
    }

    /// Rebuild an engine from a durable audit writer and a previously-snapshotted
    /// set of in-flight records — the recovery path for [RC-13]. The audit chain is
    /// the writer's (a durable `FileLedger`); `actions` is the recovered state. Like
    /// [`WorkflowEngine::new`] it starts with an empty catalogue; chain
    /// [`WorkflowEngine::with_catalog`] to re-classify the records and accept new
    /// proposals.
    pub fn restore(writer: AuditWriter<S>, actions: BTreeMap<String, ActionRecord>) -> Self {
        Self {
            writer,
            actions,
            catalog: ActionTypeCatalog::new(),
            in_flight: BTreeMap::new(),
        }
    }

    /// The sealed audit entries (the tamper-evident decision lineage). [FR-H-5]
    pub fn audit_entries(&self) -> &[SealedEntry] {
        self.writer.entries()
    }

    /// The verifying key for the audit chain (for `audit_writer::verify_chain`).
    pub fn verifying_key(&self) -> &VerifyingKey {
        self.writer.verifying_key()
    }

    /// The audit ledger id.
    pub fn ledger_id(&self) -> &LedgerId {
        self.writer.ledger_id()
    }

    /// Seal one transition into the audit chain, returning its sequence number.
    fn audit(
        &mut self,
        actor: &str,
        action_name: &str,
        resource_id: &str,
        ts: &str,
    ) -> Result<u64, WorkflowError> {
        let record = AuditRecord {
            id: RecordId(format!("{resource_id}:{action_name}")),
            actor: Actor(actor.to_string()),
            action: Action(action_name.to_string()),
            resource: Resource(resource_id.to_string()),
            ts: Timestamp(ts.to_string()),
            context: Default::default(),
        };
        self.writer
            .append(record)
            .map_err(|e| WorkflowError::Audit(format!("{e:?}")))
    }
}
