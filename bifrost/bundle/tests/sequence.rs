//! Bundle anti-rollback: a signed, monotonic sequence in the bundle manifest and a floor
//! at import. Importing an older signed bundle after a newer one is refused, in memory,
//! from a version 1 file and from a streamed version 2 file; a bundle signed before the
//! sequence existed keeps its exact bytes and still imports until a sequenced one has.
//! [FR-B-5] [AC-B-3] (AMN-CRY-007)
#![cfg(feature = "backend-fips")]

use std::path::PathBuf;

use attest::ReleaseFloor;
use bifrost_artefact::{build_and_sign, generate_sbom, SbomComponent, SignedArtefact};
use bifrost_bundle::{
    build_bundle, build_sequenced_bundle, from_bytes, import_streaming_with_floor,
    import_with_floor, pack_streaming_signed, read_verified_bundle, to_bytes, write_bundle,
    BundleError, BundleHeader, BundleManifest, BundleSigner, FileArtefact, BUNDLE_FLOOR_ID,
};
use pqc_agility::backend::fips::FipsSig;
use pqc_agility::{OsRng, SignatureScheme, SigningKey, VerifyingKey};

fn keys() -> (VerifyingKey, SigningKey) {
    FipsSig::new(bifrost_artefact::BIFROST_SIG_ALG)
        .keypair(&mut OsRng)
        .unwrap()
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bundle-seq-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn artefact(version: &str, sk: &SigningKey) -> SignedArtefact {
    let sbom = generate_sbom(
        "app",
        version,
        "client",
        vec![SbomComponent::new("dep", "1")],
    );
    build_and_sign(
        "app",
        version,
        "client",
        format!("app {version}").into_bytes(),
        sbom,
        sk,
    )
}

fn rollback(r: Result<impl std::fmt::Debug, BundleError>) -> bool {
    matches!(r, Err(BundleError::Rollback(_)))
}

// AC (AMN-CRY-007): importing an older signed bundle after a newer one is refused.
#[test]
fn an_older_bundle_is_refused_after_a_newer_one() {
    let (vk, sk) = keys();
    let older = build_sequenced_bundle("r", "2026.11", 100, vec![artefact("1.0.0", &sk)], &sk);
    let newer = build_sequenced_bundle("r", "2026.12", 200, vec![artefact("1.1.0", &sk)], &sk);
    let mut floor = ReleaseFloor::in_memory();

    import_with_floor(&vk, &newer, &mut floor).expect("the newer bundle imports");
    assert_eq!(floor.get(BUNDLE_FLOOR_ID).map(|(v, _)| v), Some("200"));
    assert!(rollback(import_with_floor(&vk, &older, &mut floor)));
    // The same bundle again is not a rollback.
    import_with_floor(&vk, &newer, &mut floor).expect("re-importing the same bundle");
    // Another bundle claiming the same sequence is equivocation.
    let twin = build_sequenced_bundle("r", "other", 200, vec![artefact("1.1.0", &sk)], &sk);
    assert!(rollback(import_with_floor(&vk, &twin, &mut floor)));
    // An unsequenced bundle, signed before sequences existed, is older than any.
    let legacy = build_bundle("r", "2026.10", vec![artefact("0.9.0", &sk)], &sk);
    assert!(rollback(import_with_floor(&vk, &legacy, &mut floor)));
    // Before any sequenced bundle, it still imports, and does not move the floor.
    let mut fresh = ReleaseFloor::in_memory();
    import_with_floor(&vk, &legacy, &mut fresh).expect("legacy imports on a fresh floor");
    assert!(fresh.get(BUNDLE_FLOOR_ID).is_none());
}

// The sequence is signed: changing it breaks the bundle signature, and the floor is
// raised only by a bundle whose every check passed.
#[test]
fn the_sequence_is_signed_and_a_refused_bundle_does_not_move_the_floor() {
    let (vk, sk) = keys();
    let mut bundle = build_sequenced_bundle("r", "l", 5, vec![artefact("1.0.0", &sk)], &sk);
    bundle.manifest.sequence = 6;
    let mut floor = ReleaseFloor::in_memory();
    assert!(matches!(
        import_with_floor(&vk, &bundle, &mut floor),
        Err(BundleError::BadBundleSignature)
    ));
    assert!(floor.get(BUNDLE_FLOOR_ID).is_none());
}

// An unsequenced manifest encodes exactly as before, and a sequenced one round-trips
// through both container formats; the marker cannot be forged with sequence 0.
#[test]
fn manifests_encode_compatibly_and_round_trip() {
    let (vk, sk) = keys();
    let legacy = build_bundle("r", "l", vec![artefact("1.0.0", &sk)], &sk);
    let enc = legacy.manifest.encode();
    assert_eq!(
        &enc[..4],
        &1u32.to_le_bytes(),
        "starts with the bundle id's length"
    );
    assert_eq!(BundleManifest::decode(&enc).unwrap(), legacy.manifest);

    let seq = build_sequenced_bundle("r", "l", 42, vec![artefact("1.0.0", &sk)], &sk);
    let enc = seq.manifest.encode();
    assert_eq!(&enc[..4], &[0xff; 4]);
    assert_eq!(BundleManifest::decode(&enc).unwrap().sequence, 42);
    let back = from_bytes(&to_bytes(&seq)).unwrap();
    assert_eq!(back.manifest, seq.manifest);

    let mut zero = enc.clone();
    zero[5..13].copy_from_slice(&0u64.to_le_bytes());
    assert!(BundleManifest::decode(&zero).is_err());

    // Through a version 1 file, verified before decoding.
    let dir = scratch("v1");
    write_bundle(dir.join("b.mgbundle"), &seq).unwrap();
    let read = read_verified_bundle(dir.join("b.mgbundle"), &vk).unwrap();
    assert_eq!(read.manifest.sequence, 42);
    let _ = std::fs::remove_dir_all(&dir);
}

// AC (AMN-CRY-007), streamed: an older version 2 bundle is refused after a newer one,
// nothing of it is written out, and the floor persists across a restart.
#[test]
fn a_streamed_older_bundle_is_refused_after_a_newer_one() {
    let (vk, sk) = keys();
    let dir = scratch("v2");
    let payload = dir.join("app");
    std::fs::write(&payload, b"payload").unwrap();
    let file = |version: &str| FileArtefact {
        id: "app".into(),
        version: version.into(),
        component: "client".into(),
        sbom: generate_sbom("app", version, "client", vec![SbomComponent::new("d", "1")]),
        path: payload.clone(),
    };
    let pack = |name: &str, sequence: u64, version: &str| {
        let out = dir.join(name);
        let header = BundleHeader {
            bundle_id: "r".into(),
            label: version.into(),
            sequence,
        };
        pack_streaming_signed(
            &out,
            header,
            &[file(version)],
            &BundleSigner::Key(&sk),
            1024,
        )
        .unwrap();
        out
    };
    let newer = pack("newer.mgbundle", 2_000, "1.1.0");
    let older = pack("older.mgbundle", 1_000, "1.0.0");

    let floor_path = dir.join("bundle.floor");
    let mut floor = ReleaseFloor::open(&floor_path).unwrap();
    import_streaming_with_floor(&newer, &vk, Some(&dir.join("out1")), Some(&mut floor))
        .expect("the newer bundle imports");

    let mut reopened = ReleaseFloor::open(&floor_path).unwrap();
    let out2 = dir.join("out2");
    assert!(rollback(import_streaming_with_floor(
        &older,
        &vk,
        Some(&out2),
        Some(&mut reopened)
    )));
    assert!(!out2.exists(), "a refused import writes nothing");
    let _ = std::fs::remove_dir_all(&dir);
}
