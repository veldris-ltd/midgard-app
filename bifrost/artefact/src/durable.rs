//! Durable, integrity-protected artefact registry.
//!
//! Each ingested [`SignedArtefact`] is persisted to its own file under the
//! registry directory (written atomically: temp + `fsync` + rename). Artefacts are
//! public, signed release bundles, so integrity is the artefact's own ML-DSA
//! signature — not encryption: on [`DurableArtefactRegistry::open`] every persisted
//! artefact is decoded and **re-ingested through the same verify-on-ingest path**,
//! so a tampered on-disk artefact fails ML-DSA verification and boot fails closed.
//! [FR-B-1] [FR-B-4] [AC-B-1] [RC-12]
//!
//! The anti-rollback floor is persisted beside them, raised before an artefact's file is
//! written, and checked on boot: every stored artefact must be at or below the floor for
//! its id, and at the floor's version must be the very release the floor recorded.
//! [MG-SEC-14]
//!
//! The floor is **signed by the registry's admission key** (`release.floor.signed`,
//! domain [`attest::accept::BIFROST_REGISTRY_FLOOR`]), the key that signs every artefact
//! in it, and verified under the registry's trust key on every open, so whoever can only
//! write the directory cannot forge or lower it. A floor put back to an earlier signed
//! copy no longer covers the artefacts stored since and is refused, and so is a
//! registry that holds artefacts but no signed floor. A registry written before the
//! floor was signed (a plain `release.floor`, or none) opens only through
//! [`DurableArtefactRegistry::upgrade`], the operator's `mg-register upgrade`, which
//! signs the floor it held, or the highest release it holds per id. (AMN-CRY-030)
//!
//! The admission key is a signing key behind a custodian, so the floor is signed rather
//! than sealed: `mg-register list` opens the registry with the public admission anchor
//! alone, and the key that would seal it is the same key that admits artefacts.

// The module is gated at its declaration in lib.rs; repeating the cfg here is
// the same attribute applied twice (clippy::duplicated_attributes).

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pqc_agility::{SigId, Signature, VerifyingKey};

use attest::accept::{accept, preimage, BIFROST_REGISTRY_FLOOR};
use attest::{FloorStore, ReleaseFloor, RollbackError};

use crate::error::RegistryError;
use crate::manifest::{ArtefactManifest, ArtefactRef};
use crate::registry::{release_digest, ArtefactRegistry};
use crate::signed::SignedArtefact;

const EXT: &str = "artefact";

/// The signed anti-rollback floor's file name. (AMN-CRY-030) [MG-SEC-14]
const FLOOR_FILE: &str = "release.floor.signed";
/// The unsigned floor an earlier build kept; read only by
/// [`DurableArtefactRegistry::upgrade`]. [MG-SEC-14]
const LEGACY_FLOOR_FILE: &str = "release.floor";
/// The line that carries the floor's signature, after its text.
const SIGNATURE_PREFIX: &str = "signature ";

/// Signs a floor's preimage with the registry's admission key, inside its custodian
/// (`kms::SigningRoot::sign`). (AMN-CRY-030)
pub type FloorSigner = Arc<dyn Fn(&[u8]) -> Result<Signature, String> + Send + Sync>;

/// The signed floor file: the floor's text, then a `signature <alg> <hex>` line over
/// [`BIFROST_REGISTRY_FLOOR`] and that text. Without a signer it refuses to raise the
/// floor: a registry opened to be read cannot admit. (AMN-CRY-030)
struct SignedFloorFile {
    path: PathBuf,
    signer: Option<FloorSigner>,
}

impl FloorStore for SignedFloorFile {
    fn save(&self, text: &str) -> Result<(), String> {
        let signer = self.signer.as_ref().ok_or(
            "the registry was opened without its admission key, so it cannot admit anything",
        )?;
        let signature = signer(&preimage(&BIFROST_REGISTRY_FLOOR, text.as_bytes()))?;
        let mut file = text.to_string();
        file.push_str(&format!(
            "{SIGNATURE_PREFIX}{} {}\n",
            signature.alg().as_u8(),
            hex(signature.as_bytes())
        ));
        atomic_write(&self.path, file.as_bytes()).map_err(|e| e.to_string())
    }
}

/// Read and verify the signed floor at `path` under `trust_key`: its text, or `None`
/// if there is no file. A floor that does not verify is refused. (AMN-CRY-030)
fn read_signed_floor(
    path: &Path,
    trust_key: &VerifyingKey,
) -> Result<Option<String>, RegistryError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io(e)),
    };
    let refused = |why: &str| {
        RegistryError::Rollback(RollbackError::Io(format!("{}: {why}", path.display())))
    };
    let text = String::from_utf8(bytes).map_err(|_| refused("not text"))?;
    let body_end = text.trim_end_matches('\n').rfind('\n').map_or(0, |i| i + 1);
    let (body, sig_line) = text.split_at(body_end);
    let sig_line = sig_line
        .strip_suffix('\n')
        .and_then(|l| l.strip_prefix(SIGNATURE_PREFIX))
        .ok_or_else(|| refused("the floor is not signed"))?;
    let (alg, sig_hex) = sig_line
        .split_once(' ')
        .ok_or_else(|| refused("malformed signature line"))?;
    let alg = alg
        .parse::<u8>()
        .ok()
        .and_then(SigId::from_u8)
        .ok_or_else(|| refused("unknown signature algorithm"))?;
    let sig = unhex(sig_hex).ok_or_else(|| refused("malformed signature"))?;
    accept(
        &BIFROST_REGISTRY_FLOOR,
        body.as_bytes(),
        trust_key,
        &Signature::new(alg, sig),
        &[crate::manifest::BIFROST_SIG_ALG],
    )
    .map_err(|e| refused(&format!("the floor's signature does not verify: {e}")))?;
    Ok(Some(body.to_string()))
}

/// An [`ArtefactRegistry`] whose contents survive a restart, re-verified on boot.
pub struct DurableArtefactRegistry {
    inner: ArtefactRegistry,
    dir: PathBuf,
}

impl DurableArtefactRegistry {
    /// Open (creating if absent) the registry rooted at `dir` to be read, reloading
    /// every persisted artefact and **re-verifying** it against `trust_key`. A tampered
    /// or unsigned on-disk artefact fails closed here, and so does a floor that is not
    /// signed under `trust_key`, or missing from a registry that holds artefacts
    /// (AMN-CRY-030). Opened this way the registry cannot admit anything: see
    /// [`open_signing`](Self::open_signing).
    pub fn open(dir: impl AsRef<Path>, trust_key: VerifyingKey) -> Result<Self, RegistryError> {
        Self::open_inner(dir.as_ref(), trust_key, None, false)
    }

    /// [`open`](Self::open), able to admit: every rise of the floor is signed by
    /// `signer`, the registry's admission key. (AMN-CRY-030)
    pub fn open_signing(
        dir: impl AsRef<Path>,
        trust_key: VerifyingKey,
        signer: FloorSigner,
    ) -> Result<Self, RegistryError> {
        Self::open_inner(dir.as_ref(), trust_key, Some(signer), false)
    }

    /// Open a registry an earlier build wrote, whose floor is unsigned (or absent), and
    /// sign it with `signer`: the floor it held, raised to the highest release it holds
    /// per id. Every artefact is re-verified first. The operator's one-off
    /// `mg-register upgrade`; never a boot path, since it trusts the directory's floor.
    /// A registry whose floor is already signed opens as with
    /// [`open_signing`](Self::open_signing). (AMN-CRY-030)
    pub fn upgrade(
        dir: impl AsRef<Path>,
        trust_key: VerifyingKey,
        signer: FloorSigner,
    ) -> Result<Self, RegistryError> {
        Self::open_inner(dir.as_ref(), trust_key, Some(signer), true)
    }

    fn open_inner(
        dir: &Path,
        trust_key: VerifyingKey,
        signer: Option<FloorSigner>,
        upgrading: bool,
    ) -> Result<Self, RegistryError> {
        let dir = dir.to_path_buf();
        fs::create_dir_all(&dir).map_err(io)?;
        let floor_path = dir.join(FLOOR_FILE);
        let legacy_path = dir.join(LEGACY_FLOOR_FILE);
        let signed = read_signed_floor(&floor_path, &trust_key)?;
        let had_floor = signed.is_some();
        let adopt = !had_floor && upgrading;
        // On upgrade only, the unsigned floor an earlier build kept is where the signed
        // one starts.
        let text = match (signed, adopt) {
            (Some(text), _) => Some(text),
            (None, true) => match fs::read_to_string(&legacy_path) {
                Ok(text) => Some(text),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(io(e)),
            },
            (None, false) => None,
        };
        let store: Arc<dyn FloorStore> = Arc::new(SignedFloorFile {
            path: floor_path.clone(),
            signer,
        });
        let floor =
            ReleaseFloor::with_store(text.as_deref(), store).map_err(RegistryError::Rollback)?;
        let mut inner = ArtefactRegistry::with_floor(trust_key, floor);

        for entry in fs::read_dir(&dir).map_err(io)? {
            let path = entry.map_err(io)?.path();
            if path.extension().and_then(|s| s.to_str()) != Some(EXT) {
                continue;
            }
            let bytes = fs::read(&path).map_err(io)?;
            let artefact = decode_artefact(&bytes)?;
            // Re-verify on boot (fails closed).
            inner.restore(artefact)?;
        }

        // What is stored must agree with the floor; on upgrade, the floor adopts what
        // the registry holds. [MG-SEC-14]
        let held: Vec<(String, String, [u8; 32])> = inner
            .artefacts()
            .map(|a| {
                (
                    a.manifest.id.clone(),
                    a.manifest.version.clone(),
                    release_digest(a),
                )
            })
            .collect();
        if adopt {
            // Raised to everything held, and signed. (AMN-CRY-030)
            inner
                .floor_mut()
                .adopt(held.iter().map(|(id, v, d)| (id.as_str(), v.as_str(), *d)))
                .map_err(RegistryError::Rollback)?;
            if legacy_path.exists() {
                fs::remove_file(&legacy_path).map_err(io)?;
            }
        } else if !had_floor && (!held.is_empty() || legacy_path.exists()) {
            // A registry that has admitted something has a signed floor; without it,
            // the floor was deleted, or this registry predates signed floors.
            // (AMN-CRY-030)
            return Err(RegistryError::Rollback(RollbackError::Io(format!(
                "{} holds artefacts but no signed release floor ({}): it was deleted, or \
                 the registry was written by an earlier build (run `mg-register upgrade`)",
                dir.display(),
                floor_path.display()
            ))));
        } else {
            for (id, version, digest) in &held {
                inner
                    .floor()
                    .covers(id, version, digest)
                    .map_err(RegistryError::Rollback)?;
            }
        }

        Ok(Self { inner, dir })
    }

    /// Ingest (verify + anti-rollback + store) an artefact and durably persist it: the
    /// floor first, then the artefact. A rejected artefact never touches disk. [AC-B-1]
    /// [MG-SEC-14]
    pub fn ingest(&mut self, artefact: SignedArtefact) -> Result<ArtefactRef, RegistryError> {
        let key = self.inner.ingest(artefact)?;
        let stored = self
            .inner
            .get(&key.id, &key.version)
            .expect("just ingested");
        atomic_write(&self.blob_path(&key), &encode_artefact(stored))?;
        Ok(key)
    }

    /// Look up without re-verifying (inspection).
    pub fn get(&self, id: &str, version: &str) -> Option<&SignedArtefact> {
        self.inner.get(id, version)
    }

    /// The deploy gate: re-verify the artefact before handing it to a rollout.
    pub fn verify_for_deploy(
        &self,
        id: &str,
        version: &str,
    ) -> Result<&SignedArtefact, RegistryError> {
        self.inner.verify_for_deploy(id, version)
    }

    /// Every registered artefact's reference, sorted. [AC-RF-SC-5c]
    pub fn refs(&self) -> Vec<ArtefactRef> {
        self.inner.refs()
    }

    /// Number of registered artefacts.
    pub fn len(&self) -> usize {
        self.inner.len()
    }
    /// Whether the registry is empty.
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    fn blob_path(&self, key: &ArtefactRef) -> PathBuf {
        // Collision-free filename from the (id, version) pair.
        let mut raw = key.id.clone().into_bytes();
        raw.push(0);
        raw.extend_from_slice(key.version.as_bytes());
        self.dir.join(format!("{}.{EXT}", hex(&raw)))
    }
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), RegistryError> {
    let tmp = path.with_extension("tmp");
    {
        let mut opts = OpenOptions::new();
        opts.create(true).write(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f: File = opts.open(&tmp).map_err(io)?;
        f.write_all(bytes).map_err(io)?;
        f.sync_all().map_err(io)?;
    }
    fs::rename(&tmp, path).map_err(io)?;
    Ok(())
}

fn io(e: std::io::Error) -> RegistryError {
    RegistryError::Io(e.to_string())
}

// --- SignedArtefact codec (no serde; length-prefixed) ---------------------

fn put_bytes(o: &mut Vec<u8>, b: &[u8]) {
    o.extend_from_slice(&(b.len() as u32).to_le_bytes());
    o.extend_from_slice(b);
}

fn encode_artefact(a: &SignedArtefact) -> Vec<u8> {
    let mut o = Vec::new();
    put_bytes(&mut o, a.manifest.id.as_bytes());
    put_bytes(&mut o, a.manifest.version.as_bytes());
    put_bytes(&mut o, a.manifest.component.as_bytes());
    o.extend_from_slice(&a.manifest.payload_sha256);
    o.extend_from_slice(&a.manifest.sbom_sha256);
    put_bytes(&mut o, a.sbom.as_bytes());
    put_bytes(&mut o, &a.payload);
    o.push(a.signature.alg().as_u8());
    put_bytes(&mut o, a.signature.as_bytes());
    o
}

struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], RegistryError> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|&e| e <= self.b.len())
            .ok_or_else(|| RegistryError::Io("codec truncated".into()))?;
        let s = &self.b[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, RegistryError> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<usize, RegistryError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    }
    fn arr32(&mut self) -> Result<[u8; 32], RegistryError> {
        let mut a = [0u8; 32];
        a.copy_from_slice(self.take(32)?);
        Ok(a)
    }
    fn bytes(&mut self) -> Result<Vec<u8>, RegistryError> {
        let n = self.u32()?;
        Ok(self.take(n)?.to_vec())
    }
    fn string(&mut self) -> Result<String, RegistryError> {
        String::from_utf8(self.bytes()?).map_err(|_| RegistryError::Io("codec invalid utf8".into()))
    }
}

fn decode_artefact(b: &[u8]) -> Result<SignedArtefact, RegistryError> {
    let mut r = Reader { b, pos: 0 };
    let manifest = ArtefactManifest {
        id: r.string()?,
        version: r.string()?,
        component: r.string()?,
        payload_sha256: r.arr32()?,
        sbom_sha256: r.arr32()?,
    };
    let sbom = r.string()?;
    let payload = r.bytes()?;
    let alg = SigId::from_u8(r.u8()?).ok_or_else(|| RegistryError::Io("unknown sig alg".into()))?;
    let sig = Signature::new(alg, r.bytes()?);
    if r.pos != b.len() {
        return Err(RegistryError::Io("codec trailing bytes".into()));
    }
    Ok(SignedArtefact {
        manifest,
        sbom,
        payload,
        signature: sig,
    })
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    const LUT: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(LUT[(b >> 4) as usize] as char);
        s.push(LUT[(b & 0x0f) as usize] as char);
    }
    s
}
