//! What a Heimdall signature covers: a purpose label, then the canonical bytes.
//! (AMN-CRY-031) [NFR-PQ-3] [FR-H-3]
//!
//! An observation and a picture delta were signed over their canonical bytes alone,
//! with the feed source's mesh identity key, the key that also signs PQ-mTLS
//! handshakes. They stayed apart only by accident of encoding (a format byte). Each
//! is now signed over its own purpose label, in the construction every other signed
//! artefact uses (`attest::accept::preimage`: the label's length as one byte, the
//! label, the body), so a signature made for one purpose is refused for every other:
//! an observation signature is not a picture-delta signature, neither is a release,
//! model or audit signature, and none begins like a handshake transcript (whose
//! context starts with `client-auth` or `server-auth`, never a length byte). The
//! labels are registered beside the others in `attest::accept`, which checks they are
//! all distinct.

/// The purpose label of a signed observation.
pub const OBSERVATION_LABEL: &[u8] = b"midgard-heimdall-observation-v1";
/// The purpose label of a signed picture delta.
pub const PICTURE_DELTA_LABEL: &[u8] = b"midgard-heimdall-picture-delta-v1";

/// `len(label) as u8 ‖ label ‖ body`: what is signed for `label`.
pub fn labelled(label: &[u8], body: &[u8]) -> Vec<u8> {
    debug_assert!(label.len() <= u8::MAX as usize);
    let mut o = Vec::with_capacity(1 + label.len() + body.len());
    o.push(label.len() as u8);
    o.extend_from_slice(label);
    o.extend_from_slice(body);
    o
}
