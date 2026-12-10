//! The durable, content-addressed backing store for [`DatasetStore`].
//!
//! Layout under the store directory:
//! - `objects/<hex-content-id>` — one immutable, KMS-sealed version blob per
//!   committed snapshot (the `StoredVersion`: its lineage header + the sealed
//!   dataset bytes), behind an **origin tag**: a MAC under the custody root's origin
//!   key ([`Sealer::authenticate`]) over the content id and everything after the tag.
//!   Content-addressed and write-once, written atomically (temp + rename) so a crash
//!   mid-commit never leaves a partial blob.
//! - `refs.sealed` — every branch and the content id it points at, in one
//!   [`SealedCell`]: sealed with an origin tag and committed by an authenticated head
//!   to its generation, replaced atomically on every commit.
//!
//! On [`DurableDatasetStore::open`] every blob is loaded (its origin tag checked, and
//! its filename against the header's content id — a misplaced/renamed blob fails
//! closed) and every ref is rehydrated (a dangling ref fails closed) into an in-memory
//! [`DatasetStore`], so a restart recovers every version, branch, and lineage.
//! [SAD_01 §13] [RC-11]
//!
//! ## Origin (AMN-CRY-030)
//! The dataset bytes are sealed with [`Kms::seal`], which needs only the custody root's
//! public key, and the version header and branch refs were plain: anyone who could
//! write the directory could forge a version, rewrite a header's lineage or row count,
//! or repoint a branch at an older version. Now a blob without a valid origin tag, a
//! refs cell made from public material or put back to an earlier copy, and a store
//! holding versions but no refs cell are refused. A store an earlier build wrote (plain
//! `refs/` files, untagged blobs) opens only through a sealer that
//! [`accepts_legacy`](Sealer::accepts_legacy) records — the one start that reseals an
//! earlier build's state — which tags every blob and moves the refs into the cell.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use std::sync::Arc;

use audit_writer::{AuditError, SealedCell, Sealer};
use kms::{Kms, SealedBlob, TrustRoot};
use pqc_agility::hash::ct_eq;
use pqc_agility::Rng;

use crate::dataset::Dataset;
use crate::error::StoreError;
use crate::lineage::Lineage;
use crate::store::{DatasetStore, StoredVersion};
use crate::version::{ContentId, DatasetVersion};

/// The magic of a version blob with an origin tag. (AMN-CRY-030)
const OBJECT_MAGIC: &[u8; 6] = b"MGDSV2";
/// The label a version blob's origin tag is computed under. (AMN-CRY-030)
const OBJECT_TAG_LABEL: &[u8] = b"midgard-dataset-version/v2";
/// The domain the branch refs cell is sealed under. (AMN-CRY-030)
const REFS_DOMAIN: &[u8] = b"midgard-dataset-refs/v1";
/// The branch refs cell. (AMN-CRY-030)
const REFS_FILE: &str = "refs.sealed";

/// A [`DatasetStore`] whose versions and branch refs persist to disk.
pub struct DurableDatasetStore<R: TrustRoot> {
    inner: DatasetStore<R>,
    objects_dir: PathBuf,
    refs: SealedCell,
    sealer: Arc<dyn Sealer>,
}

/// A version blob as written: magic, origin tag, then the stored version.
fn tagged_object(
    sealer: &dyn Sealer,
    cid: &ContentId,
    stored: &[u8],
) -> Result<Vec<u8>, StoreError> {
    let mut msg = cid.0.to_vec();
    msg.extend_from_slice(stored);
    let tag = sealer
        .authenticate(OBJECT_TAG_LABEL, &msg)
        .map_err(|e| StoreError::Io(format!("cannot tag a version: {e}")))?;
    let mut out = OBJECT_MAGIC.to_vec();
    out.extend_from_slice(&tag);
    out.extend_from_slice(stored);
    Ok(out)
}

/// The branch refs, encoded: count, then each branch (length-prefixed) and its id.
fn encode_refs<'a>(refs: impl Iterator<Item = (&'a str, ContentId)>) -> Vec<u8> {
    let refs: Vec<_> = refs.collect();
    let mut o = (refs.len() as u32).to_le_bytes().to_vec();
    for (branch, cid) in refs {
        put_str(&mut o, branch);
        o.extend_from_slice(&cid.0);
    }
    o
}

fn decode_refs(b: &[u8]) -> Result<Vec<(String, ContentId)>, StoreError> {
    let mut r = Reader { b, pos: 0 };
    let n = r.u32()?;
    let mut out = Vec::new();
    for _ in 0..n {
        out.push((r.string()?, r.cid()?));
    }
    if r.pos != b.len() {
        return Err(StoreError::Io("refs trailing bytes".into()));
    }
    Ok(out)
}

impl<R: TrustRoot> DurableDatasetStore<R> {
    /// Open (creating if absent) the durable store rooted at `dir`, reloading every
    /// committed version and branch ref into memory. `kms` seals the dataset bytes and
    /// `sealer`, over the same custody root, authenticates their origin and seals the
    /// refs (AMN-CRY-030). Fails closed on a corrupt or untagged blob, a blob whose
    /// filename disagrees with its content id, a refs cell that does not verify or is
    /// behind its head, a store holding versions but no refs, or a dangling branch ref.
    pub fn open(
        dir: impl AsRef<Path>,
        kms: Kms<R>,
        sealer: Box<dyn Sealer>,
    ) -> Result<Self, StoreError> {
        let dir = dir.as_ref();
        let objects_dir = dir.join("objects");
        let legacy_refs_dir = dir.join("refs");
        fs::create_dir_all(&objects_dir).map_err(io)?;
        let upgrading = sealer.accepts_legacy();
        let sealer: Arc<dyn Sealer> = Arc::from(sealer);

        let mut inner = DatasetStore::new(kms);

        // 1. Load every immutable version blob, checking its origin tag.
        let mut untagged = Vec::new();
        for entry in fs::read_dir(&objects_dir).map_err(io)? {
            let path = entry.map_err(io)?.path();
            if !path.is_file() || path.extension().is_some_and(|e| e == "tmp") {
                continue;
            }
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            let cid = content_id_from_hex(&name)
                .map_err(|_| StoreError::Io(format!("blob {name} is not named by a content id")))?;
            let bytes = fs::read(&path).map_err(io)?;
            let stored_bytes = match bytes.strip_prefix(OBJECT_MAGIC.as_slice()) {
                Some(rest) if rest.len() >= 32 => {
                    let (tag, stored) = rest.split_at(32);
                    let mut msg = cid.0.to_vec();
                    msg.extend_from_slice(stored);
                    let expect = sealer
                        .authenticate(OBJECT_TAG_LABEL, &msg)
                        .map_err(|e| StoreError::Io(format!("cannot check blob {name}: {e}")))?;
                    if !ct_eq(tag, &expect) {
                        return Err(StoreError::Io(format!(
                            "blob {name}'s origin tag does not verify under the custody root"
                        )));
                    }
                    stored.to_vec()
                }
                Some(_) => return Err(StoreError::Io(format!("blob {name} is truncated"))),
                None if upgrading => {
                    untagged.push(path.clone());
                    bytes
                }
                None => {
                    return Err(StoreError::Io(format!(
                        "blob {name} has no origin tag: it was written by an earlier build \
                         (start the service once on this build to reseal its state), or \
                         forged from the public custody root"
                    )))
                }
            };
            let stored = decode_stored(&stored_bytes)?;
            // Integrity: the filename IS the content id (content-addressed).
            if name != stored.version.content_id.to_hex() {
                return Err(StoreError::Io(format!(
                    "blob {name} does not match its content id"
                )));
            }
            inner.insert_stored(stored);
        }

        // 2. The branch refs, from their sealed cell; a ref to an absent version fails
        //    closed.
        let (mut refs, value) = SealedCell::open(
            dir.join(REFS_FILE),
            Box::new(Shared(sealer.clone())),
            REFS_DOMAIN,
            None,
        )
        .map_err(|e| StoreError::Io(format!("the branch refs do not open: {e}")))?;
        let legacy_refs = legacy_refs_dir.is_dir()
            && fs::read_dir(&legacy_refs_dir).map_err(io)?.next().is_some();
        let branches = match value {
            Some(bytes) => {
                if legacy_refs {
                    return Err(StoreError::Io(format!(
                        "{} holds plain branch refs beside the sealed ones",
                        legacy_refs_dir.display()
                    )));
                }
                decode_refs(&bytes)?
            }
            None if upgrading => read_legacy_refs(&legacy_refs_dir)?,
            None if legacy_refs => {
                return Err(StoreError::Io(format!(
                    "{} holds plain branch refs written by an earlier build (start the \
                     service once on this build to reseal its state)",
                    legacy_refs_dir.display()
                )))
            }
            None if !inner.is_empty() => {
                return Err(StoreError::Io(
                    "the store holds versions but its branch refs are missing: they were \
                     deleted (restore the store from backup)"
                        .into(),
                ))
            }
            None => Vec::new(),
        };
        for (branch, cid) in branches {
            if !inner.contains(&cid) {
                return Err(StoreError::Io(format!(
                    "branch {branch:?} points at an absent version"
                )));
            }
            inner.set_branch(&branch, cid);
        }

        // 3. The one upgrading start: tag every blob, seal the refs, drop the plain ones.
        if upgrading {
            for path in untagged {
                let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
                let cid = content_id_from_hex(name)?;
                let stored = inner.get(&cid).expect("loaded above");
                atomic_write(
                    &path,
                    &tagged_object(&*sealer, &cid, &encode_stored(stored))?,
                )?;
            }
            refs.write(&encode_refs(inner.branches()))
                .map_err(|e| StoreError::Io(format!("cannot seal the branch refs: {e}")))?;
            if legacy_refs_dir.is_dir() {
                fs::remove_dir_all(&legacy_refs_dir).map_err(io)?;
            }
        }

        Ok(Self {
            inner,
            objects_dir,
            refs,
            sealer,
        })
    }

    /// Commit a dataset (sealing at rest, unchanged), then durably persist the new
    /// version blob and atomically move `branch` to it. [FR-F-3] [RC-11]
    pub fn commit(
        &mut self,
        dataset: &Dataset,
        branch: &str,
        lineage: Lineage,
        rng: &mut dyn Rng,
    ) -> Result<DatasetVersion, StoreError> {
        let version = self.inner.commit(dataset, branch, lineage, rng)?;
        let stored = self
            .inner
            .get(&version.content_id)
            .expect("just committed")
            .clone();

        // Immutable, content-addressed blob, with its origin tag: write-once,
        // atomically. (AMN-CRY-030)
        let blob_path = self.objects_dir.join(version.content_id.to_hex());
        if !blob_path.exists() {
            atomic_write(
                &blob_path,
                &tagged_object(&*self.sealer, &version.content_id, &encode_stored(&stored))?,
            )?;
        }
        // Every branch, sealed as the refs cell's next generation. (AMN-CRY-030)
        self.refs
            .write(&encode_refs(self.inner.branches()))
            .map_err(|e| StoreError::Io(format!("cannot seal the branch refs: {e}")))?;
        Ok(version)
    }

    /// Recover the dataset at a branch's head (unseals — fails closed on tamper).
    pub fn checkout_branch(&self, branch: &str) -> Result<Dataset, StoreError> {
        self.inner.checkout_branch(branch)
    }
    /// Recover a committed dataset by content id.
    pub fn checkout(&self, content_id: &ContentId) -> Result<Dataset, StoreError> {
        self.inner.checkout(content_id)
    }
    /// The content id a branch points at.
    pub fn branch_head(&self, branch: &str) -> Option<ContentId> {
        self.inner.branch_head(branch)
    }
    /// The stored header + sealed blob for a version.
    pub fn get(&self, content_id: &ContentId) -> Option<&StoredVersion> {
        self.inner.get(content_id)
    }
    /// Number of distinct committed versions.
    pub fn len(&self) -> usize {
        self.inner.len()
    }
    /// Whether the store holds no versions.
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }
}

/// One sealer shared by the blobs' tags and the refs cell: everything delegates,
/// `authenticate`, `verify_authenticated` and `accepts_legacy` included. (AMN-CRY-030)
struct Shared(Arc<dyn Sealer>);

impl Sealer for Shared {
    fn seal(&self, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, AuditError> {
        self.0.seal(aad, plaintext)
    }
    fn unseal(&self, aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>, AuditError> {
        self.0.unseal(aad, sealed)
    }
    fn authenticate(&self, label: &[u8], msg: &[u8]) -> Result<[u8; 32], AuditError> {
        self.0.authenticate(label, msg)
    }
    // A tag made under a custody root since rotated out still verifies through the
    // real sealer. (AMN-CRY-013)
    fn verify_authenticated(
        &self,
        label: &[u8],
        msg: &[u8],
        tag: &[u8; 32],
    ) -> Result<bool, AuditError> {
        self.0.verify_authenticated(label, msg, tag)
    }
    fn accepts_legacy(&self) -> bool {
        self.0.accepts_legacy()
    }
}

/// The plain branch refs an earlier build kept, one file per branch. Read only on the
/// upgrading start. (AMN-CRY-030)
fn read_legacy_refs(dir: &Path) -> Result<Vec<(String, ContentId)>, StoreError> {
    let mut out = Vec::new();
    if !dir.is_dir() {
        return Ok(out);
    }
    for entry in fs::read_dir(dir).map_err(io)? {
        let path = entry.map_err(io)?.path();
        if !path.is_file() {
            continue;
        }
        let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let branch = String::from_utf8(hex_decode(fname)?)
            .map_err(|_| StoreError::Io("branch name not utf8".into()))?;
        let cid_hex = fs::read_to_string(&path).map_err(io)?;
        out.push((branch, content_id_from_hex(cid_hex.trim())?));
    }
    Ok(out)
}

/// Write `bytes` to `path` atomically: a sibling temp file, `fsync`, then rename.
fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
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
    fs::rename(&tmp, path).map_err(io)?; // atomic replace on POSIX
    Ok(())
}

fn io(e: std::io::Error) -> StoreError {
    StoreError::Io(e.to_string())
}

// --- StoredVersion codec (no serde; SealedBlob has its own encode/decode) ---

fn encode_stored(s: &StoredVersion) -> Vec<u8> {
    let mut vb = Vec::new();
    encode_version(&mut vb, &s.version);
    let mut o = Vec::with_capacity(4 + vb.len());
    o.extend_from_slice(&(vb.len() as u32).to_le_bytes());
    o.extend_from_slice(&vb);
    o.extend_from_slice(&s.sealed.encode()); // consumes the remainder on decode
    o
}

fn decode_stored(b: &[u8]) -> Result<StoredVersion, StoreError> {
    if b.len() < 4 {
        return Err(StoreError::Io("truncated stored version".into()));
    }
    let vlen = u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize;
    let vend = 4usize
        .checked_add(vlen)
        .filter(|&e| e <= b.len())
        .ok_or_else(|| StoreError::Io("bad version length".into()))?;
    let version = decode_version(&b[4..vend])?;
    let sealed = SealedBlob::decode(&b[vend..])
        .map_err(|e| StoreError::Io(format!("sealed blob: {e:?}")))?;
    Ok(StoredVersion { version, sealed })
}

fn put_str(o: &mut Vec<u8>, s: &str) {
    o.extend_from_slice(&(s.len() as u32).to_le_bytes());
    o.extend_from_slice(s.as_bytes());
}

fn encode_version(o: &mut Vec<u8>, v: &DatasetVersion) {
    o.extend_from_slice(&v.content_id.0);
    o.extend_from_slice(&v.schema_hash);
    o.extend_from_slice(&(v.parents.len() as u32).to_le_bytes());
    for p in &v.parents {
        o.extend_from_slice(&p.0);
    }
    put_str(o, &v.lineage.source);
    put_str(o, &v.lineage.operation);
    o.extend_from_slice(&(v.lineage.inputs.len() as u32).to_le_bytes());
    for i in &v.lineage.inputs {
        o.extend_from_slice(&i.0);
    }
    o.extend_from_slice(&(v.row_count as u64).to_le_bytes());
}

struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], StoreError> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|&e| e <= self.b.len())
            .ok_or_else(|| StoreError::Io("codec truncated".into()))?;
        let s = &self.b[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn u32(&mut self) -> Result<usize, StoreError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    }
    fn u64(&mut self) -> Result<u64, StoreError> {
        let mut a = [0u8; 8];
        a.copy_from_slice(self.take(8)?);
        Ok(u64::from_le_bytes(a))
    }
    fn arr32(&mut self) -> Result<[u8; 32], StoreError> {
        let mut a = [0u8; 32];
        a.copy_from_slice(self.take(32)?);
        Ok(a)
    }
    fn cid(&mut self) -> Result<ContentId, StoreError> {
        Ok(ContentId(self.arr32()?))
    }
    fn string(&mut self) -> Result<String, StoreError> {
        let n = self.u32()?;
        String::from_utf8(self.take(n)?.to_vec())
            .map_err(|_| StoreError::Io("codec invalid utf8".into()))
    }
}

fn decode_version(b: &[u8]) -> Result<DatasetVersion, StoreError> {
    let mut r = Reader { b, pos: 0 };
    let content_id = r.cid()?;
    let schema_hash = r.arr32()?;
    let nparents = r.u32()?;
    let mut parents = Vec::with_capacity(nparents);
    for _ in 0..nparents {
        parents.push(r.cid()?);
    }
    let source = r.string()?;
    let operation = r.string()?;
    let ninputs = r.u32()?;
    let mut inputs = Vec::with_capacity(ninputs);
    for _ in 0..ninputs {
        inputs.push(r.cid()?);
    }
    let row_count = r.u64()? as usize;
    if r.pos != b.len() {
        return Err(StoreError::Io("version codec trailing bytes".into()));
    }
    Ok(DatasetVersion {
        content_id,
        schema_hash,
        parents,
        lineage: Lineage {
            source,
            operation,
            inputs,
        },
        row_count,
    })
}

// --- hex (filenames + the plain refs of an earlier build) ------------------

fn hex_decode(s: &str) -> Result<Vec<u8>, StoreError> {
    let s = s.trim();
    if s.len() % 2 != 0 {
        return Err(StoreError::Io("odd-length hex".into()));
    }
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(s.len() / 2);
    let mut i = 0;
    while i < b.len() {
        let hi = (b[i] as char)
            .to_digit(16)
            .ok_or_else(|| StoreError::Io("bad hex".into()))?;
        let lo = (b[i + 1] as char)
            .to_digit(16)
            .ok_or_else(|| StoreError::Io("bad hex".into()))?;
        out.push(((hi << 4) | lo) as u8);
        i += 2;
    }
    Ok(out)
}

fn content_id_from_hex(s: &str) -> Result<ContentId, StoreError> {
    let v = hex_decode(s)?;
    let arr: [u8; 32] = v
        .try_into()
        .map_err(|_| StoreError::Io("content id not 32 bytes".into()))?;
    Ok(ContentId(arr))
}
