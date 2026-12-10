//! Credentials by reference, never by value. A connector holds only a
//! [`CredentialRef`]; the secret bytes are resolved at sync time from the KMS
//! (unsealed from an at-rest blob) and never persisted in the connector or the
//! dataset. This is the SAD §11 `Source → Connector` control: the connector runs
//! sandboxed and the credential comes from the KMS. [FR-F-2] [NFR-PQ-2]
//!
//! A credential is sealed with [`seal_credential`] (what `mg-admin forge
//! seal-credential` runs) and unsealed with [`unseal_credential`], both binding the
//! reference's name under a domain of their own, so a blob sealed for one reference,
//! or any other blob sealed under the same custody root, does not unseal as another
//! credential. Resolved bytes live in a [`Secret`], which is zeroised on drop and
//! cannot be cloned. (AMN-CRY-006) (AMN-CRY-029) [NFR-SEC-1]

use kms::{Kms, KmsError, SealedBlob, TrustRoot};
use pqc_agility::{Rng, SecretBytes};
use std::collections::BTreeMap;

use crate::error::ConnectorError;

/// A stable, non-secret handle naming a credential (e.g. `pg://sales-ro`). What it
/// refers to is resolved out-of-band; the ref itself is safe to log.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct CredentialRef(pub String);

impl CredentialRef {
    /// Construct a credential reference.
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }
}

/// Resolved secret material. Its `Debug` is redacted so a secret never lands in a
/// log line or error message by accident; its bytes are zeroised when it is dropped,
/// and it is deliberately not `Clone`, so no copy outlives the one use it was
/// resolved for. (AMN-CRY-029) [NFR-SEC-1]
pub struct Secret(SecretBytes);

impl Secret {
    /// Wrap resolved bytes. The buffer is taken over, not copied.
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(SecretBytes::new(bytes))
    }
    /// Borrow the secret bytes (use at the point of authentication only).
    pub fn expose(&self) -> &[u8] {
        self.0.expose()
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Secret(<{} bytes redacted>)", self.0.len())
    }
}

/// The AAD domain a connector credential is sealed under, ahead of its reference's
/// name: a custody root also seals datasets and journals, and none of those unseals
/// as a credential.
pub const CREDENTIAL_AAD_DOMAIN: &[u8] = b"midgard-forge-credential-v1:";

fn credential_aad(cref: &CredentialRef) -> Vec<u8> {
    [CREDENTIAL_AAD_DOMAIN, cref.0.as_bytes()].concat()
}

/// Seal a credential's value for `cref` under `kms`'s trust root. Only the root's
/// public key is used, so an operator can seal for a worker without unlocking it.
/// (AMN-CRY-006) [NFR-PQ-2]
pub fn seal_credential<R: TrustRoot>(
    kms: &Kms<R>,
    cref: &CredentialRef,
    value: &[u8],
    rng: &mut dyn Rng,
) -> Result<SealedBlob, KmsError> {
    kms.seal(&credential_aad(cref), value, rng)
}

/// Unseal what [`seal_credential`] sealed for `cref`; fails closed on any other
/// reference, root or blob. (AMN-CRY-006) [NFR-PQ-2]
pub fn unseal_credential<R: TrustRoot>(
    kms: &Kms<R>,
    cref: &CredentialRef,
    blob: &SealedBlob,
) -> Result<Secret, ConnectorError> {
    kms.unseal(&credential_aad(cref), blob)
        .map(Secret::new)
        .map_err(|e| ConnectorError::secret(&cref.0, format!("unseal failed: {e:?}")))
}

/// Resolves a [`CredentialRef`] to [`Secret`] material at sync time.
pub trait CredentialResolver {
    /// Resolve a credential, or fail if it is unknown / cannot be unsealed.
    fn resolve(&self, cref: &CredentialRef) -> Result<Secret, ConnectorError>;
}

/// A resolver for connectors that need no credential (offline files, in-memory
/// fixtures). Any resolve attempt fails, so declaring a credential you don't wire
/// up is caught rather than silently ignored.
pub struct NoCredentials;

impl CredentialResolver for NoCredentials {
    fn resolve(&self, cref: &CredentialRef) -> Result<Secret, ConnectorError> {
        Err(ConnectorError::secret(&cref.0, "no credentials configured"))
    }
}

/// A KMS-backed resolver: credentials are held **sealed at rest** and unsealed on
/// demand through the trust root. The plaintext exists only transiently inside
/// [`resolve`]. [NFR-PQ-2]
pub struct KmsCredentialResolver<'a, R: TrustRoot> {
    kms: &'a Kms<R>,
    sealed: BTreeMap<CredentialRef, SealedBlob>,
}

impl<'a, R: TrustRoot> KmsCredentialResolver<'a, R> {
    /// A resolver over a KMS with no credentials yet.
    pub fn new(kms: &'a Kms<R>) -> Self {
        Self {
            kms,
            sealed: BTreeMap::new(),
        }
    }

    /// Register a credential [`seal_credential`] sealed for `cref`. The AAD binds the
    /// seal to the reference name, so a blob cannot be swapped between refs.
    pub fn insert_sealed(&mut self, cref: CredentialRef, sealed: SealedBlob) {
        self.sealed.insert(cref, sealed);
    }
}

impl<'a, R: TrustRoot> CredentialResolver for KmsCredentialResolver<'a, R> {
    fn resolve(&self, cref: &CredentialRef) -> Result<Secret, ConnectorError> {
        let blob = self
            .sealed
            .get(cref)
            .ok_or_else(|| ConnectorError::secret(&cref.0, "unknown credential"))?;
        unseal_credential(self.kms, cref, blob)
    }
}
