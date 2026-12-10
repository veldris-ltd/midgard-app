//! The last observation sequence admitted from each feed, sealed at rest so replay
//! protection survives a restart. The feed gateway's [`ReplayGuard`] refuses any
//! sequence not above a feed's last one; kept only in memory, a restart would forget
//! it and admit once more every captured observation still inside the freshness
//! window, which is seven days by default. The file is small (one number per feed)
//! and rewritten atomically before each admitted observation is fused.
//! [VLD-ANB-MIDGARD-0041] [FR-H-3] [RC-13]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

use audit_writer::{SealedCell, Sealer};
use heimdall_feed_gateway::ReplayGuard;
use heimdall_picture::FeedId;
use heimdall_store::StoreError;

/// The AAD an earlier build sealed the whole file under, read once by the upgrade.
const LEGACY_AAD: &[u8] = b"midgard-heimdall-feed-sequences-v1";
/// The sealing domain of the file: its generation is bound into each seal.
const DOMAIN: &[u8] = b"midgard-heimdall-feed-sequences-v2";
/// The plaintext layout version.
const VERSION: u8 = 1;

/// The sealed file of each feed's last admitted sequence: an
/// [`audit_writer::SealedCell`], so its origin is authenticated and a generation that
/// rises on every save is committed in its head. An earlier copy of the file restored
/// under a newer head, or the file deleted while its head remains, refuses to start,
/// rather than forgetting sequences and re-admitting replays. (AMN-CRY-030)
/// [VLD-ANB-MIDGARD-0041]
pub struct SequenceFile {
    cell: Mutex<SealedCell>,
}

impl SequenceFile {
    /// Open the file at `path` (absent, with no head, means no feed has a sequence
    /// yet) and return it with the sequences it holds. Fails closed on tamper,
    /// corruption or rollback: a service that cannot read its replay state does not
    /// start without it.
    pub fn open(
        path: impl AsRef<Path>,
        sealer: Box<dyn Sealer>,
    ) -> Result<(Self, BTreeMap<FeedId, u64>), StoreError> {
        let (cell, value) = SealedCell::open(path, sealer, DOMAIN, Some(LEGACY_AAD))
            .map_err(|e| StoreError::Seal(e.to_string()))?;
        let sequences = match value {
            Some(plaintext) => decode(&plaintext)?,
            None => BTreeMap::new(),
        };
        Ok((
            Self {
                cell: Mutex::new(cell),
            },
            sequences,
        ))
    }

    /// Seal and write the guard's current sequences as the next generation, replacing
    /// the file atomically.
    pub fn save(&self, guard: &ReplayGuard) -> Result<(), StoreError> {
        self.cell
            .lock()
            .map_err(|_| StoreError::Seal("the sequence file lock is poisoned".into()))?
            .write(&encode(&guard.last_sequences()))
            .map_err(|e| StoreError::Seal(e.to_string()))
    }
}

fn encode(sequences: &BTreeMap<FeedId, u64>) -> Vec<u8> {
    let mut out = vec![VERSION];
    out.extend_from_slice(&(sequences.len() as u32).to_le_bytes());
    for (feed, sequence) in sequences {
        out.extend_from_slice(&(feed.0.len() as u32).to_le_bytes());
        out.extend_from_slice(feed.0.as_bytes());
        out.extend_from_slice(&sequence.to_le_bytes());
    }
    out
}

/// The next `n` bytes of `rest`, advancing it; fails closed when short.
fn take<'a>(rest: &mut &'a [u8], n: usize) -> Result<&'a [u8], StoreError> {
    if rest.len() < n {
        return Err(StoreError::Decode("feed sequences truncated".into()));
    }
    let (head, tail) = rest.split_at(n);
    *rest = tail;
    Ok(head)
}

fn take_u32(rest: &mut &[u8]) -> Result<usize, StoreError> {
    let s = take(rest, 4)?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as usize)
}

fn decode(b: &[u8]) -> Result<BTreeMap<FeedId, u64>, StoreError> {
    let mut rest = b;
    if take(&mut rest, 1)? != [VERSION] {
        return Err(StoreError::Decode(
            "unsupported feed sequences version".into(),
        ));
    }
    let count = take_u32(&mut rest)?;
    let mut sequences = BTreeMap::new();
    for _ in 0..count {
        let len = take_u32(&mut rest)?;
        let feed = String::from_utf8(take(&mut rest, len)?.to_vec())
            .map_err(|_| StoreError::Decode("feed id is not utf-8".into()))?;
        let mut n = [0u8; 8];
        n.copy_from_slice(take(&mut rest, 8)?);
        sequences.insert(FeedId(feed), u64::from_le_bytes(n));
    }
    if !rest.is_empty() {
        return Err(StoreError::Decode("feed sequences trailing bytes".into()));
    }
    Ok(sequences)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequences_round_trip_and_fail_closed() {
        let mut sequences = BTreeMap::new();
        sequences.insert(FeedId("radar-1".into()), 7);
        sequences.insert(FeedId("sonar".into()), u64::MAX);
        let bytes = encode(&sequences);
        assert_eq!(decode(&bytes).unwrap(), sequences);
        assert!(decode(&bytes[..bytes.len() - 1]).is_err());
        let mut extra = bytes.clone();
        extra.push(0);
        assert!(decode(&extra).is_err());
        let mut other = bytes;
        other[0] = 2;
        assert!(decode(&other).is_err());
    }

    /// Frames with the AAD and MACs under a fixed key: the sealing is the KMS's
    /// business, the rollback check is this test's.
    struct TestSealer;
    impl Sealer for TestSealer {
        fn seal(&self, aad: &[u8], p: &[u8]) -> Result<Vec<u8>, audit_writer::AuditError> {
            Ok([aad, p].concat())
        }
        fn unseal(&self, aad: &[u8], s: &[u8]) -> Result<Vec<u8>, audit_writer::AuditError> {
            s.strip_prefix(aad)
                .map(<[u8]>::to_vec)
                .ok_or_else(|| audit_writer::AuditError::Store("wrong aad".into()))
        }
        fn authenticate(
            &self,
            label: &[u8],
            msg: &[u8],
        ) -> Result<[u8; 32], audit_writer::AuditError> {
            Ok(pqc_agility::hmac_sha256(
                b"test-origin-key",
                &[label, msg].concat(),
            ))
        }
    }

    // AMN-CRY-030: an earlier copy of the sequence file restored under a newer head,
    // or the file deleted while its head remains, refuses to open rather than
    // forgetting sequences. [VLD-ANB-MIDGARD-0041] [FR-H-3]
    #[test]
    fn an_earlier_sequence_file_is_refused() {
        let ptr = Box::into_raw(Box::new(0u8)) as usize;
        let dir = std::env::temp_dir().join(format!("feed-seq-{}-{ptr}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("feed-sequences.sealed");
        let guard = ReplayGuard::new();
        let (file, _) = SequenceFile::open(&path, Box::new(TestSealer)).unwrap();
        guard.restore(FeedId("radar-1".into()), 7);
        file.save(&guard).unwrap();
        let earlier = std::fs::read(&path).unwrap();
        guard.restore(FeedId("radar-1".into()), 9);
        file.save(&guard).unwrap();
        drop(file);

        let (_, sequences) = SequenceFile::open(&path, Box::new(TestSealer)).unwrap();
        assert_eq!(sequences.get(&FeedId("radar-1".into())), Some(&9));

        std::fs::write(&path, &earlier).unwrap();
        assert!(SequenceFile::open(&path, Box::new(TestSealer)).is_err());
        std::fs::remove_file(&path).unwrap();
        assert!(SequenceFile::open(&path, Box::new(TestSealer)).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
