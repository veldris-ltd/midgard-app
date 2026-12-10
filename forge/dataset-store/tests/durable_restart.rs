//! RC-11: the dataset/version store is durable. Given committed pipeline outputs,
//! when the store restarts, `checkout_branch` returns the identical dataset and
//! lineage; version blobs are encrypted at rest; a tampered blob fails closed. Blobs and
//! branch refs carry the custody root's origin tag, so a blob or refs made from public
//! material, refs put back to an earlier copy, or missing refs are refused, and an
//! earlier build's store is resealed only on the upgrading start (AMN-CRY-030).
//! [SAD_01 §13] [RC-11]
#![cfg(feature = "backend-fips")]

use std::path::PathBuf;

use audit_writer::{head_path, Sealer};
use forge_dataset_store::StoreError;
use forge_dataset_store::{
    Column, ColumnType, DataValue, Dataset, DurableDatasetStore, Lineage, Schema,
};
use kms::{Kms, KmsSealer, SoftwareTrustRoot};
use pqc_agility::backend::fips::provider as fips_provider;
use pqc_agility::Rng;

const ROOT_SEED: u64 = 1357;

struct SeedRng(u64);
impl Rng for SeedRng {
    fn fill(&mut self, buf: &mut [u8]) {
        let mut i = 0;
        while i < buf.len() {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^= z >> 31;
            let b = z.to_le_bytes();
            let take = (buf.len() - i).min(8);
            buf[i..i + take].copy_from_slice(&b[..take]);
            i += take;
        }
    }
}

fn scratch(tag: &str) -> PathBuf {
    let uniq = Box::into_raw(Box::new(0u8)) as usize;
    let dir = std::env::temp_dir().join(format!(
        "forge-durable-{tag}-{}-{}",
        std::process::id(),
        uniq
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn root(seed: u64) -> SoftwareTrustRoot {
    SoftwareTrustRoot::generate(&fips_provider(), "forge-root", &mut SeedRng(seed)).unwrap()
}

/// Same KMS root regenerated (same seed) => same identity across a restart.
fn open(dir: &PathBuf) -> DurableDatasetStore<SoftwareTrustRoot> {
    try_open(dir).unwrap()
}

fn try_open(dir: &PathBuf) -> Result<DurableDatasetStore<SoftwareTrustRoot>, StoreError> {
    open_with(
        dir,
        Box::new(KmsSealer::new(Kms::new(fips_provider(), root(ROOT_SEED)))),
    )
}

fn open_with(
    dir: &PathBuf,
    sealer: Box<dyn Sealer>,
) -> Result<DurableDatasetStore<SoftwareTrustRoot>, StoreError> {
    DurableDatasetStore::open(dir, Kms::new(fips_provider(), root(ROOT_SEED)), sealer)
}

fn schema() -> Schema {
    Schema::new(vec![
        Column::new("region", ColumnType::Text),
        Column::new("units", ColumnType::Int),
        Column::nullable("note", ColumnType::Text),
    ])
}

fn raw() -> Dataset {
    Dataset::new(
        schema(),
        vec![
            vec![
                DataValue::Text("emea".into()),
                DataValue::Int(120),
                DataValue::Null,
            ],
            vec![
                DataValue::Text("amer".into()),
                DataValue::Int(340),
                DataValue::Text("q4 spike".into()),
            ],
            vec![
                DataValue::Text("apac".into()),
                DataValue::Int(90),
                DataValue::Null,
            ],
        ],
    )
    .unwrap()
}

/// A curated transform output (region=amer only) — a distinct content id.
fn curated() -> Dataset {
    Dataset::new(
        schema(),
        vec![vec![
            DataValue::Text("amer".into()),
            DataValue::Int(340),
            DataValue::Text("q4 spike".into()),
        ]],
    )
    .unwrap()
}

#[test]
fn checkout_branch_is_identical_after_restart() {
    let dir = scratch("ok");

    // --- session 1: a two-hop pipeline (ingest -> transform), two branches ---
    let (raw_id, curated_id) = {
        let mut store = open(&dir);
        let v_raw = store
            .commit(
                &raw(),
                "raw",
                Lineage::ingest("connector:file:sales.csv"),
                &mut SeedRng(1),
            )
            .unwrap();
        let v_cur = store
            .commit(
                &curated(),
                "main",
                Lineage::transform(
                    "pipeline:na-sales",
                    "transform:filter",
                    vec![v_raw.content_id],
                ),
                &mut SeedRng(2),
            )
            .unwrap();
        assert_eq!(store.len(), 2);
        (v_raw.content_id, v_cur.content_id)
    }; // store dropped: simulated restart.

    // Encrypted at rest: no plaintext cell value appears in any version blob.
    for entry in std::fs::read_dir(dir.join("objects")).unwrap() {
        let bytes = std::fs::read(entry.unwrap().path()).unwrap();
        for needle in [b"emea".as_slice(), b"q4 spike", b"apac"] {
            assert!(
                !bytes.windows(needle.len()).any(|w| w == needle),
                "plaintext {:?} must not be in a sealed blob",
                String::from_utf8_lossy(needle)
            );
        }
    }

    // --- restart: reopen and check out both branches, byte-for-byte ---
    let store = open(&dir);
    assert_eq!(store.len(), 2, "all versions recovered");
    assert_eq!(store.branch_head("main"), Some(curated_id));
    assert_eq!(store.branch_head("raw"), Some(raw_id));

    assert_eq!(
        store.checkout_branch("main").unwrap(),
        curated(),
        "main head identical after restart"
    );
    assert_eq!(
        store.checkout_branch("raw").unwrap(),
        raw(),
        "raw head identical after restart"
    );

    // Lineage recovered: the curated version records the raw version as its input.
    let cur = store.get(&curated_id).unwrap();
    assert_eq!(cur.version.lineage.operation, "transform:filter");
    assert_eq!(cur.version.lineage.inputs, vec![raw_id]);
    assert_eq!(cur.version.parents, vec![raw_id]);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tampered_blob_fails_closed_on_checkout() {
    let dir = scratch("tamper");
    let cid = {
        let mut store = open(&dir);
        let v = store
            .commit(
                &raw(),
                "main",
                Lineage::ingest("connector:file:sales.csv"),
                &mut SeedRng(1),
            )
            .unwrap();
        v.content_id
    };

    // Flip a byte inside the sealed version blob (its filename/header content id is
    // unchanged, but the AEAD ciphertext is now corrupt).
    let blob = dir.join("objects").join(cid.to_hex());
    let mut bytes = std::fs::read(&blob).unwrap();
    let last = bytes.len() - 4; // inside the AES-GCM ciphertext/tag region
    bytes[last] ^= 0x01;
    std::fs::write(&blob, &bytes).unwrap();

    // The blob's origin tag no longer verifies, so the store does not even open (it
    // used to open and fail at checkout). (AMN-CRY-030)
    assert!(try_open(&dir).is_err(), "a tampered blob must not load");

    let _ = std::fs::remove_dir_all(&dir);
}

fn commit(store: &mut DurableDatasetStore<SoftwareTrustRoot>, data: &Dataset, seed: u64) {
    store
        .commit(
            data,
            "main",
            Lineage::ingest("connector:file:sales.csv"),
            &mut SeedRng(seed),
        )
        .unwrap();
}

/// AMN-CRY-030 [RC-11]: a version made from the custody root's public key alone (the
/// dataset sealed with `Kms::seal`, with no origin tag), a header rewritten, and a blob
/// tagged under another root are refused on open.
#[test]
fn a_version_forged_from_public_material_is_refused() {
    let dir = scratch("forged");
    let cid = {
        let mut store = open(&dir);
        commit(&mut store, &raw(), 1);
        store.branch_head("main").unwrap()
    };
    let blob = dir.join("objects").join(cid.to_hex());
    let genuine = std::fs::read(&blob).unwrap();

    // Without its tag: what anyone with the public root can write.
    std::fs::write(&blob, &genuine[6 + 32..]).unwrap();
    let e = try_open(&dir).err().unwrap();
    assert!(format!("{e:?}").contains("no origin tag"), "{e:?}");

    // The lineage header edited under the genuine tag.
    let mut edited = genuine.clone();
    edited[6 + 32 + 4 + 40] ^= 1; // inside the schema hash
    std::fs::write(&blob, &edited).unwrap();
    assert!(try_open(&dir).is_err());

    // Tagged by another root.
    let other = scratch("forged-other");
    {
        let mut store = open_with(
            &other,
            Box::new(KmsSealer::new(Kms::new(fips_provider(), root(99)))),
        )
        .unwrap();
        commit(&mut store, &raw(), 1);
    }
    std::fs::copy(other.join("objects").join(cid.to_hex()), &blob).unwrap();
    assert!(try_open(&dir).is_err());

    std::fs::write(&blob, &genuine).unwrap();
    assert_eq!(open(&dir).branch_head("main"), Some(cid));
    let _ = std::fs::remove_dir_all(&other);
    let _ = std::fs::remove_dir_all(&dir);
}

/// AMN-CRY-030 [RC-11]: the branch refs cannot be put back to an earlier copy to repoint
/// a branch at an older version, nor deleted from a store that holds versions.
#[test]
fn rolled_back_or_deleted_refs_are_refused() {
    let dir = scratch("refs");
    let refs = dir.join("refs.sealed");
    let mut store = open(&dir);
    commit(&mut store, &raw(), 1);
    let earlier = std::fs::read(&refs).unwrap();
    commit(&mut store, &curated(), 2);
    let newest = store.branch_head("main").unwrap();
    drop(store);

    // The earlier refs under the current head.
    let current = std::fs::read(&refs).unwrap();
    std::fs::write(&refs, &earlier).unwrap();
    let e = try_open(&dir).err().unwrap();
    assert!(format!("{e:?}").contains("branch refs"), "{e:?}");
    std::fs::write(&refs, &current).unwrap();
    assert_eq!(open(&dir).branch_head("main"), Some(newest));

    // Deleted, head and all, while versions remain.
    std::fs::remove_file(&refs).unwrap();
    std::fs::remove_file(head_path(&refs)).unwrap();
    let e = try_open(&dir).err().unwrap();
    assert!(format!("{e:?}").contains("missing"), "{e:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// AMN-CRY-030: a store an earlier build wrote (plain refs, untagged blobs) is refused,
/// except on the upgrading start, which tags every blob and seals the refs.
#[test]
fn an_earlier_builds_store_is_resealed_only_on_the_upgrading_start() {
    let dir = scratch("legacy");
    let cid = {
        let mut store = open(&dir);
        commit(&mut store, &raw(), 1);
        store.branch_head("main").unwrap()
    };
    // Make it look like an earlier build's: untagged blob, plain ref file, no cell.
    let blob = dir.join("objects").join(cid.to_hex());
    let genuine = std::fs::read(&blob).unwrap();
    std::fs::write(&blob, &genuine[6 + 32..]).unwrap();
    std::fs::remove_file(dir.join("refs.sealed")).unwrap();
    std::fs::remove_file(head_path(&dir.join("refs.sealed"))).unwrap();
    std::fs::create_dir_all(dir.join("refs")).unwrap();
    let branch_hex: String = b"main".iter().map(|b| format!("{b:02x}")).collect();
    std::fs::write(dir.join("refs").join(branch_hex), cid.to_hex()).unwrap();

    assert!(try_open(&dir).is_err(), "not on an ordinary start");
    let upgraded = open_with(
        &dir,
        Box::new(KmsSealer::upgrading(Kms::new(
            fips_provider(),
            root(ROOT_SEED),
        ))),
    )
    .unwrap();
    assert_eq!(upgraded.branch_head("main"), Some(cid));
    drop(upgraded);
    assert!(!dir.join("refs").exists());
    let store = open(&dir);
    assert_eq!(store.checkout_branch("main").unwrap(), raw());
    let _ = std::fs::remove_dir_all(&dir);
}
