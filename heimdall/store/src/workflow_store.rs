//! [`DurableWorkflow`] — the human-gated action-workflow engine made durable.
//!
//! Two things must survive a restart: the **PQ-signed decision lineage** and the
//! **in-flight workflow state** (which tickets are proposed / authorised / etc.).
//! The lineage persists in a durable [`FileLedger`] (per-entry `fsync`, KMS-sealed
//! at rest); the in-flight [`ActionRecord`] map is snapshotted KMS-sealed alongside
//! it on every transition. On [`DurableWorkflow::open`] the ledger is reopened and
//! the state snapshot unsealed, and the engine is rebuilt from both — so both the
//! audit chain and the pending workflows come back intact. [FR-H-5] [AC-M-4] [RC-13]
//!
//! The ledger opens through [`audit_writer::open_pinned`]: under a pinned audit key,
//! verified with its signed checkpoint before the first append, and created only on
//! a first start the caller vouches for, so a workflow ledger cut short with a re-made
//! checkpoint, or deleted, is refused. (AMN-CRY-009) [MG-SEC-05]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use audit_writer::{
    open_pinned, record_sealed_state_upgrade, FileLedger, LedgerId, LedgerKeys, PinnedKey,
    SealedEntry, Sealer,
};
use heimdall_workflow::{
    ActionRecord, ActionTypeCatalog, ActuationOutcome, Actuator, ProposedAction, WorkflowEngine,
    WorkflowState,
};
use pqc_agility::CryptoProvider;

use crate::error::StoreError;
use crate::util::{atomic_write, io, put_str, Reader};

const STATE_AAD: &[u8] = b"midgard-heimdall-workflow-state-v1";
const AUDIT_FILE: &str = "audit.ledger";
const STATE_FILE: &str = "workflow.state";

/// A workflow engine whose audit lineage and in-flight state both survive a restart.
pub struct DurableWorkflow {
    engine: WorkflowEngine<FileLedger>,
    state_path: PathBuf,
    state_sealer: Box<dyn Sealer>,
}

impl DurableWorkflow {
    /// Open the durable workflow rooted at `dir`.
    ///
    /// `audit_sealer(false)` encrypts the audit `FileLedger` at rest (`true` gives the
    /// upgrading sealer for a ledger an earlier build wrote); `state_sealer` encrypts
    /// the in-flight-state snapshot (both KMS envelopes over the same trust root). The
    /// ledger must be signed by the key `pin` names and verifies under it before
    /// anything is appended; a missing ledger is created only when `first_start`.
    /// (AMN-CRY-009)
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        dir: impl AsRef<Path>,
        audit_sealer: &dyn Fn(bool) -> Box<dyn Sealer>,
        state_sealer: Box<dyn Sealer>,
        keys: LedgerKeys,
        ledger_id: LedgerId,
        pin: &PinnedKey,
        provider: &CryptoProvider,
        first_start: bool,
    ) -> Result<Self, StoreError> {
        let dir = dir.as_ref();
        std::fs::create_dir_all(dir).map_err(io)?;
        let state_path = dir.join(STATE_FILE);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
            .to_string();

        // 1. Reopen the durable, PQ-signed audit ledger, verified under the pin.
        let opened = open_pinned(
            &dir.join(AUDIT_FILE),
            ledger_id,
            audit_sealer,
            keys,
            pin,
            provider,
            first_start,
            &now,
        )
        .map_err(|e| StoreError::Seal(e.to_string()))?;

        // 2. Recover the in-flight workflow state snapshot.
        let actions = if state_path.exists() {
            let sealed = std::fs::read(&state_path).map_err(io)?;
            let plaintext = state_sealer
                .unseal(STATE_AAD, &sealed)
                .map_err(|e| StoreError::Seal(e.to_string()))?;
            decode_actions(&plaintext)?
        } else {
            BTreeMap::new()
        };

        // 3. Rebuild the engine over both.
        let mut writer = opened.writer;
        // A partial final frame a crash left was cut off when the ledger opened: record
        // the repair in the ledger. [VLD-ANB-MIDGARD-0040]
        writer
            .record_recovery(&now)
            .map_err(|e| StoreError::Seal(e.to_string()))?;
        // The snapshot an earlier build sealed was read: reseal it now and record that
        // the state is authenticated. (AMN-CRY-001)
        if opened.needs_upgrade {
            if state_sealer.accepts_legacy() && state_path.exists() {
                let sealed = state_sealer
                    .seal(STATE_AAD, &encode_actions(&actions))
                    .map_err(|e| StoreError::Seal(e.to_string()))?;
                atomic_write(&state_path, &sealed)?;
            }
            record_sealed_state_upgrade(&mut writer, &now)
                .map_err(|e| StoreError::Seal(e.to_string()))?;
        }
        let engine = WorkflowEngine::restore(writer, actions);

        Ok(Self {
            engine,
            state_path,
            state_sealer,
        })
    }

    /// Use `catalog` as the deployment's action-type catalogue (builder). Until one
    /// is supplied every proposal is refused; recovered records are re-classified
    /// from it, so a class read back from the snapshot is never trusted over the
    /// catalogue's. [FR-H-5] [VLD-ANB-MIDGARD-0045]
    pub fn with_catalog(self, catalog: ActionTypeCatalog) -> Self {
        Self {
            engine: self.engine.with_catalog(catalog),
            ..self
        }
    }

    /// Propose an action (audited), then durably snapshot the new state.
    pub fn propose(
        &mut self,
        proposer: &str,
        action: ProposedAction,
        ts: &str,
    ) -> Result<(), StoreError> {
        self.engine
            .propose(proposer, action, ts)
            .map_err(|e| StoreError::Workflow(e.to_string()))?;
        self.snapshot()
    }

    /// Authorise or deny a ticket (audited), then durably snapshot the new state.
    pub fn authorise(
        &mut self,
        ticket: &str,
        human: &str,
        approve: bool,
        ts: &str,
    ) -> Result<(), StoreError> {
        self.engine
            .authorise(ticket, human, approve, ts)
            .map_err(|e| StoreError::Workflow(e.to_string()))?;
        self.snapshot()
    }

    /// Execute an authorised ticket by invoking `actuator` (audited), then durably
    /// snapshot the new state. Returns the actuator's outcome. [RT-44]
    pub fn execute(
        &mut self,
        executor: &str,
        ticket: &str,
        actuator: &mut dyn Actuator,
        ts: &str,
    ) -> Result<ActuationOutcome, StoreError> {
        let outcome = self
            .engine
            .execute(executor, ticket, actuator, ts)
            .map_err(|e| StoreError::Workflow(e.to_string()))?;
        self.snapshot()?;
        Ok(outcome)
    }

    /// The underlying engine (read surface: `record`, `state_of`, `audit_entries`,
    /// `verifying_key`, `ledger_id`).
    pub fn engine(&self) -> &WorkflowEngine<FileLedger> {
        &self.engine
    }

    /// The sealed audit entries (for `audit_writer::verify_chain`).
    pub fn audit_entries(&self) -> &[SealedEntry] {
        self.engine.audit_entries()
    }

    fn snapshot(&mut self) -> Result<(), StoreError> {
        let plaintext = encode_actions(self.engine.records());
        let sealed = self
            .state_sealer
            .seal(STATE_AAD, &plaintext)
            .map_err(|e| StoreError::Seal(e.to_string()))?;
        atomic_write(&self.state_path, &sealed)
    }
}

// --- in-flight state codec (no serde; length-prefixed) --------------------

fn encode_actions(actions: &BTreeMap<String, ActionRecord>) -> Vec<u8> {
    let mut o = Vec::new();
    o.extend_from_slice(&(actions.len() as u32).to_le_bytes());
    for (ticket, rec) in actions {
        put_str(&mut o, ticket);
        encode_record(&mut o, rec);
    }
    o
}

fn encode_record(o: &mut Vec<u8>, r: &ActionRecord) {
    // ProposedAction
    put_str(o, &r.action.id);
    put_str(o, &r.action.action_type);
    o.extend_from_slice(&(r.action.params.len() as u32).to_le_bytes());
    for (k, v) in &r.action.params {
        put_str(o, k);
        put_str(o, v);
    }
    put_str(o, &r.action.rationale);
    o.extend_from_slice(&(r.action.citations.len() as u32).to_le_bytes());
    for c in &r.action.citations {
        put_str(o, c);
    }
    // The class byte is kept so earlier snapshots still decode; it is informative
    // only, as the engine re-derives the class from its catalogue.
    o.push(r.action.is_consequential() as u8);
    // WorkflowState
    match &r.state {
        WorkflowState::Proposed => o.push(0),
        WorkflowState::Authorised { actor } => {
            o.push(1);
            put_str(o, actor);
        }
        WorkflowState::Denied { actor } => {
            o.push(2);
            put_str(o, actor);
        }
        WorkflowState::Executed { actor, outcome } => {
            o.push(3);
            put_str(o, actor);
            put_str(o, outcome);
        }
    }
    // audit_seqs
    o.extend_from_slice(&(r.audit_seqs.len() as u32).to_le_bytes());
    for s in &r.audit_seqs {
        o.extend_from_slice(&s.to_le_bytes());
    }
}

fn decode_actions(b: &[u8]) -> Result<BTreeMap<String, ActionRecord>, StoreError> {
    let mut r = Reader::new(b);
    let n = r.u32()?;
    let mut out = BTreeMap::new();
    for _ in 0..n {
        let ticket = r.string()?;
        out.insert(ticket, decode_record(&mut r)?);
    }
    if !r.done() {
        return Err(StoreError::Decode("workflow state trailing bytes".into()));
    }
    Ok(out)
}

fn decode_record(r: &mut Reader) -> Result<ActionRecord, StoreError> {
    let id = r.string()?;
    let action_type = r.string()?;
    let nparams = r.u32()?;
    let mut params = BTreeMap::new();
    for _ in 0..nparams {
        let k = r.string()?;
        let v = r.string()?;
        params.insert(k, v);
    }
    let rationale = r.string()?;
    let ncit = r.u32()?;
    let mut citations = Vec::with_capacity(ncit);
    for _ in 0..ncit {
        citations.push(r.string()?);
    }
    // The stored class is not trusted: the record is rebuilt consequential and the
    // engine re-classifies it from its catalogue (`with_catalog`). [VLD-ANB-MIDGARD-0045]
    let _stored_class = r.u8()?;
    let mut action = ProposedAction::new(id, action_type, rationale).with_citations(citations);
    action.params = params;
    let state = match r.u8()? {
        0 => WorkflowState::Proposed,
        1 => WorkflowState::Authorised { actor: r.string()? },
        2 => WorkflowState::Denied { actor: r.string()? },
        3 => WorkflowState::Executed {
            actor: r.string()?,
            outcome: r.string()?,
        },
        t => {
            return Err(StoreError::Decode(format!(
                "unknown workflow state tag {t}"
            )))
        }
    };
    let nseq = r.u32()?;
    let mut audit_seqs = Vec::with_capacity(nseq);
    for _ in 0..nseq {
        audit_seqs.push(r.u64()?);
    }
    Ok(ActionRecord {
        action,
        state,
        audit_seqs,
    })
}
