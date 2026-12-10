//! The Identity & Access provider: a self-contained, offline IdP that (1) is the
//! mesh certificate authority — it certifies workload identities so PQ-mTLS peers
//! can authenticate each other — and (2) issues PQ-signed access tokens for
//! authenticated principals. [NFR-SEC-2] [NFR-PRV-1]
//!
//! The two jobs use **two keys** (AMN-CRY-020): the issuer (CA) key signs mesh
//! certificates and revocation lists, and a separate token key signs access tokens, so
//! a token-key compromise is not a mesh CA compromise and the token key can be rotated
//! on its own. Each token names its key by [`key_id`]; a verifier keeps the previous
//! token key beside the current one until the last token it signed has expired. An IdP
//! rebuilt from a single persisted key ([`Idp::from_key`]) still uses it for both, as a
//! state directory written before the split does, and says so in
//! [`Idp::token_key_is_separate`]. Every purpose is also domain-separated in what it
//! signs (`midgard-token-v3`, the certificate and CRL body tags).

use std::collections::BTreeSet;

use policy::Purpose;
use pq_mtls::{certify, CertTerms, IdentityCert, RevocationList, TrustAnchor, WorkloadIdentity};
use pqc_agility::backend::fips::provider as fips_provider;
use pqc_agility::{CryptoError, CryptoProvider, OsRng, Rng, SigId, SigningKey, VerifyingKey};

use crate::store::IdentityStore;
use crate::token::{key_id, sign_token, TokenClaims, TokenError, GATEWAY_AUDIENCE};

/// The IdP's signature algorithm (real ML-DSA-65 / FIPS 204).
pub const IDP_SIG_ALG: SigId = SigId::MlDsa65;

/// Errors from token issuance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IssueError {
    /// No such registered subject.
    UnknownSubject,
    /// The subject is not authorised for the requested purpose.
    PurposeNotAuthorised,
    /// Token construction/signing failed.
    Token(TokenError),
}

impl std::fmt::Display for IssueError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IssueError::UnknownSubject => write!(f, "unknown subject"),
            IssueError::PurposeNotAuthorised => write!(f, "purpose not authorised for subject"),
            IssueError::Token(e) => write!(f, "token error: {e}"),
        }
    }
}

impl std::error::Error for IssueError {}

/// A running IdP instance.
pub struct Idp {
    issuer_id: String,
    provider: CryptoProvider,
    /// The issuer (mesh CA) key: certificates and revocation lists.
    signing_key: SigningKey,
    verifying_key: VerifyingKey,
    /// The token key: access tokens only; `None` for an IdP rebuilt from a single
    /// key, whose issuer key then signs tokens too. (AMN-CRY-020)
    token_key: Option<(VerifyingKey, SigningKey)>,
    /// The audience minted tokens name. (AMN-CRY-020)
    audience: String,
    store: IdentityStore,
}

impl Idp {
    /// Generate a fresh IdP with a new ML-DSA issuer key. The RNG is injected so
    /// deployments can seed from `OsRng` and tests can be deterministic. Fails
    /// closed with a [`CryptoError`] if the signature algorithm is unavailable or
    /// keygen fails, rather than panicking at construction. [RT-50]
    pub fn generate(issuer_id: &str, rng: &mut dyn Rng) -> Result<Self, CryptoError> {
        let provider = fips_provider();
        let (verifying_key, signing_key) = provider.sig_for(IDP_SIG_ALG)?.keypair(rng)?;
        let token_key = provider.sig_for(IDP_SIG_ALG)?.keypair(rng)?;
        Ok(Self {
            issuer_id: issuer_id.to_string(),
            provider,
            signing_key,
            verifying_key,
            token_key: Some(token_key),
            audience: GATEWAY_AUDIENCE.to_string(),
            store: IdentityStore::new(),
        })
    }

    /// Rebuild an IdP from its persisted issuer (CA) keypair and its separate token
    /// keypair. Each pair is checked as [`Self::from_key`] checks one, and the two must
    /// differ. (AMN-CRY-020) [RC-29] [NFR-SEC-2]
    pub fn from_keys(
        issuer_id: &str,
        verifying_key: VerifyingKey,
        signing_key: SigningKey,
        token_verifying_key: VerifyingKey,
        token_signing_key: SigningKey,
    ) -> Result<Self, CryptoError> {
        if token_verifying_key == verifying_key {
            return Err(CryptoError::InvalidKey);
        }
        let mut idp = Self::from_key(issuer_id, verifying_key, signing_key)?;
        check_pair(&idp.provider, &token_verifying_key, &token_signing_key)?;
        idp.token_key = Some((token_verifying_key, token_signing_key));
        Ok(idp)
    }

    /// Rebuild an IdP from a persisted issuer keypair — the restart path, so a token
    /// or mesh certificate issued before a restart still verifies after it.
    ///
    /// Fails closed if either key is not the IdP's algorithm, or if the two keys do
    /// not belong together: a probe signature made with `signing_key` must verify under
    /// `verifying_key`, so a mismatched pair is refused here rather than surfacing
    /// later as every token being rejected. [RC-29] [NFR-SEC-2]
    pub fn from_key(
        issuer_id: &str,
        verifying_key: VerifyingKey,
        signing_key: SigningKey,
    ) -> Result<Self, CryptoError> {
        let provider = fips_provider();
        check_pair(&provider, &verifying_key, &signing_key)?;
        Ok(Self {
            issuer_id: issuer_id.to_string(),
            provider,
            token_key: None,
            signing_key,
            verifying_key,
            audience: GATEWAY_AUDIENCE.to_string(),
            store: IdentityStore::new(),
        })
    }

    /// Mint tokens for `audience` instead of [`GATEWAY_AUDIENCE`]. (AMN-CRY-020)
    pub fn with_audience(mut self, audience: &str) -> Self {
        self.audience = audience.to_string();
        self
    }

    /// The audience minted tokens name. (AMN-CRY-020)
    pub fn audience(&self) -> &str {
        &self.audience
    }

    /// Whether tokens are signed by a key of their own rather than the issuer (CA)
    /// key: false only for an IdP rebuilt from a single key. (AMN-CRY-020)
    pub fn token_key_is_separate(&self) -> bool {
        self.token_key.is_some()
    }

    /// The id minted tokens name their signing key by. (AMN-CRY-020)
    pub fn token_key_id(&self) -> String {
        key_id(self.verifying_key())
    }

    /// The token signing key: its own, or the issuer key for a single-key IdP.
    fn token_signing_key(&self) -> &SigningKey {
        self.token_key
            .as_ref()
            .map_or(&self.signing_key, |(_, sk)| sk)
    }

    /// The IdP's issuer id.
    pub fn issuer_id(&self) -> &str {
        &self.issuer_id
    }

    /// The crypto provider (shared with consumers verifying tokens/certs).
    pub fn provider(&self) -> &CryptoProvider {
        &self.provider
    }

    /// The token verifying key — distribute this to token verifiers (the offline
    /// analogue of a JWKS endpoint). Mesh certificates verify under
    /// [`Self::trust_anchor`], a different key unless the IdP was rebuilt from a single
    /// one. (AMN-CRY-020)
    pub fn verifying_key(&self) -> &VerifyingKey {
        self.token_key
            .as_ref()
            .map_or(&self.verifying_key, |(vk, _)| vk)
    }

    /// The issuer (mesh CA) verifying key, which certificates and revocation lists
    /// verify under. (AMN-CRY-020)
    pub fn ca_verifying_key(&self) -> &VerifyingKey {
        &self.verifying_key
    }

    /// The trust anchor for mesh cert verification.
    pub fn trust_anchor(&self) -> TrustAnchor {
        TrustAnchor::new(IDP_SIG_ALG, self.verifying_key.clone())
    }

    /// The identity directory (mutable, for provisioning).
    pub fn store_mut(&mut self) -> &mut IdentityStore {
        &mut self.store
    }

    /// The identity directory (read-only).
    pub fn store(&self) -> &IdentityStore {
        &self.store
    }

    /// Certify a workload identity under `terms`: the IdP signs the identity together
    /// with its serial, validity window and granted clearance, producing a certificate
    /// that chains to [`Idp::trust_anchor`], stops working when the window closes, and
    /// caps the clearance its holder can be authorised at. [MG-SEC-02] [MG-SEC-04]
    pub fn certify(
        &self,
        identity: &WorkloadIdentity,
        terms: CertTerms,
    ) -> Result<IdentityCert, TokenError> {
        certify(
            &self.provider,
            IDP_SIG_ALG,
            &self.signing_key,
            identity,
            terms,
        )
        .map_err(|_| TokenError::BadSignature)
    }

    /// Sign a revocation list: the only form in which verifiers accept revocations.
    /// `version` must be higher than any list issued before. The list is current over
    /// `[issued_at, next_update)`: verifiers refuse every peer once it is stale, so the
    /// issuer re-signs it before then (AMN-CRY-017). A version of zero, or a
    /// `next_update` not after `issued_at`, is refused. [MG-SEC-03]
    pub fn sign_crl(
        &self,
        version: u64,
        issued_at: u64,
        next_update: u64,
        revoked: BTreeSet<[u8; 32]>,
    ) -> Result<RevocationList, TokenError> {
        RevocationList::sign(
            &self.provider,
            IDP_SIG_ALG,
            &self.signing_key,
            version,
            issued_at,
            next_update,
            revoked,
        )
        .map_err(|_| TokenError::BadSignature)
    }

    /// Issue a token for a registered subject and a declared purpose, valid for
    /// `[now, now + ttl_secs)`. The subject must exist and be authorised for the
    /// purpose (deny-by-default).
    pub fn issue_token(
        &self,
        subject: &str,
        purpose: Purpose,
        now: u64,
        ttl_secs: u64,
    ) -> Result<Vec<u8>, IssueError> {
        let user = self.store.get(subject).ok_or(IssueError::UnknownSubject)?;
        self.mint_token(subject, user, purpose, now, ttl_secs)
    }

    /// Mint a PQ-signed token from an **explicitly supplied** user record — the seam
    /// used by the authenticator and the federation bridge, which resolve the
    /// principal's attributes from the durable directory or an upstream IdP rather
    /// than the in-memory store. The subject must be authorised for the purpose
    /// (deny-by-default). Each token gets a fresh random id from the OS RNG, the key a
    /// revocation is recorded under. [RC-29] [VLD-ANB-MIDGARD-0021]
    pub fn mint_token(
        &self,
        subject: &str,
        user: &crate::store::UserRecord,
        purpose: Purpose,
        now: u64,
        ttl_secs: u64,
    ) -> Result<Vec<u8>, IssueError> {
        self.mint_session_token(subject, user, purpose, now, ttl_secs, 0)
    }

    /// [`Self::mint_token`] carrying the subject's session `generation` from the
    /// directory, so the token is refused once a password change or a revoke-all
    /// raises it. (AMN-CRY-004) [RC-29]
    pub fn mint_session_token(
        &self,
        subject: &str,
        user: &crate::store::UserRecord,
        purpose: Purpose,
        now: u64,
        ttl_secs: u64,
        generation: u64,
    ) -> Result<Vec<u8>, IssueError> {
        if !user.purposes.contains(&purpose) {
            return Err(IssueError::PurposeNotAuthorised);
        }
        // A fresh random id per token, so one session can be revoked on its own.
        // [VLD-ANB-MIDGARD-0021]
        let mut token_id = [0u8; 16];
        OsRng.fill(&mut token_id);
        let claims = TokenClaims {
            issuer: self.issuer_id.clone(),
            audience: self.audience.clone(),
            key_id: self.token_key_id(),
            subject: subject.to_string(),
            roles: user.roles.clone(),
            level: user.clearance.level,
            compartments: user.clearance.compartments.clone(),
            purpose,
            issued_at: now,
            expires_at: now.saturating_add(ttl_secs),
            token_id,
            generation,
        };
        sign_token(
            &self.provider,
            IDP_SIG_ALG,
            self.token_signing_key(),
            &claims,
        )
        .map_err(IssueError::Token)
    }
}

/// Refuse a keypair that is not the IdP's algorithm or whose halves do not belong
/// together: a probe signature made with `signing_key` must verify under
/// `verifying_key`. [RC-29] [NFR-SEC-2]
fn check_pair(
    provider: &CryptoProvider,
    verifying_key: &VerifyingKey,
    signing_key: &SigningKey,
) -> Result<(), CryptoError> {
    for alg in [verifying_key.alg(), signing_key.alg()] {
        if alg != IDP_SIG_ALG {
            return Err(CryptoError::AlgorithmMismatch {
                expected: IDP_SIG_ALG.as_str(),
                got: alg.as_str(),
            });
        }
    }
    let scheme = provider.sig_for(IDP_SIG_ALG)?;
    let probe = b"midgard-idp/issuer-key-probe/v1";
    let signature = scheme.sign(signing_key, probe)?;
    scheme
        .verify(verifying_key, probe, &signature)
        .map_err(|_| CryptoError::InvalidKey)
}
