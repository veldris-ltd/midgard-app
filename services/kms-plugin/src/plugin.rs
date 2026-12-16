//! The KMS v2 plugin's keys and its three methods. [VLD-ANB-MIDGARD-0018] [NFR-SEC-1]
//!
//! A plugin directory holds:
//!
//! ```text
//! DIR/kms-plugin.keystore   a Midgard keystore (format version 3), wrapped under the
//!                           operator's passphrase: its trust root seals the KEK
//! DIR/kek.sealed            the key-encryption key new data is encrypted under: 256
//!                           bits, sealed to that root with the Midgard KMS envelope
//!                           (AES-256-GCM under ML-KEM-1024)
//! DIR/keks/<key id>.sealed  further KEKs, sealed the same way, that only decrypt
//! DIR/retired/              KEKs taken out of use; never loaded
//! ```
//!
//! The API server generates its own data-encryption keys and asks the plugin to
//! encrypt each DEK seed. The plugin encrypts it under the KEK with AES-256-GCM and a
//! random nonce, binding the domain [`DOMAIN`] and the key id, so a ciphertext is
//! `0x01 ‖ nonce ‖ ciphertext ‖ tag`: 61 bytes for a 32-byte seed, well under the API's
//! 1 kB. The key id is `midgard-` and the first 32 hex digits of the SHA-256 of
//! `kek.sealed`: stable for a KEK, new for a new one, and saying nothing about the key.
//! A decrypt for a key id that is not held is refused.
//!
//! ## Rotating the KEK
//! Every control-plane node runs its own plugin, and the API server on any of them may
//! read what another wrote. So a new KEK must be able to decrypt **everywhere** before it
//! encrypts **anywhere**: [`Plugin::add_key`] makes one that only decrypts; once every
//! node holds it, [`Plugin::use_key`] makes it the one new data is encrypted under, and
//! keeps the old one for decrypting; once every Secret has been written again,
//! [`Plugin::retire_key`] takes the old one out of use. Retiring moves the file aside and
//! deletes nothing, because a KEK some Secret still needs cannot be made again.
//!
//! A running plugin notices the change at the API server's next Status call (it makes one
//! a minute) and needs no restart. Keys that do not all load leave the ones in use as
//! they were.
//!
//! Status answers `v2`, the key id, and `ok` only after a fresh encrypt and decrypt
//! round trip under the KEK succeeds.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{RwLock, RwLockReadGuard};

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
/// The directory of KEKs that only decrypt.
pub const KEKS: &str = "keks";
/// The directory of KEKs taken out of use.
pub const RETIRED: &str = "retired";
/// The most KEKs held at once.
pub const MAX_KEYS: usize = 16;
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

/// The KEKs in use: one encrypts, all decrypt.
struct Keys {
    primary: String,
    keys: BTreeMap<String, Aes256GcmAead>,
}

/// Where a plugin's KEKs came from, to load them again when they change.
struct Source {
    dir: PathBuf,
    sealer: Box<dyn Sealer>,
}

/// A plugin holding one or more KEKs.
pub struct Plugin {
    keys: RwLock<Keys>,
    source: Option<Source>,
}

/// The sealed KEKs of a plugin directory: the primary's id, and every file by key id.
struct OnDisk {
    primary: String,
    sealed: BTreeMap<String, Vec<u8>>,
}

impl OnDisk {
    fn read(dir: &Path) -> Result<Self, String> {
        let read = |p: &Path| fs::read(p).map_err(|e| format!("cannot read {}: {e}", p.display()));
        let current = read(&dir.join(SEALED_KEK))?;
        let primary = key_id_of(&current);
        let mut sealed = BTreeMap::from([(primary.clone(), current)]);
        let keks = dir.join(KEKS);
        let entries = match fs::read_dir(&keks) {
            Ok(entries) => Some(entries),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("cannot read {}: {e}", keks.display())),
        };
        for entry in entries.into_iter().flatten() {
            let path = entry
                .map_err(|e| format!("cannot read {}: {e}", keks.display()))?
                .path();
            // Anything else here (a half-written copy) is not a key yet.
            let Some(named) = path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_suffix(".sealed"))
                .filter(|n| is_key_id(n))
            else {
                continue;
            };
            let bytes = read(&path)?;
            let id = key_id_of(&bytes);
            if id != named {
                return Err(format!("{} holds another key, {id}", path.display()));
            }
            sealed.insert(id, bytes);
        }
        if sealed.len() > MAX_KEYS {
            return Err(format!(
                "{} keys: at most {MAX_KEYS} are held; retire the ones no longer used",
                sealed.len()
            ));
        }
        Ok(Self { primary, sealed })
    }

    fn unseal(&self, sealer: &dyn Sealer) -> Result<Keys, String> {
        let mut keys = BTreeMap::new();
        for (id, sealed) in &self.sealed {
            let mut kek = sealer
                .unseal(KEK_AAD, sealed)
                .map_err(|e| format!("the KEK {id} does not unseal: {e}"))?;
            let key: Result<[u8; AES256_KEY_LEN], _> = kek.as_slice().try_into();
            kek.zeroize();
            let mut key = key.map_err(|_| format!("the sealed KEK {id} is not 256 bits"))?;
            keys.insert(id.clone(), Aes256GcmAead::new(&key));
            key.zeroize();
        }
        Ok(Keys {
            primary: self.primary.clone(),
            keys,
        })
    }
}

impl Plugin {
    /// A plugin over `kek`, named `key_id`. The caller's copy of the key is its own.
    pub fn from_kek(kek: &[u8; AES256_KEY_LEN], key_id: impl Into<String>) -> Self {
        let primary = key_id.into();
        Self {
            keys: RwLock::new(Keys {
                keys: BTreeMap::from([(primary.clone(), Aes256GcmAead::new(kek))]),
                primary,
            }),
            source: None,
        }
    }

    fn keys(&self) -> RwLockReadGuard<'_, Keys> {
        self.keys.read().unwrap_or_else(|p| p.into_inner())
    }

    /// The key id Encrypt reports.
    pub fn key_id(&self) -> String {
        self.keys().primary.clone()
    }

    /// Every key id this plugin decrypts for, in order.
    pub fn key_ids(&self) -> Vec<String> {
        self.keys().keys.keys().cloned().collect()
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
        let sealed = new_kek(&sealer)?;
        write_private(&kek_path, &sealed)?;
        Ok(key_id_of(&sealed))
    }

    /// Open a plugin directory: unlock the keystore under `wrap` and unseal its KEKs.
    pub fn open(dir: &Path, wrap: &RootWrap) -> Result<Self, String> {
        let sealer = unlock(dir, wrap)?;
        let keys = OnDisk::read(dir)?.unseal(sealer.as_ref())?;
        Ok(Self {
            keys: RwLock::new(keys),
            source: Some(Source {
                dir: dir.to_path_buf(),
                sealer,
            }),
        })
    }

    /// Load the KEKs again if the directory's have changed; whether they had. On an error
    /// the ones in use stay as they were.
    pub fn reload(&self) -> Result<bool, String> {
        let Some(source) = &self.source else {
            return Ok(false);
        };
        let disk = OnDisk::read(&source.dir)?;
        {
            let held = self.keys();
            if held.primary == disk.primary && held.keys.keys().eq(disk.sealed.keys()) {
                return Ok(false);
            }
        }
        let keys = disk.unseal(source.sealer.as_ref())?;
        *self.keys.write().unwrap_or_else(|p| p.into_inner()) = keys;
        Ok(true)
    }

    /// Make a new KEK that only decrypts; its key id. The first step of a rotation.
    pub fn add_key(dir: &Path, wrap: &RootWrap) -> Result<String, String> {
        let sealer = unlock(dir, wrap)?;
        if OnDisk::read(dir)?.sealed.len() >= MAX_KEYS {
            return Err(format!("{MAX_KEYS} keys are held: retire one first"));
        }
        let sealed = new_kek(sealer.as_ref())?;
        let id = key_id_of(&sealed);
        create_private_dir(&dir.join(KEKS))?;
        replace_private(&kek_path(dir, &id), &sealed)?;
        Ok(id)
    }

    /// Encrypt new data under `id` from now on, keeping the KEK it takes over from for
    /// decrypting. `id` must be held, and must unseal. Every node must hold it already.
    pub fn use_key(dir: &Path, wrap: &RootWrap, id: &str) -> Result<(), String> {
        let sealer = unlock(dir, wrap)?;
        let disk = OnDisk::read(dir)?;
        let sealed = disk
            .sealed
            .get(id)
            .ok_or_else(|| format!("key {id:?} is not held here: add it first"))?;
        disk.unseal(sealer.as_ref())?;
        if disk.primary == id {
            return Ok(());
        }
        // The old one is safe in its own file before its place is taken.
        create_private_dir(&dir.join(KEKS))?;
        replace_private(&kek_path(dir, &disk.primary), &disk.sealed[&disk.primary])?;
        replace_private(&dir.join(SEALED_KEK), sealed)
    }

    /// Take the KEK `id` out of use: nothing encrypted under it can be read after this.
    /// Its file is moved to `retired/`, not deleted. The one in use for encrypting
    /// cannot be retired.
    pub fn retire_key(dir: &Path, id: &str) -> Result<PathBuf, String> {
        let disk = OnDisk::read(dir)?;
        if disk.primary == id {
            return Err(format!("key {id} encrypts new data: use another first"));
        }
        if !disk.sealed.contains_key(id) {
            return Err(format!("key {id:?} is not held here"));
        }
        create_private_dir(&dir.join(RETIRED))?;
        let to = dir.join(RETIRED).join(format!("{id}.sealed"));
        fs::rename(kek_path(dir, id), &to)
            .map_err(|e| format!("cannot move the key to {}: {e}", to.display()))?;
        sync_dir(&dir.join(KEKS))?;
        sync_dir(&dir.join(RETIRED))?;
        Ok(to)
    }

    /// The key ids a directory holds, and which of them encrypts.
    pub fn list_keys(dir: &Path) -> Result<(String, Vec<String>), String> {
        let disk = OnDisk::read(dir)?;
        Ok((disk.primary, disk.sealed.into_keys().collect()))
    }

    /// Encrypt a DEK seed; the ciphertext, and the id of the key it is under.
    pub fn encrypt(&self, plaintext: &[u8]) -> Result<(Vec<u8>, String), String> {
        if plaintext.is_empty() || plaintext.len() > MAX_PLAINTEXT {
            return Err(format!(
                "a plaintext of {} bytes: 1 to {MAX_PLAINTEXT} are accepted",
                plaintext.len()
            ));
        }
        let mut nonce = [0u8; GCM_NONCE_LEN];
        OsRng.fill(&mut nonce);
        // One look at the keys, so the id named is the key used.
        let keys = self.keys();
        let id = keys.primary.clone();
        let sealed = keys
            .keys
            .get(&id)
            .ok_or("no key to encrypt under")?
            .seal(&nonce, &aad(&id), plaintext)
            .map_err(|_| "encryption failed".to_string())?;
        let mut out = Vec::with_capacity(1 + GCM_NONCE_LEN + sealed.len());
        out.push(FORMAT);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&sealed);
        Ok((out, id))
    }

    /// Decrypt what [`Plugin::encrypt`] made under `key_id`.
    pub fn decrypt(&self, key_id: &str, ciphertext: &[u8]) -> Result<Vec<u8>, String> {
        let keys = self.keys();
        let aead = keys
            .keys
            .get(key_id)
            .ok_or_else(|| format!("key {key_id:?} is not one this plugin holds"))?;
        if ciphertext.len() < 1 + GCM_NONCE_LEN + 16 || ciphertext[0] != FORMAT {
            return Err("not a ciphertext this plugin made".into());
        }
        let nonce: [u8; GCM_NONCE_LEN] = ciphertext[1..1 + GCM_NONCE_LEN]
            .try_into()
            .expect("length checked");
        aead.open(&nonce, &aad(key_id), &ciphertext[1 + GCM_NONCE_LEN..])
            .map_err(|_| "the ciphertext does not authenticate".to_string())
    }

    /// Whether a fresh round trip under the KEK in use works.
    pub fn healthy(&self) -> bool {
        let probe = [0x5a; 32];
        self.encrypt(&probe)
            .and_then(|(c, id)| self.decrypt(&id, &c))
            .is_ok_and(|p| p == probe)
    }
}

impl Plugin {
    /// The keys in use, as a log line names them.
    pub fn describe(&self) -> String {
        let keys = self.keys();
        let others: Vec<&str> = keys
            .keys
            .keys()
            .filter(|k| **k != keys.primary)
            .map(String::as_str)
            .collect();
        match others.is_empty() {
            true => format!("{} encrypts", keys.primary),
            false => format!(
                "{} encrypts, {} decrypt only",
                keys.primary,
                others.join(" ")
            ),
        }
    }
}

/// What a ciphertext under `key_id` is bound to.
fn aad(key_id: &str) -> Vec<u8> {
    let mut aad = DOMAIN.to_vec();
    aad.push(0);
    aad.extend_from_slice(key_id.as_bytes());
    aad
}

fn unlock(dir: &Path, wrap: &RootWrap) -> Result<Box<dyn Sealer>, String> {
    let path = dir.join(KEYSTORE);
    let keystore = Keystore::read(&path, wrap).map_err(|e| format!("{}: {e:?}", path.display()))?;
    Ok(Box::new(KmsSealer::new(Kms::new(
        fips_provider(),
        keystore.trust_root(),
    ))))
}

fn new_kek(sealer: &dyn Sealer) -> Result<Vec<u8>, String> {
    let mut kek = [0u8; AES256_KEY_LEN];
    OsRng.fill(&mut kek);
    let sealed = sealer.seal(KEK_AAD, &kek);
    kek.zeroize();
    sealed.map_err(|e| format!("cannot seal the KEK: {e}"))
}

/// Whether `s` is a key id this plugin makes, and so safe as a file name.
fn is_key_id(s: &str) -> bool {
    s.strip_prefix("midgard-")
        .is_some_and(|h| h.len() == 32 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

fn kek_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(KEKS).join(format!("{id}.sealed"))
}

/// Write `path` in one rename, so it holds the old bytes or the new, never part of them.
fn replace_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let _ = fs::remove_file(&tmp);
    write_private(&tmp, bytes)?;
    fs::rename(&tmp, path).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    sync_dir(path.parent().unwrap_or(Path::new(".")))
}

/// Make a rename in `dir` last through a power loss.
fn sync_dir(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    fs::File::open(dir)
        .and_then(|d| d.sync_all())
        .map_err(|e| format!("cannot sync {}: {e}", dir.display()))?;
    let _ = dir;
    Ok(())
}

impl Handler for Plugin {
    fn call(&self, path: &str, request: &[u8]) -> Result<Vec<u8>, (u32, String)> {
        let bad = |e: &str| (status::INVALID_ARGUMENT, e.to_string());
        match path {
            method::STATUS => {
                match self.reload() {
                    Ok(true) => eprintln!("mg-kms-plugin: keys changed: {}", self.describe()),
                    Ok(false) => {}
                    // The keys in use still work; what is on disk does not.
                    Err(e) => eprintln!(
                        "mg-kms-plugin: keys NOT reloaded, still {}: {e}",
                        self.describe()
                    ),
                }
                Ok(StatusResponse {
                    version: "v2".into(),
                    healthz: if self.healthy() {
                        "ok"
                    } else {
                        "the KEK round trip failed"
                    }
                    .into(),
                    key_id: self.key_id(),
                }
                .encode())
            }
            method::ENCRYPT => {
                let req = EncryptRequest::decode(request).map_err(bad)?;
                let (ciphertext, key_id) = self.encrypt(&req.plaintext).map_err(|e| bad(&e))?;
                log("Encrypt", &req.uid, "ok");
                Ok(EncryptResponse { ciphertext, key_id }.encode())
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

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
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
