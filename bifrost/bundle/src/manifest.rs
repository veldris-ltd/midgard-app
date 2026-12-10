//! The bundle manifest: the signed table of contents of an offline release bundle.
//! It lists, for every contained artefact, the identity and the payload/SBOM
//! digests — so the bundle signature commits to *exactly* which artefacts (and
//! which bytes) travel across the air gap. [FR-B-5]
//!
//! ## Sequence (anti-rollback)
//! A manifest carries a signed, monotonic **sequence** (by default the issue time in
//! seconds, `mg-bundle pack --sequence`), so an importer keeping a floor refuses a
//! bundle older than one it already imported (AMN-CRY-007). A sequenced manifest
//! encodes as
//!
//! ```text
//! u32 0xFFFFFFFF ‖ u8 2 ‖ u64 LE sequence ‖ <the unsequenced encoding>
//! ```
//!
//! The marker can never begin an unsequenced manifest — a bundle id 4 GiB long is far
//! past [`MAX_MANIFEST`] — so the two encodings never collide under the one bundle
//! signing domain, and every bundle signed before the sequence existed (sequence 0)
//! keeps its exact bytes and still verifies.

use bifrost_artefact::SignedArtefact;

use crate::error::BundleError;

/// The largest bundle manifest a reader takes in before its signature has been checked.
/// [MG-SEC-14]
pub const MAX_MANIFEST: usize = 16 * 1024 * 1024;

/// The first four bytes of a sequenced manifest. (AMN-CRY-007)
const SEQUENCED: [u8; 4] = [0xff; 4];
/// The encoding version a sequenced manifest names after [`SEQUENCED`].
const SEQUENCED_VERSION: u8 = 2;

/// One entry in a bundle: the identity + digests of a contained artefact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleEntry {
    /// Artefact id.
    pub id: String,
    /// Artefact version.
    pub version: String,
    /// Component kind (e.g. `service`, `client`, `model-bundle`).
    pub component: String,
    /// SHA-256 of the artefact payload.
    pub payload_sha256: [u8; 32],
    /// SHA-256 of the artefact SBOM.
    pub sbom_sha256: [u8; 32],
}

impl BundleEntry {
    /// Derive the entry that describes a signed artefact.
    pub fn of(artefact: &SignedArtefact) -> Self {
        Self {
            id: artefact.manifest.id.clone(),
            version: artefact.manifest.version.clone(),
            component: artefact.manifest.component.clone(),
            payload_sha256: artefact.manifest.payload_sha256,
            sbom_sha256: artefact.manifest.sbom_sha256,
        }
    }
}

/// The signed table of contents of an offline bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleManifest {
    /// Stable bundle id.
    pub bundle_id: String,
    /// A caller-supplied provenance label (e.g. a release tag). No clock is read —
    /// the suite forbids ambient time — so the label is passed in and signed as-is.
    pub label: String,
    /// The contained artefacts, in order.
    pub entries: Vec<BundleEntry>,
    /// The signed, monotonic sequence an importer's floor orders bundles by; 0 for a
    /// bundle signed before the sequence existed. (AMN-CRY-007) [AC-B-3]
    pub sequence: u64,
}

impl BundleManifest {
    /// Canonical byte encoding signed by the release key (hand-rolled, no serde).
    pub fn encode(&self) -> Vec<u8> {
        let mut o = Vec::new();
        if self.sequence != 0 {
            o.extend_from_slice(&SEQUENCED);
            o.push(SEQUENCED_VERSION);
            o.extend_from_slice(&self.sequence.to_le_bytes());
        }
        let put_str = |o: &mut Vec<u8>, s: &str| {
            o.extend_from_slice(&(s.len() as u32).to_le_bytes());
            o.extend_from_slice(s.as_bytes());
        };
        put_str(&mut o, &self.bundle_id);
        put_str(&mut o, &self.label);
        o.extend_from_slice(&(self.entries.len() as u32).to_le_bytes());
        for e in &self.entries {
            put_str(&mut o, &e.id);
            put_str(&mut o, &e.version);
            put_str(&mut o, &e.component);
            o.extend_from_slice(&e.payload_sha256);
            o.extend_from_slice(&e.sbom_sha256);
        }
        o
    }
}

impl BundleManifest {
    /// Decode a manifest from exactly the bytes [`encode`](Self::encode) writes. Call it
    /// only on bytes whose bundle signature has verified: the signature is checked over
    /// these raw bytes, and only then are they decoded. Strict: every byte belongs to a
    /// field, and the result re-encodes to the same bytes. [MG-SEC-14]
    pub fn decode(raw: &[u8]) -> Result<Self, BundleError> {
        let mut r = Frame { b: raw, p: 0 };
        let sequence = r.sequence()?;
        let bundle_id = r.string()?;
        let label = r.string()?;
        let count = r.u32()?;
        let mut entries = Vec::new();
        for _ in 0..count {
            entries.push(BundleEntry {
                id: r.string()?,
                version: r.string()?,
                component: r.string()?,
                payload_sha256: r.digest()?,
                sbom_sha256: r.digest()?,
            });
        }
        let manifest = Self {
            bundle_id,
            label,
            entries,
            sequence,
        };
        if manifest.encode() != raw {
            return Err(BundleError::Io("malformed bundle manifest".into()));
        }
        Ok(manifest)
    }
}

/// How many bytes the manifest at the start of `b` occupies, following only its length
/// prefixes — the framing a reader needs to find the bytes a bundle signature covers
/// without decoding any of them. At most [`MAX_MANIFEST`] bytes. [MG-SEC-14]
pub(crate) fn manifest_extent(b: &[u8]) -> Result<usize, BundleError> {
    let mut r = Frame {
        b: &b[..b.len().min(MAX_MANIFEST)],
        p: 0,
    };
    // A sequence header is framed, not read: its version and value are the decoder's to
    // judge, after the signature over them has held. (AMN-CRY-007)
    if r.b.get(..4) == Some(&SEQUENCED[..]) {
        r.take(4 + 1 + 8)?;
    }
    r.field()?; // bundle id
    r.field()?; // label
    for _ in 0..r.u32()? {
        for _ in 0..3 {
            r.field()?; // id, version, component
        }
        r.take(64)?; // payload and SBOM digests
    }
    Ok(r.p)
}

/// A position in a byte slice, every step bounds-checked.
struct Frame<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> Frame<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], BundleError> {
        let end = self
            .p
            .checked_add(n)
            .filter(|&e| e <= self.b.len())
            .ok_or_else(|| {
                BundleError::Io("truncated bundle (the manifest is truncated or oversized)".into())
            })?;
        let s = &self.b[self.p..end];
        self.p = end;
        Ok(s)
    }

    fn u32(&mut self) -> Result<usize, BundleError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    }

    fn field(&mut self) -> Result<&'a [u8], BundleError> {
        let n = self.u32()?;
        self.take(n)
    }

    /// The sequence header, if the manifest starts with one, else 0 (and nothing is
    /// consumed). A marker followed by another version, or by sequence 0, is malformed:
    /// sequence 0 has exactly one encoding. (AMN-CRY-007)
    fn sequence(&mut self) -> Result<u64, BundleError> {
        if self.b.get(self.p..self.p + 4) != Some(&SEQUENCED[..]) {
            return Ok(0);
        }
        self.take(4)?;
        if self.take(1)?[0] != SEQUENCED_VERSION {
            return Err(BundleError::Io(
                "unsupported bundle manifest version".into(),
            ));
        }
        let sequence = u64::from_le_bytes(self.take(8)?.try_into().expect("8 bytes"));
        if sequence == 0 {
            return Err(BundleError::Io("malformed bundle manifest".into()));
        }
        Ok(sequence)
    }

    fn string(&mut self) -> Result<String, BundleError> {
        String::from_utf8(self.field()?.to_vec())
            .map_err(|_| BundleError::Io("malformed bundle manifest".into()))
    }

    fn digest(&mut self) -> Result<[u8; 32], BundleError> {
        Ok(<[u8; 32]>::try_from(self.take(32)?).expect("32 bytes"))
    }
}
