//! Hardware trust roots: a KMS root whose ML-KEM-1024 secret **lives inside a
//! device** (TPM 2.0 / PKCS#11 HSM) and never enters this process's memory. The KMS
//! sends the device a wrapped-key ciphertext and receives back the shared secret;
//! the private key is non-exportable and stays on the token. [NFR-PQ-2] [RC-28]
//!
//! ## The device seam
//! [`HardwareToken`] is the driver interface a concrete device implements:
//! - **PKCS#11 HSM:** `decapsulate` → `C_DecapsulateKey`/`C_Decrypt` on a
//!   `CKA_EXTRACTABLE=false` key object; `attest` → the token's key-attestation
//!   attributes signed by the HSM's attestation key.
//! - **TPM 2.0:** `decapsulate` → `TPM2_ECDH_ZGen`/a PQ decaps command on a key
//!   whose `fixedTPM` + `fixedParent` bits are set; `attest` → a `TPM2_Certify`
//!   quote over the key's public area and name.
//!
//! [`HardwareTrustRoot`] wraps any `HardwareToken` and implements the crate's
//! [`TrustRoot`](crate::TrustRoot) trait by **delegating unwrap to the device** —
//! it holds no key bytes itself.
//!
//! ## What ships here
//! ## Attestation is checked against the verifier's anchor (AMN-CRY-012)
//! A root attestation is verified against an [`AttestationAnchor`] the verifier pins
//! from its own configuration — the device manufacturer's or the organisation's
//! attestation root — never against a key the token hands over, over a nonce the
//! verifier chose, at an algorithm the verifier fixes ([`ATTEST_SIG_ALG`]), under a
//! domain label ([`ATTEST_DOMAIN`]). The device class is signed too, so a production
//! anchor refuses the simulated token below. A real device's native attestation format
//! (a TPM2_Certify quote, PKCS#11 key attributes signed by the HSM) maps onto
//! [`RootAttestation`] in its driver; no such driver ships here.
//!
//! [`SoftHsmToken`] is a **software simulation of the device boundary** (a SoftHSM
//! stand-in) so the architecture — delegation, attestation, and "the KMS process
//! never holds the root secret" — is testable offline. A production build replaces
//! it with a real PKCS#11 or TPM 2.0 `HardwareToken`; nothing above the seam changes.
//! The residual risk of launching with the software root instead is documented in
//! `services/kms/RESIDUAL_RISK.md`.

use std::sync::atomic::{AtomicU64, Ordering};

use pqc_agility::backend::fips::provider as fips_provider;
use pqc_agility::hash::sha256;
use pqc_agility::{
    Ciphertext, CryptoProvider, Kem, KemPublicKey, KemSecretKey, Rng, SharedSecret, SigId,
    Signature, SigningKey, VerifyingKey,
};

use crate::error::KmsError;
use crate::{TrustRoot, WRAP_SUITE};

/// The signature scheme a root attestation is signed with. **Fixed by the verifier**:
/// an attestation that declares any other algorithm, or an anchor of any other, is
/// refused, whatever the token says. (AMN-CRY-012) [RC-28]
pub const ATTEST_SIG_ALG: SigId = SigId::MlDsa65;

/// The domain label every root attestation is signed under, length-prefixed at the head
/// of the signed bytes, so an attestation signature can stand for nothing else.
/// (AMN-CRY-012)
pub const ATTEST_DOMAIN: &[u8] = b"midgard-kms/root-attestation/v2";

/// The length of the verifier's nonce. (AMN-CRY-012)
pub const NONCE_LEN: usize = 32;

/// What kind of device made an attestation, as it signs it. A production anchor
/// refuses [`DeviceClass::Simulated`]. (AMN-CRY-012)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceClass {
    /// A physical TPM or HSM.
    Hardware,
    /// A software simulation of a device ([`SoftHsmToken`]).
    Simulated,
}

impl DeviceClass {
    fn tag(self) -> u8 {
        match self {
            DeviceClass::Hardware => 1,
            DeviceClass::Simulated => 2,
        }
    }
}

/// The key a verifier checks root attestations against: pinned by the verifier's own
/// configuration (the device manufacturer's attestation root, or the organisation's),
/// **never** taken from the token that is being attested. A production anchor also
/// refuses a simulated device. (AMN-CRY-012) [RC-28]
#[derive(Debug, Clone)]
pub struct AttestationAnchor {
    key: VerifyingKey,
    production: bool,
}

impl AttestationAnchor {
    /// A production anchor: a manufacturer or organisational attestation root. Refused
    /// unless it is an [`ATTEST_SIG_ALG`] key.
    pub fn production(key: VerifyingKey) -> Result<Self, KmsError> {
        Self::checked(key, true)
    }

    /// A development anchor, which accepts a simulated device: for tests and
    /// development enclosures only.
    pub fn development(key: VerifyingKey) -> Result<Self, KmsError> {
        Self::checked(key, false)
    }

    fn checked(key: VerifyingKey, production: bool) -> Result<Self, KmsError> {
        if key.alg() != ATTEST_SIG_ALG {
            return Err(KmsError::AttestationInvalid);
        }
        Ok(Self { key, production })
    }

    /// The pinned key.
    pub fn key(&self) -> &VerifyingKey {
        &self.key
    }

    /// Whether this anchor refuses simulated devices.
    pub fn is_production(&self) -> bool {
        self.production
    }
}

/// A device-signed statement that a KMS root key is resident on the device and
/// **non-exportable**, fresh for one verifier's nonce. A verifier checks it with
/// [`RootAttestation::verify`] against a pinned [`AttestationAnchor`]. [RC-28]
/// (AMN-CRY-012)
#[derive(Debug, Clone)]
pub struct RootAttestation {
    /// The attesting device's identifier.
    pub device_id: String,
    /// What kind of device signed it.
    pub device_class: DeviceClass,
    /// The root key id being attested.
    pub key_id: String,
    /// SHA-256 of the root's ML-KEM public key (binds the quote to a specific key).
    pub public_key_digest: [u8; 32],
    /// Whether the device asserts the private key cannot be exported. A real
    /// attestation only sets this from a hardware non-extractable attribute.
    pub non_exportable: bool,
    /// The verifier's nonce, signed back, so a recorded quote cannot be replayed.
    pub nonce: [u8; NONCE_LEN],
    /// Algorithm of `signature`, as the attestation declares it (the verifier requires
    /// [`ATTEST_SIG_ALG`]).
    pub sig_alg: SigId,
    /// The device's signature over the canonical quote bytes.
    pub signature: Signature,
}

impl RootAttestation {
    /// The canonical bytes signed by the device: the domain label, then every field,
    /// each length-prefixed or fixed-width.
    #[allow(clippy::too_many_arguments)]
    fn canonical(
        device_id: &str,
        device_class: DeviceClass,
        key_id: &str,
        pk_digest: &[u8; 32],
        non_exportable: bool,
        nonce: &[u8; NONCE_LEN],
    ) -> Vec<u8> {
        let mut o = Vec::new();
        let mut put = |b: &[u8]| {
            o.extend_from_slice(&(b.len() as u32).to_le_bytes());
            o.extend_from_slice(b);
        };
        put(ATTEST_DOMAIN);
        put(device_id.as_bytes());
        put(key_id.as_bytes());
        put(pk_digest);
        put(nonce);
        o.push(device_class.tag());
        o.push(non_exportable as u8);
        o
    }

    fn signed_bytes(&self) -> Vec<u8> {
        Self::canonical(
            &self.device_id,
            self.device_class,
            &self.key_id,
            &self.public_key_digest,
            self.non_exportable,
            &self.nonce,
        )
    }

    /// Verify the attestation against a pinned `anchor` for the verifier's `nonce`:
    /// the algorithm is [`ATTEST_SIG_ALG`] (fixed here, not taken from the
    /// attestation), the signature verifies under the anchor, the nonce is the one the
    /// verifier chose, the key is asserted non-exportable, and a production anchor
    /// refuses a simulated device. Fails closed. [RC-28] (AMN-CRY-012)
    pub fn verify(
        &self,
        provider: &CryptoProvider,
        anchor: &AttestationAnchor,
        nonce: &[u8; NONCE_LEN],
    ) -> Result<(), KmsError> {
        if self.sig_alg != ATTEST_SIG_ALG
            || self.signature.alg() != ATTEST_SIG_ALG
            || anchor.key.alg() != ATTEST_SIG_ALG
        {
            return Err(KmsError::AttestationInvalid);
        }
        let scheme = provider
            .sig_for(ATTEST_SIG_ALG)
            .map_err(|_| KmsError::AttestationInvalid)?;
        scheme
            .verify(&anchor.key, &self.signed_bytes(), &self.signature)
            .map_err(|_| KmsError::AttestationInvalid)?;
        if !pqc_agility::ct_eq(&self.nonce, nonce) || !self.non_exportable {
            return Err(KmsError::AttestationInvalid);
        }
        if anchor.production && self.device_class != DeviceClass::Hardware {
            return Err(KmsError::AttestationInvalid);
        }
        Ok(())
    }

    /// Whether this attestation binds the given root key id and public key.
    pub fn binds(&self, key_id: &str, public_key: &KemPublicKey) -> bool {
        self.key_id == key_id && self.public_key_digest == sha256(public_key.as_bytes())
    }
}

/// A key-custody device (TPM 2.0 / PKCS#11 HSM). The root secret lives inside it and
/// is never returned; the device performs decapsulation on-chip. Implementors are
/// concrete drivers; [`SoftHsmToken`] is the offline simulation. [RC-28]
pub trait HardwareToken: Send + Sync {
    /// The device-resident root key id.
    fn key_id(&self) -> &str;
    /// The root's ML-KEM public key (safe to export).
    fn public_key(&self) -> &KemPublicKey;
    /// Decapsulate `wrapped` **on the device**, returning only the shared secret.
    /// The private key never leaves the token.
    fn decapsulate(&self, wrapped: &Ciphertext) -> Result<SharedSecret, KmsError>;
    /// A fresh device attestation quote for the resident root key, over the verifier's
    /// `nonce`. The token offers no key to check it with: the verifier pins its own
    /// [`AttestationAnchor`]. (AMN-CRY-012)
    fn attest(&self, nonce: &[u8; NONCE_LEN]) -> Result<RootAttestation, KmsError>;
}

/// A trust root backed by a [`HardwareToken`]. It holds **only** the token handle —
/// no secret-key bytes exist in this struct or anywhere in the KMS process. Unwrap
/// is delegated to the device. [RC-28]
pub struct HardwareTrustRoot {
    token: Box<dyn HardwareToken>,
}

impl HardwareTrustRoot {
    /// Adopt a device token as the trust root.
    pub fn new(token: Box<dyn HardwareToken>) -> Self {
        Self { token }
    }

    /// The device's root attestation over `nonce`.
    pub fn attest(&self, nonce: &[u8; NONCE_LEN]) -> Result<RootAttestation, KmsError> {
        self.token.attest(nonce)
    }

    /// Verify the device's attestation against a pinned `anchor`, fresh for a nonce
    /// drawn here from `rng`: the quote verifies under the anchor (never under a key the
    /// token supplies), at the fixed algorithm, over the nonce, asserts a non-exportable
    /// key, and binds this root's id and public key; a production anchor refuses a
    /// simulated device. Operators run this at provisioning before trusting the root.
    /// [RC-28] (AMN-CRY-012)
    pub fn verify_attestation(
        &self,
        provider: &CryptoProvider,
        anchor: &AttestationAnchor,
        rng: &mut dyn Rng,
    ) -> Result<(), KmsError> {
        let mut nonce = [0u8; NONCE_LEN];
        rng.fill(&mut nonce);
        let att = self.token.attest(&nonce)?;
        att.verify(provider, anchor, &nonce)?;
        if !att.binds(self.token.key_id(), self.token.public_key()) {
            return Err(KmsError::AttestationInvalid);
        }
        Ok(())
    }
}

impl TrustRoot for HardwareTrustRoot {
    fn key_id(&self) -> &str {
        self.token.key_id()
    }
    fn public_key(&self) -> &KemPublicKey {
        self.token.public_key()
    }
    fn unwrap(&self, _kem: &dyn Kem, wrapped: &Ciphertext) -> Result<SharedSecret, KmsError> {
        // Decapsulation happens ON the device. The software `kem` argument is
        // deliberately ignored: this process never holds the root secret and never
        // performs the decapsulation itself. [RC-28]
        self.token.decapsulate(wrapped)
    }
}

/// A **software simulation** of a key-custody device — a SoftHSM stand-in for
/// offline development and CI. The root secret and attestation key live inside this
/// struct, modelling the device's internal secure memory; the KMS above the
/// [`HardwareToken`] seam still never touches them. A production build swaps this for
/// a real PKCS#11 / TPM 2.0 driver, where the secret is physically device-bound.
/// [RC-28]
pub struct SoftHsmToken {
    device_id: String,
    key_id: String,
    public_key: KemPublicKey,
    // ---- inside the simulated device boundary (never exposed) ----
    provider: CryptoProvider,
    secret_key: KemSecretKey,
    attest_sk: SigningKey,
    attestation_key: VerifyingKey,
    // On-device operation counter, to demonstrate delegation in tests.
    decaps: AtomicU64,
}

impl SoftHsmToken {
    /// Provision a fresh simulated device: generate the resident ML-KEM-1024 root
    /// keypair and a device attestation keypair. Its attestations are self-issued and
    /// declare [`DeviceClass::Simulated`], so no production anchor accepts them.
    /// (AMN-CRY-012)
    pub fn provision(device_id: &str, key_id: &str, rng: &mut dyn Rng) -> Result<Self, KmsError> {
        let provider = fips_provider();
        let kem = provider
            .kem_for(WRAP_SUITE)
            .map_err(|_| KmsError::SuiteUnavailable)?;
        let (public_key, secret_key) =
            kem.keypair(rng).map_err(|e| KmsError::Kem(e.to_string()))?;

        let sig = provider
            .sig_for(ATTEST_SIG_ALG)
            .map_err(|_| KmsError::HardwareUnavailable("attestation scheme".into()))?;
        let (attestation_key, attest_sk) = sig
            .keypair(rng)
            .map_err(|e| KmsError::HardwareUnavailable(e.to_string()))?;

        Ok(Self {
            device_id: device_id.to_string(),
            key_id: key_id.to_string(),
            public_key,
            provider,
            secret_key,
            attest_sk,
            attestation_key,
            decaps: AtomicU64::new(0),
        })
    }

    /// A **development** anchor for this simulated device's own attestation key: what a
    /// test or a development enclosure pins. A production anchor never accepts this
    /// device. (AMN-CRY-012)
    pub fn development_anchor(&self) -> AttestationAnchor {
        AttestationAnchor::development(self.attestation_key.clone())
            .expect("the simulated device signs with ATTEST_SIG_ALG")
    }

    /// How many on-device decapsulations this token has performed (test/telemetry
    /// hook that shows unwrap is delegated to the device).
    pub fn decapsulation_count(&self) -> u64 {
        self.decaps.load(Ordering::Relaxed)
    }
}

impl HardwareToken for SoftHsmToken {
    fn key_id(&self) -> &str {
        &self.key_id
    }
    fn public_key(&self) -> &KemPublicKey {
        &self.public_key
    }
    fn decapsulate(&self, wrapped: &Ciphertext) -> Result<SharedSecret, KmsError> {
        // On-device operation: the secret key never leaves this boundary.
        self.decaps.fetch_add(1, Ordering::Relaxed);
        let kem = self
            .provider
            .kem_for(WRAP_SUITE)
            .map_err(|_| KmsError::SuiteUnavailable)?;
        kem.decapsulate(&self.secret_key, wrapped)
            .map_err(|e| KmsError::Kem(e.to_string()))
    }
    fn attest(&self, nonce: &[u8; NONCE_LEN]) -> Result<RootAttestation, KmsError> {
        let public_key_digest = sha256(self.public_key.as_bytes());
        let signed = RootAttestation::canonical(
            &self.device_id,
            DeviceClass::Simulated,
            &self.key_id,
            &public_key_digest,
            true,
            nonce,
        );
        let signature = self
            .provider
            .sig_for(ATTEST_SIG_ALG)
            .and_then(|sig| sig.sign(&self.attest_sk, &signed))
            .map_err(|e| KmsError::HardwareUnavailable(e.to_string()))?;
        Ok(RootAttestation {
            device_id: self.device_id.clone(),
            device_class: DeviceClass::Simulated,
            key_id: self.key_id.clone(),
            public_key_digest,
            non_exportable: true,
            nonce: *nonce,
            sig_alg: ATTEST_SIG_ALG,
            signature,
        })
    }
}

/// `device_id` accessor for diagnostics (kept off the trait to stay minimal).
impl SoftHsmToken {
    /// The simulated device id.
    pub fn device_id(&self) -> &str {
        &self.device_id
    }
}
