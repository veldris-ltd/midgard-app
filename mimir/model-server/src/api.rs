//! The typed inference API and its canonical wire codec.
//!
//! This is the single contract every consumer (Forge, Bifrost, Heimdall, and
//! Mimir's own agent runtime) calls. It is deliberately **model-agnostic**: the
//! caller states a workload class and (optionally) a quantisation/backend
//! preference, and the plane resolves which local engine answers — so the
//! contract is unchanged when Phase 3 adds the Mistral / Nemotron / Gemma / Granite router behind
//! it. [FR-MI-1] [DD-6]
//!
//! Encoding is a hand-rolled, canonical, length-prefixed binary form — **no
//! serde** — matching the sovereign/air-gap posture of the rest of the suite.
//! Decoding is bounds-checked and **fails closed** on any malformed input.

use std::collections::BTreeSet;

use policy::{ClassificationLevel, Compartment, Marking};

use crate::backend::Locality;
use crate::marking::{is_valid_compartment, MAX_LEVEL};
use crate::quant::Quant;

/// The class of work a request represents. The selector/router maps this to an
/// eligible engine (Phase 2: one local engine; Phase 3: per-family routing).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkloadClass {
    /// Low-latency transforms (e.g. Forge NL→transform).
    FastTransform,
    /// Heavy reasoning (e.g. Heimdall course-of-action).
    DeepReasoning,
    /// Code/agentic analysis (e.g. Bifrost release risk).
    CodeAnalysis,
    /// General balanced default.
    Balanced,
    /// Embedding generation.
    Embedding,
}

impl WorkloadClass {
    /// Wire tag.
    pub fn as_u8(self) -> u8 {
        match self {
            WorkloadClass::FastTransform => 1,
            WorkloadClass::DeepReasoning => 2,
            WorkloadClass::CodeAnalysis => 3,
            WorkloadClass::Balanced => 4,
            WorkloadClass::Embedding => 5,
        }
    }
    /// Decode a wire tag; `None` if unknown (fail closed).
    pub fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            1 => WorkloadClass::FastTransform,
            2 => WorkloadClass::DeepReasoning,
            3 => WorkloadClass::CodeAnalysis,
            4 => WorkloadClass::Balanced,
            5 => WorkloadClass::Embedding,
            _ => return None,
        })
    }
}

/// A typed inference request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InferenceRequest {
    /// The declared purpose of access (audited, and checked by policy).
    pub purpose: String,
    /// The system text: the consumer's system prompt, the only text with system
    /// authority (`AssembledPrompt::system_text` from the assembly pipeline). The
    /// family adapter places it in the family's system turn, apart from
    /// [`InferenceRequest::prompt`]. May be empty: the prompt is then rendered
    /// alone, in the single-turn shape. [VLD-ANB-MIDGARD-0060]
    pub system_prompt: String,
    /// The workload class, used to route to an eligible engine.
    pub workload_class: WorkloadClass,
    /// An explicit quantisation preference, honoured only if the selected engine
    /// supports it; otherwise the engine's default is used.
    pub quant_pref: Option<Quant>,
    /// An explicit backend id override (e.g. pin a tier). Selection fails closed
    /// if the pinned backend is not hardware-eligible — an explicit request is
    /// never silently downgraded.
    pub backend_override: Option<String>,
    /// Generation budget.
    pub max_tokens: u32,
    /// The marking of the data in the prompt (system text and body): the level and
    /// compartments of everything the consumer rendered into it. The handler
    /// authorises the call against a resource with this marking, so a prompt the
    /// model is not accredited for is refused by the PDP's dominance check, and the
    /// ledger's completion entry names it. [VLD-ANB-MIDGARD-0034]
    pub marking: Marking,
    /// The prompt body (already assembled by the caller): everything after the
    /// system text — policy and the DATA-delimited untrusted layers. Rendered in
    /// the user turn.
    pub prompt: String,
}

/// A typed inference response: either a served completion or a fail-closed
/// refusal. Both carry the sequence number of the PQ-signed audit entry that
/// recorded the call, so the caller holds cryptographic evidence of AC-MI-8.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InferenceResponse {
    /// A locally-served completion.
    Ok(Completion),
    /// A fail-closed refusal (policy denied, malformed, or backend error).
    Denied {
        /// A short machine-readable reason code.
        reason: String,
        /// The audit entry recording the (denied) call.
        audit_seq: u64,
    },
}

/// A served completion and the serving evidence attached to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    /// Generated text.
    pub text: String,
    /// The engine that served it (e.g. "local-reference", "gpu-docker/vllm").
    pub model_id: String,
    /// Where it ran — always in-enclosure; never a hosted dependency. [AC-MI-1]
    pub locality: Locality,
    /// Quantisation actually used.
    pub quant: Quant,
    /// First-token latency in milliseconds (target < 800ms). [NFR-PERF-1]
    pub first_token_ms: u32,
    /// Whether the prompt prefix hit the KV-cache.
    pub cache_hit: bool,
    /// The batch size this request was served in (continuous batching).
    pub batch_size: u32,
    /// Approximate prompt token count.
    pub prompt_tokens: u32,
    /// Generated token count.
    pub completion_tokens: u32,
    /// The audit entry recording the call. [AC-MI-8]
    pub audit_seq: u64,
}

/// A decode failure on the wire (fails closed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Malformed(pub String);

// ---- encoding primitives (mirrors crypto/pq-mtls/src/wire.rs) --------------

pub(crate) fn put_u32(o: &mut Vec<u8>, v: u32) {
    o.extend_from_slice(&v.to_le_bytes());
}
pub(crate) fn put_u64(o: &mut Vec<u8>, v: u64) {
    o.extend_from_slice(&v.to_le_bytes());
}
fn put_bytes(o: &mut Vec<u8>, b: &[u8]) {
    put_u32(o, b.len() as u32);
    o.extend_from_slice(b);
}
pub(crate) fn put_str(o: &mut Vec<u8>, s: &str) {
    put_bytes(o, s.as_bytes());
}
fn put_opt_quant(o: &mut Vec<u8>, q: Option<Quant>) {
    match q {
        Some(q) => {
            o.push(1);
            o.push(q.as_u8());
        }
        None => o.push(0),
    }
}
fn put_marking(o: &mut Vec<u8>, m: &Marking) {
    o.push(m.level.0);
    put_u32(o, m.compartments.len() as u32);
    // A `BTreeSet` iterates in sorted order: the encoding is canonical.
    for c in &m.compartments {
        put_str(o, &c.0);
    }
}
fn put_opt_str(o: &mut Vec<u8>, s: &Option<String>) {
    match s {
        Some(s) => {
            o.push(1);
            put_str(o, s);
        }
        None => o.push(0),
    }
}

/// A bounds-checked cursor; every read fails closed past the end of the buffer.
pub(crate) struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(b: &'a [u8]) -> Self {
        Self { b, pos: 0 }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], Malformed> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| Malformed("length overflow".into()))?;
        if end > self.b.len() {
            return Err(Malformed("unexpected end of input".into()));
        }
        let s = &self.b[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    pub(crate) fn u8(&mut self) -> Result<u8, Malformed> {
        Ok(self.take(1)?[0])
    }
    /// A yes or no, as 1 or 0.
    pub(crate) fn flag(&mut self) -> Result<bool, Malformed> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Malformed("bad bool".into())),
        }
    }
    pub(crate) fn u32(&mut self) -> Result<u32, Malformed> {
        let s = self.take(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    pub(crate) fn u64(&mut self) -> Result<u64, Malformed> {
        let s = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(s);
        Ok(u64::from_le_bytes(a))
    }
    fn bytes(&mut self) -> Result<Vec<u8>, Malformed> {
        let n = self.u32()? as usize;
        Ok(self.take(n)?.to_vec())
    }
    pub(crate) fn string(&mut self) -> Result<String, Malformed> {
        String::from_utf8(self.bytes()?).map_err(|_| Malformed("invalid utf-8".into()))
    }
    fn opt_quant(&mut self) -> Result<Option<Quant>, Malformed> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(
                Quant::from_u8(self.u8()?).ok_or_else(|| Malformed("unknown quant".into()))?,
            )),
            _ => Err(Malformed("bad option flag".into())),
        }
    }
    fn opt_string(&mut self) -> Result<Option<String>, Malformed> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.string()?)),
            _ => Err(Malformed("bad option flag".into())),
        }
    }
    /// A marking: a known level, then compartments in strictly ascending order
    /// (so a repeat or a reordering is refused, keeping the encoding canonical),
    /// each a valid compartment name. [VLD-ANB-MIDGARD-0034]
    fn marking(&mut self) -> Result<Marking, Malformed> {
        let level = ClassificationLevel(self.u8()?);
        if level > MAX_LEVEL {
            return Err(Malformed("unknown classification level".into()));
        }
        let count = self.u32()?;
        let mut compartments = BTreeSet::new();
        let mut last: Option<String> = None;
        for _ in 0..count {
            let name = self.string()?;
            if !is_valid_compartment(&name) {
                return Err(Malformed("invalid compartment".into()));
            }
            if last.as_ref().is_some_and(|prev| *prev >= name) {
                return Err(Malformed("repeated or unsorted compartment".into()));
            }
            last = Some(name.clone());
            compartments.insert(Compartment(name));
        }
        Ok(Marking {
            level,
            compartments,
        })
    }
    pub(crate) fn finish(self) -> Result<(), Malformed> {
        if self.pos == self.b.len() {
            Ok(())
        } else {
            Err(Malformed("trailing bytes".into()))
        }
    }
}

// ---- request codec ---------------------------------------------------------

impl InferenceRequest {
    /// Encode to canonical bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut o = Vec::new();
        put_str(&mut o, &self.purpose);
        put_str(&mut o, &self.system_prompt);
        o.push(self.workload_class.as_u8());
        put_opt_quant(&mut o, self.quant_pref);
        put_opt_str(&mut o, &self.backend_override);
        put_u32(&mut o, self.max_tokens);
        put_marking(&mut o, &self.marking);
        put_str(&mut o, &self.prompt);
        o
    }
    /// Decode from bytes; fails closed on any defect.
    pub fn decode(b: &[u8]) -> Result<Self, Malformed> {
        let mut r = Reader::new(b);
        let purpose = r.string()?;
        let system_prompt = r.string()?;
        let workload_class =
            WorkloadClass::from_u8(r.u8()?).ok_or_else(|| Malformed("unknown workload".into()))?;
        let quant_pref = r.opt_quant()?;
        let backend_override = r.opt_string()?;
        let max_tokens = r.u32()?;
        let marking = r.marking()?;
        let prompt = r.string()?;
        r.finish()?;
        Ok(Self {
            purpose,
            system_prompt,
            workload_class,
            quant_pref,
            backend_override,
            max_tokens,
            marking,
            prompt,
        })
    }
}

// ---- response codec --------------------------------------------------------

const RESP_OK: u8 = 1;
const RESP_DENIED: u8 = 2;

impl InferenceResponse {
    /// Encode to canonical bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut o = Vec::new();
        match self {
            InferenceResponse::Ok(c) => {
                o.push(RESP_OK);
                put_str(&mut o, &c.text);
                put_str(&mut o, &c.model_id);
                o.push(c.locality.as_u8());
                o.push(c.quant.as_u8());
                put_u32(&mut o, c.first_token_ms);
                o.push(c.cache_hit as u8);
                put_u32(&mut o, c.batch_size);
                put_u32(&mut o, c.prompt_tokens);
                put_u32(&mut o, c.completion_tokens);
                put_u64(&mut o, c.audit_seq);
            }
            InferenceResponse::Denied { reason, audit_seq } => {
                o.push(RESP_DENIED);
                put_str(&mut o, reason);
                put_u64(&mut o, *audit_seq);
            }
        }
        o
    }
    /// Decode from bytes; fails closed on any defect.
    pub fn decode(b: &[u8]) -> Result<Self, Malformed> {
        let mut r = Reader::new(b);
        let resp = match r.u8()? {
            RESP_OK => {
                let text = r.string()?;
                let model_id = r.string()?;
                let locality =
                    Locality::from_u8(r.u8()?).ok_or_else(|| Malformed("bad locality".into()))?;
                let quant = Quant::from_u8(r.u8()?).ok_or_else(|| Malformed("bad quant".into()))?;
                let first_token_ms = r.u32()?;
                let cache_hit = r.flag()?;
                let batch_size = r.u32()?;
                let prompt_tokens = r.u32()?;
                let completion_tokens = r.u32()?;
                let audit_seq = r.u64()?;
                InferenceResponse::Ok(Completion {
                    text,
                    model_id,
                    locality,
                    quant,
                    first_token_ms,
                    cache_hit,
                    batch_size,
                    prompt_tokens,
                    completion_tokens,
                    audit_seq,
                })
            }
            RESP_DENIED => {
                let reason = r.string()?;
                let audit_seq = r.u64()?;
                InferenceResponse::Denied { reason, audit_seq }
            }
            _ => return Err(Malformed("unknown response tag".into())),
        };
        r.finish()?;
        Ok(resp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> InferenceRequest {
        InferenceRequest {
            purpose: "investigation".into(),
            system_prompt: "You are Mimir.".into(),
            workload_class: WorkloadClass::Balanced,
            quant_pref: Some(Quant::Gguf),
            backend_override: Some("llama-cpp/granite".into()),
            max_tokens: 16,
            marking: crate::marking::unclassified(),
            prompt: "who is assigned to case 42?".into(),
        }
    }

    fn compartmented() -> InferenceRequest {
        let mut req = request();
        req.marking = crate::marking::parse_marking("SECRET:ALPHA,BRAVO").unwrap();
        req
    }

    /// `req` encoded with its marking replaced by `marking_bytes`, verbatim.
    fn with_marking_bytes(req: &InferenceRequest, marking_bytes: &[u8]) -> Vec<u8> {
        let mut o = Vec::new();
        put_str(&mut o, &req.purpose);
        put_str(&mut o, &req.system_prompt);
        o.push(req.workload_class.as_u8());
        put_opt_quant(&mut o, req.quant_pref);
        put_opt_str(&mut o, &req.backend_override);
        put_u32(&mut o, req.max_tokens);
        o.extend_from_slice(marking_bytes);
        put_str(&mut o, &req.prompt);
        o
    }

    // [VLD-ANB-MIDGARD-0060] [AC-61.3]
    #[test]
    fn codec_round_trips_the_system_prompt() {
        let req = request();
        assert_eq!(InferenceRequest::decode(&req.encode()), Ok(req));

        // An empty system prompt (mimir-probe, the reference path) round-trips too.
        let mut bare = request();
        bare.system_prompt.clear();
        assert_eq!(InferenceRequest::decode(&bare.encode()), Ok(bare));
    }

    // [VLD-ANB-MIDGARD-0060] [AC-61.3]
    #[test]
    fn codec_refuses_a_legacy_frame_without_the_system_prompt() {
        // The pre-WP-61 layout: purpose, workload, quant, backend, budget, prompt.
        let req = request();
        let mut legacy = Vec::new();
        put_str(&mut legacy, &req.purpose);
        legacy.push(req.workload_class.as_u8());
        put_opt_quant(&mut legacy, req.quant_pref);
        put_opt_str(&mut legacy, &req.backend_override);
        put_u32(&mut legacy, req.max_tokens);
        put_str(&mut legacy, &req.prompt);
        assert!(InferenceRequest::decode(&legacy).is_err());

        // And the same with no options set, the shape every bridge sent.
        let mut legacy = Vec::new();
        put_str(&mut legacy, "investigation");
        legacy.push(WorkloadClass::Balanced.as_u8());
        put_opt_quant(&mut legacy, None);
        put_opt_str(&mut legacy, &None);
        put_u32(&mut legacy, 1024);
        put_str(&mut legacy, "a prompt");
        assert!(InferenceRequest::decode(&legacy).is_err());
    }

    // [VLD-ANB-MIDGARD-0034] [AC-65.1]
    #[test]
    fn codec_round_trips_the_marking_with_compartments() {
        let req = compartmented();
        assert_eq!(InferenceRequest::decode(&req.encode()), Ok(req.clone()));

        // Layout after the budget: u8 level, u32 count, then each compartment as a
        // length-prefixed string, in sorted order.
        let mut marking = vec![2u8];
        put_u32(&mut marking, 2);
        put_str(&mut marking, "ALPHA");
        put_str(&mut marking, "BRAVO");
        assert_eq!(with_marking_bytes(&req, &marking), req.encode());
    }

    // [VLD-ANB-MIDGARD-0034] [AC-65.1]
    #[test]
    fn codec_refuses_an_unknown_level_and_a_repeated_compartment() {
        let req = request();
        let mut unknown = vec![MAX_LEVEL.0 + 1];
        put_u32(&mut unknown, 0);
        assert!(InferenceRequest::decode(&with_marking_bytes(&req, &unknown)).is_err());

        let mut repeated = vec![2u8];
        put_u32(&mut repeated, 2);
        put_str(&mut repeated, "ALPHA");
        put_str(&mut repeated, "ALPHA");
        assert!(InferenceRequest::decode(&with_marking_bytes(&req, &repeated)).is_err());

        // Out of order is not canonical, and refused too.
        let mut unsorted = vec![2u8];
        put_u32(&mut unsorted, 2);
        put_str(&mut unsorted, "BRAVO");
        put_str(&mut unsorted, "ALPHA");
        assert!(InferenceRequest::decode(&with_marking_bytes(&req, &unsorted)).is_err());

        // A compartment that could break a ledger entry's fields is refused.
        let mut spaced = vec![2u8];
        put_u32(&mut spaced, 1);
        put_str(&mut spaced, "A completion_sha256=0");
        assert!(InferenceRequest::decode(&with_marking_bytes(&req, &spaced)).is_err());
    }

    // [VLD-ANB-MIDGARD-0034] [AC-65.1]
    #[test]
    fn codec_refuses_a_frame_without_the_marking() {
        // The WP-61 layout: the system prompt, but no marking. A consumer built
        // before this change is refused, never served as unmarked.
        let req = request();
        assert!(InferenceRequest::decode(&with_marking_bytes(&req, &[])).is_err());
        let req = compartmented();
        assert!(InferenceRequest::decode(&with_marking_bytes(&req, &[])).is_err());
    }
}
