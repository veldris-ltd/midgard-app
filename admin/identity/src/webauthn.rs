//! Key-signature assertion verification for admin sign-in and step-up — a
//! challenge/assertion gate in the style of the client keystore's ([FR-C-9]/[AC-C-9]),
//! applied to the admin control panel. A relying party issues a random
//! [`AdminChallenge`]; the authenticator answers it by signing the nonce, the purpose
//! and the relying party's identity with a credential key that has **no accessor**;
//! the gate ([`verify_admin_assertion`]) verifies the signature against the registered
//! public key. There is no way to produce a valid assertion without the credential
//! secret, so an admin session cannot be forged. [RC-30]
//!
//! It is **not WebAuthn** (the module keeps its old name): there is no browser origin,
//! no relying-party id hash and no signature counter, and the key is a software
//! keystore file, so it is not phishing resistant. What it does bind is the
//! **verifier**: the identity of the gateway that issued the challenge (its issuer key
//! id). An assertion signed for one gateway is refused by any other, so a mistaken or
//! hostile gateway cannot relay an administrator's answer to the real one unless the
//! client signs whatever verifier it is told; `mg-admin --gateway-id` pins it.
//! (AMN-CRY-027)

use pqc_agility::{CryptoProvider, Rng, SigId, Signature, VerifyingKey};

use crate::error::IdentityError;

/// The passkey signature algorithm (real ML-DSA-65 / FIPS 204).
pub const PASSKEY_SIG_ALG: SigId = SigId::MlDsa65;

/// A random challenge the relying party asks the authenticator to sign. The nonce
/// binds an assertion to this one attempt (anti-replay), and the purpose to the one
/// operation it was issued for, so an assertion answering a challenge for one
/// operation does not verify for another. [RC-30] [VLD-ANB-MIDGARD-0020]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminChallenge {
    /// 32-byte random challenge.
    pub nonce: [u8; 32],
    /// What the answer may be used for, signed with the nonce; empty for a challenge
    /// issued for no one operation.
    pub purpose: String,
    /// The identity of the relying party that issued it, signed with the nonce, so an
    /// answer for one gateway is refused by another; empty for none. (AMN-CRY-027)
    pub verifier: String,
}

impl AdminChallenge {
    /// A challenge over a fixed nonce, for no one operation.
    pub fn new(nonce: [u8; 32]) -> Self {
        Self {
            nonce,
            purpose: String::new(),
            verifier: String::new(),
        }
    }
    /// A freshly-sampled challenge, for no one operation.
    pub fn sample(rng: &mut dyn Rng) -> Self {
        let mut nonce = [0u8; 32];
        rng.fill(&mut nonce);
        Self::new(nonce)
    }
    /// This challenge, issued for `purpose` only. [VLD-ANB-MIDGARD-0020]
    pub fn for_purpose(mut self, purpose: &str) -> Self {
        self.purpose = purpose.to_string();
        self
    }
    /// This challenge, issued by the relying party `verifier` and answerable for it
    /// alone. (AMN-CRY-027)
    pub fn for_verifier(mut self, verifier: &str) -> Self {
        self.verifier = verifier.to_string();
        self
    }
}

/// The public half of an enrolled passkey — safe to store. Carries no secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredPasskey {
    /// Stable credential id.
    pub credential_id: String,
    /// The passkey's public key (verifies assertions).
    pub public_key: VerifyingKey,
}

/// The proof an admin authenticated: a signature over the challenge nonce, the
/// user-verification flag, the purpose and the verifier. Contains no secret. The flag
/// is the client's claim that it checked its user; it is inside the signed payload, so
/// it cannot be flipped in transit, but it is recorded and relied on for nothing.
/// [RC-30] (AMN-CRY-027)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeySignatureAssertion {
    /// The credential that produced it.
    pub credential_id: String,
    /// Whether the authenticator verified the user (UV flag).
    pub user_verified: bool,
    /// Signature over the payload `signed_payload` builds.
    pub signature: Signature,
}

/// The bytes an authenticator signs: the challenge nonce, the UV flag, then the
/// challenge's purpose. The nonce and flag are fixed-length, so the purpose is
/// everything after them and no two purposes sign the same bytes; a challenge for no
/// one operation signs what it always has. [RC-30] [VLD-ANB-MIDGARD-0020]
///
/// A challenge naming a verifier signs a second form: a domain tag, the nonce, the UV
/// flag, the verifier's length and the verifier, then the purpose. The tag keeps the
/// two forms apart, and the length keeps every verifier and purpose pair distinct.
/// (AMN-CRY-027)
fn signed_payload(challenge: &AdminChallenge, user_verified: bool) -> Vec<u8> {
    let mut p = Vec::with_capacity(
        ASSERTION_DOMAIN.len() + 37 + challenge.verifier.len() + challenge.purpose.len(),
    );
    if !challenge.verifier.is_empty() {
        p.extend_from_slice(ASSERTION_DOMAIN);
    }
    p.extend_from_slice(&challenge.nonce);
    p.push(user_verified as u8);
    if !challenge.verifier.is_empty() {
        p.extend_from_slice(&(challenge.verifier.len() as u32).to_le_bytes());
        p.extend_from_slice(challenge.verifier.as_bytes());
    }
    p.extend_from_slice(challenge.purpose.as_bytes());
    p
}

/// The tag a verifier-bound assertion's payload starts with. (AMN-CRY-027)
const ASSERTION_DOMAIN: &[u8] = b"midgard-admin-assertion-v2\0";

/// Verify a WebAuthn assertion against a registered passkey and the challenge that
/// was issued. `Ok(())` iff the signature (over the nonce, the UV flag and the
/// challenge's purpose) verifies; fails closed otherwise. This is the sole gate through which an
/// [`AdminSession`](crate::AdminSession) is authenticated. Whether `user_verified`
/// is *required* is the caller's policy (sign-in requires it). [RC-30]
pub fn verify_admin_assertion(
    credential: &RegisteredPasskey,
    challenge: &AdminChallenge,
    assertion: &KeySignatureAssertion,
    provider: &CryptoProvider,
) -> Result<(), IdentityError> {
    if assertion.credential_id != credential.credential_id {
        return Err(IdentityError::AssertionRejected);
    }
    let scheme = provider
        .sig_for(credential.public_key.alg())
        .map_err(|_| IdentityError::AssertionRejected)?;
    let payload = signed_payload(challenge, assertion.user_verified);
    scheme
        .verify(&credential.public_key, &payload, &assertion.signature)
        .map_err(|_| IdentityError::AssertionRejected)
}

/// A deterministic in-boundary authenticator for dev/tests (mirrors the keystore's
/// `SoftwareAuthenticator`). It holds a passkey keypair whose secret **never leaves**
/// — there is no accessor — exactly as a Secure-Enclave/WebAuthn credential exposes
/// none. A real authenticator (platform WebAuthn) drops in with the secret sealed in
/// hardware. [RC-30]
pub struct SoftwareAdminAuthenticator {
    credential: RegisteredPasskey,
    // Private, no accessor: the secret never crosses the API boundary.
    signing_key: pqc_agility::SigningKey,
}

impl SoftwareAdminAuthenticator {
    /// Enrol a fresh passkey credential signing with `PASSKEY_SIG_ALG`.
    pub fn enrol(
        provider: &CryptoProvider,
        credential_id: &str,
        rng: &mut dyn Rng,
    ) -> Result<Self, IdentityError> {
        let scheme = provider
            .sig_for(PASSKEY_SIG_ALG)
            .map_err(|_| IdentityError::AssertionRejected)?;
        let (public_key, signing_key) = scheme
            .keypair(rng)
            .map_err(|_| IdentityError::AssertionRejected)?;
        Ok(Self {
            credential: RegisteredPasskey {
                credential_id: credential_id.to_string(),
                public_key,
            },
            signing_key,
        })
    }

    /// Rebuild an authenticator from a passkey keypair held at rest — an admin's
    /// sealed keystore — so the same credential answers challenges across runs of the
    /// admin tool. Fails closed if the key is not [`PASSKEY_SIG_ALG`] or the two halves
    /// do not belong together (a probe assertion must verify). [RC-30]
    pub fn from_key(
        provider: &CryptoProvider,
        credential_id: &str,
        public_key: VerifyingKey,
        signing_key: pqc_agility::SigningKey,
    ) -> Result<Self, IdentityError> {
        if public_key.alg() != PASSKEY_SIG_ALG || signing_key.alg() != PASSKEY_SIG_ALG {
            return Err(IdentityError::AssertionRejected);
        }
        let authenticator = Self {
            credential: RegisteredPasskey {
                credential_id: credential_id.to_string(),
                public_key,
            },
            signing_key,
        };
        let probe = AdminChallenge::new([0x5a; 32]);
        let assertion = authenticator.authenticate(provider, &probe, true)?;
        verify_admin_assertion(&authenticator.credential, &probe, &assertion, provider)?;
        Ok(authenticator)
    }

    /// The public passkey (for registration / verification).
    pub fn credential(&self) -> &RegisteredPasskey {
        &self.credential
    }

    /// Answer a challenge inside the secure boundary, returning an assertion.
    /// `user_verified` reflects whether the local biometric/PIN gate passed.
    pub fn authenticate(
        &self,
        provider: &CryptoProvider,
        challenge: &AdminChallenge,
        user_verified: bool,
    ) -> Result<KeySignatureAssertion, IdentityError> {
        let scheme = provider
            .sig_for(self.signing_key.alg())
            .map_err(|_| IdentityError::AssertionRejected)?;
        let payload = signed_payload(challenge, user_verified);
        let signature = scheme
            .sign(&self.signing_key, &payload)
            .map_err(|_| IdentityError::AssertionRejected)?;
        Ok(KeySignatureAssertion {
            credential_id: self.credential.credential_id.clone(),
            user_verified,
            signature,
        })
    }
}
