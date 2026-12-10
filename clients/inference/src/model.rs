//! On-device model loading with PQ-signature verification. A Tier-1 model is
//! loaded **only** if its ML-DSA signature verifies against the pinned Veldris key;
//! any mismatch fails closed and the model is refused.
//! `[NFR-PQ-3]` `[AC-C-10]`
//!
//! This is the same discipline the model-supply chain applies in the enclosure
//! (AC-MS-2), enforced again at the edge: a tampered or unsigned on-device model
//! never loads.
//!
//! ## What the signature covers (AMN-CRY-031)
//! The signature was over the bare SHA-256 of the model bytes: the model id was not
//! signed, so a validly signed model could be presented under any id, and an older
//! signed model was accepted. It now covers the model's **id**, its **release number**
//! and the digest, under the client-model purpose label
//! ([`CLIENT_MODEL_LABEL`], the construction `attest::accept` defines, registered there
//! as `CLIENT_MODEL`), so a signature made for anything else — a server model manifest,
//! an audit row, an authentication assertion — is refused. [`ModelFloor`] holds the
//! highest release loaded per id, so an older one is refused too.

use std::collections::BTreeMap;

use pqc_agility::hash::{ct_eq, sha256};
use pqc_agility::{CryptoProvider, Signature, SignatureScheme, SigningKey, VerifyingKey};

use crate::error::InferenceError;

/// The purpose label an on-device model signature is made under. (AMN-CRY-031)
pub const CLIENT_MODEL_LABEL: &[u8] = b"midgard-client-model-v1";

/// A candidate on-device model bundle: its id, release, raw bytes, and detached
/// signature.
#[derive(Debug, Clone)]
pub struct SignedModel<'a> {
    /// Stable model id (family/variant). Signed. (AMN-CRY-031)
    pub id: String,
    /// The model's release number, rising with every release of the id. Signed.
    /// (AMN-CRY-031)
    pub release: u64,
    /// The model bytes (weights/manifest) the signature covers, by digest.
    pub bytes: &'a [u8],
    /// The detached ML-DSA signature over [`model_signing_bytes`].
    pub signature: Signature,
}

/// A model whose signature verified — the only handle the runtime will load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedModel {
    /// The model id.
    pub id: String,
    /// The signed release number.
    pub release: u64,
    /// The verified SHA-256 digest of the model bytes.
    pub digest: [u8; 32],
}

/// What a model signature covers: under [`CLIENT_MODEL_LABEL`], the id
/// (length-prefixed), the release number and the digest of the bytes. (AMN-CRY-031)
pub fn model_signing_bytes(id: &str, release: u64, digest: &[u8; 32]) -> Vec<u8> {
    let mut body = Vec::with_capacity(4 + id.len() + 8 + 32);
    body.extend_from_slice(&(id.len() as u32).to_le_bytes());
    body.extend_from_slice(id.as_bytes());
    body.extend_from_slice(&release.to_le_bytes());
    body.extend_from_slice(digest);
    let mut o = Vec::with_capacity(1 + CLIENT_MODEL_LABEL.len() + body.len());
    o.push(CLIENT_MODEL_LABEL.len() as u8);
    o.extend_from_slice(CLIENT_MODEL_LABEL);
    o.extend_from_slice(&body);
    o
}

/// Sign model `bytes` as release `release` of `id` (the publisher's side; tests).
/// (AMN-CRY-031)
pub fn sign_model(
    scheme: &dyn SignatureScheme,
    signing_key: &SigningKey,
    id: &str,
    release: u64,
    bytes: &[u8],
) -> Result<Signature, InferenceError> {
    scheme
        .sign(
            signing_key,
            &model_signing_bytes(id, release, &sha256(bytes)),
        )
        .map_err(|_| InferenceError::SignatureBackendUnavailable)
}

/// Verify a model's PQ signature and return a loadable handle. Fails closed with
/// [`InferenceError::ModelSignatureInvalid`] on any mismatch — other bytes, another id
/// or release, another key, or a signature made for another purpose — and with
/// [`InferenceError::SignatureBackendUnavailable`] if the signature algorithm is not
/// enabled. It keeps no floor: a runtime loads through
/// [`verify_and_load_at_floor`]. `[AC-C-10]` (AMN-CRY-031)
pub fn verify_and_load(
    model: &SignedModel<'_>,
    verifying_key: &VerifyingKey,
    provider: &CryptoProvider,
) -> Result<VerifiedModel, InferenceError> {
    let scheme = provider
        .sig_for(verifying_key.alg())
        .map_err(|_| InferenceError::SignatureBackendUnavailable)?;
    let digest = sha256(model.bytes);
    scheme
        .verify(
            verifying_key,
            &model_signing_bytes(&model.id, model.release, &digest),
            &model.signature,
        )
        .map_err(|_| InferenceError::ModelSignatureInvalid)?;
    Ok(VerifiedModel {
        id: model.id.clone(),
        release: model.release,
        digest,
    })
}

/// [`verify_and_load`], then anti-rollback: an older release than `floor` holds for
/// the id, or the same release with other contents, is refused; otherwise the floor
/// rises to it. The floor is checked only after the signature holds. (AMN-CRY-031)
/// `[AC-C-10]`
pub fn verify_and_load_at_floor(
    model: &SignedModel<'_>,
    verifying_key: &VerifyingKey,
    provider: &CryptoProvider,
    floor: &mut ModelFloor,
) -> Result<VerifiedModel, InferenceError> {
    let verified = verify_and_load(model, verifying_key, provider)?;
    floor.admit(&verified)?;
    Ok(verified)
}

/// The highest release loaded per model id, and its digest. Persisting it is the
/// caller's (the client's encrypted store), through [`ModelFloor::entries`] and
/// [`ModelFloor::from_entries`]. (AMN-CRY-031)
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelFloor {
    marks: BTreeMap<String, (u64, [u8; 32])>,
}

impl ModelFloor {
    /// An empty floor.
    pub fn new() -> Self {
        Self::default()
    }

    /// A floor restored from [`entries`](Self::entries).
    pub fn from_entries(entries: impl IntoIterator<Item = (String, u64, [u8; 32])>) -> Self {
        Self {
            marks: entries
                .into_iter()
                .map(|(id, release, digest)| (id, (release, digest)))
                .collect(),
        }
    }

    /// Every id's highest release and digest, for the caller to persist.
    pub fn entries(&self) -> impl Iterator<Item = (&str, u64, &[u8; 32])> {
        self.marks.iter().map(|(id, (r, d))| (id.as_str(), *r, d))
    }

    /// Admit a verified model: refuse an older release, or the same release with
    /// other contents; otherwise raise the floor.
    pub fn admit(&mut self, model: &VerifiedModel) -> Result<(), InferenceError> {
        if let Some((release, digest)) = self.marks.get(&model.id) {
            let same = model.release == *release && ct_eq(&model.digest, digest);
            if model.release < *release || (model.release == *release && !same) {
                return Err(InferenceError::ModelRollback {
                    id: model.id.clone(),
                    offered: model.release,
                    floor: *release,
                });
            }
        }
        self.marks
            .insert(model.id.clone(), (model.release, model.digest));
        Ok(())
    }
}
