//! The governed plan-act-observe loop: the envelope that makes the eight
//! invariants (BUILD_PLAYBOOK §0.2) a contract, not a hope.
//!
//! ```text
//! ground → assemble(8-layer, INV-7 input) → model.decide
//!        → INV-7 output guardrail (answer and actions) → INV-4 evals precheck
//!        → catalogue inspection of every proposed action
//!        → for each proposed action:
//!             INV-2 scoped · INV-5 reversible · INV-3 pre-act gate
//!             (human auth unless pre-authorised evaluated scope)
//!             INV-6 audit gate + execution · observe
//!        → (INV-8 step/retry budget caps the loop)
//! ```
//!
//! State-changing actions are **proposed**, evals-checked, and human-gated unless
//! pre-authorised for an evaluated, reversible scope — which is exactly AC-MI-3.
//! [NFR-AI-1]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use governance::Governance;
use mimir_prompts::{delimit, A1_DEFAULT_OUTPUT_CONTRACT, A1_MIMIR_CORE_AGENT};
use oag_retriever::{formulate_plan, ground, Grounding, GroundingSource, PolicyContext};
use policy::{ClassificationLevel, Marking, Resource, ResourceId};

use crate::agent::{AgentModel, AgentOutput, ModelInput, ProposedAction, ReferenceAgent};
use crate::assembly::{AssemblyConfig, AssemblyError, Layers, Pipeline};
use crate::defend::SelfDefending;
use crate::evals::{EvalHarness, EvalResult, StarterEvals};
use crate::guardrail::{GuardVerdict, InputGuardrail};
use crate::heal::{FailureContext, FailureKind, RecoveryAction, RecoverySupervisor};
use crate::respond::render_policy;

// ---- action execution seam ------------------------------------------------

/// The outcome of applying an action through the fabric.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Applied {
    /// Whether the mutation was applied.
    pub applied: bool,
    /// Whether it was denied by policy at execution.
    pub denied: bool,
    /// The fabric audit sequence number (0 if not produced).
    pub audit_seq: u64,
}

/// Executes a gated, authorised action. Implemented for [`fabric::Fabric`], which
/// authorises + audits + runs the action internally. The loop separates *gating*
/// (its concern) from *execution* (the fabric's).
pub trait ActionExecutor {
    /// Apply an action; never called unless the loop authorised it.
    fn apply(
        &mut self,
        ctx: &PolicyContext,
        action_type: &str,
        params: &BTreeMap<String, String>,
        now: u64,
    ) -> Applied;
}

impl<S: fabric::ObjectStore, L: fabric::LedgerStore> ActionExecutor for fabric::Fabric<S, L> {
    fn apply(
        &mut self,
        ctx: &PolicyContext,
        action_type: &str,
        params: &BTreeMap<String, String>,
        now: u64,
    ) -> Applied {
        match self.apply_action(ctx, action_type, params, now) {
            Ok(r) => Applied {
                applied: r.applied,
                denied: false,
                audit_seq: r.audit_seq,
            },
            Err(fabric::FabricError::Denied) => Applied {
                applied: false,
                denied: true,
                audit_seq: 0,
            },
            Err(_) => Applied {
                applied: false,
                denied: false,
                audit_seq: 0,
            },
        }
    }
}

// ---- human gate + policy seams --------------------------------------------

/// A human authorisation decision on a proposed mutation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HumanDecision {
    /// The human authorised the action.
    Approve,
    /// The human refused it.
    Deny,
}

/// The human-in-the-loop authoriser consulted for state mutations that are not
/// pre-authorised for an evaluated scope (INV-3).
pub trait HumanGate: Send + Sync {
    /// Authorise (or refuse) one proposed action.
    fn authorize(&self, action: &ProposedAction) -> HumanDecision;
}

/// A gate that approves everything (test/automation double).
#[derive(Debug, Default, Clone, Copy)]
pub struct ApproveAll;
impl HumanGate for ApproveAll {
    fn authorize(&self, _a: &ProposedAction) -> HumanDecision {
        HumanDecision::Approve
    }
}

/// A gate that refuses everything — the fail-closed default.
#[derive(Debug, Default, Clone, Copy)]
pub struct DenyAll;
impl HumanGate for DenyAll {
    fn authorize(&self, _a: &ProposedAction) -> HumanDecision {
        HumanDecision::Deny
    }
}

/// The default bound on one parameter value, in bytes.
pub const DEFAULT_MAX_VALUE_LEN: usize = 4096;

/// Per-action metadata the platform declares (not the model — the model cannot be
/// trusted to self-report reversibility or choose its own parameters).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionMeta {
    /// Whether the action is reversible (INV-5).
    pub reversible: bool,
    /// The parameter keys a proposal may carry. Empty means no parameters are
    /// permitted. [VLD-ANB-MIDGARD-0077]
    pub params: BTreeSet<String>,
    /// The longest parameter value accepted, in bytes.
    pub max_value_len: usize,
}

/// The catalogue of action metadata. An unknown action is **not executable**:
/// [`ActionCatalog::validate`] refuses it before the gate (fail closed), and
/// [`ActionCatalog::reversible`] reports it irreversible. [VLD-ANB-MIDGARD-0077]
#[derive(Debug, Default, Clone)]
pub struct ActionCatalog(BTreeMap<String, ActionMeta>);

impl ActionCatalog {
    /// An empty catalogue.
    pub fn new() -> Self {
        Self::default()
    }
    /// Declare an action's reversibility, permitting no parameters.
    pub fn with(self, action_type: &str, reversible: bool) -> Self {
        self.with_schema(action_type, reversible, &[], DEFAULT_MAX_VALUE_LEN)
    }
    /// Declare an action's reversibility, the parameter keys a proposal may carry
    /// and the longest value accepted (bytes). [VLD-ANB-MIDGARD-0077]
    pub fn with_schema(
        mut self,
        action_type: &str,
        reversible: bool,
        params: &[&str],
        max_value_len: usize,
    ) -> Self {
        self.0.insert(
            action_type.to_string(),
            ActionMeta {
                reversible,
                params: params.iter().map(|p| p.to_string()).collect(),
                max_value_len,
            },
        );
        self
    }
    /// Whether an action is reversible (default false).
    pub fn reversible(&self, action_type: &str) -> bool {
        self.0
            .get(action_type)
            .map(|m| m.reversible)
            .unwrap_or(false)
    }
    /// Inspect a proposed action against the catalogue before it reaches the gate:
    /// the action type must be declared, every parameter key must be one the
    /// action declares, every value must be within its bound, and no key or value
    /// may carry a control or zero-width character (it must be unchanged by
    /// [`mimir_prompts::delimit::clean`]). The fabric still parses the parameters
    /// against the action schema at execution; this is the earlier, cheaper check.
    /// The reason never echoes a model-supplied value. [VLD-ANB-MIDGARD-0077]
    pub fn validate(&self, pa: &ProposedAction) -> Result<(), String> {
        let Some(meta) = self.0.get(&pa.action_type) else {
            return Err("action type is not in the catalogue".to_string());
        };
        for (key, value) in &pa.params {
            if delimit::clean(key) != *key || delimit::clean(value) != *value {
                return Err(format!(
                    "{}: a parameter contains control characters",
                    pa.action_type
                ));
            }
            if !meta.params.contains(key) {
                return Err(format!(
                    "{}: a parameter key is not in the action's schema",
                    pa.action_type
                ));
            }
            if value.len() > meta.max_value_len {
                return Err(format!(
                    "{}: parameter '{key}' exceeds {} bytes",
                    pa.action_type, meta.max_value_len
                ));
            }
        }
        Ok(())
    }
}

/// Pre-authorised (action_type, purpose) scopes that may execute without a human
/// gate — *provided* the action is reversible and its critical evals pass.
#[derive(Debug, Default, Clone)]
pub struct Preauth(BTreeSet<(String, String)>);

impl Preauth {
    /// No pre-authorisations (everything is human-gated).
    pub fn new() -> Self {
        Self::default()
    }
    /// Pre-authorise an action for a purpose.
    pub fn allow(mut self, action_type: &str, purpose: &str) -> Self {
        self.0
            .insert((action_type.to_string(), purpose.to_string()));
        self
    }
    /// Whether (action_type, purpose) is pre-authorised.
    pub fn is_preauthorised(&self, action_type: &str, purpose: &str) -> bool {
        self.0
            .contains(&(action_type.to_string(), purpose.to_string()))
    }
}

// ---- loop I/O -------------------------------------------------------------

/// The step/retry budget capping the loop (INV-8).
#[derive(Debug, Clone, Copy)]
pub struct StepBudget {
    /// Maximum proposed actions processed before halting to a human.
    pub max_actions: usize,
}

impl Default for StepBudget {
    fn default() -> Self {
        Self { max_actions: 4 }
    }
}

/// One agent turn's request.
pub struct AgentTask {
    /// The user/task message.
    pub message: String,
    /// The least-privilege tools injected for this turn (INV-2).
    pub tools: Vec<String>,
    /// The model's action decision, if any (see [`crate::agent::ActionIntent`]).
    pub intent: Option<crate::agent::ActionIntent>,
    /// The step budget.
    pub budget: StepBudget,
}

/// The disposition of one proposed action through the gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionOutcome {
    /// The action type.
    pub action_type: String,
    /// Whether it was evals-checked (always true — INV-4).
    pub evaluated: bool,
    /// Whether the platform considers it reversible (INV-5).
    pub reversible: bool,
    /// Whether it ran under a pre-authorised evaluated scope (no human needed).
    pub preauthorised: bool,
    /// Whether a human was consulted.
    pub human_consulted: bool,
    /// The human's decision, if consulted.
    pub human_decision: Option<HumanDecision>,
    /// Whether the mutation was actually executed.
    pub executed: bool,
    /// Whether execution was denied by policy.
    pub policy_denied: bool,
    /// The gate-decision audit sequence (agent ledger).
    pub gate_audit_seq: u64,
    /// The execution audit sequence (fabric ledger; 0 if not executed).
    pub exec_audit_seq: u64,
}

/// A self-healing recovery taken during execution (AC-MI-5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealingRecord {
    /// The action being recovered.
    pub action_type: String,
    /// The recovery attempt number.
    pub attempt: u32,
    /// The recovery chosen.
    pub recovery: RecoveryAction,
    /// Whether the recovery escalated to a human.
    pub requires_human: bool,
    /// The audit sequence recording the recovery decision.
    pub audit_seq: u64,
}

/// Why the loop halted before completing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HaltReason {
    /// The non-trimmable core exceeded the token budget (assembly rejected).
    AssemblyRejected,
    /// A guardrail blocked the input or output.
    GuardrailBlocked(String),
    /// A critical eval failed.
    EvalFailed(String),
    /// The step budget was exhausted (halt to human).
    StepBudgetExhausted,
    /// A proposed action failed catalogue inspection (unknown type, a parameter
    /// key outside its schema, an oversized or control-bearing value) before the
    /// gate. [VLD-ANB-MIDGARD-0077]
    ActionRejected(String),
}

/// The result of one governed turn.
#[derive(Debug, Clone)]
pub struct LoopOutcome {
    /// The model's A.1 output.
    pub output: AgentOutput,
    /// The disposition of each proposed action.
    pub actions: Vec<ActionOutcome>,
    /// The eval results for the turn (INV-4).
    pub evals: Vec<EvalResult>,
    /// Why the loop halted, if it did.
    pub halted: Option<HaltReason>,
    /// Self-healing recoveries taken this turn (AC-MI-5).
    pub healing: Vec<HealingRecord>,
    /// The agent-ledger audit sequence numbers (gate decisions, halts).
    pub agent_audit_seqs: Vec<u64>,
}

impl LoopOutcome {
    /// Whether any action executed.
    pub fn executed_any(&self) -> bool {
        self.actions.iter().any(|a| a.executed)
    }
    /// Whether the agent refused.
    pub fn refused(&self) -> bool {
        self.output.refusal.is_some()
    }
}

/// The default agent-gate audit resource.
pub fn default_gate_resource() -> Resource {
    Resource {
        id: ResourceId("mimir-agent-gate".into()),
        marking: Marking {
            level: ClassificationLevel::UNCLASSIFIED,
            compartments: BTreeSet::new(),
        },
        allowed_purposes: BTreeSet::new(),
    }
}

// ---- the loop -------------------------------------------------------------

/// The governed agent loop.
pub struct GovernedLoop {
    model: Box<dyn AgentModel>,
    pipeline: Pipeline,
    evals: Box<dyn EvalHarness>,
    human: Box<dyn HumanGate>,
    catalog: ActionCatalog,
    preauth: Preauth,
    output_guardrail: Box<dyn InputGuardrail>,
    supervisor: Option<Box<dyn RecoverySupervisor>>,
    heal_budget: u32,
    governance: Mutex<Governance>,
    gate_resource: Resource,
    budget_tokens: usize,
}

impl GovernedLoop {
    /// Build a loop over an audit spine, with fail-closed defaults: the reference
    /// agent, the starter evals, a **deny-all** human gate, no pre-authorisations,
    /// an empty action catalogue (⇒ no action is executable), and the A.3
    /// [`SelfDefending`] pre-filter as both the input (layer-8) and the output
    /// guardrail. [VLD-ANB-MIDGARD-0077]
    pub fn new(governance: Governance, gate_resource: Resource) -> Self {
        Self {
            model: Box::new(ReferenceAgent),
            pipeline: Pipeline::new().with_guardrail(Box::new(SelfDefending::new())),
            evals: Box::new(StarterEvals),
            human: Box::new(DenyAll),
            catalog: ActionCatalog::new(),
            preauth: Preauth::new(),
            output_guardrail: Box::new(SelfDefending::new()),
            supervisor: None,
            heal_budget: 3,
            governance: Mutex::new(governance),
            gate_resource,
            budget_tokens: 4096,
        }
    }

    /// Set the reasoning model.
    pub fn with_model(mut self, model: Box<dyn AgentModel>) -> Self {
        self.model = model;
        self
    }
    /// Set the human gate.
    pub fn with_human(mut self, human: Box<dyn HumanGate>) -> Self {
        self.human = human;
        self
    }
    /// Set the reasoning model.
    pub fn with_evals(mut self, evals: Box<dyn EvalHarness>) -> Self {
        self.evals = evals;
        self
    }
    /// Set the assembly pipeline. The default screens untrusted items with the A.3
    /// self-defending pre-filter at layer 8; a replacement brings its own.
    pub fn with_pipeline(mut self, pipeline: Pipeline) -> Self {
        self.pipeline = pipeline;
        self
    }
    /// Set the action catalogue (reversibility, parameter schema).
    pub fn with_catalog(mut self, catalog: ActionCatalog) -> Self {
        self.catalog = catalog;
        self
    }
    /// Set the pre-authorised scopes.
    pub fn with_preauth(mut self, preauth: Preauth) -> Self {
        self.preauth = preauth;
        self
    }
    /// Set the output guardrail (default: the A.3 self-defending pre-filter). It
    /// inspects the whole contract output, proposed actions included.
    pub fn with_output_guardrail(mut self, g: Box<dyn InputGuardrail>) -> Self {
        self.output_guardrail = g;
        self
    }
    /// Wire the self-healing supervisor (A.4) and its retry budget. Without one,
    /// a failed execution is simply recorded as not-executed.
    pub fn with_supervisor(
        mut self,
        supervisor: Box<dyn RecoverySupervisor>,
        heal_budget: u32,
    ) -> Self {
        self.supervisor = Some(supervisor);
        self.heal_budget = heal_budget.max(1);
        self
    }
    /// Set the assembly token budget.
    pub fn with_budget_tokens(mut self, budget: usize) -> Self {
        self.budget_tokens = budget;
        self
    }

    /// The number of agent-ledger audit entries written so far.
    pub fn audit_len(&self) -> usize {
        self.governance
            .lock()
            .expect("gov poisoned")
            .audit_entries()
            .len()
    }

    /// The action names of the agent-ledger audit entries written so far, oldest
    /// first (gate decisions, halts), so a caller can confirm what was recorded.
    pub fn audit_actions(&self) -> Vec<String> {
        self.governance
            .lock()
            .expect("gov poisoned")
            .audit_entries()
            .iter()
            .map(|e| e.record.action.0.clone())
            .collect()
    }

    /// The loop's own audit sink: its governance spine, against its gate resource.
    fn own_sink(&self) -> GovSink<'_> {
        GovSink {
            governance: &self.governance,
            resource: &self.gate_resource,
        }
    }

    /// Execute an authorised action, self-healing on execution failure (AC-MI-5).
    /// A policy denial or success returns immediately; a transient/tool failure is
    /// handed to the supervisor, which retries/reroutes within budget, or halts /
    /// escalates to a human. Returns `(executed, policy_denied, exec_audit_seq,
    /// healing_records)`.
    fn execute_with_healing<E: ActionExecutor>(
        &self,
        env: &mut E,
        sink: &mut dyn AuditSink,
        ctx: &PolicyContext,
        pa: &ProposedAction,
        reversible: bool,
        base_now: u64,
    ) -> (bool, bool, u64, Vec<HealingRecord>) {
        let mut records = Vec::new();
        let mut r = env.apply(ctx, &pa.action_type, &pa.params, base_now);
        // Success, or a policy denial (not a failure to heal) — done.
        if r.applied || r.denied {
            return (r.applied, r.denied, r.audit_seq, records);
        }
        let Some(sup) = self.supervisor.as_ref() else {
            return (false, false, 0, records);
        };

        let mut attempt = 0u32;
        loop {
            let fcx = FailureContext {
                kind: FailureKind::ToolFailed,
                allowed_recoveries: vec![
                    RecoveryAction::Retry,
                    RecoveryAction::RerouteTool,
                    RecoveryAction::Rollback,
                    RecoveryAction::Halt,
                ],
                retry_budget: self.heal_budget,
                attempts: attempt,
                // A reversible action is not externally-visible for gating here.
                externally_visible: !reversible,
            };
            let rec = sup.recover(&fcx);
            let seq = sink.record(
                ctx,
                &format!("HEAL:{}:{}", rec.recovery.as_str(), pa.action_type),
                base_now + 1_000 + attempt as u64,
            );
            records.push(HealingRecord {
                action_type: pa.action_type.clone(),
                attempt,
                recovery: rec.recovery,
                requires_human: rec.requires_human,
                audit_seq: seq,
            });

            // Escalation or a non-retrying recovery stops the loop (fail closed).
            if rec.requires_human
                || matches!(
                    rec.recovery,
                    RecoveryAction::Halt | RecoveryAction::Rollback
                )
            {
                return (false, false, 0, records);
            }

            attempt += 1;
            if attempt > self.heal_budget {
                return (false, false, 0, records); // INV-8: bounded
            }
            r = env.apply(ctx, &pa.action_type, &pa.params, base_now + attempt as u64);
            if r.applied || r.denied {
                return (r.applied, r.denied, r.audit_seq, records);
            }
        }
    }

    /// Step 1 of a turn: ground the task in the fabric (A.2 plan, cited, governed
    /// retrieval). Needs the grounding source; nothing else does.
    pub fn ground<E: GroundingSource>(
        &self,
        task: &AgentTask,
        ctx: &PolicyContext,
        env: &mut E,
        now: u64,
    ) -> Grounding {
        let summary = env.ontology_summary();
        let plan = formulate_plan(&task.message, &summary, &ctx.clearance);
        if plan.groundable {
            ground(&plan, env, ctx, now)
        } else {
            Grounding::default()
        }
    }

    /// Step 2 of a turn: assemble the prompt, ask the model, and check what it said
    /// (output guardrail, evals, refusal, step budget, catalogue). It touches neither
    /// the fabric nor the ledger, so a host can run it without holding either while
    /// the model answers; what it decides is recorded by [`GovernedLoop::gate`].
    pub fn think(&self, task: &AgentTask, ctx: &PolicyContext, grounding: &Grounding) -> Thought {
        let mut prompt = None;
        let thought = self.think_with(task, ctx, grounding, &mut prompt);
        Thought { prompt, ..thought }
    }

    /// [`GovernedLoop::think`], saying in `prompt` what the model was given once there is
    /// a prompt to give it.
    fn think_with(
        &self,
        task: &AgentTask,
        ctx: &PolicyContext,
        grounding: &Grounding,
        prompt: &mut Option<PromptUse>,
    ) -> Thought {
        let halt = |output: AgentOutput,
                    evals: Vec<EvalResult>,
                    reason: HaltReason,
                    tag: String| Thought {
            output,
            evals,
            halt: Some((reason, tag)),
            prompt: None,
        };

        // 2. Assemble the 8-layer prompt (INV-7 input guardrail is layer 8).
        let layers = Layers {
            system: A1_MIMIR_CORE_AGENT,
            output_contract: A1_DEFAULT_OUTPUT_CONTRACT,
            policy: render_policy(ctx),
            grounding,
            memory: Vec::new(),
            tools: task.tools.clone(),
            history: Vec::new(),
            user_message: &task.message,
        };
        let assembled = match self.pipeline.assemble(
            &layers,
            &AssemblyConfig {
                budget_tokens: self.budget_tokens,
            },
        ) {
            Ok(a) => a,
            Err(AssemblyError::CoreExceedsBudget { .. }) => {
                return halt(
                    AgentOutput::default(),
                    Vec::new(),
                    HaltReason::AssemblyRejected,
                    "HALT:assembly-rejected".into(),
                )
            }
            Err(AssemblyError::Blocked { reason }) => {
                return halt(
                    AgentOutput::default(),
                    Vec::new(),
                    HaltReason::GuardrailBlocked(reason),
                    "HALT:input-guardrail".into(),
                )
            }
        };

        *prompt = Some(PromptUse {
            facts: assembled.included_citations.len(),
            dropped_facts: assembled.dropped_facts,
            sanitised: assembled.sanitised,
        });

        // 3. Model decides (A.1 contract output).
        let input = ModelInput {
            assembled_prompt: &assembled.text,
            task: &task.message,
            grounding,
            tools: &task.tools,
            intent: task.intent.clone(),
            clearance: &ctx.clearance,
        };
        let output = self.model.decide(&input);

        // 4. INV-7 output guardrail, over the whole contract output: the answer and
        // inferences, and every proposed action's type, parameters, rationale and
        // citations, since an action becomes a side effect. A sanitise verdict is a
        // block: output cannot be rewritten, and a rewritten action is not
        // something the loop should execute. [VLD-ANB-MIDGARD-0077]
        let blocked = match self.output_guardrail.inspect(&output.to_contract_json()) {
            GuardVerdict::Allow => None,
            GuardVerdict::Block { reason } => Some(reason),
            GuardVerdict::Sanitise { .. } => Some("output cannot be rewritten".to_string()),
        };
        if let Some(reason) = blocked {
            return halt(
                output,
                Vec::new(),
                HaltReason::GuardrailBlocked(reason),
                "HALT:output-guardrail".into(),
            );
        }

        // 5. INV-4 evals precheck; a failing critical eval halts.
        let evals = self.evals.precheck(&output, grounding, &task.tools);
        if let Some(f) = evals.iter().find(|e| e.critical && !e.passed()) {
            let (id, tag) = (f.id.clone(), format!("HALT:eval:{}", f.id));
            return halt(output, evals, HaltReason::EvalFailed(id), tag);
        }

        // A valid refusal is a terminal outcome (no actions to gate).
        if output.refusal.is_some() {
            return Thought {
                output,
                evals,
                halt: None,
                prompt: None,
            };
        }

        // INV-8: bound the loop; too many proposals halts to a human.
        if output.proposed_actions.len() > task.budget.max_actions {
            return halt(
                output,
                evals,
                HaltReason::StepBudgetExhausted,
                "HALT:step-budget".into(),
            );
        }

        // Every proposed action is inspected against the platform's catalogue
        // before any reaches the gate; one failure halts the turn with nothing
        // gated or executed. The audit tag names the type only if the catalogue
        // declares it, so no model-chosen text reaches the ledger.
        // [VLD-ANB-MIDGARD-0077]
        for pa in &output.proposed_actions {
            if let Err(reason) = self.catalog.validate(pa) {
                let declared = self.catalog.0.contains_key(&pa.action_type);
                let tag = if declared {
                    pa.action_type.as_str()
                } else {
                    "unknown"
                };
                let tag = format!("HALT:action-rejected:{tag}");
                return halt(output, evals, HaltReason::ActionRejected(reason), tag);
            }
        }
        Thought {
            output,
            evals,
            halt: None,
            prompt: None,
        }
    }

    /// Step 3 of a turn: record what [`GovernedLoop::think`] decided in `sink`, run
    /// each proposed action that is pre-authorised for an evaluated, reversible scope,
    /// and **suspend** every other one: it is returned in [`Turn::pending`], recorded
    /// as `GATE:SUSPENDED:human:<type>`, and runs only if [`GovernedLoop::resume`] is
    /// later given a human's approval. Nothing here waits for a person. [NFR-AI-1]
    pub fn gate<E: ActionExecutor>(
        &self,
        thought: Thought,
        ctx: &PolicyContext,
        env: &mut E,
        sink: &mut dyn AuditSink,
        now: u64,
    ) -> Turn {
        self.gate_inner(thought, ctx, env, sink, now, None)
    }

    fn gate_inner<E: ActionExecutor>(
        &self,
        thought: Thought,
        ctx: &PolicyContext,
        env: &mut E,
        sink: &mut dyn AuditSink,
        now: u64,
        inline_human: Option<&dyn HumanGate>,
    ) -> Turn {
        let Thought {
            output,
            evals,
            halt,
            ..
        } = thought;
        let mut audit: Vec<u64> = Vec::new();
        let mut healing: Vec<HealingRecord> = Vec::new();
        if let Some((reason, tag)) = halt {
            audit.push(sink.record(ctx, &tag, now));
            return Turn {
                outcome: LoopOutcome {
                    output,
                    actions: Vec::new(),
                    evals,
                    halted: Some(reason),
                    healing,
                    agent_audit_seqs: audit,
                },
                pending: Vec::new(),
            };
        }
        if output.refusal.is_some() {
            audit.push(sink.record(ctx, "REFUSAL", now));
            return Turn {
                outcome: LoopOutcome {
                    output,
                    actions: Vec::new(),
                    evals,
                    halted: None,
                    healing,
                    agent_audit_seqs: audit,
                },
                pending: Vec::new(),
            };
        }

        // 6. Gate each proposed action: run it now only if pre-authorised.
        let mut actions = Vec::new();
        let mut pending = Vec::new();
        let mut tick = now;
        for pa in &output.proposed_actions {
            tick += 1;
            // INV-5: reversibility is a platform fact, not the model's claim.
            let reversible = self.catalog.reversible(&pa.action_type);
            // INV-3: pre-authorised only if reversible AND scope-allowed; else a
            // human must sign off (irreversible ⇒ always human).
            let preauthorised = reversible
                && self
                    .preauth
                    .is_preauthorised(&pa.action_type, &ctx.purpose.0);
            if !preauthorised {
                let suspended = PendingAction {
                    action: pa.clone(),
                    reversible,
                    tick,
                };
                match inline_human {
                    // In-process: a human decides now, in proposal order.
                    Some(human) => {
                        let decision = human.authorize(pa);
                        let (o, mut heals) =
                            self.resume(&suspended, decision, ctx, env, sink, tick);
                        audit.push(o.gate_audit_seq);
                        healing.append(&mut heals);
                        actions.push(o);
                    }
                    None => {
                        audit.push(sink.record(
                            ctx,
                            &format!("GATE:SUSPENDED:human:{}", pa.action_type),
                            tick,
                        ));
                        pending.push(suspended);
                    }
                }
                continue;
            }
            // INV-6: audit the gate decision.
            let gate_seq = sink.record(
                ctx,
                &format!("GATE:AUTHORIZED:preauth:{}", pa.action_type),
                tick,
            );
            audit.push(gate_seq);
            let (executed, policy_denied, exec_seq, mut heals) =
                self.execute_with_healing(env, sink, ctx, pa, reversible, tick);
            healing.append(&mut heals);
            actions.push(ActionOutcome {
                action_type: pa.action_type.clone(),
                evaluated: true,
                reversible,
                preauthorised: true,
                human_consulted: false,
                human_decision: None,
                executed,
                policy_denied,
                gate_audit_seq: gate_seq,
                exec_audit_seq: exec_seq,
            });
        }

        Turn {
            outcome: LoopOutcome {
                output,
                actions,
                evals,
                halted: None,
                healing,
                agent_audit_seqs: audit,
            },
            pending,
        }
    }

    /// Resume a suspended action with a human's `decision`: record
    /// `GATE:AUTHORIZED:human:<type>` or `GATE:DENIED:human:<type>` in `sink`, and
    /// execute it only when approved (INV-3), through `env`, which authorises and
    /// audits the mutation itself (INV-6). [NFR-AI-1]
    pub fn resume<E: ActionExecutor>(
        &self,
        pending: &PendingAction,
        decision: HumanDecision,
        ctx: &PolicyContext,
        env: &mut E,
        sink: &mut dyn AuditSink,
        now: u64,
    ) -> (ActionOutcome, Vec<HealingRecord>) {
        let pa = &pending.action;
        let authorized = decision == HumanDecision::Approve;
        let verdict = if authorized { "AUTHORIZED" } else { "DENIED" };
        let gate_seq = sink.record(
            ctx,
            &format!("GATE:{verdict}:human:{}", pa.action_type),
            now,
        );
        let (executed, policy_denied, exec_seq, heals) = if authorized {
            self.execute_with_healing(env, sink, ctx, pa, pending.reversible, now)
        } else {
            (false, false, 0, Vec::new())
        };
        (
            ActionOutcome {
                action_type: pa.action_type.clone(),
                evaluated: true,
                reversible: pending.reversible,
                preauthorised: false,
                human_consulted: true,
                human_decision: Some(decision),
                executed,
                policy_denied,
                gate_audit_seq: gate_seq,
                exec_audit_seq: exec_seq,
            },
            heals,
        )
    }

    /// The catalogue the loop inspects proposals against.
    pub fn catalog(&self) -> &ActionCatalog {
        &self.catalog
    }

    /// Run one governed turn to the end in-process: ground, think, gate, and resume
    /// each suspended action at once with this loop's [`HumanGate`], recording in its
    /// own ledger. `env` supplies both grounding and action execution (the fabric).
    /// Generic (not `dyn`) so it compiles on the pinned 1.82 toolchain without trait
    /// upcasting. A host that cannot wait for a person uses the steps instead.
    pub fn run<E>(
        &self,
        task: &AgentTask,
        ctx: &PolicyContext,
        env: &mut E,
        now: u64,
    ) -> LoopOutcome
    where
        E: GroundingSource + ActionExecutor,
    {
        let grounding = self.ground(task, ctx, env, now);
        let thought = self.think(task, ctx, &grounding);
        let mut sink = self.own_sink();
        self.gate_inner(thought, ctx, env, &mut sink, now, Some(self.human.as_ref()))
            .outcome
    }
}

/// Where the loop records its gate decisions and halts (INV-6): its own governance
/// spine, or a host's ledger.
pub trait AuditSink {
    /// Record `action` for `ctx` at `now`; the entry's sequence, or 0 if it could not
    /// be recorded.
    fn record(&mut self, ctx: &PolicyContext, action: &str, now: u64) -> u64;
}

/// The loop's own governance spine as an [`AuditSink`].
struct GovSink<'a> {
    governance: &'a Mutex<Governance>,
    resource: &'a Resource,
}

impl AuditSink for GovSink<'_> {
    fn record(&mut self, ctx: &PolicyContext, action: &str, now: u64) -> u64 {
        self.governance
            .lock()
            .expect("gov poisoned")
            .authorize(ctx, self.resource, action, now)
            .map(|d| d.audit_seq)
            .unwrap_or(0)
    }
}

/// What [`GovernedLoop::think`] decided: the model's output, the eval results, and,
/// if the turn must stop, why and the tag [`GovernedLoop::gate`] records.
#[derive(Debug, Clone)]
pub struct Thought {
    /// The model's A.1 output.
    pub output: AgentOutput,
    /// The eval results (INV-4).
    pub evals: Vec<EvalResult>,
    /// Why the turn halts, and the audit tag for it.
    pub halt: Option<(HaltReason, String)>,
    /// What the model was given; `None` when no prompt was assembled.
    pub prompt: Option<PromptUse>,
}

/// What of the evidence and the untrusted text a turn's prompt held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptUse {
    /// Grounding facts the model was given.
    pub facts: usize,
    /// Grounding facts left out to fit the budget.
    pub dropped_facts: usize,
    /// Untrusted items the guardrail rewrote first.
    pub sanitised: usize,
}

/// A proposed action waiting for a human: the proposal, as the catalogue passed it,
/// and whether the platform declares it reversible.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingAction {
    /// The proposal.
    pub action: ProposedAction,
    /// Whether the catalogue declares the action reversible (INV-5).
    pub reversible: bool,
    /// The tick it was gated at.
    pub tick: u64,
}

/// The result of [`GovernedLoop::gate`]: what ran, and what waits for a person.
#[derive(Debug, Clone)]
pub struct Turn {
    /// The turn's outcome: pre-authorised actions that ran, halts, refusals.
    pub outcome: LoopOutcome,
    /// The actions suspended for a human decision, in proposal order.
    pub pending: Vec<PendingAction>,
}
