//! A generic, durable, KMS-sealed append-only journal of opaque byte records.
//!
//! The reusable core of every "persist a store's records, recover on boot" durable
//! store (fabric/fleet did this inline; the admin stores share this one). Each
//! record is framed (`u32` length + sealed bytes), encrypted-and-authenticated at
//! rest by a [`Sealer`], `fsync`ed, with `0600` perms; the sequence number is bound
//! into the AAD so a reordered or spliced record fails authentication. On
//! [`SealedJournal::open`] every record is decrypted and returned in order (a
//! tampered record fails closed); the caller decodes and replays them into its
//! in-memory state. [AC-M-4] [RC-14]
//!
//! ## Origin (AMN-CRY-001)
//! Each record carries the custody root's origin tag (`kms::KmsSealer`), so a record
//! sealed with nothing but the root's public key is refused on open.
//!
//! ## The head: truncation and rollback (AMN-CRY-010)
//! Frames bound to their positions cannot be reordered, but nothing in the frames
//! says how many there should be: cut at a frame boundary, or replaced by an earlier
//! copy, a journal would still open. So beside the journal sits its **head**
//! (`<journal>.head`, [`JournalHead`]): the record count and a running hash over
//! every sealed frame, tagged with the sealer's origin key
//! ([`Sealer::authenticate`]) and replaced atomically after every append. Open
//! refuses a journal with fewer records than its head commits to, or other records
//! at the committed position ([`AuditError::JournalRolledBack`]), and a head whose
//! tag does not verify. The journal may be **one** record ahead of its head (a crash
//! between the record's `fsync` and the head's write leaves exactly that); the head
//! is rolled forward on open.
//!
//! A head on the same disk cannot catch the journal and its head both being put
//! back to an earlier pair, nor both being deleted. Where that matters
//! (revocations, the identity directory) the head is also published to a
//! [`JournalHeadMirror`] off the server ([`SealedJournal::open_mirrored`],
//! implemented by [`FileCheckpointMirror`]): a journal behind its mirrored head, or
//! missing while the mirror holds one, refuses to open.
//!
//! A journal written before heads existed has records and no head. It opens only
//! through a sealer that [`accepts_legacy`](Sealer::accepts_legacy) records — the
//! operator's one-off `mg-admin state upgrade` — which reseals every record and
//! writes the first head. Any other sealer refuses it. [AC-M-4]
//!
//! ## Compaction (AMN-SOC-009)
//! A store that has crypto-shredded records ([`crate::shred`]) drops them from its
//! journal with [`SealedJournal::compact`]: the file is rewritten, atomically, with
//! only the records the store still needs, sealed afresh. The head never moves back:
//! a compacted file starts with a header naming its **base**, the record count and
//! running hash it continues from. The header itself takes the position after the
//! base (the running hash covers its bytes) and the records the positions after that,
//! so every compaction moves the count forward, even one that keeps nothing, and a
//! mirror accepts the new head. The header is not trusted: the running hash from the
//! base hash over the header and the frames must reach the authenticated head. A copy of the journal from before a compaction is behind its
//! head and is refused like any other earlier copy. A crash between the rewrite and
//! its head leaves the head at the base, and is rolled forward on open.
//! [VLD-ANB-MIDGARD-0070] [NFR-PRV-1]

use std::fmt::Write as _;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use pqc_agility::hash::sha256;

use crate::error::AuditError;
use crate::file::Sealer;
use crate::mirror::{write_atomic, FileCheckpointMirror};

const HEAD_MAGIC: &[u8; 4] = b"MGJH";
const HEAD_SCHEMA: u8 = 1;
/// The label the head's tag is computed under.
const HEAD_LABEL: &[u8] = b"midgard-journal-head/v1";
/// Domain separation of the running hash.
const CHAIN_DS: &[u8] = b"midgard-journal-chain/v1";
/// The first bytes of a compacted journal. Read as a frame length it is over a
/// gigabyte, far beyond any sealed record, so an uncompacted journal never starts
/// with it. (AMN-SOC-009)
const COMPACTED_MAGIC: &[u8; 4] = b"MGJC";
/// The compacted journal header's version.
const COMPACTED_SCHEMA: u8 = 1;
/// Magic, schema, base count, base hash.
const COMPACTED_HEADER_LEN: usize = 4 + 1 + 8 + 32;

/// The committed state of a journal: how many records it holds and a running hash
/// over every sealed frame, tagged under the custody root's origin key.
/// (AMN-CRY-010)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalHead {
    /// The journal's sealing domain.
    pub domain: Vec<u8>,
    /// How many records the journal held.
    pub count: u64,
    /// The running hash after `count` records ([`JournalHead::chain_start`] when 0).
    pub hash: [u8; 32],
    /// HMAC under the origin key over domain, count and hash.
    pub tag: [u8; 32],
}

impl JournalHead {
    /// The running hash of an empty journal in `domain`.
    pub fn chain_start(domain: &[u8]) -> [u8; 32] {
        let mut m = CHAIN_DS.to_vec();
        m.extend_from_slice(&(domain.len() as u32).to_le_bytes());
        m.extend_from_slice(domain);
        sha256(&m)
    }

    /// The running hash after appending the sealed frame `sealed` at `seq`.
    pub fn chain_next(prev: &[u8; 32], seq: u64, sealed: &[u8]) -> [u8; 32] {
        let mut m = Vec::with_capacity(32 + 8 + 32);
        m.extend_from_slice(prev);
        m.extend_from_slice(&seq.to_le_bytes());
        m.extend_from_slice(&sha256(sealed));
        sha256(&m)
    }

    fn body(domain: &[u8], count: u64, hash: &[u8; 32]) -> Vec<u8> {
        let mut m = Vec::with_capacity(4 + domain.len() + 8 + 32);
        m.extend_from_slice(&(domain.len() as u32).to_le_bytes());
        m.extend_from_slice(domain);
        m.extend_from_slice(&count.to_le_bytes());
        m.extend_from_slice(hash);
        m
    }

    /// A head for `count` records ending in `hash`, tagged by `sealer`.
    pub fn new(
        sealer: &dyn Sealer,
        domain: &[u8],
        count: u64,
        hash: [u8; 32],
    ) -> Result<Self, AuditError> {
        let tag = sealer.authenticate(HEAD_LABEL, &Self::body(domain, count, &hash))?;
        Ok(Self {
            domain: domain.to_vec(),
            count,
            hash,
            tag,
        })
    }

    /// Check the tag under `sealer`'s origin key and that the head is for `domain`.
    pub fn check_tag(&self, sealer: &dyn Sealer, domain: &[u8]) -> Result<(), AuditError> {
        if self.domain != domain {
            return Err(AuditError::Unauthenticated(
                "the journal head is for another journal".into(),
            ));
        }
        // The current root's tag, or one a retired root made before a rotation.
        // (AMN-CRY-013)
        if !sealer.verify_authenticated(
            HEAD_LABEL,
            &Self::body(domain, self.count, &self.hash),
            &self.tag,
        )? {
            return Err(AuditError::Unauthenticated(
                "the journal head's tag does not verify under the custody root".into(),
            ));
        }
        Ok(())
    }

    /// Encode: magic, schema, then the fields.
    pub fn encode(&self) -> Vec<u8> {
        let mut o = HEAD_MAGIC.to_vec();
        o.push(HEAD_SCHEMA);
        o.extend_from_slice(&Self::body(&self.domain, self.count, &self.hash));
        o.extend_from_slice(&self.tag);
        o
    }

    /// Decode [`encode`](Self::encode)'s form. Fails closed on anything else.
    pub fn decode(b: &[u8]) -> Result<Self, AuditError> {
        let bad = |why: &str| AuditError::Unauthenticated(format!("malformed journal head: {why}"));
        let rest = b
            .strip_prefix(HEAD_MAGIC.as_slice())
            .ok_or_else(|| bad("wrong magic"))?;
        let (&schema, rest) = rest.split_first().ok_or_else(|| bad("no schema"))?;
        if schema != HEAD_SCHEMA {
            return Err(bad("unknown schema"));
        }
        if rest.len() < 4 {
            return Err(bad("truncated"));
        }
        let n = u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
        let rest = &rest[4..];
        if rest.len() != n + 8 + 32 + 32 {
            return Err(bad("wrong length"));
        }
        let domain = rest[..n].to_vec();
        let mut c = [0u8; 8];
        c.copy_from_slice(&rest[n..n + 8]);
        let mut hash = [0u8; 32];
        hash.copy_from_slice(&rest[n + 8..n + 40]);
        let mut tag = [0u8; 32];
        tag.copy_from_slice(&rest[n + 40..]);
        Ok(Self {
            domain,
            count: u64::from_le_bytes(c),
            hash,
            tag,
        })
    }
}

/// Somewhere off the server that keeps the latest head of each journal, and never
/// lets it move back. (AMN-CRY-010) [MG-SEC-05]
pub trait JournalHeadMirror: Send + Sync {
    /// The latest head published for the journal in `domain`, or `None`. An
    /// unreachable mirror is an error, never `None`.
    fn latest_head(&self, domain: &[u8]) -> Result<Option<JournalHead>, AuditError>;
    /// Publish `head` durably. Must refuse one that would move the mirror back: a
    /// lower count, or the same count with another hash.
    fn publish_head(&self, head: &JournalHead) -> Result<(), AuditError>;
    /// Where the mirror keeps the head, for error messages.
    fn describe_head(&self, domain: &[u8]) -> String;
}

impl FileCheckpointMirror {
    /// Where the head of the journal in `domain` is kept: `<dir>/journal-<domain>.head`
    /// (hex-encoded unless the domain is a plain file name).
    pub fn head_path_for(&self, domain: &[u8]) -> PathBuf {
        let plain = !domain.is_empty()
            && domain[0] != b'.'
            && domain
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
        let name = if plain {
            String::from_utf8_lossy(domain).into_owned()
        } else {
            domain.iter().fold(String::from("x-"), |mut s, b| {
                let _ = write!(s, "{b:02x}");
                s
            })
        };
        self.dir().join(format!("journal-{name}.head"))
    }
}

impl JournalHeadMirror for FileCheckpointMirror {
    fn latest_head(&self, domain: &[u8]) -> Result<Option<JournalHead>, AuditError> {
        let path = self.head_path_for(domain);
        match std::fs::read(&path) {
            Ok(bytes) => JournalHead::decode(&bytes).map(Some).map_err(|e| {
                AuditError::Mirror(format!("{} is not a journal head: {e}", path.display()))
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if !self.dir().is_dir() {
                    return Err(AuditError::Mirror(format!(
                        "{} is not a directory (is the mirror volume mounted?)",
                        self.dir().display()
                    )));
                }
                Ok(None)
            }
            Err(e) => Err(AuditError::Mirror(format!("{}: {e}", path.display()))),
        }
    }

    fn publish_head(&self, head: &JournalHead) -> Result<(), AuditError> {
        if let Some(prev) = self.latest_head(&head.domain)? {
            if head.count < prev.count {
                return Err(AuditError::Mirror(format!(
                    "refusing to move a journal head back from {} records to {}",
                    prev.count, head.count
                )));
            }
            if head.count == prev.count {
                if head.hash != prev.hash {
                    return Err(AuditError::Mirror(format!(
                        "refusing to replace a journal head at {} records with another one",
                        prev.count
                    )));
                }
                return Ok(());
            }
        }
        let path = self.head_path_for(&head.domain);
        write_atomic(&path, &head.encode())
            .map_err(|e| AuditError::Mirror(format!("{}: {e}", path.display())))
    }

    fn describe_head(&self, domain: &[u8]) -> String {
        self.head_path_for(domain).display().to_string()
    }
}

/// Where a journal's head lives: `<journal path>.head`.
pub fn head_path(journal: &Path) -> PathBuf {
    let mut name = journal.as_os_str().to_os_string();
    name.push(".head");
    PathBuf::from(name)
}

/// A durable, encrypted append-only log of opaque records.
pub struct SealedJournal {
    file: File,
    path: PathBuf,
    sealer: Box<dyn Sealer>,
    domain: Vec<u8>,
    seq: u64,
    hash: [u8; 32],
    mirror: Option<Box<dyn JournalHeadMirror>>,
    /// The last head could not be published to the mirror: nothing is appended
    /// until it is.
    mirror_failed: bool,
}

impl SealedJournal {
    /// Open (creating if absent) the journal at `path`, returning it plus every
    /// recovered **plaintext** record in append order. `domain` namespaces the AAD
    /// so records of one store can never be replayed into another. Fails closed on
    /// a tampered, unauthenticated or corrupt record, and on a journal cut short of,
    /// or diverging from, its authenticated head. (AMN-CRY-001, AMN-CRY-010)
    pub fn open(
        path: impl AsRef<Path>,
        sealer: Box<dyn Sealer>,
        domain: &[u8],
    ) -> Result<(Self, Vec<Vec<u8>>), AuditError> {
        Self::open_inner(path.as_ref(), sealer, domain, None, false)
    }

    /// [`open`](Self::open), with the head also checked against, and published to,
    /// `mirror` off the server: a journal behind its mirrored head (it and its head
    /// put back together), or missing while the mirror holds a head, refuses to open.
    /// (AMN-CRY-010) [MG-SEC-05]
    ///
    /// A mirror that holds no head for the journal yet is seeded from it, unlike a
    /// ledger's checkpoint mirror: a journal is also written by tools that do not know
    /// the mirror (`mg-admin user add` writes the identity directory), so the mirror
    /// learns a journal the first time the gateway opens it. From then on its head
    /// only moves forward. Use [`open_strictly_mirrored`](Self::open_strictly_mirrored)
    /// to refuse a journal with records the mirror has never seen.
    pub fn open_mirrored(
        path: impl AsRef<Path>,
        sealer: Box<dyn Sealer>,
        domain: &[u8],
        mirror: Box<dyn JournalHeadMirror>,
    ) -> Result<(Self, Vec<Vec<u8>>), AuditError> {
        Self::open_inner(path.as_ref(), sealer, domain, Some(mirror), true)
    }

    /// [`open_mirrored`](Self::open_mirrored), except that a journal with records the
    /// mirror holds no head for refuses to open ([`AuditError::MirrorMissing`]); re-seed
    /// it with [`seed_mirror`](Self::seed_mirror). [MG-SEC-05]
    pub fn open_strictly_mirrored(
        path: impl AsRef<Path>,
        sealer: Box<dyn Sealer>,
        domain: &[u8],
        mirror: Box<dyn JournalHeadMirror>,
    ) -> Result<(Self, Vec<Vec<u8>>), AuditError> {
        Self::open_inner(path.as_ref(), sealer, domain, Some(mirror), false)
    }

    /// Open the journal and publish its head to `mirror`, accepting a mirror that
    /// holds nothing for it: enables the mirror for an existing journal, or re-seeds
    /// a lost one. An operator step, never a boot path; a mirror ahead of the journal
    /// is still refused. [MG-SEC-05]
    pub fn seed_mirror(
        path: impl AsRef<Path>,
        sealer: Box<dyn Sealer>,
        domain: &[u8],
        mirror: Box<dyn JournalHeadMirror>,
    ) -> Result<(Self, Vec<Vec<u8>>), AuditError> {
        Self::open_inner(path.as_ref(), sealer, domain, Some(mirror), true)
    }

    fn open_inner(
        path: &Path,
        sealer: Box<dyn Sealer>,
        domain: &[u8],
        mirror: Option<Box<dyn JournalHeadMirror>>,
        seed: bool,
    ) -> Result<(Self, Vec<Vec<u8>>), AuditError> {
        let path = path.to_path_buf();
        let domain = domain.to_vec();

        let local = match std::fs::read(head_path(&path)) {
            Ok(bytes) => {
                let head = JournalHead::decode(&bytes)?;
                head.check_tag(sealer.as_ref(), &domain)?;
                Some(head)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(io(e)),
        };
        let mirrored = match &mirror {
            Some(m) => {
                let head = m.latest_head(&domain)?;
                if let Some(h) = &head {
                    h.check_tag(sealer.as_ref(), &domain)?;
                }
                head
            }
            None => None,
        };

        let parsed = if path.exists() {
            let mut buf = Vec::new();
            File::open(&path)
                .map_err(io)?
                .read_to_end(&mut buf)
                .map_err(io)?;
            Frames::parse(&buf, &domain)?
        } else {
            for head in [&local, &mirrored].into_iter().flatten() {
                if head.count > 0 {
                    return Err(AuditError::JournalRolledBack(format!(
                        "{} is missing, but its head commits to {} records",
                        path.display(),
                        head.count
                    )));
                }
            }
            Frames::empty(&domain)
        };
        let first = parsed.first_seq();
        let Frames {
            base,
            start,
            frames,
            compacted,
        } = parsed;

        // The running hash after each count from the base on: hashes[c - base] covers
        // the first c positions. A compacted journal's header holds the position after
        // its base, its frames the positions after that. (AMN-SOC-009)
        let mut hashes = Vec::with_capacity(start.len() + frames.len());
        hashes.extend_from_slice(&start);
        for (i, f) in frames.iter().enumerate() {
            let prev = *hashes.last().expect("a start hash");
            hashes.push(JournalHead::chain_next(&prev, first + i as u64, f));
        }
        let n = base + hashes.len() as u64 - 1;
        // `behind_ok`: a head from before the compaction (a mirror that has not seen
        // it) cannot be checked against frames the compaction dropped; the count
        // still must not be ahead of the journal.
        let committed =
            |head: &JournalHead, what: &str, behind_ok: bool| -> Result<(), AuditError> {
                if n < head.count {
                    return Err(AuditError::JournalRolledBack(format!(
                        "{} holds {n} records, its {what} commits to {}",
                        path.display(),
                        head.count
                    )));
                }
                if head.count < base {
                    if behind_ok {
                        return Ok(());
                    }
                    return Err(AuditError::JournalRolledBack(format!(
                        "{}'s {what} commits to {} records, from before the journal was \
                     compacted at {base}: the head was put back",
                        path.display(),
                        head.count
                    )));
                }
                if hashes[(head.count - base) as usize] != head.hash {
                    return Err(AuditError::JournalRolledBack(format!(
                        "{} does not hold the records its {what} commits to",
                        path.display()
                    )));
                }
                Ok(())
            };

        let mut reseal = false;
        match &local {
            Some(head) => {
                committed(head, "head", false)?;
                // A crash between a compaction's rewrite and its head leaves the head
                // exactly at the base, which the header's hash has just matched: the
                // compacted records are rolled forward. (AMN-SOC-009)
                let compaction_crash = compacted && head.count == base;
                if n > head.count + 1 && !compaction_crash {
                    return Err(AuditError::JournalRolledBack(format!(
                        "{} holds {n} records but its head only {}: the head was put back",
                        path.display(),
                        head.count
                    )));
                }
                // The head does not cover a record ahead of it, so under a sealer that
                // reads untagged records nothing would vouch for that one.
                if n > head.count && sealer.accepts_legacy() {
                    return Err(AuditError::Unauthenticated(format!(
                        "{} holds a record its head does not commit to; open it once \
                         normally before upgrading",
                        path.display()
                    )));
                }
            }
            None if n == 0 => {}
            None if sealer.accepts_legacy() && mirrored.is_none() && !compacted => reseal = true,
            None => {
                return Err(AuditError::Unauthenticated(format!(
                    "{} has records but no authenticated head: it was written by an earlier \
                     build (run `mg-admin state upgrade` once), or its head was deleted",
                    path.display()
                )))
            }
        }
        match (&mirror, &mirrored) {
            (_, Some(head)) => committed(head, "mirrored head", compacted)?,
            (Some(m), None) if n > 0 && !seed => {
                return Err(AuditError::MirrorMissing(m.describe_head(&domain)))
            }
            _ => {}
        }

        let mut records = Vec::with_capacity(frames.len());
        for (i, f) in frames.iter().enumerate() {
            records.push(sealer.unseal(&aad(&domain, first + i as u64), f)?);
        }

        if reseal {
            rewrite(&path, sealer.as_ref(), &domain, &records)?;
        }

        let mut opts = OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts.open(&path).map_err(io)?;

        let mut journal = Self {
            file,
            path,
            sealer,
            domain,
            seq: n,
            hash: *hashes.last().expect("a start hash"),
            mirror,
            mirror_failed: false,
        };
        if reseal {
            journal.hash = journal.rehash()?;
        }
        // A new journal, a resealed one, or one a record ahead of its head (a crash
        // between the record and its head) gets its head now; so does a mirror that
        // is behind.
        let mirror_behind = mirrored.as_ref().map_or(true, |h| h.count != n);
        if reseal || local.as_ref().map_or(true, |h| h.count != n) {
            journal.write_head()?;
        } else if journal.mirror.is_some() && mirror_behind {
            journal.publish_head()?;
        }
        Ok((journal, records))
    }

    /// The running hash of the file as it now stands.
    fn rehash(&self) -> Result<[u8; 32], AuditError> {
        let mut buf = Vec::new();
        File::open(&self.path)
            .map_err(io)?
            .read_to_end(&mut buf)
            .map_err(io)?;
        let frames = Frames::parse(&buf, &self.domain)?;
        let first = frames.first_seq();
        let mut h = *frames.start.last().expect("a start hash");
        for (i, f) in frames.frames.iter().enumerate() {
            h = JournalHead::chain_next(&h, first + i as u64, f);
        }
        Ok(h)
    }

    fn head(&self) -> Result<JournalHead, AuditError> {
        JournalHead::new(self.sealer.as_ref(), &self.domain, self.seq, self.hash)
    }

    /// Write the head locally, then publish it to the mirror.
    fn write_head(&mut self) -> Result<(), AuditError> {
        write_atomic(&head_path(&self.path), &self.head()?.encode()).map_err(io)?;
        self.publish_head()
    }

    fn publish_head(&mut self) -> Result<(), AuditError> {
        let Some(mirror) = &self.mirror else {
            return Ok(());
        };
        let head = self.head()?;
        match mirror.publish_head(&head) {
            Ok(()) => {
                self.mirror_failed = false;
                Ok(())
            }
            Err(e) => {
                self.mirror_failed = true;
                Err(e)
            }
        }
    }

    /// Seal, frame, and `fsync` one opaque record, then commit the new head.
    pub fn append(&mut self, record: &[u8]) -> Result<(), AuditError> {
        if self.mirror_failed {
            self.publish_head()?;
        }
        let sealed = self.sealer.seal(&aad(&self.domain, self.seq), record)?;
        let mut frame = Vec::with_capacity(4 + sealed.len());
        frame.extend_from_slice(&(sealed.len() as u32).to_le_bytes());
        frame.extend_from_slice(&sealed);
        let before = self.file.metadata().map_err(io)?.len();
        let written = self
            .file
            .write_all(&frame)
            .and_then(|()| self.file.sync_all());
        if let Err(e) = written {
            // All of the frame or none of it.
            let _ = self
                .file
                .set_len(before)
                .and_then(|()| self.file.sync_all());
            return Err(io(e));
        }
        self.hash = JournalHead::chain_next(&self.hash, self.seq, &sealed);
        self.seq += 1;
        self.write_head()
    }

    /// Replace the journal's records with `records`, in order: the file is rewritten
    /// atomically with each sealed afresh, behind a header naming the current count and
    /// running hash as the base; the header takes the next position and the records
    /// the ones after it, and the head moves forward to cover them. Records not given are gone from the file; a
    /// store calls this to drop records whose data keys it has shredded. A copy of the
    /// file from before is behind the new head and refuses to open.
    /// (AMN-SOC-009) [VLD-ANB-MIDGARD-0070] [NFR-PRV-1]
    pub fn compact(&mut self, records: &[Vec<u8>]) -> Result<(), AuditError> {
        if self.mirror_failed {
            self.publish_head()?;
        }
        let base = self.seq;
        let base_hash = self.hash;
        let mut out = Vec::with_capacity(COMPACTED_HEADER_LEN);
        out.extend_from_slice(COMPACTED_MAGIC);
        out.push(COMPACTED_SCHEMA);
        out.extend_from_slice(&base.to_le_bytes());
        out.extend_from_slice(&base_hash);
        let mut hash = JournalHead::chain_next(&base_hash, base, &out);
        for (i, r) in records.iter().enumerate() {
            let seq = base + 1 + i as u64;
            let sealed = self.sealer.seal(&aad(&self.domain, seq), r)?;
            out.extend_from_slice(&(sealed.len() as u32).to_le_bytes());
            out.extend_from_slice(&sealed);
            hash = JournalHead::chain_next(&hash, seq, &sealed);
        }
        write_atomic(&self.path, &out).map_err(io)?;
        // The rename replaced the file this handle appended to.
        let mut opts = OpenOptions::new();
        opts.append(true);
        self.file = opts.open(&self.path).map_err(io)?;
        self.seq = base + 1 + records.len() as u64;
        self.hash = hash;
        self.write_head()
    }

    /// Authenticate `msg` under `label` with the journal's sealer's origin key
    /// ([`Sealer::authenticate`]): a keyed pseudonym only the custody root's holder can
    /// compute, which a store records in place of an identifier it must not keep.
    /// (AMN-SOC-009)
    pub fn authenticate(&self, label: &[u8], msg: &[u8]) -> Result<[u8; 32], AuditError> {
        self.sealer.authenticate(label, msg)
    }

    /// The number of positions the journal has used: since a compaction, the base it
    /// continued from, one for the compaction, and the records after it.
    pub fn len(&self) -> u64 {
        self.seq
    }
    /// Whether the journal is empty.
    pub fn is_empty(&self) -> bool {
        self.seq == 0
    }
    /// The journal path.
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// Whether the journal publishes its head to a mirror.
    pub fn is_mirrored(&self) -> bool {
        self.mirror.is_some()
    }
}

/// A journal file read: the count it continues from (zero for a journal never
/// compacted), the running hashes before its first frame, and its sealed frames.
/// (AMN-SOC-009)
struct Frames {
    base: u64,
    /// The running hash at `base`, then, for a compacted journal, after its header.
    start: Vec<[u8; 32]>,
    frames: Vec<Vec<u8>>,
    compacted: bool,
}

impl Frames {
    fn empty(domain: &[u8]) -> Self {
        Self {
            base: 0,
            start: vec![JournalHead::chain_start(domain)],
            frames: Vec::new(),
            compacted: false,
        }
    }

    /// The position of the first frame.
    fn first_seq(&self) -> u64 {
        self.base + self.start.len() as u64 - 1
    }

    fn parse(buf: &[u8], domain: &[u8]) -> Result<Self, AuditError> {
        let Some(rest) = buf.strip_prefix(COMPACTED_MAGIC.as_slice()) else {
            return Ok(Self {
                frames: split_frames(buf, 0)?,
                ..Self::empty(domain)
            });
        };
        if buf.len() < COMPACTED_HEADER_LEN || rest[0] != COMPACTED_SCHEMA {
            return Err(AuditError::Store(
                "malformed compacted journal header".into(),
            ));
        }
        let base = u64::from_le_bytes(rest[1..9].try_into().expect("eight bytes"));
        let mut base_hash = [0u8; 32];
        base_hash.copy_from_slice(&rest[9..41]);
        let after_header = JournalHead::chain_next(&base_hash, base, &buf[..COMPACTED_HEADER_LEN]);
        Ok(Self {
            base,
            start: vec![base_hash, after_header],
            frames: split_frames(buf, COMPACTED_HEADER_LEN)?,
            compacted: true,
        })
    }
}

/// Split a journal file into its sealed frames, from `pos`. A partial frame fails
/// closed.
fn split_frames(buf: &[u8], pos: usize) -> Result<Vec<Vec<u8>>, AuditError> {
    let mut frames = Vec::new();
    let mut pos = pos;
    while pos < buf.len() {
        if pos + 4 > buf.len() {
            return Err(AuditError::Store("truncated frame header".into()));
        }
        let len = u32::from_le_bytes([buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]]) as usize;
        pos += 4;
        let end = pos
            .checked_add(len)
            .filter(|&e| e <= buf.len())
            .ok_or_else(|| AuditError::Store("truncated frame body".into()))?;
        frames.push(buf[pos..end].to_vec());
        pos = end;
    }
    Ok(frames)
}

/// Replace the journal at `path` with `records` sealed afresh by `sealer`, written
/// to a temporary file and renamed into place. (AMN-CRY-001)
fn rewrite(
    path: &Path,
    sealer: &dyn Sealer,
    domain: &[u8],
    records: &[Vec<u8>],
) -> Result<(), AuditError> {
    let mut out = Vec::new();
    for (seq, r) in records.iter().enumerate() {
        let sealed = sealer.seal(&aad(domain, seq as u64), r)?;
        out.extend_from_slice(&(sealed.len() as u32).to_le_bytes());
        out.extend_from_slice(&sealed);
    }
    write_atomic(path, &out).map_err(io)
}

fn aad(domain: &[u8], seq: u64) -> Vec<u8> {
    let mut a = Vec::with_capacity(domain.len() + 8);
    a.extend_from_slice(domain);
    a.extend_from_slice(&seq.to_le_bytes());
    a
}

fn io(e: std::io::Error) -> AuditError {
    AuditError::Store(e.to_string())
}

/// One sealed value replaced whole on every write — a small piece of state such as a
/// replay window or a release floor — with the same authenticated head a
/// [`SealedJournal`] keeps: the head commits to the value's **generation**, which
/// rises on every write and is bound into the AAD, and to the hash of the sealed bytes.
/// An earlier copy of the file under a newer head, a file deleted while its head
/// remains, or a head deleted while its file remains, refuses to open. As with a
/// journal, a file and head put back together are caught only by an anchor off the
/// server. (AMN-CRY-030, AMN-CRY-010) [AC-M-4]
///
/// File layout: the generation (`u64` LE), then the sealed value.
pub struct SealedCell {
    path: PathBuf,
    sealer: Box<dyn Sealer>,
    domain: Vec<u8>,
    generation: u64,
}

impl SealedCell {
    /// Open the cell at `path`, returning it and its value (`None` when it was never
    /// written). A cell an earlier build wrote whole, with no generation and no head,
    /// opens only through a sealer that [`accepts_legacy`](Sealer::accepts_legacy)
    /// records; `legacy_aad` is the AAD it was sealed under, and it is rewritten as
    /// generation 1 at once.
    pub fn open(
        path: impl AsRef<Path>,
        sealer: Box<dyn Sealer>,
        domain: &[u8],
        legacy_aad: Option<&[u8]>,
    ) -> Result<(Self, Option<Vec<u8>>), AuditError> {
        let path = path.as_ref().to_path_buf();
        let domain = domain.to_vec();
        let head = match std::fs::read(head_path(&path)) {
            Ok(bytes) => {
                let head = JournalHead::decode(&bytes)?;
                head.check_tag(sealer.as_ref(), &domain)?;
                Some(head)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(io(e)),
        };
        let file = match std::fs::read(&path) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(io(e)),
        };
        let mut cell = Self {
            path,
            sealer,
            domain,
            generation: 0,
        };
        let (Some(file), Some(head)) = (file.as_ref(), head.as_ref()) else {
            return match (file, head) {
                (None, None) => Ok((cell, None)),
                (None, Some(head)) if head.count == 0 => Ok((cell, None)),
                (None, Some(head)) => Err(AuditError::JournalRolledBack(format!(
                    "{} is missing, but its head commits to generation {}",
                    cell.path.display(),
                    head.count
                ))),
                (Some(bytes), None) => match legacy_aad {
                    Some(aad) if cell.sealer.accepts_legacy() => {
                        let value = cell.sealer.unseal(aad, &bytes)?;
                        cell.write(&value)?;
                        Ok((cell, Some(value)))
                    }
                    _ => Err(AuditError::Unauthenticated(format!(
                        "{} has no authenticated head: it was written by an earlier build \
                         (run `mg-admin state upgrade`, or start the service once on this \
                         build), or its head was deleted",
                        cell.path.display()
                    ))),
                },
                (Some(_), Some(_)) => unreachable!(),
            };
        };
        if file.len() < 8 {
            return Err(AuditError::Store("truncated sealed cell".into()));
        }
        let generation = u64::from_le_bytes(file[..8].try_into().expect("8 bytes"));
        let sealed = &file[8..];
        let hash =
            JournalHead::chain_next(&JournalHead::chain_start(&cell.domain), generation, sealed);
        // A crash between the file's rename and the head's leaves the file one
        // generation ahead; anything else must be exactly what the head commits to.
        let ahead = generation == head.count + 1 && !cell.sealer.accepts_legacy();
        if !(ahead || generation == head.count && hash == head.hash) {
            return Err(AuditError::JournalRolledBack(format!(
                "{} is generation {generation}, its head commits to generation {}",
                cell.path.display(),
                head.count
            )));
        }
        let value = cell.sealer.unseal(&aad(&cell.domain, generation), sealed)?;
        cell.generation = generation;
        if ahead {
            cell.write_head(hash)?;
        }
        Ok((cell, Some(value)))
    }

    /// Replace the value: seal it as the next generation, write the file atomically,
    /// then its head.
    pub fn write(&mut self, value: &[u8]) -> Result<(), AuditError> {
        let generation = self.generation + 1;
        let sealed = self.sealer.seal(&aad(&self.domain, generation), value)?;
        let mut file = generation.to_le_bytes().to_vec();
        file.extend_from_slice(&sealed);
        write_atomic(&self.path, &file).map_err(io)?;
        self.generation = generation;
        let hash =
            JournalHead::chain_next(&JournalHead::chain_start(&self.domain), generation, &sealed);
        self.write_head(hash)
    }

    fn write_head(&self, hash: [u8; 32]) -> Result<(), AuditError> {
        let head = JournalHead::new(self.sealer.as_ref(), &self.domain, self.generation, hash)?;
        write_atomic(&head_path(&self.path), &head.encode()).map_err(io)
    }

    /// The current generation (0 before the first write).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The cell's path.
    pub fn path(&self) -> &Path {
        &self.path
    }
}
