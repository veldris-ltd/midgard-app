//! What the agent did, for the Mimir console: each user's own turns, what the checks on
//! every turn found, those checks run on request, and what the model server says it
//! serves. [FR-MI-3] [FR-MI-7] [NFR-AI-1] [AC-M-4]
//!
//! - `GET /api/v1/agent/turns`: the signed-in user's turns, newest first. A turn holds
//!   their question and the answer, which can carry what they were cleared for then, so
//!   one is given only to a session whose clearance still covers it, for the same
//!   purpose. [NFR-SEC-2]
//! - `GET /api/v1/agent/checks`: counts over everyone's turns, naming nobody.
//! - `POST /api/v1/agent/guardrail`: the guardrail's verdict on a text, which goes no
//!   further and is not kept.
//! - `POST /api/v1/agent/evals`: the built-in cases for the parts of the loop this
//!   gateway runs. They test the loop's own code; the model is not asked.
//! - `GET /api/v1/agent/model`: what the model server says, asked at most every
//!   [`MODEL_KEEP`], since it writes each time it is asked in its ledger.
//!
//! Turns and counts are held in memory and start again with the gateway. What a turn
//! decided is in the ledger whatever happens here.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use agent_runtime::{
    run_ev_a2, run_ev_a3, AgentOutput, EvalHarness, EvalResult, Grounding, HaltReason, PromptUse,
    SelfDefending, StarterEvals, Thought,
};
use fabric::PolicyContext;
use mimir_bridge::{BridgeError, ModelStatus};
use policy::{Clearance, Marking};

use crate::json::Json;
use crate::server_facts::seconds as number;

/// The most turns kept for a user; the oldest make room.
pub const MAX_TURNS_PER_USER: usize = 50;
/// How long the model server's answer is shared.
pub const MODEL_KEEP: Duration = Duration::from_secs(30);
/// The turns the typical times are taken over.
const TIMED: usize = 100;

/// Asks the model server what it serves.
pub type AskModel = Arc<dyn Fn() -> Result<ModelStatus, BridgeError> + Send + Sync>;

/// Where a turn stopped, as the console names it.
fn stopped_at(reason: &HaltReason, tag: &str) -> &'static str {
    match reason {
        HaltReason::GuardrailBlocked(_) if tag == "HALT:input-guardrail" => "input-guardrail",
        HaltReason::GuardrailBlocked(_) => "output-guardrail",
        HaltReason::EvalFailed(_) => "eval",
        HaltReason::ActionRejected(_) => "catalogue",
        HaltReason::StepBudgetExhausted => "step-budget",
        HaltReason::AssemblyRejected => "prompt-budget",
    }
}

/// Every place a turn can stop, in the order the loop reaches them.
const STOPS: [&str; 6] = [
    "input-guardrail",
    "prompt-budget",
    "output-guardrail",
    "eval",
    "step-budget",
    "catalogue",
];

/// How long each step of a turn took, in milliseconds.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Took {
    pub(crate) ground: u64,
    pub(crate) think: u64,
    pub(crate) gate: u64,
}

/// Milliseconds since `from`.
pub(crate) fn since(from: Instant) -> u64 {
    u64::try_from(from.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// What the loop decided, noted before the gate takes it.
pub(crate) struct Noted {
    output: AgentOutput,
    evals: Vec<EvalResult>,
    stopped: Option<&'static str>,
    prompt: Option<PromptUse>,
}

impl From<&Thought> for Noted {
    fn from(t: &Thought) -> Self {
        Noted {
            output: t.output.clone(),
            evals: t.evals.clone(),
            stopped: t.halt.as_ref().map(|(reason, tag)| stopped_at(reason, tag)),
            prompt: t.prompt,
        }
    }
}

/// One turn, kept for the user who took it.
struct TurnRecord {
    requester: String,
    /// What the turn was allowed to read, and so could have answered with.
    covers: Marking,
    purpose: String,
    json: Json,
}

/// What the checks found, over every turn since the gateway started.
#[derive(Default)]
struct Tally {
    turns: u64,
    answered: u64,
    refused: u64,
    sanitised: u64,
    stopped: BTreeMap<&'static str, u64>,
    /// Passed and failed, by eval.
    evals: BTreeMap<String, (u64, u64)>,
    /// Milliseconds to the first token and to the whole answer, of the latest that a
    /// served model answered.
    times: VecDeque<(u64, u64)>,
}

/// The middle one of `values`; `None` of none.
fn median(mut values: Vec<u64>) -> Option<u64> {
    values.sort_unstable();
    values.get(values.len() / 2).copied()
}

/// What the model server last said.
struct Said {
    at: Instant,
    json: Json,
    /// What the model may be given, when it said.
    accreditation: Option<Clearance>,
}

/// What the agent did, and the model's last word on itself.
#[derive(Default)]
pub struct AgentRecord {
    turns: Mutex<VecDeque<TurnRecord>>,
    next: Mutex<u64>,
    tally: Mutex<Tally>,
    pub(crate) ask: Option<AskModel>,
    /// What this gateway's own certificate lets it send the model server.
    pub(crate) carries: Option<Clearance>,
    model: Mutex<Option<Said>>,
}

fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn count(n: usize) -> Json {
    number(n as u64)
}

fn strings(v: &[String]) -> Json {
    Json::Arr(v.iter().map(|x| Json::s(x)).collect())
}

fn eval_json(e: &EvalResult) -> Json {
    Json::obj(vec![
        ("id", Json::s(&e.id)),
        ("checks", Json::s(&e.detail)),
        ("passed", Json::Bool(e.passed())),
        ("critical", Json::Bool(e.critical)),
    ])
}

impl AgentRecord {
    /// Keep the turn `ctx` took at `now` with `question`, and count what was found.
    /// `proposals` and `audit` are its proposals' ids and its rows in the ledger.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn keep(
        &self,
        ctx: &PolicyContext,
        question: &str,
        found: usize,
        noted: Noted,
        took: Took,
        proposals: &[String],
        audit: &[u64],
        now: u64,
    ) {
        let Noted {
            output: out,
            evals,
            stopped,
            prompt,
        } = noted;
        {
            let mut tally = held(&self.tally);
            tally.turns += 1;
            if let Some(at) = stopped {
                *tally.stopped.entry(at).or_default() += 1;
            } else if out.refusal.is_some() {
                tally.refused += 1;
            } else {
                tally.answered += 1;
            }
            tally.sanitised += prompt.map_or(0, |p| p.sanitised as u64);
            for e in &evals {
                let (passed, failed) = tally.evals.entry(e.id.clone()).or_default();
                *(if e.passed() { passed } else { failed }) += 1;
            }
            if let Some(s) = &out.served {
                tally
                    .times
                    .push_back((u64::from(s.first_token_ms), took.think));
                if tally.times.len() > TIMED {
                    tally.times.pop_front();
                }
            }
        }
        let id = {
            let mut next = held(&self.next);
            *next += 1;
            format!("T-{next}")
        };
        // What was blocked is not repeated back: it may hold what the guardrail kept in.
        let blocked = stopped == Some("output-guardrail");
        let json = Json::obj(vec![
            ("id", Json::s(&id)),
            ("at", number(now)),
            ("question", Json::s(question)),
            ("found", count(found)),
            (
                "prompt",
                prompt.map_or(Json::Null, |p| {
                    Json::obj(vec![
                        ("facts", count(p.facts)),
                        ("leftOut", count(p.dropped_facts)),
                        ("cleaned", count(p.sanitised)),
                    ])
                }),
            ),
            (
                "took",
                Json::obj(vec![
                    ("ground", number(took.ground)),
                    ("think", number(took.think)),
                    ("gate", number(took.gate)),
                ]),
            ),
            (
                "served",
                out.served.as_ref().map_or(Json::Null, |s| {
                    Json::obj(vec![
                        ("model", Json::s(&s.model)),
                        ("firstTokenMs", number(u64::from(s.first_token_ms))),
                        ("promptTokens", number(u64::from(s.prompt_tokens))),
                        ("completionTokens", number(u64::from(s.completion_tokens))),
                    ])
                }),
            ),
            ("modelServer", Json::Bool(self.ask.is_some())),
            ("evals", Json::Arr(evals.iter().map(eval_json).collect())),
            ("stopped", stopped.map_or(Json::Null, Json::s)),
            (
                "answer",
                out.answer
                    .as_deref()
                    .filter(|_| !blocked)
                    .map_or(Json::Null, Json::s),
            ),
            (
                "citations",
                strings(if blocked { &[] } else { &out.citations }),
            ),
            (
                "refusal",
                out.refusal
                    .as_ref()
                    .filter(|_| !blocked)
                    .map_or(Json::Null, |r| {
                        Json::obj(vec![
                            ("code", Json::s(r.code.as_str())),
                            ("detail", Json::s(&r.detail)),
                        ])
                    }),
            ),
            ("proposals", strings(proposals)),
            (
                "audit",
                Json::Arr(audit.iter().map(|seq| number(*seq)).collect()),
            ),
        ]);
        let mut turns = held(&self.turns);
        let mine = |t: &TurnRecord| t.requester == ctx.subject;
        if turns.iter().filter(|t| mine(t)).count() >= MAX_TURNS_PER_USER {
            if let Some(oldest) = turns.iter().position(mine) {
                turns.remove(oldest);
            }
        }
        turns.push_back(TurnRecord {
            requester: ctx.subject.clone(),
            covers: Marking {
                level: ctx.clearance.level,
                compartments: ctx.clearance.compartments.clone(),
            },
            purpose: ctx.purpose.0.clone(),
            json,
        });
    }

    /// Forget the turns of `subject`, who has been removed. [FR-AD-5]
    pub(crate) fn forget(&self, subject: &str) {
        held(&self.turns).retain(|t| t.requester != subject);
    }

    /// The turns of `ctx`'s that this session may still see, newest first.
    pub(crate) fn turns_json(&self, ctx: &PolicyContext, now: u64) -> Json {
        let turns = held(&self.turns);
        let mine = turns.iter().rev().filter(|t| {
            t.requester == ctx.subject
                && t.purpose == ctx.purpose.0
                && policy::dominates(&ctx.clearance, &t.covers)
        });
        Json::obj(vec![
            ("now", number(now)),
            ("keeps", count(MAX_TURNS_PER_USER)),
            ("turns", Json::Arr(mine.map(|t| t.json.clone()).collect())),
        ])
    }

    /// What the checks found, over every turn since `started`.
    pub(crate) fn checks_json(&self, started: u64, now: u64) -> Json {
        let tally = held(&self.tally);
        // The checks themselves, asked of an empty answer for their names.
        let every =
            StarterEvals.precheck(&AgentOutput::default(), &Grounding::default(), &Vec::new());
        let evals = every.iter().map(|e| {
            let (passed, failed) = tally.evals.get(&e.id).copied().unwrap_or_default();
            Json::obj(vec![
                ("id", Json::s(&e.id)),
                ("checks", Json::s(&e.detail)),
                ("critical", Json::Bool(e.critical)),
                ("passed", number(passed)),
                ("failed", number(failed)),
            ])
        });
        let stops = STOPS.iter().map(|at| {
            let n = tally.stopped.get(at).copied().unwrap_or_default();
            Json::obj(vec![("at", Json::s(at)), ("turns", number(n))])
        });
        Json::obj(vec![
            ("now", number(now)),
            ("since", number(started.min(now))),
            ("turns", number(tally.turns)),
            ("answered", number(tally.answered)),
            ("refused", number(tally.refused)),
            ("cleaned", number(tally.sanitised)),
            ("stopped", Json::Arr(stops.collect())),
            ("evals", Json::Arr(evals.collect())),
        ])
    }

    /// What the model server says it serves, what refuses `ctx`'s questions if anything
    /// does (a prompt is marked with its asker's clearance, which the model's
    /// accreditation and this gateway's certificate must both cover), and the times this gateway measured.
    /// The second value is why it could not be asked, for the log.
    pub(crate) fn model_json(&self, ctx: &PolicyContext, now: u64) -> (Json, Option<String>) {
        let mut failed = None;
        let mut refuses = Json::Null;
        let said = match &self.ask {
            None => Json::obj(vec![("source", Json::s("reference"))]),
            Some(ask) => {
                // Held while asking, so that many pages opened at once ask once.
                let mut last = held(&self.model);
                if last.as_ref().map_or(true, |s| s.at.elapsed() >= MODEL_KEEP) {
                    let answer = ask();
                    failed = answer.as_ref().err().map(BridgeError::to_string);
                    let accreditation = answer.as_ref().ok().and_then(accreditation);
                    *last = Some(Said {
                        at: Instant::now(),
                        json: said_json(&answer, accreditation.as_ref(), now),
                        accreditation,
                    });
                }
                let said = last.as_ref();
                if let Some(a) = said.and_then(|s| s.accreditation.as_ref()) {
                    let asked = Marking {
                        level: ctx.clearance.level,
                        compartments: ctx.clearance.compartments.clone(),
                    };
                    let under = |c: &Clearance| !policy::dominates(c, &asked);
                    if under(a) {
                        refuses = Json::s("model");
                    } else if self.carries.as_ref().is_some_and(under) {
                        refuses = Json::s("gateway");
                    }
                }
                said.map_or(Json::Null, |s| s.json.clone())
            }
        };
        let times = held(&self.tally).times.clone();
        let typical = |v: Vec<u64>| median(v).map_or(Json::Null, number);
        let measured = Json::obj(vec![
            ("answers", count(times.len())),
            ("firstTokenMs", typical(times.iter().map(|t| t.0).collect())),
            ("answerMs", typical(times.iter().map(|t| t.1).collect())),
        ]);
        let json = Json::obj(vec![
            ("now", number(now)),
            ("said", said),
            ("refusesYou", refuses),
            ("measured", measured),
        ]);
        (json, failed)
    }
}

/// What the model may be given, as `status` names it.
fn accreditation(status: &ModelStatus) -> Option<Clearance> {
    let m = mimir_bridge::parse_marking(&status.accreditation).ok()?;
    Some(Clearance {
        level: m.level,
        compartments: m.compartments,
    })
}

/// The model server's answer, or why there is none, without its address. The model's
/// accreditation is given by the names of the console's own markings.
fn said_json(
    answer: &Result<ModelStatus, BridgeError>,
    accreditation: Option<&Clearance>,
    now: u64,
) -> Json {
    let s = match answer {
        Ok(s) => s,
        Err(e) => {
            let why = match e {
                BridgeError::Denied(r) if r == "MALFORMED_REQUEST" => "older",
                BridgeError::Denied(_) => "refused",
                BridgeError::Transport(_) | BridgeError::Malformed(_) => "silent",
            };
            return Json::obj(vec![
                ("source", Json::s("mimir")),
                ("asked", number(now)),
                ("why", Json::s(why)),
            ]);
        }
    };
    let model = s.model.as_ref().map_or(Json::Null, |m| {
        Json::obj(vec![
            ("id", Json::s(&m.id)),
            ("version", Json::s(&m.version)),
            ("family", Json::s(&m.family)),
            ("sha256", Json::s(&m.sha256)),
        ])
    });
    let checks = s.checks.iter().map(|c| {
        Json::obj(vec![
            ("name", Json::s(&c.name)),
            ("healthy", Json::Bool(c.healthy)),
        ])
    });
    Json::obj(vec![
        ("source", Json::s("mimir")),
        ("asked", number(now)),
        (
            "status",
            Json::obj(vec![
                ("engine", Json::s(&s.engine)),
                ("model", model),
                ("quant", Json::s(s.quant.as_str())),
                (
                    "accreditation",
                    accreditation.map_or(Json::Null, |a| {
                        let compartments = a.compartments.iter().map(|c| Json::s(&c.0));
                        Json::obj(vec![
                            ("level", Json::s(crate::enclosure::band(a.level))),
                            ("compartments", Json::Arr(compartments.collect())),
                        ])
                    }),
                ),
                ("stopped", s.stopped.as_deref().map_or(Json::Null, Json::s)),
                ("checks", Json::Arr(checks.collect())),
                ("inFlight", number(u64::from(s.in_flight))),
                ("maxConcurrent", number(u64::from(s.max_concurrent))),
                ("maxTokens", number(u64::from(s.max_tokens))),
                ("maxPromptBytes", number(s.max_prompt_bytes)),
            ]),
        ),
    ])
}

/// The guardrail's verdict on `text`: the one every question, piece of evidence and
/// answer of a turn is given. [FR-MI-7]
pub(crate) fn guardrail_json(text: &str) -> Json {
    let v = SelfDefending::new().classify(text);
    let categories = v.categories.iter().map(|c| Json::s(c.as_str()));
    Json::obj(vec![
        ("verdict", Json::s(v.verdict.as_str())),
        ("categories", Json::Arr(categories.collect())),
        (
            "rewritten",
            v.sanitised_input.as_deref().map_or(Json::Null, Json::s),
        ),
    ])
}

/// The built-in cases for the parts of the loop this gateway runs, run now.
pub(crate) fn evals_json(now: u64) -> Json {
    let suites = [
        ("grounding", run_ev_a2()),
        ("guardrail", run_ev_a3(&SelfDefending::new())),
    ];
    let suites = suites.iter().map(|(name, results)| {
        Json::obj(vec![
            ("suite", Json::s(name)),
            (
                "results",
                Json::Arr(results.iter().map(eval_json).collect()),
            ),
        ])
    });
    Json::obj(vec![
        ("now", number(now)),
        ("suites", Json::Arr(suites.collect())),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_typical_time_is_the_middle_one() {
        assert_eq!(median(vec![]), None);
        assert_eq!(median(vec![9, 1, 5]), Some(5));
    }

    #[test]
    fn an_answer_that_was_not_given_says_why_and_not_where() {
        for (error, why) in [
            (
                BridgeError::Transport("connect mimir:7720: refused".into()),
                "silent",
            ),
            (BridgeError::Denied("POLICY_DENIED".into()), "refused"),
            (BridgeError::Denied("MALFORMED_REQUEST".into()), "older"),
        ] {
            let json = said_json(&Err(error), None, 5);
            assert_eq!(json.str_field("why"), Some(why));
            assert!(!json.encode().contains("7720"), "{}", json.encode());
        }
    }

    #[test]
    fn the_model_server_is_asked_once_for_many_pages() {
        let asked = Arc::new(Mutex::new(0));
        let n = asked.clone();
        let record = AgentRecord {
            ask: Some(Arc::new(move || {
                *n.lock().unwrap() += 1;
                Err(BridgeError::Transport("down".into()))
            })),
            ..AgentRecord::default()
        };
        let ctx = asker(0);
        assert!(record.model_json(&ctx, 1).1.is_some());
        assert!(record.model_json(&ctx, 2).1.is_none(), "logged once");
        assert_eq!(*asked.lock().unwrap(), 1);
    }

    fn asker(level: u8) -> PolicyContext {
        PolicyContext {
            subject: "ada".into(),
            roles: Default::default(),
            clearance: Clearance {
                level: policy::ClassificationLevel(level),
                compartments: Default::default(),
            },
            purpose: policy::Purpose("operations".into()),
        }
    }

    #[test]
    fn what_refuses_your_questions_is_named() {
        // [VLD-ANB-MIDGARD-0034]
        let record = AgentRecord {
            carries: Some(Clearance {
                level: policy::ClassificationLevel(0),
                compartments: Default::default(),
            }),
            ask: Some(Arc::new(|| {
                Ok(ModelStatus {
                    engine: "e".into(),
                    model: None,
                    quant: mimir_bridge::Quant::None,
                    // The console's "internal".
                    accreditation: "CONFIDENTIAL".into(),
                    stopped: None,
                    checks: Vec::new(),
                    in_flight: 0,
                    max_concurrent: 1,
                    max_tokens: 1,
                    max_prompt_bytes: 1,
                })
            })),
            ..AgentRecord::default()
        };
        let read = |level| record.model_json(&asker(level), 1).0;
        assert_eq!(read(0).get("refusesYou"), Some(&Json::Null));
        assert_eq!(read(1).str_field("refusesYou"), Some("gateway"));
        let above = read(2);
        assert_eq!(above.str_field("refusesYou"), Some("model"));
        let status = above.get("said").and_then(|s| s.get("status")).unwrap();
        let level = status
            .get("accreditation")
            .and_then(|a| a.str_field("level"));
        assert_eq!(level, Some("internal"));
    }
}
