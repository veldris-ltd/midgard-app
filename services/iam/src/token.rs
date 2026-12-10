//! PQ-signed access tokens. A token is a canonical claims blob plus an ML-DSA
//! signature over a domain-separated preimage — the post-quantum analogue of a
//! signed JWT, but self-contained (no JOSE, no external libs). Verification is
//! fully offline: it needs only the issuer's verifying key. [NFR-SEC-2] [NFR-PRV-1]
//!
//! Every token carries a random 128-bit id, so one session can be revoked without
//! touching any other: a consumer that keeps a deny list (see
//! [`crate::revocation::RevocationList`]) refuses a revoked id after the signature
//! and window checks pass. [VLD-ANB-MIDGARD-0021]
//!
//! Every token also names its **audience** (the service it is for) and the **key id**
//! of the key that signed it, and carries the subject's **session generation**.
//! [`verify_token_for`] is what a service uses: it picks the verifying key by key id
//! from the set it trusts (so a rotated-out key keeps verifying until its tokens
//! expire), and refuses a token whose issuer or audience is not the one it expects
//! (AMN-CRY-020). A verifier that holds the directory refuses a token whose generation
//! is below the subject's current one, so a password change or an administrator's
//! revoke-all ends every earlier session (AMN-CRY-004). [NFR-SEC-2] [RC-29]

use std::collections::BTreeSet;

use policy::{ClassificationLevel, Clearance, Compartment, Purpose, Role, Subject, SubjectId};
use pqc_agility::{CryptoProvider, SigId, Signature, SigningKey, VerifyingKey};

/// Domain separator so a token signature can never be confused with any other
/// ML-DSA signature the platform produces (certs, artefacts, audit entries). It is
/// in the signed preimage, so a token minted under an earlier format (v1 carried no
/// token id) can never verify under this one. [VLD-ANB-MIDGARD-0021] Version 3 adds
/// the audience, key id and session generation (AMN-CRY-020, AMN-CRY-004).
const TOKEN_DOMAIN: &[u8] = b"midgard-token-v3";

/// The audience a login token is minted for: the enclosure's HTTP edge. A token minted
/// for any other audience is refused there. (AMN-CRY-020) [NFR-SEC-2]
pub const GATEWAY_AUDIENCE: &str = "midgard-gateway";

/// The asserted claims. Times are Unix seconds; the clock is injected so signing
/// and verification are deterministic and testable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenClaims {
    /// Issuing IdP id.
    pub issuer: String,
    /// The service this token is for; a verifier refuses any other. (AMN-CRY-020)
    pub audience: String,
    /// The id of the key that signed this token ([`key_id`]), so a verifier holding
    /// an old and a new key during a rotation picks the right one. (AMN-CRY-020)
    pub key_id: String,
    /// The authenticated principal (user or workload).
    pub subject: String,
    /// Roles granted to the subject.
    pub roles: BTreeSet<Role>,
    /// Clearance level.
    pub level: ClassificationLevel,
    /// Held compartments.
    pub compartments: BTreeSet<Compartment>,
    /// The purpose this token authorises.
    pub purpose: Purpose,
    /// Issued-at (Unix seconds).
    pub issued_at: u64,
    /// Expiry (Unix seconds, exclusive).
    pub expires_at: u64,
    /// A random id naming this one token, the key a revocation is recorded under.
    /// [VLD-ANB-MIDGARD-0021]
    pub token_id: [u8; 16],
    /// The subject's session generation when the token was minted. A verifier that
    /// holds the directory refuses a token below the subject's current generation,
    /// which a password change or a revoke-all raises. (AMN-CRY-004)
    pub generation: u64,
}

impl TokenClaims {
    /// Project the claims into a policy [`Subject`] for authorization decisions.
    pub fn to_subject(&self) -> Subject {
        let mut purposes = BTreeSet::new();
        purposes.insert(self.purpose.clone());
        Subject {
            id: SubjectId(self.subject.clone()),
            roles: self.roles.clone(),
            clearance: Clearance {
                level: self.level,
                compartments: self.compartments.clone(),
            },
            purposes,
        }
    }

    /// The token id as lowercase hex, for logs and audit rows. It names the token
    /// without being a credential: the signature is what authenticates.
    pub fn token_id_hex(&self) -> String {
        use std::fmt::Write as _;
        self.token_id
            .iter()
            .fold(String::with_capacity(32), |mut s, b| {
                let _ = write!(s, "{b:02x}");
                s
            })
    }
}

/// Token errors — every variant is a fail-closed denial.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenError {
    /// The token bytes could not be parsed.
    Malformed,
    /// The signature algorithm is unknown/unavailable.
    UnknownAlg,
    /// The signature did not verify against the issuer key.
    BadSignature,
    /// `now` is before `issued_at`.
    NotYetValid,
    /// `now` is at or after `expires_at`.
    Expired,
    /// The token's key id names no key this verifier trusts. (AMN-CRY-020)
    UnknownKey,
    /// The token was issued by another issuer than the one expected. (AMN-CRY-020)
    WrongIssuer,
    /// The token was minted for another audience. (AMN-CRY-020)
    WrongAudience,
}

impl std::fmt::Display for TokenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TokenError::Malformed => write!(f, "malformed token"),
            TokenError::UnknownAlg => write!(f, "unknown signature algorithm"),
            TokenError::BadSignature => write!(f, "token signature invalid"),
            TokenError::NotYetValid => write!(f, "token not yet valid"),
            TokenError::Expired => write!(f, "token expired"),
            TokenError::UnknownKey => write!(f, "token signed by an unknown key"),
            TokenError::WrongIssuer => write!(f, "token from another issuer"),
            TokenError::WrongAudience => write!(f, "token for another audience"),
        }
    }
}

impl std::error::Error for TokenError {}

// ---- canonical codec (local, minimal) -------------------------------------

fn put_u32(o: &mut Vec<u8>, v: u32) {
    o.extend_from_slice(&v.to_le_bytes());
}
fn put_u64(o: &mut Vec<u8>, v: u64) {
    o.extend_from_slice(&v.to_le_bytes());
}
fn put_str(o: &mut Vec<u8>, s: &str) {
    put_u32(o, s.len() as u32);
    o.extend_from_slice(s.as_bytes());
}

struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], TokenError> {
        let end = self.pos.checked_add(n).ok_or(TokenError::Malformed)?;
        if end > self.b.len() {
            return Err(TokenError::Malformed);
        }
        let s = &self.b[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, TokenError> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, TokenError> {
        let s = self.take(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn u64(&mut self) -> Result<u64, TokenError> {
        let s = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(s);
        Ok(u64::from_le_bytes(a))
    }
    fn bytes(&mut self) -> Result<Vec<u8>, TokenError> {
        let n = self.u32()? as usize;
        Ok(self.take(n)?.to_vec())
    }
    fn string(&mut self) -> Result<String, TokenError> {
        String::from_utf8(self.bytes()?).map_err(|_| TokenError::Malformed)
    }
}

/// Canonical claims encoding (BTreeSets iterate in sorted order → deterministic).
fn encode_claims(c: &TokenClaims) -> Vec<u8> {
    let mut o = Vec::new();
    put_str(&mut o, &c.issuer);
    put_str(&mut o, &c.audience);
    put_str(&mut o, &c.key_id);
    put_str(&mut o, &c.subject);
    put_u32(&mut o, c.roles.len() as u32);
    for r in &c.roles {
        put_str(&mut o, &r.0);
    }
    o.push(c.level.0);
    put_u32(&mut o, c.compartments.len() as u32);
    for cm in &c.compartments {
        put_str(&mut o, &cm.0);
    }
    put_str(&mut o, &c.purpose.0);
    put_u64(&mut o, c.issued_at);
    put_u64(&mut o, c.expires_at);
    o.extend_from_slice(&c.token_id);
    put_u64(&mut o, c.generation);
    o
}

fn decode_claims(b: &[u8]) -> Result<TokenClaims, TokenError> {
    let mut r = Reader { b, pos: 0 };
    let issuer = r.string()?;
    let audience = r.string()?;
    let key_id = r.string()?;
    let subject = r.string()?;
    let nr = r.u32()? as usize;
    let mut roles = BTreeSet::new();
    for _ in 0..nr {
        roles.insert(Role(r.string()?));
    }
    let level = ClassificationLevel(r.u8()?);
    let nc = r.u32()? as usize;
    let mut compartments = BTreeSet::new();
    for _ in 0..nc {
        compartments.insert(Compartment(r.string()?));
    }
    let purpose = Purpose(r.string()?);
    let issued_at = r.u64()?;
    let expires_at = r.u64()?;
    let mut token_id = [0u8; 16];
    token_id.copy_from_slice(r.take(16)?);
    let generation = r.u64()?;
    if r.pos != r.b.len() {
        return Err(TokenError::Malformed);
    }
    Ok(TokenClaims {
        issuer,
        audience,
        key_id,
        subject,
        roles,
        level,
        compartments,
        purpose,
        issued_at,
        expires_at,
        token_id,
        generation,
    })
}

fn preimage(claims_blob: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(TOKEN_DOMAIN.len() + claims_blob.len());
    v.extend_from_slice(TOKEN_DOMAIN);
    v.extend_from_slice(claims_blob);
    v
}

/// Sign `claims` into token bytes: `claims_blob ‖ sig_alg ‖ signature`.
pub fn sign_token(
    provider: &CryptoProvider,
    alg: SigId,
    signing_key: &SigningKey,
    claims: &TokenClaims,
) -> Result<Vec<u8>, TokenError> {
    let blob = encode_claims(claims);
    let scheme = provider.sig_for(alg).map_err(|_| TokenError::UnknownAlg)?;
    let sig = scheme
        .sign(signing_key, &preimage(&blob))
        .map_err(|_| TokenError::BadSignature)?;
    let mut o = Vec::new();
    put_u32(&mut o, blob.len() as u32);
    o.extend_from_slice(&blob);
    o.push(alg.as_u8());
    put_u32(&mut o, sig.as_bytes().len() as u32);
    o.extend_from_slice(sig.as_bytes());
    Ok(o)
}

/// The id of a token verifying key: the first 8 bytes of SHA-256 over its algorithm
/// and key bytes, in hex. A token names the key that signed it by this id.
/// (AMN-CRY-020)
pub fn key_id(vk: &VerifyingKey) -> String {
    let mut m = vec![vk.alg().as_u8()];
    m.extend_from_slice(vk.as_bytes());
    use std::fmt::Write as _;
    pqc_agility::hash::sha256(&m)[..8]
        .iter()
        .fold(String::with_capacity(16), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// Split token bytes into the claims blob, the algorithm and the signature.
fn split(bytes: &[u8]) -> Result<(Vec<u8>, SigId, Vec<u8>), TokenError> {
    let mut r = Reader { b: bytes, pos: 0 };
    let blob = r.bytes()?;
    let alg = SigId::from_u8(r.u8()?).ok_or(TokenError::UnknownAlg)?;
    let sig_bytes = r.bytes()?;
    if r.pos != r.b.len() {
        return Err(TokenError::Malformed);
    }
    Ok((blob, alg, sig_bytes))
}

/// Check the signature over `blob` under `vk`.
fn check_signature(
    provider: &CryptoProvider,
    vk: &VerifyingKey,
    blob: &[u8],
    alg: SigId,
    sig_bytes: Vec<u8>,
) -> Result<(), TokenError> {
    if alg != vk.alg() {
        return Err(TokenError::BadSignature);
    }
    let scheme = provider.sig_for(alg).map_err(|_| TokenError::UnknownAlg)?;
    let sig = Signature::new(alg, sig_bytes);
    scheme
        .verify(vk, &preimage(blob), &sig)
        .map_err(|_| TokenError::BadSignature)
}

/// The validity window: `[issued_at, expires_at)`.
fn check_window(claims: &TokenClaims, now: u64) -> Result<(), TokenError> {
    if now < claims.issued_at {
        return Err(TokenError::NotYetValid);
    }
    if now >= claims.expires_at {
        return Err(TokenError::Expired);
    }
    Ok(())
}

/// Verify token bytes against the issuer's verifying key at time `now`. Checks
/// signature first, then the validity window. Fails closed on any defect. It checks
/// neither issuer nor audience: a service verifies with [`verify_token_for`].
pub fn verify_token(
    provider: &CryptoProvider,
    issuer_vk: &VerifyingKey,
    bytes: &[u8],
    now: u64,
) -> Result<TokenClaims, TokenError> {
    let (blob, alg, sig_bytes) = split(bytes)?;
    check_signature(provider, issuer_vk, &blob, alg, sig_bytes)?;
    let claims = decode_claims(&blob)?;
    check_window(&claims, now)?;
    Ok(claims)
}

/// What a service expects of the tokens it accepts. (AMN-CRY-020) [NFR-SEC-2]
#[derive(Debug, Clone, Copy)]
pub struct TokenExpectations<'a> {
    /// The verifying keys trusted, current and, during a rotation, the previous one.
    pub keys: &'a [VerifyingKey],
    /// The issuer id the token must name.
    pub issuer: &'a str,
    /// The audience the token must name: this service.
    pub audience: &'a str,
}

/// Verify token bytes as the service described by `expect` at time `now`: the key is
/// the trusted one whose [`key_id`] the token names, the signature must verify under
/// it, and then the issuer, the audience and the validity window are checked. Each
/// failure is its own fail-closed [`TokenError`]. (AMN-CRY-020) [NFR-SEC-2]
pub fn verify_token_for(
    provider: &CryptoProvider,
    expect: &TokenExpectations<'_>,
    bytes: &[u8],
    now: u64,
) -> Result<TokenClaims, TokenError> {
    let (blob, alg, sig_bytes) = split(bytes)?;
    // The key id is read before the signature is checked only to choose the key; the
    // signature then covers it, so a token cannot name another key than its signer.
    let named = decode_claims(&blob)?.key_id;
    let vk = expect
        .keys
        .iter()
        .find(|vk| key_id(vk) == named)
        .ok_or(TokenError::UnknownKey)?;
    check_signature(provider, vk, &blob, alg, sig_bytes)?;
    let claims = decode_claims(&blob)?;
    if claims.issuer != expect.issuer {
        return Err(TokenError::WrongIssuer);
    }
    if claims.audience != expect.audience {
        return Err(TokenError::WrongAudience);
    }
    check_window(&claims, now)?;
    Ok(claims)
}
