//! The durable, at-rest-encrypted [`DurableObjectStore`]. [DD-1]
//!
//! Persistence is a **KMS-sealed, append-only write-ahead journal** of store
//! mutations (`PutObject` / `PutLink`), each framed, encrypted at rest (via a
//! [`Sealer`] — the production impl is `kms::KmsSealer`, AES-256-GCM under
//! ML-KEM-1024), `fsync`ed, and written with `0600` perms. On [`DurableObjectStore::open`]
//! the journal is decrypted and **replayed** into an in-memory [`InMemoryStore`],
//! which rebuilds the type + inverted-property indexes and adjacency incrementally
//! — so after a restart every object, link, and index is recovered and queries
//! return identical results. A tampered on-disk record fails AEAD authentication
//! and the open fails closed. [SAD_00 §8.3] [RC-10]
//!
//! The journal is an [`audit_writer::SealedJournal`] (its domain is the store's
//! former per-record AAD prefix, so a journal an earlier build wrote reads unchanged):
//! every record carries the custody root's origin tag, so one sealed from the public
//! root alone is refused, and the journal's authenticated head refuses a journal cut
//! short or put back to an earlier copy. (AMN-CRY-001, AMN-CRY-010) [AC-M-4]
//!
//! ## Erasure and retention (AMN-SOC-009)
//! Each object, and each link, is sealed under its own data key in a crypto-shredding
//! vault beside the journal ([`audit_writer::DataKeyVault`]). Erasing an object
//! shreds its key and the keys of the links that touch it, appends a tombstone naming
//! only the keys, and compacts the journal; from then on no copy of the journal, the
//! current file, an earlier copy or a backup, yields the object. Each record carries
//! the time it was written, so [`DurableObjectStore::due_for_disposal`] finds the
//! objects a per-type retention period has run out for. [VLD-ANB-MIDGARD-0070]
//! [NFR-PRV-1]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use audit_writer::{
    vault_domain, vault_path, DataKeyVault, KeyId, Opened, SealedJournal, Sealer, KEY_ID_LEN,
};
use policy::{ClassificationLevel, Compartment, Marking, Purpose};

use crate::error::FabricError;
use crate::object::{LinkInstance, ObjectInstance};
use crate::store::{InMemoryStore, ObjectStore};
use crate::value::Value;

const JOURNAL_DS: &[u8] = b"midgard-fabric-store-v1";
const OP_PUT_OBJECT: u8 = 0;
const OP_PUT_LINK: u8 = 1;
/// A record sealed under its own data key: the key id, the time it was written, then
/// a put-object or put-link record sealed under the key. (AMN-SOC-009)
const OP_SEALED: u8 = 2;
/// A tombstone: why, and the ids of the data keys an erasure shredded. (AMN-SOC-009)
const OP_ERASED: u8 = 3;
/// The AAD a record is sealed under its data key with.
const RECORD_AAD: &[u8] = b"midgard-fabric-record/v1";
/// Seconds in a day, the unit retention periods are set in.
pub const DAY_SECS: u64 = 86_400;

/// Why objects were erased, as their tombstone records it. (AMN-SOC-009)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposal {
    /// An operator erased them, on a data subject's request or at the end of their
    /// purpose.
    Erasure,
    /// Their retention period ran out.
    Retention,
}

impl Disposal {
    fn code(self) -> u8 {
        match self {
            Disposal::Erasure => 0,
            Disposal::Retention => 1,
        }
    }
}

/// The data key an object or link is sealed under, and when it was last written
/// (`None` for a record an earlier build wrote, until compaction reseals it).
#[derive(Debug, Clone, Copy)]
struct Sealing {
    key: Option<KeyId>,
    written_at: Option<u64>,
}

/// A durable object store: an [`InMemoryStore`] for reads/indexes, backed by an
/// encrypted append-only journal that makes every write survive a restart.
///
/// Each object is sealed under its own data key and each link under its own, kept in
/// a [`DataKeyVault`] beside the journal (`<journal>.keys`) under the same custody
/// root. [`DurableObjectStore::erase_objects`] shreds the keys of the objects and of
/// every link that touches them, so neither can be read again from the journal, from
/// a copy of it or from a backup, and then compacts the journal. A store an earlier
/// build wrote is resealed this way the first time it opens. (AMN-SOC-009)
/// [VLD-ANB-MIDGARD-0070] [NFR-PRV-1]
pub struct DurableObjectStore {
    inner: InMemoryStore,
    journal: SealedJournal,
    vault: DataKeyVault,
    path: PathBuf,
    poison: Option<String>,
    objects: BTreeMap<String, Sealing>,
    links: Vec<(LinkInstance, Sealing)>,
    /// How many records the journal file holds.
    records: u64,
}

impl DurableObjectStore {
    /// Open (creating if absent) the store journal at `path`, decrypting and
    /// replaying every mutation into memory. Fails closed if any on-disk record
    /// cannot be authenticated or decoded (at-rest tamper/corruption), or if a
    /// tombstone names a data key the vault still holds (the vault was put back to a
    /// copy from before the erasure). (AMN-SOC-009)
    pub fn open(
        path: impl AsRef<Path>,
        sealer: Box<dyn Sealer>,
        store_id: impl Into<String>,
    ) -> Result<Self, FabricError> {
        let path = path.as_ref().to_path_buf();
        let store_id = store_id.into();
        let domain = domain(&store_id);
        let sealer: Arc<dyn Sealer> = Arc::from(sealer);
        let vault = DataKeyVault::open(
            vault_path(&path),
            Box::new(Arc::clone(&sealer)),
            &vault_domain(&domain),
        )
        .map_err(store_err)?;
        let (journal, records) =
            SealedJournal::open(&path, Box::new(sealer), &domain).map_err(store_err)?;
        let mut store = Self {
            inner: InMemoryStore::new(),
            journal,
            vault,
            path,
            poison: None,
            objects: BTreeMap::new(),
            links: Vec::new(),
            records: records.len() as u64,
        };
        let mut legacy = false;
        for record in &records {
            let (op, sealing) = match decode_outer(record)? {
                Outer::Plain(op) => {
                    legacy = true;
                    (
                        op,
                        Sealing {
                            key: None,
                            written_at: None,
                        },
                    )
                }
                Outer::Sealed(key, written_at, sealed) => {
                    match store
                        .vault
                        .open_record(&key, RECORD_AAD, sealed)
                        .map_err(store_err)?
                    {
                        // Erased: its tombstone follows. (AMN-SOC-009)
                        Opened::Shredded => continue,
                        Opened::Plain(inner) => (
                            decode_op(&inner)?,
                            Sealing {
                                key: Some(key),
                                written_at: Some(written_at),
                            },
                        ),
                    }
                }
                Outer::Erased(keys) => {
                    if let Some(live) = keys.iter().find(|k| store.vault.holds(k)) {
                        return Err(FabricError::Store(format!(
                            "{} holds data key {}, which this store erased: the vault was \
                             put back to an earlier copy",
                            store.vault.path().display(),
                            live.hex()
                        )));
                    }
                    continue;
                }
            };
            store.apply(op, sealing);
        }
        // A store an earlier build wrote is resealed under per-record keys at once,
        // so it can be erased from. (AMN-SOC-009)
        if legacy {
            store.compact(now_secs())?;
        }
        // Keys no record is under: made for a write that never reached the journal.
        let used: BTreeSet<KeyId> = store.used_keys().collect();
        let orphans: Vec<KeyId> = store
            .vault
            .live_ids()
            .into_iter()
            .filter(|k| !used.contains(k))
            .collect();
        if !orphans.is_empty() {
            store.vault.shred(&orphans).map_err(store_err)?;
        }
        Ok(store)
    }

    /// Durably insert/replace an object, returning a typed error on a persistence
    /// failure (the fallible counterpart of the infallible [`ObjectStore`] trait
    /// method). On error nothing is applied to memory, so disk and memory stay
    /// consistent.
    pub fn put_object_durable(&mut self, obj: ObjectInstance) -> Result<(), FabricError> {
        self.put_object_at(obj, now_secs())
    }

    /// [`Self::put_object_durable`], recording `written_at` (Unix seconds) as the time
    /// the object was written, from which its retention period runs. An object keeps
    /// its data key across updates. (AMN-SOC-009)
    pub fn put_object_at(
        &mut self,
        obj: ObjectInstance,
        written_at: u64,
    ) -> Result<(), FabricError> {
        let key = match self.objects.get(&obj.id).and_then(|s| s.key) {
            Some(key) => key,
            None => self.vault.new_key().map_err(store_err)?,
        };
        let mut inner = vec![OP_PUT_OBJECT];
        encode_object(&mut inner, &obj);
        let record = self.sealed(&key, written_at, &inner)?;
        self.journal(&record)?;
        self.apply(
            Op::PutObject(obj),
            Sealing {
                key: Some(key),
                written_at: Some(written_at),
            },
        );
        Ok(())
    }

    /// Durably insert a link. See [`DurableObjectStore::put_object_durable`].
    pub fn put_link_durable(&mut self, link: LinkInstance) -> Result<(), FabricError> {
        self.put_link_at(link, now_secs())
    }

    /// [`Self::put_link_durable`] at `written_at`. A link is sealed under a key of its
    /// own, shredded when either end is erased. (AMN-SOC-009)
    pub fn put_link_at(&mut self, link: LinkInstance, written_at: u64) -> Result<(), FabricError> {
        let key = self.vault.new_key().map_err(store_err)?;
        let mut inner = vec![OP_PUT_LINK];
        encode_link(&mut inner, &link);
        let record = self.sealed(&key, written_at, &inner)?;
        self.journal(&record)?;
        self.apply(
            Op::PutLink(link),
            Sealing {
                key: Some(key),
                written_at: Some(written_at),
            },
        );
        Ok(())
    }

    /// Erase one object: [`Self::erase_objects`] for `id`. `Ok(false)` if there is no
    /// such object. (AMN-SOC-009)
    pub fn erase_object(&mut self, id: &str, why: Disposal) -> Result<bool, FabricError> {
        Ok(self.erase_objects(&[id.to_string()], why)? == 1)
    }

    /// Erase the objects `ids` and every link to or from them: append a tombstone
    /// naming only the data keys, shred the keys, and compact the journal, so none of
    /// them can be read again from this file, from a copy of it or from a backup.
    /// Returns how many objects were erased; ids not in the store are skipped.
    /// (AMN-SOC-009) [VLD-ANB-MIDGARD-0070] [NFR-PRV-1]
    pub fn erase_objects(&mut self, ids: &[String], why: Disposal) -> Result<usize, FabricError> {
        let doomed: BTreeSet<&str> = ids
            .iter()
            .map(String::as_str)
            .filter(|id| self.objects.contains_key(*id))
            .collect();
        if doomed.is_empty() {
            return Ok(0);
        }
        let mut keys: Vec<KeyId> = doomed
            .iter()
            .filter_map(|id| self.objects[*id].key)
            .collect();
        keys.extend(
            self.links
                .iter()
                .filter(|(l, _)| {
                    doomed.contains(l.source_id.as_str()) || doomed.contains(l.target_id.as_str())
                })
                .filter_map(|(_, s)| s.key),
        );
        let erased = doomed.len();
        let doomed: BTreeSet<String> = doomed.into_iter().map(str::to_string).collect();

        self.journal(&encode_erased(why, &keys))?;
        self.objects.retain(|id, _| !doomed.contains(id));
        self.links
            .retain(|(l, _)| !doomed.contains(&l.source_id) && !doomed.contains(&l.target_id));
        self.rebuild();
        self.vault.shred(&keys).map_err(store_err)?;
        self.compact(now_secs())?;
        Ok(erased)
    }

    /// The objects whose retention has run out at `now`: those of a type `retention`
    /// sets a period for (in seconds) that were last written at least that long ago.
    /// An object an earlier build wrote is aged from when this build first resealed
    /// it. (AMN-SOC-009)
    pub fn due_for_disposal(&self, retention: &BTreeMap<String, u64>, now: u64) -> Vec<String> {
        self.objects
            .iter()
            .filter_map(|(id, sealing)| {
                let object = self.inner.get_object(id)?;
                let period = retention.get(&object.type_id)?;
                let written = sealing.written_at?;
                (written.saturating_add(*period) <= now).then(|| id.clone())
            })
            .collect()
    }

    /// Rewrite the journal with only what the store holds now: each object's latest
    /// record and each link, under their data keys. Records under shredded keys,
    /// tombstones, superseded versions of an object and records an earlier build wrote
    /// unsealed are dropped; an object or link that had no key gets one, written at
    /// `now`. Returns how many records were dropped. (AMN-SOC-009)
    pub fn compact(&mut self, now: u64) -> Result<u64, FabricError> {
        let mut out = Vec::with_capacity(self.objects.len() + self.links.len());
        let ids: Vec<String> = self.objects.keys().cloned().collect();
        for id in ids {
            let sealing = self.ensure_key(self.objects[&id])?;
            self.objects.insert(id.clone(), sealing);
            let object = self
                .inner
                .get_object(&id)
                .ok_or_else(|| FabricError::Store(format!("object {id} is not in memory")))?;
            let mut inner = vec![OP_PUT_OBJECT];
            encode_object(&mut inner, object);
            out.push(self.sealed_with(&sealing, now, &inner)?);
        }
        for i in 0..self.links.len() {
            let sealing = self.ensure_key(self.links[i].1)?;
            self.links[i].1 = sealing;
            let mut inner = vec![OP_PUT_LINK];
            encode_link(&mut inner, &self.links[i].0);
            out.push(self.sealed_with(&sealing, now, &inner)?);
        }
        let dropped = self.records.saturating_sub(out.len() as u64);
        self.journal.compact(&out).map_err(store_err)?;
        self.records = out.len() as u64;
        for s in self.objects.values_mut() {
            s.written_at.get_or_insert(now);
        }
        for (_, s) in &mut self.links {
            s.written_at.get_or_insert(now);
        }
        Ok(dropped)
    }

    /// How many records [`Self::compact`] would drop now.
    pub fn compactable(&self) -> u64 {
        self.records
            .saturating_sub((self.objects.len() + self.links.len()) as u64)
    }

    /// The latched persistence error, if a prior infallible write failed to
    /// durably commit (the infallible trait cannot return it). `None` is healthy.
    pub fn poisoned(&self) -> Option<&str> {
        self.poison.as_deref()
    }

    /// The journal file path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Seal + frame + fsync one op's plaintext, then commit the journal's head.
    fn journal(&mut self, plaintext: &[u8]) -> Result<(), FabricError> {
        self.journal.append(plaintext).map_err(store_err)?;
        self.records += 1;
        Ok(())
    }

    /// Apply a replayed or written op to memory.
    fn apply(&mut self, op: Op, sealing: Sealing) {
        match op {
            Op::PutObject(o) => {
                self.objects.insert(o.id.clone(), sealing);
                self.inner.put_object(o);
            }
            Op::PutLink(l) => {
                self.links.push((l.clone(), sealing));
                self.inner.put_link(l);
            }
        }
    }

    /// Rebuild the in-memory store and its indexes from what is left.
    fn rebuild(&mut self) {
        let mut inner = InMemoryStore::new();
        for id in self.objects.keys() {
            if let Some(object) = self.inner.get_object(id) {
                inner.put_object(object.clone());
            }
        }
        for (link, _) in &self.links {
            inner.put_link(link.clone());
        }
        self.inner = inner;
    }

    /// Every key a live object or link is sealed under.
    fn used_keys(&self) -> impl Iterator<Item = KeyId> + '_ {
        self.objects
            .values()
            .chain(self.links.iter().map(|(_, s)| s))
            .filter_map(|s| s.key)
    }

    /// `sealing`, with a new key if it has none.
    fn ensure_key(&mut self, sealing: Sealing) -> Result<Sealing, FabricError> {
        Ok(match sealing.key {
            Some(_) => sealing,
            None => Sealing {
                key: Some(self.vault.new_key().map_err(store_err)?),
                written_at: sealing.written_at,
            },
        })
    }

    /// `inner` sealed as `sealing` says, its write time kept or else `now`.
    fn sealed_with(
        &self,
        sealing: &Sealing,
        now: u64,
        inner: &[u8],
    ) -> Result<Vec<u8>, FabricError> {
        let key = sealing
            .key
            .ok_or_else(|| FabricError::Store("a record with no data key".into()))?;
        self.sealed(&key, sealing.written_at.unwrap_or(now), inner)
    }

    /// `inner` sealed under the data key `key` as an [`OP_SEALED`] record.
    fn sealed(&self, key: &KeyId, written_at: u64, inner: &[u8]) -> Result<Vec<u8>, FabricError> {
        let mut o = vec![OP_SEALED];
        o.extend_from_slice(&key.0);
        o.extend_from_slice(&written_at.to_le_bytes());
        o.extend_from_slice(&self.vault.seal(key, RECORD_AAD, inner).map_err(store_err)?);
        Ok(o)
    }
}

fn store_err(e: audit_writer::AuditError) -> FabricError {
    FabricError::Store(e.to_string())
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl ObjectStore for DurableObjectStore {
    fn put_object(&mut self, obj: ObjectInstance) {
        // The trait is infallible; latch a persistence failure for `poisoned()`.
        // On failure the write is rejected entirely (not applied to memory).
        if let Err(e) = self.put_object_durable(obj) {
            self.poison = Some(e.to_string());
        }
    }
    fn get_object(&self, id: &str) -> Option<&ObjectInstance> {
        self.inner.get_object(id)
    }
    fn objects_of_type(&self, type_id: &str) -> Vec<&ObjectInstance> {
        self.inner.objects_of_type(type_id)
    }
    fn by_property(&self, type_id: &str, property: &str, key: &str) -> Vec<&ObjectInstance> {
        self.inner.by_property(type_id, property, key)
    }
    fn put_link(&mut self, link: LinkInstance) {
        if let Err(e) = self.put_link_durable(link) {
            self.poison = Some(e.to_string());
        }
    }
    fn neighbors(&self, source_id: &str, link_type: &str) -> Vec<&ObjectInstance> {
        self.inner.neighbors(source_id, link_type)
    }
}

/// The journal domain: the former per-record AAD prefix, so `domain || seq` is the
/// AAD an earlier build sealed each record under.
fn domain(store_id: &str) -> Vec<u8> {
    let mut a = Vec::with_capacity(JOURNAL_DS.len() + 4 + store_id.len());
    a.extend_from_slice(JOURNAL_DS);
    a.extend_from_slice(&(store_id.len() as u32).to_le_bytes());
    a.extend_from_slice(store_id.as_bytes());
    a
}

// --- codec (no serde; length-prefixed, injective) -------------------------

enum Op {
    PutObject(ObjectInstance),
    PutLink(LinkInstance),
}

fn put_str(o: &mut Vec<u8>, s: &str) {
    o.extend_from_slice(&(s.len() as u32).to_le_bytes());
    o.extend_from_slice(s.as_bytes());
}

fn encode_value(o: &mut Vec<u8>, v: &Value) {
    match v {
        Value::Text(s) => {
            o.push(0);
            put_str(o, s);
        }
        Value::Int(i) => {
            o.push(1);
            o.extend_from_slice(&i.to_le_bytes());
        }
        Value::Float(x) => {
            o.push(2);
            o.extend_from_slice(&x.to_bits().to_le_bytes());
        }
        Value::Bool(b) => {
            o.push(3);
            o.push(*b as u8);
        }
        Value::Timestamp(t) => {
            o.push(4);
            o.extend_from_slice(&t.to_le_bytes());
        }
    }
}

fn encode_object(o: &mut Vec<u8>, obj: &ObjectInstance) {
    put_str(o, &obj.id);
    put_str(o, &obj.type_id);
    o.extend_from_slice(&(obj.properties.len() as u32).to_le_bytes());
    for (k, v) in &obj.properties {
        put_str(o, k);
        encode_value(o, v);
    }
    o.push(obj.marking.level.0);
    o.extend_from_slice(&(obj.marking.compartments.len() as u32).to_le_bytes());
    for c in &obj.marking.compartments {
        put_str(o, &c.0);
    }
    o.extend_from_slice(&(obj.allowed_purposes.len() as u32).to_le_bytes());
    for p in &obj.allowed_purposes {
        put_str(o, &p.0);
    }
}

fn encode_link(o: &mut Vec<u8>, l: &LinkInstance) {
    put_str(o, &l.link_type);
    put_str(o, &l.source_id);
    put_str(o, &l.target_id);
}

struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], FabricError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| FabricError::Store("codec overflow".into()))?;
        if end > self.b.len() {
            return Err(FabricError::Store("codec truncated".into()));
        }
        let s = &self.b[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, FabricError> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<usize, FabricError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    }
    fn u64(&mut self) -> Result<u64, FabricError> {
        let mut a = [0u8; 8];
        a.copy_from_slice(self.take(8)?);
        Ok(u64::from_le_bytes(a))
    }
    fn i64(&mut self) -> Result<i64, FabricError> {
        Ok(self.u64()? as i64)
    }
    fn string(&mut self) -> Result<String, FabricError> {
        let n = self.u32()?;
        String::from_utf8(self.take(n)?.to_vec())
            .map_err(|_| FabricError::Store("codec invalid utf8".into()))
    }
}

fn decode_value(r: &mut Reader) -> Result<Value, FabricError> {
    Ok(match r.u8()? {
        0 => Value::Text(r.string()?),
        1 => Value::Int(r.i64()?),
        2 => Value::Float(f64::from_bits(r.u64()?)),
        3 => Value::Bool(r.u8()? != 0),
        4 => Value::Timestamp(r.u64()?),
        t => return Err(FabricError::Store(format!("unknown value tag {t}"))),
    })
}

fn decode_object(r: &mut Reader) -> Result<ObjectInstance, FabricError> {
    let id = r.string()?;
    let type_id = r.string()?;
    let nprops = r.u32()?;
    let mut properties = std::collections::BTreeMap::new();
    for _ in 0..nprops {
        let k = r.string()?;
        properties.insert(k, decode_value(r)?);
    }
    let level = ClassificationLevel(r.u8()?);
    let ncomp = r.u32()?;
    let mut compartments = std::collections::BTreeSet::new();
    for _ in 0..ncomp {
        compartments.insert(Compartment(r.string()?));
    }
    let npurp = r.u32()?;
    let mut allowed_purposes = std::collections::BTreeSet::new();
    for _ in 0..npurp {
        allowed_purposes.insert(Purpose(r.string()?));
    }
    Ok(ObjectInstance {
        id,
        type_id,
        properties,
        marking: Marking {
            level,
            compartments,
        },
        allowed_purposes,
    })
}

/// A journal record, before a sealed one is opened. (AMN-SOC-009)
enum Outer<'a> {
    /// An unsealed put an earlier build wrote.
    Plain(Op),
    /// A key id, the write time, and a put sealed under the key.
    Sealed(KeyId, u64, &'a [u8]),
    /// A tombstone's shredded key ids.
    Erased(Vec<KeyId>),
}

fn decode_outer(b: &[u8]) -> Result<Outer<'_>, FabricError> {
    let bad = |why: &str| FabricError::Store(format!("codec {why}"));
    match b.split_first() {
        Some((&OP_SEALED, rest)) => {
            if rest.len() < KEY_ID_LEN + 8 {
                return Err(bad("truncated sealed record"));
            }
            let key = KeyId::from_slice(rest).expect("length checked");
            let at = u64::from_le_bytes(
                rest[KEY_ID_LEN..KEY_ID_LEN + 8]
                    .try_into()
                    .expect("eight bytes"),
            );
            Ok(Outer::Sealed(key, at, &rest[KEY_ID_LEN + 8..]))
        }
        Some((&OP_ERASED, rest)) => {
            // A reason byte, then the key ids.
            let ids = rest.get(1..).ok_or_else(|| bad("truncated tombstone"))?;
            if ids.len() % KEY_ID_LEN != 0 {
                return Err(bad("malformed tombstone"));
            }
            Ok(Outer::Erased(
                ids.chunks(KEY_ID_LEN)
                    .map(|c| KeyId::from_slice(c).expect("whole chunk"))
                    .collect(),
            ))
        }
        _ => decode_op(b).map(Outer::Plain),
    }
}

/// A tombstone: why, then the shredded key ids. It names no object. (AMN-SOC-009)
fn encode_erased(why: Disposal, keys: &[KeyId]) -> Vec<u8> {
    let mut o = vec![OP_ERASED, why.code()];
    for k in keys {
        o.extend_from_slice(&k.0);
    }
    o
}

fn decode_op(b: &[u8]) -> Result<Op, FabricError> {
    let mut r = Reader { b, pos: 0 };
    let op = match r.u8()? {
        OP_PUT_OBJECT => Op::PutObject(decode_object(&mut r)?),
        OP_PUT_LINK => Op::PutLink(LinkInstance {
            link_type: r.string()?,
            source_id: r.string()?,
            target_id: r.string()?,
        }),
        t => return Err(FabricError::Store(format!("unknown op tag {t}"))),
    };
    if r.pos != b.len() {
        return Err(FabricError::Store("codec trailing bytes".into()));
    }
    Ok(op)
}
