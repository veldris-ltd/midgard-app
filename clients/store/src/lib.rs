//! # midgard-client-store — the local encrypted, policy-scoped object cache
//!
//! Every client holds only an encrypted, policy-scoped slice of the fabric. This
//! crate is that slice. Two invariants, both enforced here so no shell can bypass
//! them (`[KDD-1]`):
//!
//! 1. **Sealed at rest.** Each cached object is AES-256-GCM-encrypted under a data
//!    key wrapped by ML-KEM-1024, with the **platform keystore as the trust
//!    root** — the wrapped key is unwrapped only inside non-exportable custody.
//!    The store owns no key material; it holds a [`kms::Kms`] over a keystore, so a
//!    hardware root drops in unchanged. The object id and its marking are bound in
//!    as AAD, so a sealed blob cannot be swapped between objects. `[AC-C-2]`
//!    `[NFR-PQ-2]`
//! 2. **Never above clearance.** A [`put`](LocalStore::put) whose marking is not
//!    dominated by the session clearance is *refused and never stored*, and
//!    [`get`](LocalStore::get) re-checks dominance before returning — so
//!    above-clearance data is neither cached nor rendered client-side. Marking
//!    enforcement remains authoritative in the enclosure; this is the client-side
//!    floor. `[AC-C-13]` `[NFR-SEC-2]`
//! 3. **Persisted whole and sealed.** [`export_sealed`](LocalStore::export_sealed)
//!    writes the cache as one blob sealed again under the same root, so ids,
//!    markings and the scope (the signed-in persona) are not readable at rest
//!    either, and padded so its length says little; a generation inside it lets the
//!    shell refuse a rollback; [`import_sealed`](LocalStore::import_sealed) loads
//!    it all or nothing.
//!    A store is bound to one scope: a file written for another scope does not
//!    open, and [`rescope`](LocalStore::rescope) to another scope drops every row.
//!    `[AC-C-2]` `[AC-C-13]`

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use kms::{Kms, SealedBlob, TrustRoot};
use midgard_client_keystore::{Keystore, SecurityFloor};
use policy::{dominates, Clearance, Marking};
use pqc_agility::{CryptoProvider, Rng};

mod error;
pub use error::StoreError;

/// One cached object: its marking and the sealed bytes at rest (no plaintext).
#[derive(Debug, Clone)]
struct CachedObject {
    marking: Marking,
    sealed: SealedBlob,
}

/// A local, encrypted, clearance-scoped object cache backed by a keystore root.
///
/// Generic over the trust root so a hardware keystore substitutes for the software
/// one with no code change. Constructed only from a **key-holding** keystore that
/// meets a minimum floor; the extension's brokered custody cannot build one (it is
/// not a [`TrustRoot`]), which is exactly the least-privilege split KDD-2 requires.
pub struct LocalStore<R: TrustRoot + Keystore> {
    kms: Kms<R>,
    clearance: Clearance,
    /// Whose cache this is (a persona id); bound into the exported file's seal.
    scope: String,
    /// The generation of the last file written or loaded (see
    /// [`export_sealed`](LocalStore::export_sealed)).
    generation: u64,
    objects: BTreeMap<String, CachedObject>,
}

/// File magic and format version of an exported cache (inside the outer seal).
pub const CACHE_MAGIC: &[u8; 8] = b"MGCACHE2";
/// AAD binding the outer seal to its purpose; the scope is appended.
const CACHE_FILE_AAD: &[u8] = b"midgard-client/cache-file/v2";
/// AAD of a device-wide sealed blob; the purpose is appended. v2 carries a generation
/// (a v1 blob, which has none, does not open).
const DEVICE_BLOB_AAD: &[u8] = b"midgard-client/device-blob/v2/";

fn device_blob_aad(purpose: &str) -> Vec<u8> {
    let mut aad = DEVICE_BLOB_AAD.to_vec();
    aad.extend_from_slice(purpose.as_bytes());
    aad
}

/// The smallest padded size of a cache file's contents. Contents are padded to the
/// next power of two at or above this, so a file's length says little about how
/// much is cached.
pub const CACHE_PAD_MIN: usize = 64 * 1024;
/// Ids that start with this character are reserved for the core's own objects
/// (pending queue, clock); a delivered row's cache key never starts with it.
pub const RESERVED_PREFIX: char = '\0';

/// What [`LocalStore::import_sealed`] loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Imported {
    /// Objects loaded.
    pub kept: usize,
    /// Objects dropped because the current clearance does not dominate them.
    pub dropped: usize,
    /// The reserved ids ([`RESERVED_PREFIX`]) among the dropped objects. A dropped
    /// row's id is never handed back.
    pub dropped_reserved: Vec<String>,
    /// The file's generation.
    pub generation: u64,
}

impl<R: TrustRoot + Keystore> LocalStore<R> {
    /// Open a store over `keystore` for one scope (the signed-in persona), requiring
    /// the keystore to hold a key and meet `min_floor`. Fails closed if custody is
    /// too weak — the client refuses to cache under an inadequate key rather than
    /// degrade silently. `[FR-C-2]` The store's exported file opens only for the
    /// same scope; there is no unscoped store. `[AC-C-13]`
    pub fn open_scoped(
        provider: CryptoProvider,
        keystore: R,
        clearance: Clearance,
        min_floor: SecurityFloor,
        scope: &str,
    ) -> Result<Self, StoreError> {
        if !keystore.holds_key() {
            return Err(StoreError::NoLocalKey);
        }
        if keystore.floor() < min_floor {
            return Err(StoreError::FloorNotMet {
                required: min_floor,
                actual: keystore.floor(),
            });
        }
        Ok(Self {
            kms: Kms::new(provider, keystore),
            clearance,
            scope: scope.to_string(),
            generation: 0,
            objects: BTreeMap::new(),
        })
    }

    /// Cache `plaintext` for `id` at `marking`. Refused (and nothing stored) if the
    /// session clearance does not dominate the marking. `[AC-C-13]`
    pub fn put(
        &mut self,
        id: &str,
        marking: Marking,
        plaintext: &[u8],
        rng: &mut dyn Rng,
    ) -> Result<(), StoreError> {
        if !dominates(&self.clearance, &marking) {
            // Above clearance: never cached, never rendered.
            return Err(StoreError::AboveClearance);
        }
        let aad = aad_for(id, &marking);
        let sealed = self.kms.seal(&aad, plaintext, rng)?;
        self.objects
            .insert(id.to_string(), CachedObject { marking, sealed });
        Ok(())
    }

    /// Recover a cached object. Fails closed on a tampered blob, the wrong root, or
    /// — defence in depth — a marking the current clearance no longer dominates.
    pub fn get(&self, id: &str) -> Result<Vec<u8>, StoreError> {
        let obj = self.objects.get(id).ok_or(StoreError::NotFound)?;
        if !dominates(&self.clearance, &obj.marking) {
            return Err(StoreError::AboveClearance);
        }
        let aad = aad_for(id, &obj.marking);
        Ok(self.kms.unseal(&aad, &obj.sealed)?)
    }

    /// Whether an object is cached (regardless of current visibility).
    pub fn contains(&self, id: &str) -> bool {
        self.objects.contains_key(id)
    }

    /// The ids the current clearance may render — the safe set for a UI shell to
    /// list. `[AC-C-13]`
    pub fn visible_ids(&self) -> Vec<String> {
        self.objects
            .iter()
            .filter(|(_, o)| dominates(&self.clearance, &o.marking))
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// The sealed blob for an object, for inspection/sync. Carries no plaintext.
    pub fn sealed(&self, id: &str) -> Option<&SealedBlob> {
        self.objects.get(id).map(|o| &o.sealed)
    }

    /// Number of cached objects.
    pub fn len(&self) -> usize {
        self.objects.len()
    }

    /// Whether the cache is empty.
    pub fn is_empty(&self) -> bool {
        self.objects.is_empty()
    }

    /// The clearance this store is scoped to.
    pub fn clearance(&self) -> &Clearance {
        &self.clearance
    }

    /// The scope (persona) this store is bound to.
    pub fn scope(&self) -> &str {
        &self.scope
    }

    /// The generation of the last file this store wrote or loaded (0 before any).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The whole cache as one sealed blob: entries (id, marking, sealed object)
    /// inside an outer seal under the same root, bound to this store's scope, so
    /// neither ids, markings nor the scope are readable at rest. The contents carry
    /// a generation one higher than the last file written or loaded (the shell keeps
    /// it outside the file to refuse a rollback), and are zero-padded to a
    /// power-of-two bucket of at least [`CACHE_PAD_MIN`] bytes. The only plaintext
    /// left is the outer envelope's root key id, which must be a constant such as
    /// `device-root`, never a device or persona name. `[AC-C-2]`
    ///
    /// ```text
    /// magic 8 | generation 8 | count 4 | entries… | pad_len 4 | pad_len zero bytes
    /// ```
    pub fn export_sealed(&mut self, rng: &mut dyn Rng) -> Result<Vec<u8>, StoreError> {
        let generation = self.generation + 1;
        let mut inner = CACHE_MAGIC.to_vec();
        inner.extend_from_slice(&generation.to_le_bytes());
        inner.extend_from_slice(&(self.objects.len() as u32).to_le_bytes());
        for (id, obj) in &self.objects {
            put(&mut inner, id.as_bytes());
            inner.push(obj.marking.level.0);
            inner.extend_from_slice(&(obj.marking.compartments.len() as u32).to_le_bytes());
            for c in &obj.marking.compartments {
                put(&mut inner, c.0.as_bytes());
            }
            put(&mut inner, &obj.sealed.encode());
        }
        let bucket = (inner.len() + 4).next_power_of_two().max(CACHE_PAD_MIN);
        let pad = bucket - inner.len() - 4;
        inner.extend_from_slice(&(pad as u32).to_le_bytes());
        inner.resize(bucket, 0);
        let file = self.kms.seal(&self.file_aad(), &inner, rng)?.encode();
        self.generation = generation;
        Ok(file)
    }

    /// Seal `bytes` under the device root for `purpose`, for the whole device rather
    /// than this store's scope: the user's own imported data, which every persona of
    /// the device reads through its own clearance. `generation` is sealed with it, so a
    /// copy older than the newest the shell has kept is refused on opening
    /// ([`open_device_blob`](Self::open_device_blob)), as a cache file's is. Zero-padded
    /// to a power-of-two bucket of at least [`CACHE_PAD_MIN`] bytes, as a cache file
    /// is, so the length says little. `[AC-C-2]`
    pub fn seal_device_blob(
        &self,
        purpose: &str,
        generation: u64,
        bytes: &[u8],
        rng: &mut dyn Rng,
    ) -> Result<Vec<u8>, StoreError> {
        let mut inner = generation.to_le_bytes().to_vec();
        inner.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        inner.extend_from_slice(bytes);
        let bucket = inner.len().next_power_of_two().max(CACHE_PAD_MIN);
        inner.resize(bucket, 0);
        Ok(self
            .kms
            .seal(&device_blob_aad(purpose), &inner, rng)?
            .encode())
    }

    /// Open what [`seal_device_blob`](Self::seal_device_blob) sealed for `purpose`
    /// under this device root, with its generation. Anything else (another root or
    /// purpose, a changed byte, a length past the end, non-zero padding) is refused, and
    /// so is a copy whose generation is below `min_generation` ([`StoreError::Stale`]:
    /// a rollback, such as a copy put back after the data was removed).
    pub fn open_device_blob(
        &self,
        purpose: &str,
        min_generation: u64,
        file: &[u8],
    ) -> Result<(u64, Vec<u8>), StoreError> {
        let outer = SealedBlob::decode(file)?;
        let inner = self.kms.unseal(&device_blob_aad(purpose), &outer)?;
        let bad = |d: &str| StoreError::Malformed(d.to_string());
        let word = |at: usize| {
            inner
                .get(at..at + 8)
                .and_then(|b| <[u8; 8]>::try_from(b).ok())
                .map(u64::from_le_bytes)
                .ok_or_else(|| bad("truncated"))
        };
        let generation = word(0)?;
        let len = word(8)?;
        let end = usize::try_from(len)
            .ok()
            .and_then(|l| l.checked_add(16))
            .filter(|e| *e <= inner.len())
            .ok_or_else(|| bad("length"))?;
        if inner[end..].iter().any(|b| *b != 0) {
            return Err(bad("padding is not zero"));
        }
        if generation < min_generation {
            return Err(StoreError::Stale {
                found: generation,
                min: min_generation,
            });
        }
        Ok((generation, inner[16..end].to_vec()))
    }

    /// Load an exported cache, replacing what is cached. All or nothing: a file that
    /// does not open (another root or scope, any changed or missing byte), does not
    /// parse (structure, format version, padding) or is older than `min_generation`
    /// ([`StoreError::Stale`], a rollback) is refused and the cached objects are
    /// left as they were — the caller discards the file and refetches. Either way
    /// the store's generation is raised to at least `min_generation`, so the next
    /// file written supersedes every file the caller has seen. Rows the current
    /// clearance does not dominate are dropped, never stored. `[AC-C-13]` `[AC-C-2]`
    pub fn import_sealed(
        &mut self,
        file: &[u8],
        min_generation: u64,
    ) -> Result<Imported, StoreError> {
        self.generation = self.generation.max(min_generation);
        let outer = SealedBlob::decode(file)?;
        let inner = self.kms.unseal(&self.file_aad(), &outer)?;
        let bad = |d: &str| StoreError::Malformed(d.to_string());
        let mut c = Cursor { b: &inner, at: 0 };
        let magic = c.take(CACHE_MAGIC.len()).ok_or_else(|| bad("truncated"))?;
        if magic[..7] != CACHE_MAGIC[..7] {
            return Err(bad("not a cache file"));
        }
        if magic != CACHE_MAGIC {
            return Err(bad("unsupported cache format version"));
        }
        let generation = c.u64().ok_or_else(|| bad("generation"))?;
        if generation < min_generation {
            return Err(StoreError::Stale {
                found: generation,
                min: min_generation,
            });
        }
        let count = c.u32().ok_or_else(|| bad("count"))? as usize;
        let mut objects = BTreeMap::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut dropped_reserved = Vec::new();
        let mut dropped = 0;
        for _ in 0..count {
            let id = String::from_utf8(c.field().ok_or_else(|| bad("id"))?.to_vec())
                .map_err(|_| bad("id"))?;
            let level = policy::ClassificationLevel(c.take(1).ok_or_else(|| bad("level"))?[0]);
            let nc = c.u32().ok_or_else(|| bad("compartments"))? as usize;
            let mut compartments = std::collections::BTreeSet::new();
            for _ in 0..nc {
                let name = c.field().ok_or_else(|| bad("compartment"))?;
                let name = String::from_utf8(name.to_vec()).map_err(|_| bad("compartment"))?;
                compartments.insert(policy::Compartment(name));
            }
            let sealed = SealedBlob::decode(c.field().ok_or_else(|| bad("object"))?)?;
            if sealed.root_key_id != self.kms.root_key_id() {
                return Err(StoreError::Kms(kms::KmsError::WrongTrustRoot));
            }
            let marking = Marking {
                level,
                compartments,
            };
            if !seen.insert(id.clone()) {
                return Err(bad("an id twice"));
            }
            if dominates(&self.clearance, &marking) {
                objects.insert(id, CachedObject { marking, sealed });
            } else {
                if id.starts_with(RESERVED_PREFIX) {
                    dropped_reserved.push(id);
                }
                dropped += 1;
            }
        }
        let pad = c.field().ok_or_else(|| bad("padding"))?;
        if pad.iter().any(|b| *b != 0) {
            return Err(bad("padding is not zero"));
        }
        if c.at != inner.len() {
            return Err(bad("trailing bytes"));
        }
        let kept = objects.len();
        self.objects = objects;
        self.generation = self.generation.max(generation);
        Ok(Imported {
            kept,
            dropped,
            dropped_reserved,
            generation,
        })
    }

    /// Re-scope the store (a persona switch). To another scope, every row is
    /// dropped, whatever the new clearance: one persona never reads another's
    /// cache. To the same scope, rows `clearance` does not dominate are dropped.
    /// Returns the store and how many rows were dropped. `[AC-C-13]`
    pub fn rescope(mut self, scope: &str, clearance: Clearance) -> (Self, usize) {
        let before = self.objects.len();
        if scope != self.scope {
            self.objects.clear();
            self.scope = scope.to_string();
        } else {
            self.objects
                .retain(|_, o| dominates(&clearance, &o.marking));
        }
        self.clearance = clearance;
        let dropped = before - self.objects.len();
        (self, dropped)
    }

    /// Remove one cached object.
    pub fn remove(&mut self, id: &str) {
        self.objects.remove(id);
    }

    /// Remove every cached object ("Reset demo", or a cache that failed to load).
    pub fn clear(&mut self) {
        self.objects.clear();
    }

    fn file_aad(&self) -> Vec<u8> {
        let mut aad = CACHE_FILE_AAD.to_vec();
        put(&mut aad, self.scope.as_bytes());
        aad
    }
}

fn put(o: &mut Vec<u8>, b: &[u8]) {
    o.extend_from_slice(&(b.len() as u32).to_le_bytes());
    o.extend_from_slice(b);
}

/// A bounds-checked reader: `None` on any short read, never a panic.
struct Cursor<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n).filter(|e| *e <= self.b.len())?;
        let s = &self.b[self.at..end];
        self.at = end;
        Some(s)
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn field(&mut self) -> Option<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }
}

/// Canonical additional-authenticated-data binding an object id and its marking
/// into the seal, so a sealed blob cannot be replayed under a different id or a
/// downgraded marking. Length-prefixed to be unambiguous.
fn aad_for(id: &str, marking: &Marking) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(&(id.len() as u32).to_le_bytes());
    v.extend_from_slice(id.as_bytes());
    v.push(marking.level.0);
    v.extend_from_slice(&(marking.compartments.len() as u32).to_le_bytes());
    for c in &marking.compartments {
        v.extend_from_slice(&(c.0.len() as u32).to_le_bytes());
        v.extend_from_slice(c.0.as_bytes());
    }
    v
}

// In-crate tests reach private fields to prove the at-rest seal fails closed on
// tamper and against a foreign keystore root — the AC-C-2 integrity guarantees.
#[cfg(all(test, feature = "backend-fips"))]
mod tests {
    use super::*;
    use midgard_client_keystore::SoftwareKeystore;
    use pqc_agility::backend::fips::provider as fips_provider;
    use std::collections::BTreeSet;

    struct SeedRng(u64);
    impl Rng for SeedRng {
        fn fill(&mut self, dest: &mut [u8]) {
            for b in dest {
                self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1);
                *b = (self.0 >> 33) as u8;
            }
        }
    }

    fn unclassified() -> Clearance {
        Clearance {
            level: policy::ClassificationLevel::UNCLASSIFIED,
            compartments: BTreeSet::new(),
        }
    }
    fn marking_unclassified() -> Marking {
        Marking {
            level: policy::ClassificationLevel::UNCLASSIFIED,
            compartments: BTreeSet::new(),
        }
    }

    fn store(seed: u64, clearance: Clearance) -> LocalStore<SoftwareKeystore> {
        let provider = fips_provider();
        let ks = SoftwareKeystore::generate(&provider, "device-root", &mut SeedRng(seed)).unwrap();
        LocalStore::open_scoped(provider, ks, clearance, SecurityFloor::NonExtractable, "t")
            .unwrap()
    }

    #[test]
    fn a_tampered_blob_fails_closed() {
        let mut s = store(1, unclassified());
        s.put(
            "obj:1",
            marking_unclassified(),
            b"secret-bytes",
            &mut SeedRng(9),
        )
        .unwrap();

        // Corrupt one byte of the ciphertext and confirm unseal refuses it.
        let mut blob = s.objects.get("obj:1").unwrap().sealed.clone();
        blob.ciphertext[0] ^= 0xff;
        let aad = aad_for("obj:1", &marking_unclassified());
        assert!(
            s.kms.unseal(&aad, &blob).is_err(),
            "tamper must fail closed"
        );
    }

    /// A device blob that opens under this root for `purpose`, holding `inner` as is.
    fn device_blob_holding(
        s: &LocalStore<SoftwareKeystore>,
        purpose: &str,
        inner: &[u8],
    ) -> Vec<u8> {
        s.kms
            .seal(&device_blob_aad(purpose), inner, &mut SeedRng(6))
            .unwrap()
            .encode()
    }

    /// Device blob contents: `generation | length | bytes | pad`.
    fn device_inner(generation: u64, len: u64, bytes: &[u8], pad: &[u8]) -> Vec<u8> {
        let mut v = generation.to_le_bytes().to_vec();
        v.extend_from_slice(&len.to_le_bytes());
        v.extend_from_slice(bytes);
        v.extend_from_slice(pad);
        v
    }

    /// The device blob round-trips with its generation, padded to a bucket, and holds
    /// no plaintext. `[AC-C-2]`
    #[test]
    fn a_device_blob_round_trips_with_its_generation() {
        let s = store(1, unclassified());
        let file = s
            .seal_device_blob("user-data", 7, b"the user's own rows", &mut SeedRng(2))
            .unwrap();
        assert_eq!(
            s.open_device_blob("user-data", 7, &file).unwrap(),
            (7, b"the user's own rows".to_vec())
        );
        assert_eq!(s.open_device_blob("user-data", 0, &file).unwrap().0, 7);
        assert!(!file.windows(9).any(|w| w == b"user's ow"));
        let empty = s
            .seal_device_blob("user-data", 1, b"", &mut SeedRng(3))
            .unwrap();
        assert_eq!(
            s.open_device_blob("user-data", 1, &empty).unwrap(),
            (1, Vec::new())
        );
    }

    /// A copy older than the generation kept is a rollback: refused as Stale, as an old
    /// cache file is (review of #104: removed data put back must not come back).
    #[test]
    fn an_older_device_blob_is_refused_as_a_rollback() {
        let s = store(1, unclassified());
        let old = s
            .seal_device_blob("user-data", 3, b"rows", &mut SeedRng(2))
            .unwrap();
        assert!(matches!(
            s.open_device_blob("user-data", 4, &old),
            Err(StoreError::Stale { found: 3, min: 4 })
        ));
    }

    /// Another purpose, another device root, any flipped byte or a truncation: refused.
    #[test]
    fn a_device_blob_opens_only_for_its_purpose_root_and_bytes() {
        let s = store(1, unclassified());
        let file = s
            .seal_device_blob("user-data", 1, b"rows", &mut SeedRng(2))
            .unwrap();
        assert!(s.open_device_blob("feeds", 0, &file).is_err());
        assert!(store(2, unclassified())
            .open_device_blob("user-data", 0, &file)
            .is_err());
        // The header, then a spread through the body and the last bytes (each unseal is
        // slow in a debug build, so not every byte).
        let n = file.len();
        let spots: Vec<usize> = (0..48)
            .chain((48..n).step_by(211))
            .chain(n - 16..n)
            .collect();
        for &i in &spots {
            let mut t = file.clone();
            t[i] ^= 0x01;
            assert!(s.open_device_blob("user-data", 0, &t).is_err(), "byte {i}");
        }
        for &cut in &spots {
            assert!(
                s.open_device_blob("user-data", 0, &file[..cut]).is_err(),
                "length {cut}"
            );
        }
    }

    /// Contents that open but do not parse: a length past the end (including one that
    /// would overflow), non-zero padding, a header cut short.
    #[test]
    fn malformed_device_blob_contents_are_refused() {
        let s = store(1, unclassified());
        let p = "user-data";
        let ok = device_blob_holding(&s, p, &device_inner(1, 4, b"rows", &[0; 12]));
        assert_eq!(
            s.open_device_blob(p, 0, &ok).unwrap(),
            (1, b"rows".to_vec())
        );
        for (inner, why) in [
            (
                device_inner(1, 17, b"rows", &[0; 12]),
                "length past the end",
            ),
            (
                device_inner(1, u64::MAX, b"rows", &[0; 12]),
                "length that overflows",
            ),
            (
                device_inner(1, u64::MAX - 15, b"rows", &[0; 12]),
                "length that overflows at +16",
            ),
            (
                device_inner(1, 4, b"rows", &[0, 0, 1, 0]),
                "padding not zero",
            ),
            (1u64.to_le_bytes()[..].to_vec(), "no length"),
            (vec![0; 5], "no generation"),
        ] {
            let file = device_blob_holding(&s, p, &inner);
            assert!(
                matches!(
                    s.open_device_blob(p, 0, &file),
                    Err(StoreError::Malformed(_))
                ),
                "{why}"
            );
        }
    }

    /// A file that opens under this root and scope, holding `inner`.
    fn file_holding(s: &LocalStore<SoftwareKeystore>, inner: &[u8]) -> Vec<u8> {
        s.kms
            .seal(&s.file_aad(), inner, &mut SeedRng(5))
            .unwrap()
            .encode()
    }

    /// Contents in the export format: `magic | generation | count | entries | pad`.
    fn contents(magic: &[u8], count: u32, entries: &[u8], pad: &[u8]) -> Vec<u8> {
        let mut v = magic.to_vec();
        v.extend_from_slice(&1u64.to_le_bytes());
        v.extend_from_slice(&count.to_le_bytes());
        v.extend_from_slice(entries);
        put(&mut v, pad);
        v
    }

    /// The export encoding of the object `id` of `s`.
    fn entry(s: &LocalStore<SoftwareKeystore>, id: &str) -> Vec<u8> {
        let mut v = Vec::new();
        put(&mut v, id.as_bytes());
        v.push(0);
        v.extend_from_slice(&0u32.to_le_bytes());
        put(&mut v, &s.objects[id].sealed.encode());
        v
    }

    #[test]
    fn the_contents_we_build_are_the_ones_export_writes() {
        let mut s = store(1, unclassified());
        s.put("a", marking_unclassified(), b"x", &mut SeedRng(9))
            .unwrap();
        let good = contents(CACHE_MAGIC, 1, &entry(&s, "a"), &[0; 16]);
        s.clear();
        s.import_sealed(&file_holding(&s, &good), 0).unwrap();
        assert!(s.contains("a"));
    }

    #[test]
    fn another_cache_format_version_is_refused_and_nothing_is_loaded() {
        let mut s = store(1, unclassified());
        s.put("kept", marking_unclassified(), b"x", &mut SeedRng(9))
            .unwrap();
        for magic in [b"MGCACHE1", b"MGCACHE9"] {
            let file = file_holding(&s, &contents(magic, 0, &[], &[]));
            assert!(matches!(
                s.import_sealed(&file, 0),
                Err(StoreError::Malformed(d)) if d.contains("version")
            ));
            assert!(s.contains("kept"));
        }
    }

    #[test]
    fn a_cache_file_with_a_bad_inside_is_refused_and_nothing_is_loaded() {
        let mut s = store(1, unclassified());
        s.put("a", marking_unclassified(), b"x", &mut SeedRng(9))
            .unwrap();
        let e = entry(&s, "a");
        let twice = contents(CACHE_MAGIC, 2, &[e.clone(), e.clone()].concat(), &[]);
        let mut trailing = contents(CACHE_MAGIC, 1, &e, &[0; 8]);
        trailing.push(0);
        let more = contents(CACHE_MAGIC, 3, &e, &[]);
        let mut short = contents(CACHE_MAGIC, 1, &e, &[]);
        short.pop();
        let dirty_pad = contents(CACHE_MAGIC, 1, &e, &[0, 0, 1, 0]);
        let no_pad = [
            CACHE_MAGIC.as_slice(),
            &1u64.to_le_bytes(),
            &1u32.to_le_bytes(),
            &e,
        ]
        .concat();
        for (what, bad) in [
            ("twice", twice),
            ("trailing", trailing),
            ("count", more),
            ("short", short),
            ("dirty pad", dirty_pad),
            ("no pad", no_pad),
        ] {
            s.clear();
            s.put("b", marking_unclassified(), b"y", &mut SeedRng(9))
                .unwrap();
            let file = file_holding(&s, &bad);
            assert!(
                matches!(s.import_sealed(&file, 0), Err(StoreError::Malformed(_))),
                "{what}"
            );
            assert!(s.contains("b") && s.len() == 1, "{what}: store changed");
        }
    }

    #[test]
    fn a_foreign_root_cannot_unseal() {
        let mut a = store(1, unclassified());
        a.put(
            "obj:1",
            marking_unclassified(),
            b"secret-bytes",
            &mut SeedRng(9),
        )
        .unwrap();
        let blob = a.objects.get("obj:1").unwrap().sealed.clone();

        // A different device root cannot recover another device's cache.
        let b = store(2, unclassified());
        let aad = aad_for("obj:1", &marking_unclassified());
        assert!(
            b.kms.unseal(&aad, &blob).is_err(),
            "a foreign keystore root must fail closed"
        );
    }
}
