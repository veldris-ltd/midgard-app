//! The governed agent loop, hosted at the edge: a signed-in user's question becomes a
//! turn of Mimir's governed loop over the enclosure's fabric, and every state change
//! the agent proposes waits for a person. [RF-MI-4] [NFR-AI-1] [FR-MI-3]
//!
//! A turn (`POST /api/v1/agent/turn`) is three steps, so the enclosure is never held
//! while the model answers: the loop grounds the question in the fabric (governed,
//! cited retrieval under the user's own clearance and purpose) with the enclosure
//! held; the model thinks with nothing held; and the loop gates what it decided with
//! the enclosure held again, recording every gate decision and halt in the
//! enclosure's one ledger (`mimir-agent-gate`). The tools injected for a turn are the
//! catalog actions policy lets the user run; the model cannot propose another.
//!
//! No proposal runs in the turn. Each is suspended (`GATE:SUSPENDED:human`) and kept
//! here as a proposal of the user's:
//! - a human-gated action also opens an approval for its target, decided at
//!   `/api/v1/approvals/{id}/approve|reject` by a person with a fresh one-time code
//!   (and by someone else under `--two-person-approvals`);
//! - any other action waits for the user to confirm it.
//!
//! `POST /api/v1/agent/actions/{id}/execute` then resumes it: refused while its
//! approval is pending, recorded as denied when its approval was rejected or has
//! lapsed, and otherwise recorded as authorised and run through the same path as
//! `POST /actions`, redeeming the approval, whose id, approver and target the
//! action's lineage row names. `/withdraw` records it as denied by the user. An
//! executed action that only replaced existing objects can be put back with `/undo`
//! for [`UNDO_WINDOW`] seconds, unless the object has changed since.
//!
//! What the loop did, and what the model server says of itself, is read at the routes in
//! [`crate::agent_record`].
//!
//! The model is Mimir's, over PQ-mTLS (`http-gateway --mimir-addr`); its answer is
//! read as the A.1 output contract, and anything else is a refusal. The development
//! gateway uses the deterministic reference agent instead, which acts only on an
//! `intent` the request names. Proposals are held in memory: after a restart an
//! approved one is still redeemable through `POST /actions`, but not here.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Mutex;

use agent_runtime::{
    ActionExecutor, Applied, AuditSink, GovernedLoop, HumanDecision, PendingAction,
};
use fabric::{LedgerStore, ObjectStore, PolicyContext, UndoRecord};

use crate::agent_record::AgentRecord;
use crate::enclosure::{EdgeError, Enclosure};
use crate::json::Json;

/// How long after it ran an agent action can be undone, in seconds.
pub const UNDO_WINDOW: u64 = 24 * 3600;
/// The most proposals kept per user; the oldest settled ones make room.
pub const MAX_PROPOSALS_PER_USER: usize = 64;
/// The longest question a turn accepts, in characters.
pub const MAX_MESSAGE_CHARS: usize = 4_000;

/// Where a proposal stands.
#[derive(Debug, Clone, PartialEq)]
pub enum ProposalState {
    /// Waiting: for its approval to be decided, or for the user to confirm it.
    Pending,
    /// It ran; `undo` is what it replaced, while it can still be put back.
    Executed {
        /// When it ran.
        at: u64,
        /// What it replaced, if it can be undone.
        undo: Option<UndoRecord>,
    },
    /// A person refused it: its approval was rejected or lapsed, or the user
    /// withdrew it.
    Denied {
        /// Why.
        reason: &'static str,
    },
    /// It ran and was put back.
    Undone,
    /// Running it failed (policy refused it, or the target no longer exists).
    Failed {
        /// Why.
        reason: String,
    },
}

impl ProposalState {
    fn label(&self) -> &'static str {
        match self {
            ProposalState::Pending => "pending",
            ProposalState::Executed { .. } => "executed",
            ProposalState::Denied { .. } => "denied",
            ProposalState::Undone => "undone",
            ProposalState::Failed { .. } => "failed",
        }
    }
}

/// An action the agent proposed for a user.
#[derive(Debug, Clone)]
pub struct Proposal {
    /// Its id (`P-<n>`).
    pub id: String,
    /// The user it was proposed to.
    pub requester: String,
    /// The catalog action's id.
    pub action_id: String,
    /// The catalog action's title.
    pub action_title: String,
    /// The one object it acts on.
    pub target: String,
    /// The approval it waits for, when the action is human-gated.
    pub approval_id: Option<String>,
    /// The suspended action, as the loop gated it.
    pub pending: PendingAction,
    /// Where it stands.
    pub state: ProposalState,
}

impl Proposal {
    /// The proposal as the console shows it.
    pub fn to_json(&self, now: u64) -> Json {
        let undoable = matches!(
            &self.state,
            ProposalState::Executed { at, undo: Some(_) } if now < at.saturating_add(UNDO_WINDOW)
        );
        let reason = match &self.state {
            ProposalState::Denied { reason } => Json::s(reason),
            ProposalState::Failed { reason } => Json::s(reason),
            _ => Json::Null,
        };
        Json::obj(vec![
            ("id", Json::s(&self.id)),
            ("actionType", Json::s(&self.action_id)),
            ("title", Json::s(&self.action_title)),
            ("target", Json::s(&self.target)),
            ("rationale", Json::s(&self.pending.action.rationale)),
            (
                "citations",
                Json::Arr(
                    self.pending
                        .action
                        .citations
                        .iter()
                        .map(|c| Json::s(c))
                        .collect(),
                ),
            ),
            ("humanGated", Json::Bool(self.approval_id.is_some())),
            (
                "approvalId",
                self.approval_id.as_deref().map_or(Json::Null, Json::s),
            ),
            ("state", Json::s(self.state.label())),
            ("reason", reason),
            ("undoable", Json::Bool(undoable)),
        ])
    }
}

/// The loop and the proposals it has made, per user.
pub struct AgentHost {
    pub(crate) governed: GovernedLoop,
    /// Held while the model answers, so it is asked one question at a time; nothing else
    /// waits for it.
    pub(crate) thinking: Mutex<()>,
    /// What the agent did.
    pub(crate) record: AgentRecord,
    proposals: Mutex<Vec<Proposal>>,
    next: Mutex<u64>,
    /// Whether a turn may name the action to take (the reference agent, on the
    /// development gateway only).
    pub(crate) intents: bool,
}

impl AgentHost {
    /// Host `governed`, whose catalogue the gateway sets from its own. `intents`
    /// lets a request name the action to take, for the reference agent; only the
    /// development gateway turns it on.
    pub fn new(governed: GovernedLoop, intents: bool) -> Self {
        Self {
            governed,
            thinking: Mutex::new(()),
            record: AgentRecord::default(),
            proposals: Mutex::new(Vec::new()),
            next: Mutex::new(1),
            intents,
        }
    }

    pub(crate) fn proposals(&self) -> std::sync::MutexGuard<'_, Vec<Proposal>> {
        self.proposals.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Forget `requester`'s turns and what was proposed to them, who has been removed, so
    /// that whoever is given the name next never sees or runs it. [FR-AD-5]
    pub(crate) fn forget(&self, requester: &str) {
        self.proposals().retain(|p| p.requester != requester);
        self.record.forget(requester);
    }

    /// Keep `proposal`, making room among the requester's settled ones if needed.
    pub(crate) fn keep(&self, mut proposal: Proposal) -> Proposal {
        let mut next = self.next.lock().unwrap_or_else(|p| p.into_inner());
        proposal.id = format!("P-{next}");
        *next += 1;
        drop(next);
        let mut all = self.proposals();
        let mine = all
            .iter()
            .filter(|p| p.requester == proposal.requester)
            .count();
        if mine >= MAX_PROPOSALS_PER_USER {
            if let Some(i) = all.iter().position(|p| {
                p.requester == proposal.requester && p.state != ProposalState::Pending
            }) {
                all.remove(i);
            }
        }
        all.push(proposal.clone());
        proposal
    }
}

/// What running an action gave: its audit sequence and what it replaced, if that
/// can be undone, or why it did not run.
pub(crate) type Ran = Result<(u64, Option<UndoRecord>), EdgeError>;

/// The enclosure, held for one step, as the loop's executor and audit sink: gate
/// decisions go to its ledger, and an authorised action runs through
/// [`Enclosure::apply_for_agent`], redeeming `token` when the action is gated.
pub(crate) struct Held<'a, S: ObjectStore, L: LedgerStore> {
    enclosure: RefCell<&'a mut Enclosure<S, L>>,
    token: Option<String>,
    /// The result of the last execution: its sequence and undo record, or why not.
    pub(crate) ran: RefCell<Option<Ran>>,
}

impl<'a, S: ObjectStore, L: LedgerStore> Held<'a, S, L> {
    pub(crate) fn new(enclosure: &'a mut Enclosure<S, L>, token: Option<String>) -> Self {
        Self {
            enclosure: RefCell::new(enclosure),
            token,
            ran: RefCell::new(None),
        }
    }
}

impl<S: ObjectStore, L: LedgerStore> AuditSink for &Held<'_, S, L> {
    fn record(&mut self, ctx: &PolicyContext, action: &str, now: u64) -> u64 {
        self.enclosure.borrow_mut().agent_record(ctx, action, now)
    }
}

impl<S: ObjectStore, L: LedgerStore> ActionExecutor for &Held<'_, S, L> {
    fn apply(
        &mut self,
        ctx: &PolicyContext,
        action_type: &str,
        params: &BTreeMap<String, String>,
        now: u64,
    ) -> Applied {
        let target = params.get("target").map(String::as_str).unwrap_or_default();
        let result = self.enclosure.borrow_mut().apply_for_agent(
            ctx,
            action_type,
            target,
            self.token.as_deref(),
            now,
        );
        let applied = match &result {
            Ok((seq, _)) => Applied {
                applied: true,
                denied: false,
                audit_seq: *seq,
            },
            Err(e) => Applied {
                applied: false,
                denied: e.status == 403,
                audit_seq: 0,
            },
        };
        *self.ran.borrow_mut() = Some(result);
        applied
    }
}

/// The human decision a proposal's approval stands for, if it has been decided:
/// approved, or refused (rejected, lapsed, or used already).
pub(crate) fn decision_of(status: &str) -> Option<Result<HumanDecision, &'static str>> {
    match status {
        "approved" => Some(Ok(HumanDecision::Approve)),
        "rejected" => Some(Err("its approval was rejected")),
        "expired" => Some(Err("its approval lapsed")),
        "used" => Some(Err("its approval was used already")),
        _ => None,
    }
}

/// A proposal step's path: the proposal id and the step (`execute`, `withdraw` or
/// `undo`).
pub fn proposal_step(path: &str) -> Option<(&str, &str)> {
    let rest = path.strip_prefix("/api/v1/agent/actions/")?;
    let (id, step) = rest.split_once('/')?;
    if id.is_empty() || id.contains('/') || !matches!(step, "execute" | "withdraw" | "undo") {
        return None;
    }
    Some((id, step))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proposal_steps_are_recognised_exactly() {
        assert_eq!(
            proposal_step("/api/v1/agent/actions/P-1/execute"),
            Some(("P-1", "execute"))
        );
        for bad in [
            "/api/v1/agent/actions/P-1",
            "/api/v1/agent/actions//undo",
            "/api/v1/agent/actions/a/b/undo",
            "/api/v1/agent/actions/P-1/delete",
        ] {
            assert_eq!(proposal_step(bad), None, "{bad}");
        }
    }
}
