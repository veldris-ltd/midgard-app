//! What the inference plane says of itself: which model it serves and what vouches for
//! it, whether it is ready, and the budget it admits calls against. [FR-MI-1] [AC-MI-7]
//!
//! A caller asks with a [`StatusRequest`] over the same PQ-mTLS channel it infers over.
//! It needs the same permission, `Infer`, so a deployment's policy need not change, and
//! each one asked is in the ledger. The bytes that begin a status request are not a
//! readable [`InferenceRequest`](crate::InferenceRequest), so a server from before it
//! refuses it as malformed rather than serving a completion. [NFR-SEC-1]

use crate::api::{put_str, put_u32, put_u64, Malformed, Reader};
use crate::quant::Quant;

/// How a status request begins: as an inference request's purpose it would be longer
/// than any request can be.
const REQUEST: &[u8] = b"\xff\xff\xff\xffstatus/1";
/// The tag of a status answer; an inference answer's are 1 and 2.
const ANSWER: u8 = 3;
/// The most readiness checks read from an answer.
const MAX_CHECKS: u32 = 64;

/// A request for the plane's status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusRequest {
    /// The declared purpose of access, audited and checked by policy.
    pub purpose: String,
}

impl StatusRequest {
    /// Encode to canonical bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut o = REQUEST.to_vec();
        put_str(&mut o, &self.purpose);
        o
    }

    /// The request in `b`, if it is one.
    pub fn decode(b: &[u8]) -> Option<Self> {
        let mut r = Reader::new(b.strip_prefix(REQUEST)?);
        let purpose = r.string().ok()?;
        r.finish().ok()?;
        Some(Self { purpose })
    }
}

/// The verified model a service serves, by its signed manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServedModel {
    /// The manifest's id.
    pub id: String,
    /// Its version.
    pub version: String,
    /// Its family.
    pub family: String,
    /// The SHA-256 of its weights, lowercase hex.
    pub sha256: String,
}

/// One thing the service's readiness rests on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusCheck {
    /// Its name.
    pub name: String,
    /// Whether it holds.
    pub healthy: bool,
}

/// What the inference plane says of itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelStatus {
    /// The engine that answers.
    pub engine: String,
    /// The verified model it serves; `None` for the reference engine, which has none.
    pub model: Option<ServedModel>,
    /// The quantisation a call is served at unless it asks for another.
    pub quant: Quant,
    /// The highest marking of data the model may be given.
    pub accreditation: String,
    /// The reason code while serving is stopped.
    pub stopped: Option<String>,
    /// What the service's readiness rests on.
    pub checks: Vec<StatusCheck>,
    /// Calls being answered now, across every caller.
    pub in_flight: u32,
    /// The most answered at once.
    pub max_concurrent: u32,
    /// The most tokens one completion may have.
    pub max_tokens: u32,
    /// The longest prompt accepted, in bytes.
    pub max_prompt_bytes: u64,
}

impl ModelStatus {
    /// Encode to canonical bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut o = vec![ANSWER];
        put_str(&mut o, &self.engine);
        o.push(u8::from(self.model.is_some()));
        if let Some(m) = &self.model {
            for part in [&m.id, &m.version, &m.family, &m.sha256] {
                put_str(&mut o, part);
            }
        }
        o.push(self.quant.as_u8());
        put_str(&mut o, &self.accreditation);
        o.push(u8::from(self.stopped.is_some()));
        if let Some(reason) = &self.stopped {
            put_str(&mut o, reason);
        }
        put_u32(&mut o, self.checks.len() as u32);
        for c in &self.checks {
            put_str(&mut o, &c.name);
            o.push(u8::from(c.healthy));
        }
        put_u32(&mut o, self.in_flight);
        put_u32(&mut o, self.max_concurrent);
        put_u32(&mut o, self.max_tokens);
        put_u64(&mut o, self.max_prompt_bytes);
        o
    }

    /// Whether `b` is a status answer rather than an inference answer.
    pub fn is_one(b: &[u8]) -> bool {
        b.first() == Some(&ANSWER)
    }

    /// Decode from bytes; fails closed on any defect.
    pub fn decode(b: &[u8]) -> Result<Self, Malformed> {
        let mut r = Reader::new(b);
        if r.u8()? != ANSWER {
            return Err(Malformed("not a status answer".into()));
        }
        let engine = r.string()?;
        let model = if r.flag()? {
            Some(ServedModel {
                id: r.string()?,
                version: r.string()?,
                family: r.string()?,
                sha256: r.string()?,
            })
        } else {
            None
        };
        let quant = Quant::from_u8(r.u8()?).ok_or_else(|| Malformed("bad quant".into()))?;
        let accreditation = r.string()?;
        let stopped = if r.flag()? { Some(r.string()?) } else { None };
        let count = r.u32()?;
        if count > MAX_CHECKS {
            return Err(Malformed("too many checks".into()));
        }
        let mut checks = Vec::new();
        for _ in 0..count {
            checks.push(StatusCheck {
                name: r.string()?,
                healthy: r.flag()?,
            });
        }
        let status = Self {
            engine,
            model,
            quant,
            accreditation,
            stopped,
            checks,
            in_flight: r.u32()?,
            max_concurrent: r.u32()?,
            max_tokens: r.u32()?,
            max_prompt_bytes: r.u64()?,
        };
        r.finish()?;
        Ok(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{InferenceRequest, InferenceResponse};

    fn status() -> ModelStatus {
        ModelStatus {
            engine: "llama-cpp/granite".into(),
            model: Some(ServedModel {
                id: "granite".into(),
                version: "3.3.0".into(),
                family: "Granite".into(),
                sha256: "ab".repeat(32),
            }),
            quant: Quant::None,
            accreditation: "UNCLASSIFIED".into(),
            stopped: Some("SERVING_STOPPED".into()),
            checks: vec![StatusCheck {
                name: "model-sidecar".into(),
                healthy: false,
            }],
            in_flight: 1,
            max_concurrent: 4,
            max_tokens: 1024,
            max_prompt_bytes: 262_144,
        }
    }

    #[test]
    fn a_status_reads_back_and_nothing_else_does() {
        for s in [
            status(),
            ModelStatus {
                model: None,
                stopped: None,
                checks: Vec::new(),
                ..status()
            },
        ] {
            let bytes = s.encode();
            assert!(ModelStatus::is_one(&bytes));
            assert_eq!(ModelStatus::decode(&bytes).unwrap(), s);
            for cut in 0..bytes.len() {
                assert!(ModelStatus::decode(&bytes[..cut]).is_err(), "cut at {cut}");
            }
            assert!(ModelStatus::decode(&[bytes, vec![0]].concat()).is_err());
        }
        let denied = InferenceResponse::Denied {
            reason: "BUSY".into(),
            audit_seq: 1,
        };
        assert!(!ModelStatus::is_one(&denied.encode()));
    }

    #[test]
    fn a_status_request_is_never_an_inference_request() {
        let asked = StatusRequest {
            purpose: "investigation".into(),
        };
        let bytes = asked.encode();
        assert_eq!(StatusRequest::decode(&bytes), Some(asked));
        assert!(InferenceRequest::decode(&bytes).is_err());
        assert_eq!(StatusRequest::decode(&[bytes, vec![0]].concat()), None);
        assert_eq!(StatusRequest::decode(b"\x01\x00\x00\x00x"), None);
    }
}
