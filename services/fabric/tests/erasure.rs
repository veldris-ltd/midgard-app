//! AMN-SOC-009: erasure and retention in the object fabric store, by crypto-shredding.
//! [VLD-ANB-MIDGARD-0070] [NFR-PRV-1] [RC-10]
//!
//! - An erased object, and every link to or from it, cannot be read back: not from the
//!   store after a restart, not from a copy of its journal taken before the erasure,
//!   and not after compaction. Other objects, their indexes and links are untouched.
//! - Retention: an object of a type with a period is due once the period has passed
//!   since its last write, and disposal erases it the same way.
//! - A store an earlier build wrote, unsealed per record, is resealed under per-record
//!   keys the first time it opens.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use audit_writer::{head_path, vault_path, SealedJournal};
use fabric::{
    Disposal, DurableObjectStore, LinkInstance, ObjectInstance, ObjectStore, Value, DAY_SECS,
};
use kms::{Kms, KmsSealer, SoftwareTrustRoot};
use policy::{ClassificationLevel, Marking, Purpose};
use pqc_agility::backend::fips::provider as fips_provider;
use pqc_agility::Rng;

const STORE: &str = "object-fabric";
const T0: u64 = 1_700_000_000;

struct SeedRng(u64);
impl Rng for SeedRng {
    fn fill(&mut self, buf: &mut [u8]) {
        for b in buf {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            *b = (self.0 >> 33) as u8;
        }
    }
}

fn sealer() -> Box<KmsSealer<SoftwareTrustRoot>> {
    let provider = fips_provider();
    let root = SoftwareTrustRoot::generate(&provider, "erasure-root", &mut SeedRng(70)).unwrap();
    Box::new(KmsSealer::new(Kms::new(provider, root)))
}

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(tag: &str) -> Scratch {
    let uniq = Box::into_raw(Box::new(0u8)) as usize;
    let d = std::env::temp_dir().join(format!(
        "fabric-erasure-{tag}-{}-{uniq}",
        std::process::id()
    ));
    std::fs::create_dir_all(&d).unwrap();
    Scratch(d)
}

fn open(path: &Path) -> DurableObjectStore {
    DurableObjectStore::open(path, sealer(), STORE).unwrap()
}

fn object(id: &str, type_id: &str, name: &str) -> ObjectInstance {
    let mut properties = BTreeMap::new();
    properties.insert("name".into(), Value::Text(name.into()));
    ObjectInstance {
        id: id.into(),
        type_id: type_id.into(),
        properties,
        marking: Marking {
            level: ClassificationLevel::UNCLASSIFIED,
            compartments: BTreeSet::new(),
        },
        allowed_purposes: [Purpose("investigation".into())].into_iter().collect(),
    }
}

fn link(source: &str, target: &str) -> LinkInstance {
    LinkInstance {
        link_type: "knows".into(),
        source_id: source.into(),
        target_id: target.into(),
    }
}

fn copy_store(from: &Path, to: &Path) {
    for (a, b) in [
        (from.to_path_buf(), to.to_path_buf()),
        (vault_path(from), vault_path(to)),
    ] {
        std::fs::copy(&a, &b).unwrap();
        std::fs::copy(head_path(&a), head_path(&b)).unwrap();
    }
}

fn neighbours(s: &DurableObjectStore, id: &str) -> Vec<String> {
    let mut n: Vec<String> = s
        .neighbors(id, "knows")
        .iter()
        .map(|o| o.id.clone())
        .collect();
    n.sort();
    n
}

/// [VLD-ANB-MIDGARD-0070] [NFR-PRV-1] An erased object and its links cannot be read
/// back from the store, from a copy of the journal taken before the erasure, or after
/// compaction; the rest of the store is untouched. (AMN-SOC-009)
#[test]
fn an_erased_object_cannot_be_read_back_from_any_copy() {
    let dir = scratch("erase");
    let path = dir.0.join("objects.store");
    let before = dir.0.join("before.store");
    {
        let mut s = open(&path);
        s.put_object_durable(object("p-alice", "person", "Alice Example"))
            .unwrap();
        s.put_object_durable(object("p-bob", "person", "Bob Example"))
            .unwrap();
        s.put_object_durable(object("c-1", "case", "Case one"))
            .unwrap();
        s.put_link_durable(link("c-1", "p-alice")).unwrap();
        s.put_link_durable(link("c-1", "p-bob")).unwrap();
        s.put_link_durable(link("p-alice", "p-bob")).unwrap();
        // An update keeps the object's key; the earlier version is dropped by compaction.
        s.put_object_durable(object("p-alice", "person", "Alice Q Example"))
            .unwrap();
    }
    copy_store(&path, &before);

    {
        let mut s = open(&path);
        assert!(s.erase_object("p-alice", Disposal::Erasure).unwrap());
        assert!(!s.erase_object("p-alice", Disposal::Erasure).unwrap());
        assert_eq!(s.compactable(), 0, "erasure compacts");
    }

    // From the store after a restart: alice and every link touching her are gone.
    let s = open(&path);
    assert!(s.get_object("p-alice").is_none());
    assert!(s
        .by_property("person", "name", "Alice Q Example")
        .is_empty());
    assert_eq!(s.objects_of_type("person").len(), 1);
    assert_eq!(neighbours(&s, "c-1"), ["p-bob"]);
    assert!(neighbours(&s, "p-alice").is_empty());
    drop(s);

    // After compaction: bob, the case and the one link left, and nothing else.
    let (_, records) = SealedJournal::open(
        &path,
        sealer(),
        b"midgard-fabric-store-v1\x0d\x00\x00\x00object-fabric",
    )
    .unwrap();
    assert_eq!(records.len(), 3, "two objects and one link");

    // From the copy of the journal taken before the erasure, opened beside the live
    // vault: alice's versions and her links are under destroyed keys.
    std::fs::copy(vault_path(&path), vault_path(&before)).unwrap();
    std::fs::copy(
        head_path(&vault_path(&path)),
        head_path(&vault_path(&before)),
    )
    .unwrap();
    let old = open(&before);
    assert!(old.get_object("p-alice").is_none());
    assert!(old.get_object("p-bob").is_some());
    assert_eq!(neighbours(&old, "c-1"), ["p-bob"]);
    assert!(neighbours(&old, "p-alice").is_empty());
}

/// [VLD-ANB-MIDGARD-0070] Retention: an object of a type with a period is due once the
/// period has passed since its last write, a rewrite restarts the clock, and disposal
/// erases it. Types without a period are kept. (AMN-SOC-009)
#[test]
fn objects_past_their_retention_are_disposed_of() {
    let dir = scratch("retention");
    let path = dir.0.join("objects.store");
    let mut s = open(&path);
    s.put_object_at(object("p-old", "person", "Old"), T0)
        .unwrap();
    s.put_object_at(object("p-new", "person", "New"), T0 + 20 * DAY_SECS)
        .unwrap();
    s.put_object_at(object("p-touched", "person", "Touched"), T0)
        .unwrap();
    s.put_object_at(
        object("p-touched", "person", "Touched again"),
        T0 + 25 * DAY_SECS,
    )
    .unwrap();
    s.put_object_at(object("c-old", "case", "Old case"), T0)
        .unwrap();
    s.put_link_at(link("c-old", "p-old"), T0).unwrap();

    let retention: BTreeMap<String, u64> = [("person".to_string(), 30 * DAY_SECS)].into();
    let now = T0 + 31 * DAY_SECS;
    assert!(s
        .due_for_disposal(&retention, T0 + 29 * DAY_SECS)
        .is_empty());
    assert_eq!(s.due_for_disposal(&retention, now), ["p-old"]);

    let due = s.due_for_disposal(&retention, now);
    assert_eq!(s.erase_objects(&due, Disposal::Retention).unwrap(), 1);
    drop(s);

    let s = open(&path);
    assert!(s.get_object("p-old").is_none());
    assert!(s.get_object("p-new").is_some());
    assert!(s.get_object("p-touched").is_some());
    assert!(s.get_object("c-old").is_some(), "no period for cases");
    assert!(
        neighbours(&s, "c-old").is_empty(),
        "the link went with p-old"
    );
    assert_eq!(
        s.due_for_disposal(&retention, now),
        Vec::<String>::new(),
        "the write times survive a restart and a compaction"
    );
    assert_eq!(
        s.due_for_disposal(&retention, T0 + 51 * DAY_SECS),
        ["p-new"],
        "p-touched's clock restarted at its rewrite"
    );
}

/// [VLD-ANB-MIDGARD-0070] A store an earlier build wrote, each record unsealed by a data
/// key, is resealed under per-record keys on its first open, keeps every object, and
/// can then be erased from. (AMN-SOC-009)
#[test]
fn a_store_an_earlier_build_wrote_is_resealed_on_open() {
    let dir = scratch("legacy");
    let path = dir.0.join("objects.store");
    let domain = b"midgard-fabric-store-v1\x0d\x00\x00\x00object-fabric";
    {
        // The earlier build's records: an op tag, then the object or link.
        let (mut j, _) = SealedJournal::open(&path, sealer(), domain).unwrap();
        let mut put = vec![0u8];
        for s in ["p-1", "person"] {
            put.extend_from_slice(&(s.len() as u32).to_le_bytes());
            put.extend_from_slice(s.as_bytes());
        }
        put.extend_from_slice(&0u32.to_le_bytes()); // no properties
        put.push(0); // level
        put.extend_from_slice(&0u32.to_le_bytes()); // no compartments
        put.extend_from_slice(&0u32.to_le_bytes()); // no purposes
        j.append(&put).unwrap();
    }
    {
        let s = open(&path);
        assert!(s.get_object("p-1").is_some(), "the earlier record is read");
        assert_eq!(s.compactable(), 0, "and resealed at once");
    }
    let (_, records) = SealedJournal::open(&path, sealer(), domain).unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0][0], 2, "a record sealed under its data key");

    let mut s = open(&path);
    assert!(s.erase_object("p-1", Disposal::Erasure).unwrap());
    drop(s);
    assert!(open(&path).get_object("p-1").is_none());
}
