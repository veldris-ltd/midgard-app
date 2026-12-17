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
//! The anti-rollback floor is persisted beside them (`release.floor`), raised before an
//! artefact's file is written, and checked on boot: every stored artefact must be at or
//! below the floor for its id, and at the floor's version must be the very release the
//! floor recorded. A registry written before it kept a floor adopts one on first open,
//! from the highest release it holds per id. [MG-SEC-14]
//!
//! The release-key trust bundle is kept beside them (`release-trust.bundle` and its
//! `.sig`), once [`DurableArtefactRegistry::adopt_trust_bundle`] has authenticated it
//! against the release anchors and found it a successor of the one held. An artefact
//! whose release signature (its `<id>.sig` attestation) was made by a key that bundle
//! revokes, or does not list, is **quarantined** with its siblings: it stays in the
//! registry, listed as such, and the deploy gate refuses it. Nothing is deleted, so
//! the evidence stays where it was. [AC-RF-SC-8c] [AC-RF-B-1b] [RF-SC-8]

// The module is gated at its declaration in lib.rs; repeating the cfg here is
// the same attribute applied twice (clippy::duplicated_attributes).

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use pqc_agility::{SigId, Signature, VerifyingKey};

use attest::trust_bundle::{self, TrustBundle};
use attest::{ReleaseFloor, TrustAnchors};

use crate::error::RegistryError;
use crate::manifest::{ArtefactManifest, ArtefactRef};
use crate::registry::{release_digest, ArtefactRegistry};
use crate::signed::SignedArtefact;

const EXT: &str = "artefact";

/// The persisted anti-rollback floor's file name. [MG-SEC-14]
const FLOOR_FILE: &str = "release.floor";

/// An artefact the trust bundle held here quarantines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quarantined {
    /// The artefact.
    pub artefact: ArtefactRef,
    /// The release key whose signature it rests on.
    pub key_id: String,
    /// Why the bundle refuses that key.
    pub reason: String,
}

/// An [`ArtefactRegistry`] whose contents survive a restart, re-verified on boot.
pub struct DurableArtefactRegistry {
    inner: ArtefactRegistry,
    dir: PathBuf,
    release_trust: Option<TrustBundle>,
}

impl DurableArtefactRegistry {
    /// Open (creating if absent) the registry rooted at `dir`, reloading every
    /// persisted artefact and **re-verifying** it against `trust_key`. A tampered
    /// or unsigned on-disk artefact fails closed here.
    pub fn open(dir: impl AsRef<Path>, trust_key: VerifyingKey) -> Result<Self, RegistryError> {
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir).map_err(io)?;
        let floor = ReleaseFloor::open(dir.join(FLOOR_FILE)).map_err(RegistryError::Rollback)?;
        let adopt = !floor.is_persisted();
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

        // What is stored must agree with the floor; a registry from before the floor
        // adopts one from what it holds. [MG-SEC-14]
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
            inner
                .floor_mut()
                .adopt(held.iter().map(|(id, v, d)| (id.as_str(), v.as_str(), *d)))
                .map_err(RegistryError::Rollback)?;
        } else {
            for (id, version, digest) in &held {
                inner
                    .floor()
                    .covers(id, version, digest)
                    .map_err(RegistryError::Rollback)?;
            }
        }

        // The trust bundle was authenticated when it was adopted; what is on disk must
        // still parse, and its signature is checked again by the next adoption.
        let release_trust = match fs::read(dir.join(trust_bundle::BUNDLE_FILE)) {
            Ok(bytes) => Some(
                TrustBundle::parse(&String::from_utf8_lossy(&bytes))
                    .map_err(|e| RegistryError::Io(format!("held trust bundle: {e}")))?,
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(io(e)),
        };

        Ok(Self {
            inner,
            dir,
            release_trust,
        })
    }

    /// The release-key trust bundle held here, if one has been adopted.
    pub fn release_trust(&self) -> Option<&TrustBundle> {
        self.release_trust.as_ref()
    }

    /// Adopt a release-key trust bundle: it must verify against the release anchors
    /// and replace the one held (a later version that keeps every key and every
    /// revocation, signed by a key the held bundle does not revoke). It is persisted
    /// before it takes effect. Returns what it quarantines. [AC-RF-SC-8c]
    pub fn adopt_trust_bundle(
        &mut self,
        bytes: &[u8],
        sig: &[u8],
        release_anchors: &TrustAnchors,
    ) -> Result<Vec<Quarantined>, RegistryError> {
        let next = TrustBundle::verify(bytes, sig, release_anchors)
            .map_err(|e| RegistryError::Trust(e.to_string()))?;
        if let Some(held) = &self.release_trust {
            next.check_successor(held)
                .map_err(|e| RegistryError::Trust(e.to_string()))?;
        }
        let path = self.dir.join(trust_bundle::BUNDLE_FILE);
        atomic_write(&trust_bundle::sig_path(&path), sig)?;
        atomic_write(&path, bytes)?;
        self.release_trust = Some(next);
        Ok(self.quarantined())
    }

    /// The release key an artefact's release signature was made by: the key id in the
    /// `<id>.sig` attestation admitted beside it, at the same version.
    pub fn release_key_of(&self, id: &str, version: &str) -> Option<String> {
        let base = base_id(id);
        let sig = self.inner.get(&format!("{base}.sig"), version)?;
        let env = attest::envelope::SigEnvelope::parse(&sig.payload).ok()?;
        (env.domain == attest::DOMAIN_LABEL).then_some(env.key_id)
    }

    /// Every artefact the held trust bundle quarantines, sorted. Empty with no bundle.
    pub fn quarantined(&self) -> Vec<Quarantined> {
        let Some(bundle) = &self.release_trust else {
            return Vec::new();
        };
        self.inner
            .refs()
            .into_iter()
            .filter_map(|r| {
                let (key_id, reason) = match self.release_key_of(&r.id, &r.version) {
                    Some(key_id) => {
                        let reason = bundle.admit_signature(&key_id).err()?.to_string();
                        (key_id, reason)
                    }
                    None => (
                        String::new(),
                        "no release signature is held beside it".to_string(),
                    ),
                };
                Some(Quarantined {
                    artefact: r,
                    key_id,
                    reason,
                })
            })
            .collect()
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
        let artefact = self.inner.verify_for_deploy(id, version)?;
        if let Some(bundle) = &self.release_trust {
            // An artefact whose release signature cannot be found is not deployable
            // under a bundle: which key it rests on is the question asked.
            let key_id =
                self.release_key_of(id, version)
                    .ok_or_else(|| RegistryError::Quarantined {
                        id: id.to_string(),
                        version: version.to_string(),
                        reason: "no release signature is held beside it".into(),
                    })?;
            bundle
                .admit_signature(&key_id)
                .map_err(|e| RegistryError::Quarantined {
                    id: id.to_string(),
                    version: version.to_string(),
                    reason: e.to_string(),
                })?;
        }
        Ok(artefact)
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

fn hex(bytes: &[u8]) -> String {
    const LUT: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(LUT[(b >> 4) as usize] as char);
        s.push(LUT[(b & 0x0f) as usize] as char);
    }
    s
}

/// The artefact a bundle file belongs to: `x` for `x`, `x.sig`, `x.att` and
/// `x.repro.json`, as mg-register admits them.
fn base_id(id: &str) -> &str {
    for suffix in [".repro.json", ".sig", ".att"] {
        if let Some(base) = id.strip_suffix(suffix) {
            return base;
        }
    }
    id
}
