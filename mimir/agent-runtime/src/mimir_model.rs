//! The agent model served by Mimir: the assembled A.1 prompt goes to the inference
//! plane over PQ-mTLS ([`mimir_bridge::Inference`]), and the completion is read as the
//! A.1 output contract. Anything else is a refusal, never an answer or an action: a
//! completion that is not the contract, or that the plane refused or could not serve,
//! becomes `UNGROUNDED` with the reason, so the governed loop records it and nothing
//! acts. The prompt is declared at the clearance of the person the turn is for, which
//! bounds the grounding it holds; Mimir refuses a marking its model is not accredited
//! for. [RF-MI-4] [FR-MI-3] [VLD-ANB-MIDGARD-0034]

use std::collections::BTreeMap;

use mimir_bridge::{BridgeError, Inference, InferenceRequest, Marking, WorkloadClass};
use ontology_import::json::{self, Json};

use crate::agent::{
    AgentModel, AgentOutput, AgentRefusal, ModelInput, ProposedAction, RefusalCode, Served,
};

/// The most proposed actions, plan steps, citations or inferences read from one
/// completion; the rest are dropped, and the loop's step budget still applies.
const MAX_ITEMS: usize = 32;

/// An [`AgentModel`] served by Mimir over `inference`.
pub struct MimirAgentModel<I: Inference> {
    inference: I,
    purpose: String,
    max_tokens: u32,
}

impl<I: Inference> MimirAgentModel<I> {
    /// A model over `inference`, declaring `purpose` for each call (audited and
    /// policy-checked by Mimir) and allowing `max_tokens` for the completion.
    pub fn new(inference: I, purpose: impl Into<String>, max_tokens: u32) -> Self {
        Self {
            inference,
            purpose: purpose.into(),
            max_tokens,
        }
    }
}

impl<I: Inference + Send + Sync> AgentModel for MimirAgentModel<I> {
    fn decide(&self, input: &ModelInput) -> AgentOutput {
        let request = InferenceRequest {
            purpose: self.purpose.clone(),
            system_prompt: String::new(),
            workload_class: WorkloadClass::Balanced,
            quant_pref: None,
            backend_override: None,
            max_tokens: self.max_tokens,
            marking: Marking {
                level: input.clearance.level,
                compartments: input.clearance.compartments.clone(),
            },
            prompt: input.assembled_prompt.to_string(),
        };
        match self.inference.infer(request) {
            Ok(completion) => {
                let output = parse_contract(&completion.text).unwrap_or_else(|reason| {
                    refusal(&format!(
                        "the model's answer was not the output contract: {reason}"
                    ))
                });
                AgentOutput {
                    served: Some(Served {
                        model: completion.model_id,
                        first_token_ms: completion.first_token_ms,
                        prompt_tokens: completion.prompt_tokens,
                        completion_tokens: completion.completion_tokens,
                    }),
                    ..output
                }
            }
            Err(e) => refusal(&format!("the model could not answer: {}", plainly(&e))),
        }
    }
}

/// Why the model gave no answer, for the person who asked: without the address or the
/// error of the connection, which are the operator's.
fn plainly(e: &BridgeError) -> String {
    match e {
        BridgeError::Transport(_) => "its server did not answer".into(),
        // The prompt is marked with the asker's clearance. [VLD-ANB-MIDGARD-0034]
        BridgeError::Denied(code) if code == "POLICY_DENIED" => {
            "its server's policy refused; your clearance may be above what it may be sent".into()
        }
        BridgeError::Denied(code) => format!("its server refused the request ({code})"),
        BridgeError::Malformed(_) => "its server's reply could not be read".into(),
    }
}

fn refusal(detail: &str) -> AgentOutput {
    AgentOutput {
        refusal: Some(AgentRefusal {
            code: RefusalCode::Ungrounded,
            detail: detail.to_string(),
        }),
        ..AgentOutput::default()
    }
}

/// Read a completion as the A.1 output contract. Text around the one JSON object (a
/// code fence, a preamble) is ignored; the object itself must parse and have the
/// contract's shape.
pub fn parse_contract(text: &str) -> Result<AgentOutput, String> {
    let start = text.find('{').ok_or("no JSON object")?;
    let end = text.rfind('}').ok_or("no JSON object")?;
    if end < start {
        return Err("no JSON object".into());
    }
    let v = json::parse(&text[start..=end]).map_err(|e| e.to_string())?;
    if !matches!(v, Json::Obj(_)) {
        return Err("not a JSON object".into());
    }
    let strings = |key: &str| -> Result<Vec<String>, String> {
        match v.get(key) {
            None | Some(Json::Null) => Ok(Vec::new()),
            Some(Json::Arr(items)) => items
                .iter()
                .take(MAX_ITEMS)
                .map(|i| {
                    i.as_str()
                        .map(str::to_string)
                        .ok_or_else(|| format!("'{key}' holds a value that is not text"))
                })
                .collect(),
            Some(_) => Err(format!("'{key}' is not a list")),
        }
    };
    let answer = match v.get("answer") {
        None | Some(Json::Null) => None,
        Some(Json::Str(s)) => Some(s.clone()),
        Some(_) => return Err("'answer' is not text".into()),
    };
    let mut proposed_actions = Vec::new();
    match v.get("proposed_actions") {
        None | Some(Json::Null) => {}
        Some(Json::Arr(items)) => {
            for a in items.iter().take(MAX_ITEMS) {
                proposed_actions.push(proposed_action(a)?);
            }
        }
        Some(_) => return Err("'proposed_actions' is not a list".into()),
    }
    let refusal = match v.get("refusal") {
        None | Some(Json::Null) => None,
        Some(r @ Json::Obj(_)) => match r.get("code") {
            None | Some(Json::Null) => None,
            Some(Json::Str(code)) => Some(AgentRefusal {
                code: match code.as_str() {
                    "MISSING_TOOL" => RefusalCode::MissingTool,
                    "POLICY_DENIED" => RefusalCode::PolicyDenied,
                    _ => RefusalCode::Ungrounded,
                },
                detail: r.str_field("detail").unwrap_or_default().to_string(),
            }),
            Some(_) => return Err("'refusal.code' is not text".into()),
        },
        Some(_) => return Err("'refusal' is not an object".into()),
    };
    Ok(AgentOutput {
        plan: strings("plan")?,
        answer,
        citations: strings("citations")?,
        proposed_actions,
        inferences: strings("inferences")?,
        refusal,
        served: None,
    })
}

fn proposed_action(a: &Json) -> Result<ProposedAction, String> {
    let action_type = a
        .str_field("action_type")
        .ok_or("a proposed action has no 'action_type'")?
        .to_string();
    let mut params = BTreeMap::new();
    match a.get("params") {
        None | Some(Json::Null) => {}
        Some(Json::Obj(pairs)) => {
            for (k, value) in pairs {
                let value = match value {
                    Json::Str(s) => s.clone(),
                    Json::Int(i) => i.to_string(),
                    Json::Bool(b) => b.to_string(),
                    _ => return Err(format!("parameter '{k}' is not text")),
                };
                params.insert(k.clone(), value);
            }
        }
        Some(_) => return Err("'params' is not an object".into()),
    }
    let citations = match a.get("citations") {
        None | Some(Json::Null) => Vec::new(),
        Some(Json::Arr(items)) => items
            .iter()
            .take(MAX_ITEMS)
            .filter_map(|c| c.as_str().map(str::to_string))
            .collect(),
        Some(_) => return Err("'citations' is not a list".into()),
    };
    Ok(ProposedAction {
        action_type,
        params,
        rationale: a.str_field("rationale").unwrap_or_default().to_string(),
        citations,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mimir_bridge::{text_completion, BridgeError, Completion};
    use oag_retriever::Grounding;
    use policy::{ClassificationLevel, Clearance, Compartment};
    use std::sync::Mutex;

    struct Fake {
        reply: Result<Completion, BridgeError>,
        seen: Mutex<Option<InferenceRequest>>,
    }
    impl Inference for Fake {
        fn infer(&self, request: InferenceRequest) -> Result<Completion, BridgeError> {
            *self.seen.lock().unwrap() = Some(request);
            self.reply.clone()
        }
    }

    fn decide(reply: Result<Completion, BridgeError>) -> (AgentOutput, InferenceRequest) {
        let model = MimirAgentModel::new(
            Fake {
                reply,
                seen: Mutex::new(None),
            },
            "investigation",
            512,
        );
        let clearance = Clearance {
            level: ClassificationLevel::SECRET,
            compartments: [Compartment("OPS-N".into())].into_iter().collect(),
        };
        let grounding = Grounding::default();
        let out = model.decide(&ModelInput {
            assembled_prompt: "PROMPT",
            task: "t",
            grounding: &grounding,
            tools: &[],
            intent: None,
            clearance: &clearance,
        });
        let seen = model.inference.seen.lock().unwrap().clone().unwrap();
        (out, seen)
    }

    #[test]
    fn the_contract_is_read_and_the_prompt_declares_the_callers_clearance() {
        let text = "Here it is:\n```json\n{\"plan\":[\"look\"],\"answer\":null,\"citations\":[\"obj:a\"],\
                    \"proposed_actions\":[{\"action_type\":\"ground\",\"params\":{\"target\":\"aircraft/A1\"},\
                    \"rationale\":\"leak\",\"citations\":[\"obj:a\"]}],\"inferences\":[],\
                    \"refusal\":{\"code\":null,\"detail\":null}}\n```";
        let (out, seen) = decide(Ok(text_completion(text)));
        assert!(out.refusal.is_none(), "{out:?}");
        assert_eq!(out.proposed_actions.len(), 1);
        assert_eq!(out.served.unwrap().model, "local-reference");
        assert_eq!(out.proposed_actions[0].params["target"], "aircraft/A1");
        assert_eq!(seen.prompt, "PROMPT");
        assert_eq!(seen.marking.level, ClassificationLevel::SECRET);
        assert!(seen
            .marking
            .compartments
            .contains(&Compartment("OPS-N".into())));
    }

    #[test]
    fn anything_but_the_contract_is_a_refusal() {
        for text in [
            "I would ground the aircraft.",
            "[1,2]",
            "{\"proposed_actions\": 3}",
        ] {
            let (out, _) = decide(Ok(text_completion(text)));
            assert_eq!(out.refusal.unwrap().code, RefusalCode::Ungrounded, "{text}");
            assert!(out.proposed_actions.is_empty());
        }
        let (out, _) = decide(Err(BridgeError::Transport("down".into())));
        assert_eq!(out.served, None);
        let detail = out.refusal.unwrap().detail;
        assert!(detail.contains("could not answer"));
        assert!(!detail.contains("transport"), "{detail}");
    }
}
