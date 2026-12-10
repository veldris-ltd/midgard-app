//! # kms — Crypto & Key-Management (envelope encryption)
//!
//! Data at rest is **AES-256-GCM under a key wrapped by ML-KEM-1024**, and the
//! wrapping key material is **sealed to the trust root**. [NFR-PQ-2] [AC-M-2]
//!
//! The scheme is standard KEM-DEM envelope encryption:
//! - **Seal:** encapsulate to the trust root's ML-KEM-1024 public key to obtain a
//!   fresh shared secret; derive a 256-bit data-encryption key (DEK) from it via
//!   HKDF; AES-256-GCM-encrypt the payload under the DEK. The KEM ciphertext *is*
//!   the wrapped key — only the trust root can unwrap it.
//! - **Unseal:** the trust root decapsulates the KEM ciphertext (in software, or
//!   in an HSM/TPM where present) to recover the shared secret; re-derive the DEK;
//!   AES-256-GCM-decrypt. A tampered blob or the wrong trust root fails closed.
//!
//! The DEK is ephemeral and never stored; the payload is bound to the root by the
//! encapsulation. Rotating the root re-wraps new data without touching old blobs
//! (each blob records its root key id and suite → crypto-agility, no migration).
//!
//! ## Origin: who may write a record (AMN-CRY-001)
//! Sealing needs only the root's *public* key, which sits in the clear in the
//! keystore header, so an envelope on its own says nothing about who made it: anyone
//! who can read the keystore file and write the state volume could seal a record the
//! root opens. Every record a [`KmsSealer`] writes therefore also carries an
//! HMAC-SHA256 tag under the root's **origin key**, a secret only the root holder
//! can compute (format version 2, [`SEALED_RECORD_MAGIC`]).
//!
//! The origin key is derived through the [`TrustRoot`] seam, so a hardware root that
//! never exposes its secret derives it too: the root decapsulates a fixed, public,
//! domain-labelled ML-KEM-1024 ciphertext ([`origin_key`]). No one encapsulated it,
//! so its shared secret is ML-KEM's implicit-rejection output (or the decryption of
//! a message no one knows), a pseudorandom function of the root's secret key; HKDF
//! with its own label turns it into the 256-bit origin key. Whoever lacks the root
//! secret (the keystore passphrase, or the HSM) cannot compute it, so cannot forge a
//! record, and the same key MACs the journal heads ([`audit_writer::SealedJournal`]).
//!
//! Records written before version 2 have no tag. A strict sealer refuses them,
//! naming the upgrade command; only [`KmsSealer::upgrading`], which `mg-admin state
//! upgrade` uses once, reads them so they can be resealed. [NFR-PQ-2] [AC-M-4]

use audit_writer::{AuditError, Sealer};
use std::sync::{Mutex, OnceLock};

use pqc_agility::hash::{ct_eq, hkdf_sha256_32, hmac_sha256, sha256};
use pqc_agility::{
    Aes256GcmAead, Ciphertext, Kem, KemPublicKey, KemSecretKey, KemSuiteId, OsRng, Rng,
    SharedSecret, Zeroizing, GCM_NONCE_LEN,
};

mod error;
#[cfg(feature = "backend-fips")]
pub mod hardware;
pub mod rotation;
pub mod signing;

pub use error::KmsError;
#[cfg(feature = "backend-fips")]
pub use hardware::{
    AttestationAnchor, DeviceClass, HardwareToken, HardwareTrustRoot, RootAttestation, SoftHsmToken,
};
pub use rotation::RotatingKms;
pub use signing::{SigningRoot, SoftwareSigningRoot, RELEASE_SIG_ALG};

/// The pure ML-KEM-1024 suite used to wrap data keys at rest. [NFR-PQ-2]
pub const WRAP_SUITE: KemSuiteId = KemSuiteId::MlKem1024;

const KMS_HKDF_SALT: &[u8] = b"midgard-kms-v1";
const KMS_HKDF_INFO: &[u8] = b"data-encryption-key";

/// The label the fixed origin ciphertext is expanded from. (AMN-CRY-001)
const ORIGIN_CIPHERTEXT_LABEL: &[u8] = b"midgard-kms/origin-ciphertext/v1";
const ORIGIN_HKDF_SALT: &[u8] = b"midgard-kms-origin-v1";
const ORIGIN_HKDF_INFO: &[u8] = b"origin-authentication-key";
/// The MAC label of a sealed record's tag.
const RECORD_MAC_LABEL: &[u8] = b"midgard-kms/sealed-record/v2";

/// The first bytes of a version 2 sealed record: `magic || tag(32) || SealedBlob`.
/// A version 1 record is a bare [`SealedBlob`], whose first four bytes are the
/// little-endian length of a root key id; read as one, the magic is over 800 MB, so
/// the two never collide. (AMN-CRY-001) [AC-M-4]
pub const SEALED_RECORD_MAGIC: &[u8; 4] = b"MGS2";
const TAG_LEN: usize = 32;

/// Where the root key material lives and where unwrapping happens. A software
/// implementation holds the key in memory; an HSM/TPM implementation performs the
/// decapsulation in hardware and never exposes the secret. [NFR-PQ-2]
pub trait TrustRoot {
    /// Stable identifier of this root key (recorded in every sealed blob).
    fn key_id(&self) -> &str;
    /// The root's ML-KEM public key, encapsulated to when sealing.
    fn public_key(&self) -> &KemPublicKey;
    /// Unwrap a KEM ciphertext to its shared secret using the sealed root key.
    fn unwrap(&self, kem: &dyn Kem, wrapped: &Ciphertext) -> Result<SharedSecret, KmsError>;

    /// The ids of earlier roots this root still unwraps for: a data-sealing root that
    /// was rotated keeps its predecessors so that data sealed under them stays readable
    /// while new data is sealed under the current one. Empty by default.
    /// (AMN-CRY-013) [RC-28]
    fn retired_key_ids(&self) -> Vec<String> {
        Vec::new()
    }

    /// Unwrap `wrapped` with the root called `key_id`: this root, or one of its
    /// [`retired_key_ids`](TrustRoot::retired_key_ids). Any other id is
    /// [`KmsError::WrongTrustRoot`]. (AMN-CRY-013) [RC-28]
    fn unwrap_for(
        &self,
        key_id: &str,
        kem: &dyn Kem,
        wrapped: &Ciphertext,
    ) -> Result<SharedSecret, KmsError> {
        if key_id == self.key_id() {
            self.unwrap(kem, wrapped)
        } else {
            Err(KmsError::WrongTrustRoot)
        }
    }
}

/// Whether `root` can unseal a blob sealed to the root called `key_id`.
fn holds_root(root: &dyn TrustRoot, key_id: &str) -> bool {
    key_id == root.key_id() || root.retired_key_ids().iter().any(|id| id == key_id)
}

/// A software-sealed trust root: the root ML-KEM-1024 keypair held in process.
/// The HSM/TPM seam is [`TrustRoot`] itself — a hardware root implements the same
/// trait with the secret key never leaving the device.
pub struct SoftwareTrustRoot {
    key_id: String,
    public_key: KemPublicKey,
    secret_key: KemSecretKey,
}

impl SoftwareTrustRoot {
    /// Generate a fresh root keypair for the wrap suite.
    pub fn generate(
        provider: &pqc_agility::CryptoProvider,
        key_id: &str,
        rng: &mut dyn Rng,
    ) -> Result<Self, KmsError> {
        let kem = provider
            .kem_for(WRAP_SUITE)
            .map_err(|_| KmsError::SuiteUnavailable)?;
        let (public_key, secret_key) =
            kem.keypair(rng).map_err(|e| KmsError::Kem(e.to_string()))?;
        Ok(Self {
            key_id: key_id.to_string(),
            public_key,
            secret_key,
        })
    }
}

impl TrustRoot for SoftwareTrustRoot {
    fn key_id(&self) -> &str {
        &self.key_id
    }
    fn public_key(&self) -> &KemPublicKey {
        &self.public_key
    }
    fn unwrap(&self, kem: &dyn Kem, wrapped: &Ciphertext) -> Result<SharedSecret, KmsError> {
        kem.decapsulate(&self.secret_key, wrapped)
            .map_err(|e| KmsError::Kem(e.to_string()))
    }
}

/// An at-rest sealed blob. Self-describing so it can be unsealed by any KMS that
/// holds the named trust root, across algorithm rotations. Carries no plaintext.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedBlob {
    /// The trust-root key id this blob is sealed to.
    pub root_key_id: String,
    /// The KEM suite used to wrap the data key.
    pub suite: KemSuiteId,
    /// The ML-KEM-1024 encapsulation — the wrapped data key. [NFR-PQ-2]
    pub wrapped_key: Ciphertext,
    /// AES-GCM nonce.
    pub nonce: [u8; GCM_NONCE_LEN],
    /// AES-256-GCM ciphertext (payload ‖ tag).
    pub ciphertext: Vec<u8>,
}

impl SealedBlob {
    /// Serialize to self-describing bytes for durable storage (e.g. an audit
    /// [`FileLedger`](audit_writer::FileLedger) frame). No serde.
    pub fn encode(&self) -> Vec<u8> {
        fn put(o: &mut Vec<u8>, b: &[u8]) {
            o.extend_from_slice(&(b.len() as u32).to_le_bytes());
            o.extend_from_slice(b);
        }
        let mut o = Vec::new();
        put(&mut o, self.root_key_id.as_bytes());
        o.push(self.suite.as_u8());
        put(&mut o, self.wrapped_key.as_bytes());
        o.extend_from_slice(&self.nonce);
        put(&mut o, &self.ciphertext);
        o
    }

    /// Parse bytes produced by [`SealedBlob::encode`]. Fails closed on truncation,
    /// an unknown suite tag, or trailing bytes.
    pub fn decode(b: &[u8]) -> Result<SealedBlob, KmsError> {
        fn rd_len<'a>(b: &'a [u8], pos: &mut usize) -> Result<&'a [u8], KmsError> {
            if *pos + 4 > b.len() {
                return Err(KmsError::Malformed("truncated length".into()));
            }
            let n = u32::from_le_bytes([b[*pos], b[*pos + 1], b[*pos + 2], b[*pos + 3]]) as usize;
            *pos += 4;
            let end = pos
                .checked_add(n)
                .ok_or_else(|| KmsError::Malformed("length overflow".into()))?;
            if end > b.len() {
                return Err(KmsError::Malformed("truncated body".into()));
            }
            let s = &b[*pos..end];
            *pos = end;
            Ok(s)
        }
        let mut pos = 0usize;
        let root_key_id = String::from_utf8(rd_len(b, &mut pos)?.to_vec())
            .map_err(|_| KmsError::Malformed("root id not utf8".into()))?;
        if pos >= b.len() {
            return Err(KmsError::Malformed("missing suite".into()));
        }
        let suite = KemSuiteId::from_u8(b[pos])
            .ok_or_else(|| KmsError::Malformed("unknown suite".into()))?;
        pos += 1;
        let wrapped = rd_len(b, &mut pos)?.to_vec();
        if pos + GCM_NONCE_LEN > b.len() {
            return Err(KmsError::Malformed("truncated nonce".into()));
        }
        let mut nonce = [0u8; GCM_NONCE_LEN];
        nonce.copy_from_slice(&b[pos..pos + GCM_NONCE_LEN]);
        pos += GCM_NONCE_LEN;
        let ciphertext = rd_len(b, &mut pos)?.to_vec();
        if pos != b.len() {
            return Err(KmsError::Malformed("trailing bytes".into()));
        }
        Ok(SealedBlob {
            root_key_id,
            suite,
            wrapped_key: Ciphertext::new(suite, wrapped),
            nonce,
            ciphertext,
        })
    }
}

/// The key-management service: seals and unseals payloads against a trust root.
pub struct Kms<R: TrustRoot> {
    provider: pqc_agility::CryptoProvider,
    root: R,
}

impl<R: TrustRoot> Kms<R> {
    /// Build a KMS over a provider and a trust root.
    pub fn new(provider: pqc_agility::CryptoProvider, root: R) -> Self {
        Self { provider, root }
    }

    /// The trust root's key id.
    pub fn root_key_id(&self) -> &str {
        self.root.key_id()
    }

    /// Seal `plaintext` (binding `aad`) at rest. The result contains no plaintext
    /// and can only be unsealed by the holder of the trust root. [AC-M-2]
    pub fn seal(
        &self,
        aad: &[u8],
        plaintext: &[u8],
        rng: &mut dyn Rng,
    ) -> Result<SealedBlob, KmsError> {
        seal_to_root(&self.provider, &self.root, aad, plaintext, rng)
    }

    /// Unseal a blob. Fails closed on the wrong root, a suite mismatch, a tampered
    /// wrapped key, or a tampered ciphertext. A blob sealed under one of the root's
    /// retired predecessors still opens (AMN-CRY-013).
    pub fn unseal(&self, aad: &[u8], blob: &SealedBlob) -> Result<Vec<u8>, KmsError> {
        if !holds_root(&self.root, &blob.root_key_id) {
            return Err(KmsError::WrongTrustRoot);
        }
        unseal_from_root(&self.provider, &self.root, aad, blob)
    }
}

/// Derive the ephemeral data-encryption key from a KEM shared secret. Returned in a
/// [`Zeroizing`] wrapper so the DEK is wiped when the seal or unseal finishes.
/// [VLD-ANB-MIDGARD-0036]
fn derive_dek(ss: &SharedSecret) -> Zeroizing<[u8; 32]> {
    Zeroizing::new(hkdf_sha256_32(KMS_HKDF_SALT, ss.expose(), KMS_HKDF_INFO))
}

/// Envelope-seal `plaintext` to `root` (encapsulate to its public key, derive a DEK,
/// AES-256-GCM the payload). Shared by [`Kms`] and [`RotatingKms`]. [NFR-PQ-2]
pub fn seal_to_root(
    provider: &pqc_agility::CryptoProvider,
    root: &dyn TrustRoot,
    aad: &[u8],
    plaintext: &[u8],
    rng: &mut dyn Rng,
) -> Result<SealedBlob, KmsError> {
    let kem = provider
        .kem_for(WRAP_SUITE)
        .map_err(|_| KmsError::SuiteUnavailable)?;
    let (wrapped_key, ss) = kem
        .encapsulate(root.public_key(), rng)
        .map_err(|e| KmsError::Kem(e.to_string()))?;
    let dek = derive_dek(&ss);
    // The DEK is fresh per blob and the IV is drawn inside pqc-agility, never here
    // (AMN-FMV-008). [NFR-PQ-2]
    let (nonce, ciphertext) = Aes256GcmAead::new(&dek)
        .seal_random(aad, plaintext)
        .map_err(|_| KmsError::Aead)?;
    Ok(SealedBlob {
        root_key_id: root.key_id().to_string(),
        suite: WRAP_SUITE,
        wrapped_key,
        nonce,
        ciphertext,
    })
}

/// Envelope-unseal `blob` with `root` (the root unwraps the KEM ciphertext — in an
/// HSM/TPM the secret never leaves the device — then re-derive the DEK and open).
/// The caller must have already checked `blob.root_key_id` matches `root`.
pub fn unseal_from_root(
    provider: &pqc_agility::CryptoProvider,
    root: &dyn TrustRoot,
    aad: &[u8],
    blob: &SealedBlob,
) -> Result<Vec<u8>, KmsError> {
    if blob.suite != WRAP_SUITE {
        return Err(KmsError::SuiteMismatch);
    }
    let kem = provider
        .kem_for(WRAP_SUITE)
        .map_err(|_| KmsError::SuiteUnavailable)?;
    let ss = root.unwrap_for(&blob.root_key_id, kem, &blob.wrapped_key)?;
    let dek = derive_dek(&ss);
    Aes256GcmAead::new(&dek)
        .open(&blob.nonce, aad, &blob.ciphertext)
        .map_err(|_| KmsError::Aead)
}

/// The fixed, public ML-KEM ciphertext the origin key is decapsulated from: the
/// label expanded with SHA-256 to `len` bytes. No one encapsulated it. (AMN-CRY-001)
fn origin_ciphertext(len: usize) -> Ciphertext {
    let mut bytes = Vec::with_capacity(len + 32);
    let mut counter = 0u32;
    while bytes.len() < len {
        let mut block = ORIGIN_CIPHERTEXT_LABEL.to_vec();
        block.extend_from_slice(&counter.to_be_bytes());
        bytes.extend_from_slice(&sha256(&block));
        counter += 1;
    }
    bytes.truncate(len);
    Ciphertext::new(WRAP_SUITE, bytes)
}

/// The origin key of `root`: a 256-bit secret only the holder of the root's secret
/// key can compute, which authenticates every record sealed to it. The root
/// decapsulates [`origin_ciphertext`] (on the device, for a hardware root) and HKDF
/// derives the key from the result under its own label, so it is unrelated to any
/// data-encryption key. See the crate documentation. (AMN-CRY-001) [NFR-PQ-2]
pub fn origin_key(
    provider: &pqc_agility::CryptoProvider,
    root: &dyn TrustRoot,
) -> Result<Zeroizing<[u8; 32]>, KmsError> {
    origin_key_for(provider, root, root.key_id())
}

/// The origin key of the root called `key_id`: `root` itself or one of its retired
/// predecessors, so records and heads tagged before a rotation still verify.
/// (AMN-CRY-013)
fn origin_key_for(
    provider: &pqc_agility::CryptoProvider,
    root: &dyn TrustRoot,
    key_id: &str,
) -> Result<Zeroizing<[u8; 32]>, KmsError> {
    let kem = provider
        .kem_for(WRAP_SUITE)
        .map_err(|_| KmsError::SuiteUnavailable)?;
    let ss = root.unwrap_for(key_id, kem, &origin_ciphertext(kem.sizes().ciphertext))?;
    let mut info = ORIGIN_HKDF_INFO.to_vec();
    info.extend_from_slice(key_id.as_bytes());
    Ok(Zeroizing::new(hkdf_sha256_32(
        ORIGIN_HKDF_SALT,
        ss.expose(),
        &info,
    )))
}

/// HMAC-SHA256 under `key` of `label` and `msg`, each length-prefixed.
fn origin_mac(key: &[u8; 32], label: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut m = Vec::new();
    for part in std::iter::once(label).chain(parts.iter().copied()) {
        m.extend_from_slice(&(part.len() as u64).to_le_bytes());
        m.extend_from_slice(part);
    }
    hmac_sha256(key, &m)
}

/// A [`Sealer`](audit_writer::Sealer) backed by this KMS: it seals opaque bytes at
/// rest with the envelope scheme (AES-256-GCM under an ML-KEM-1024-wrapped key,
/// sealed to the trust root) and tags each record with an HMAC under the root's
/// [`origin_key`], so a record made from the public key alone is refused. This is how
/// the durable audit [`FileLedger`](audit_writer::FileLedger) and every
/// [`SealedJournal`](audit_writer::SealedJournal) protect their records.
/// (AMN-CRY-001) [NFR-PQ-2] [AC-M-4]
pub struct KmsSealer<R: TrustRoot> {
    kms: Kms<R>,
    /// Derived on first use: one decapsulation per sealer.
    origin: OnceLock<Result<Zeroizing<[u8; 32]>, String>>,
    /// The origin keys of the root's retired predecessors, by root id, derived on
    /// first use. (AMN-CRY-013)
    retired_origins: Mutex<Vec<(String, Zeroizing<[u8; 32]>)>>,
    /// Read version 1 (untagged) records too. Only [`KmsSealer::upgrading`] sets it.
    legacy: bool,
}

impl<R: TrustRoot> KmsSealer<R> {
    /// Wrap a KMS as a sealer. It writes and reads only version 2 records.
    pub fn new(kms: Kms<R>) -> Self {
        Self {
            kms,
            origin: OnceLock::new(),
            retired_origins: Mutex::new(Vec::new()),
            legacy: false,
        }
    }

    /// A sealer that also **reads** version 1 records, which carry no origin tag, so
    /// that an operator's one-off upgrade (`mg-admin state upgrade`) can reseal state
    /// written before AMN-CRY-001 was fixed. It writes version 2 only. Never a boot
    /// path: a legacy record proves nothing about who wrote it. (AMN-CRY-001)
    pub fn upgrading(kms: Kms<R>) -> Self {
        Self {
            legacy: true,
            ..Self::new(kms)
        }
    }

    /// Borrow the underlying KMS.
    pub fn kms(&self) -> &Kms<R> {
        &self.kms
    }

    fn origin_key(&self) -> Result<&[u8; 32], AuditError> {
        self.origin
            .get_or_init(|| {
                origin_key(&self.kms.provider, &self.kms.root).map_err(|e| e.to_string())
            })
            .as_ref()
            .map(|k| &**k)
            .map_err(|e| AuditError::Store(format!("kms origin key: {e}")))
    }

    /// The origin key of the root called `key_id`: the current root's, or a retired
    /// predecessor's. (AMN-CRY-013)
    fn origin_key_of(&self, key_id: &str) -> Result<Zeroizing<[u8; 32]>, AuditError> {
        if key_id == self.kms.root.key_id() {
            return Ok(Zeroizing::new(*self.origin_key()?));
        }
        if !holds_root(&self.kms.root, key_id) {
            return Err(AuditError::Unauthenticated(format!(
                "the record is sealed under root '{key_id}', which this custody root does not hold"
            )));
        }
        let mut cache = self
            .retired_origins
            .lock()
            .map_err(|_| AuditError::Store("kms origin key cache poisoned".into()))?;
        if let Some((_, key)) = cache.iter().find(|(id, _)| id == key_id) {
            return Ok(key.clone());
        }
        let key = origin_key_for(&self.kms.provider, &self.kms.root, key_id)
            .map_err(|e| AuditError::Store(format!("kms origin key: {e}")))?;
        cache.push((key_id.to_string(), key.clone()));
        Ok(key)
    }
}

impl<R: TrustRoot + Send + Sync> Sealer for KmsSealer<R> {
    fn seal(&self, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, AuditError> {
        let key = self.origin_key()?;
        // Production randomness from the OS CSPRNG (a syscall — offline). [NFR-PRV-1]
        let mut rng = OsRng;
        let blob = self
            .kms
            .seal(aad, plaintext, &mut rng)
            .map_err(|e| AuditError::Store(format!("kms seal: {e}")))?
            .encode();
        let tag = origin_mac(key, RECORD_MAC_LABEL, &[aad, &blob]);
        let mut out = Vec::with_capacity(SEALED_RECORD_MAGIC.len() + TAG_LEN + blob.len());
        out.extend_from_slice(SEALED_RECORD_MAGIC);
        out.extend_from_slice(&tag);
        out.extend_from_slice(&blob);
        Ok(out)
    }

    fn unseal(&self, aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>, AuditError> {
        let blob = match sealed.strip_prefix(SEALED_RECORD_MAGIC.as_slice()) {
            Some(rest) => {
                if rest.len() < TAG_LEN {
                    return Err(AuditError::Store("kms decode: truncated origin tag".into()));
                }
                let (tag, blob) = rest.split_at(TAG_LEN);
                // The tag is under the origin key of the root the blob names: the
                // current root, or a retired one whose data is still readable
                // (AMN-CRY-013). Only the root id is read before the tag is checked.
                let root_id = SealedBlob::decode(blob)
                    .map_err(|e| AuditError::Store(format!("kms decode: {e}")))?
                    .root_key_id;
                let key = self.origin_key_of(&root_id)?;
                // Checked before anything is decapsulated: an untrusted record costs
                // one HMAC. (AMN-CRY-001)
                if !ct_eq(tag, &origin_mac(&key, RECORD_MAC_LABEL, &[aad, blob])) {
                    return Err(AuditError::Unauthenticated(
                        "the record's origin tag does not verify under the custody root".into(),
                    ));
                }
                blob
            }
            None if self.legacy => sealed,
            None => {
                return Err(AuditError::Unauthenticated(
                    "the record has no origin tag: it was sealed before records were \
                     authenticated (or forged from the public custody root); run `mg-admin \
                     state upgrade` once to reseal state written by an earlier build"
                        .into(),
                ))
            }
        };
        let blob =
            SealedBlob::decode(blob).map_err(|e| AuditError::Store(format!("kms decode: {e}")))?;
        self.kms
            .unseal(aad, &blob)
            .map_err(|e| AuditError::Store(format!("kms unseal: {e}")))
    }

    fn authenticate(&self, label: &[u8], msg: &[u8]) -> Result<[u8; 32], AuditError> {
        Ok(origin_mac(self.origin_key()?, label, &[msg]))
    }

    /// A tag made under the current root, or under a retired predecessor before the
    /// root was rotated, verifies; new tags are always made under the current root.
    /// (AMN-CRY-013)
    fn verify_authenticated(
        &self,
        label: &[u8],
        msg: &[u8],
        tag: &[u8; 32],
    ) -> Result<bool, AuditError> {
        if ct_eq(tag, &origin_mac(self.origin_key()?, label, &[msg])) {
            return Ok(true);
        }
        for id in self.kms.root.retired_key_ids() {
            let key = self.origin_key_of(&id)?;
            if ct_eq(tag, &origin_mac(&key, label, &[msg])) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn accepts_legacy(&self) -> bool {
        self.legacy
    }
}
