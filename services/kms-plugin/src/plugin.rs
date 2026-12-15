//! The KMS v2 plugin's keys and its three methods. [VLD-ANB-MIDGARD-0018] [NFR-SEC-1]
//!
//! A plugin directory holds:
//!
//! ```text
//! DIR/kms-plugin.keystore   a Midgard keystore (format version 3), wrapped under the
//!                           operator's passphrase: its trust root seals the KEK
//! DIR/kek.sealed            a 256-bit key-encryption key, sealed to that root with the
//!                           Midgard KMS envelope (AES-256-GCM under ML-KEM-1024)
//! ```
//!
//! The API server generates its own data-encryption keys and asks the plugin to
//! encrypt each DEK seed. The plugin encrypts it under the KEK with AES-256-GCM and a
//! random nonce, binding the domain [`DOMAIN`] and the key id, so a ciphertext is
//! `0x01 ‖ nonce ‖ ciphertext ‖ tag`: 61 bytes for a 32-byte seed, well under the API's
//! 1 kB. The key id is `midgard-` and the first 32 hex digits of the SHA-256 of
//! `kek.sealed`: stable for a KEK, new for a new one, and saying nothing about the key.
//! A decrypt for another key id is refused.
//!
//! Status answers `v2`, the key id, and `ok` only after a fresh encrypt and decrypt
//! round trip under the KEK succeeds.

use std::fs;
use std::path::{Path, PathBuf};

use attest::{Keystore, RootWrap};
use audit_writer::Sealer;
use kms::{Kms, KmsSealer};
use pqc_agility::backend::fips::provider as fips_provider;
use pqc_agility::{Aes256GcmAead, OsRng, Rng, SigId, AES256_KEY_LEN, GCM_NONCE_LEN};
use zeroize::Zeroize;

use crate::h2::{status, Handler};
use crate::proto::{
    DecryptRequest, DecryptResponse, EncryptRequest, EncryptResponse, StatusResponse,
};

/// The domain every ciphertext is bound to.
pub const DOMAIN: &[u8] = b"midgard-k8s-kms-v2";
/// What the KEK is sealed under.
const KEK_AAD: &[u8] = b"midgard-k8s-kms-v2-kek";
/// The keystore's file name.
pub const KEYSTORE: &str = "kms-plugin.keystore";
/// The sealed KEK's file name.
pub const SEALED_KEK: &str = "kek.sealed";
/// The ciphertext format version.
const FORMAT: u8 = 1;
/// The largest plaintext Encrypt takes: a DEK seed is 32 bytes.
pub const MAX_PLAINTEXT: usize = 512;

/// The gRPC method paths.
pub mod method {
    /// Status.
    pub const STATUS: &str = "/v2.KeyManagementService/Status";
    /// Encrypt.
    pub const ENCRYPT: &str = "/v2.KeyManagementService/Encrypt";
    /// Decrypt.
    pub const DECRYPT: &str = "/v2.KeyManagementService/Decrypt";
}

/// A plugin holding one KEK.
pub struct Plugin {
    aead: Aes256GcmAead,
    key_id: String,
}

impl Plugin {
    /// A plugin over `kek`, named `key_id`. The caller's copy of the key is its own.
    pub fn from_kek(kek: &[u8; AES256_KEY_LEN], key_id: impl Into<String>) -> Self {
        Self {
            aead: Aes256GcmAead::new(kek),
            key_id: key_id.into(),
        }
    }

    /// The key id Encrypt reports.
    pub fn key_id(&self) -> &str {
        &self.key_id
    }

    /// Create a plugin directory: a new keystore wrapped under `wrap` and a new KEK
    /// sealed to it. Refuses a directory that already holds either.
    pub fn init(dir: &Path, wrap: &RootWrap) -> Result<String, String> {
        let keystore_path = dir.join(KEYSTORE);
        let kek_path = dir.join(SEALED_KEK);
        for p in [&keystore_path, &kek_path] {
            if p.exists() {
                return Err(format!(
                    "{} exists: a plugin's keys are made once",
                    p.display()
                ));
            }
        }
        create_private_dir(dir)?;
        let keystore = Keystore::generate("mg-kms-plugin", SigId::MlDsa65, &mut OsRng)
            .map_err(|e| format!("cannot make a keystore: {e:?}"))?;
        keystore
            .write(&keystore_path, wrap, &mut OsRng)
            .map_err(|e| format!("cannot write {}: {e:?}", keystore_path.display()))?;
        let sealer = KmsSealer::new(Kms::new(fips_provider(), keystore.trust_root()));
        let mut kek = [0u8; AES256_KEY_LEN];
        OsRng.fill(&mut kek);
        let sealed = sealer.seal(KEK_AAD, &kek);
        kek.zeroize();
        let sealed = sealed.map_err(|e| format!("cannot seal the KEK: {e}"))?;
        write_private(&kek_path, &sealed)?;
        Ok(key_id_of(&sealed))
    }

    /// Open a plugin directory: unlock the keystore under `wrap` and unseal the KEK.
    pub fn open(dir: &Path, wrap: &RootWrap) -> Result<Self, String> {
        let keystore_path = dir.join(KEYSTORE);
        let keystore = Keystore::read(&keystore_path, wrap)
            .map_err(|e| format!("{}: {e:?}", keystore_path.display()))?;
        let sealed = fs::read(dir.join(SEALED_KEK))
            .map_err(|e| format!("cannot read {}: {e}", dir.join(SEALED_KEK).display()))?;
        let sealer = KmsSealer::new(Kms::new(fips_provider(), keystore.trust_root()));
        let mut kek = sealer
            .unseal(KEK_AAD, &sealed)
            .map_err(|e| format!("the KEK does not unseal: {e}"))?;
        let key: Result<[u8; AES256_KEY_LEN], _> = kek.as_slice().try_into();
        kek.zeroize();
        let mut key = key.map_err(|_| "the sealed KEK is not 256 bits".to_string())?;
        let plugin = Self::from_kek(&key, key_id_of(&sealed));
        key.zeroize();
        Ok(plugin)
    }

    fn aad(&self) -> Vec<u8> {
        let mut aad = DOMAIN.to_vec();
        aad.push(0);
        aad.extend_from_slice(self.key_id.as_bytes());
        aad
    }

    /// Encrypt a DEK seed.
    pub fn encrypt(&self, plaintext: &[u8]) -> Result<Vec<u8>, String> {
        if plaintext.is_empty() || plaintext.len() > MAX_PLAINTEXT {
            return Err(format!(
                "a plaintext of {} bytes: 1 to {MAX_PLAINTEXT} are accepted",
                plaintext.len()
            ));
        }
        let mut nonce = [0u8; GCM_NONCE_LEN];
        OsRng.fill(&mut nonce);
        let sealed = self
            .aead
            .seal(&nonce, &self.aad(), plaintext)
            .map_err(|_| "encryption failed".to_string())?;
        let mut out = Vec::with_capacity(1 + GCM_NONCE_LEN + sealed.len());
        out.push(FORMAT);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&sealed);
        Ok(out)
    }

    /// Decrypt what [`Plugin::encrypt`] made under `key_id`.
    pub fn decrypt(&self, key_id: &str, ciphertext: &[u8]) -> Result<Vec<u8>, String> {
        if key_id != self.key_id {
            return Err(format!(
                "key {key_id:?} is not this plugin's ({})",
                self.key_id
            ));
        }
        if ciphertext.len() < 1 + GCM_NONCE_LEN + 16 || ciphertext[0] != FORMAT {
            return Err("not a ciphertext this plugin made".into());
        }
        let nonce: [u8; GCM_NONCE_LEN] = ciphertext[1..1 + GCM_NONCE_LEN]
            .try_into()
            .expect("length checked");
        self.aead
            .open(&nonce, &self.aad(), &ciphertext[1 + GCM_NONCE_LEN..])
            .map_err(|_| "the ciphertext does not authenticate".to_string())
    }

    /// Whether a fresh round trip under the KEK works.
    pub fn healthy(&self) -> bool {
        let probe = [0x5a; 32];
        self.encrypt(&probe)
            .and_then(|c| self.decrypt(&self.key_id, &c))
            .is_ok_and(|p| p == probe)
    }
}

impl Handler for Plugin {
    fn call(&self, path: &str, request: &[u8]) -> Result<Vec<u8>, (u32, String)> {
        let bad = |e: &str| (status::INVALID_ARGUMENT, e.to_string());
        match path {
            method::STATUS => Ok(StatusResponse {
                version: "v2".into(),
                healthz: if self.healthy() {
                    "ok"
                } else {
                    "the KEK round trip failed"
                }
                .into(),
                key_id: self.key_id.clone(),
            }
            .encode()),
            method::ENCRYPT => {
                let req = EncryptRequest::decode(request).map_err(bad)?;
                let ciphertext = self.encrypt(&req.plaintext).map_err(|e| bad(&e))?;
                log("Encrypt", &req.uid, "ok");
                Ok(EncryptResponse {
                    ciphertext,
                    key_id: self.key_id.clone(),
                }
                .encode())
            }
            method::DECRYPT => {
                let req = DecryptRequest::decode(request).map_err(bad)?;
                match self.decrypt(&req.key_id, &req.ciphertext) {
                    Ok(plaintext) => {
                        log("Decrypt", &req.uid, "ok");
                        Ok(DecryptResponse { plaintext }.encode())
                    }
                    Err(e) => {
                        log("Decrypt", &req.uid, &e);
                        Err((status::INVALID_ARGUMENT, e))
                    }
                }
            }
            other => Err((status::UNIMPLEMENTED, format!("no method {other}"))),
        }
    }
}

/// One line on stderr per call: the method, the API server's request id and the
/// outcome. Never a key, a plaintext or a ciphertext.
fn log(method: &str, uid: &str, outcome: &str) {
    let uid: String = uid.chars().filter(|c| !c.is_control()).take(64).collect();
    eprintln!("mg-kms-plugin: {method} uid={uid} {outcome}");
}

fn key_id_of(sealed: &[u8]) -> String {
    let d = pqc_agility::sha256(sealed);
    let hex = attest::hex::hex(&d[..16]);
    format!("midgard-{hex}")
}

fn create_private_dir(dir: &Path) -> Result<(), String> {
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
        .map_err(|e| format!("cannot create {}: {e}", dir.display()))
}

fn write_private(path: &PathBuf, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut o = fs::OpenOptions::new();
    o.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o
        .open(path)
        .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    f.write_all(bytes)
        .and_then(|_| f.sync_all())
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}
