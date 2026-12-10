//! Anti-rollback: the registry refuses a validly signed release older than one it has
//! already accepted for that id, and the same version with a different manifest; a
//! durable registry keeps its floor across a restart and refuses a store that disagrees
//! with it. The durable floor is signed by the admission key, so a forged, deleted or
//! rolled-back floor is refused (AMN-CRY-030). [MG-SEC-14] [AC-B-1]
#![cfg(feature = "backend-fips")]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use attest::RollbackError;
use bifrost_artefact::{
    build_and_sign, generate_sbom, ArtefactRegistry, DurableArtefactRegistry, FloorSigner,
    RegistryError, SbomComponent, SignedArtefact,
};
use pqc_agility::backend::fips::FipsSig;
use pqc_agility::{OsRng, SecretBytes, SignatureScheme, SigningKey, VerifyingKey};

fn keys() -> (VerifyingKey, SigningKey) {
    FipsSig::new(bifrost_artefact::BIFROST_SIG_ALG)
        .keypair(&mut OsRng)
        .unwrap()
}

fn release(version: &str, payload: &[u8], sk: &SigningKey) -> SignedArtefact {
    let sbom = generate_sbom(
        "forge-pipeline",
        version,
        "service",
        vec![SbomComponent::new("forge-engine", "0.0.0")],
    );
    build_and_sign(
        "forge-pipeline",
        version,
        "service",
        payload.to_vec(),
        sbom,
        sk,
    )
}

fn scratch(tag: &str) -> PathBuf {
    let uniq = Box::into_raw(Box::new(0u8)) as usize;
    let dir =
        std::env::temp_dir().join(format!("anti-rollback-{tag}-{}-{uniq}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The admission key, signing the registry's floor.
fn signer(sk: &SigningKey) -> FloorSigner {
    let sk = SigningKey::new(sk.alg(), SecretBytes::new(sk.expose().to_vec()));
    Arc::new(move |m: &[u8]| {
        FipsSig::new(bifrost_artefact::BIFROST_SIG_ALG)
            .sign(&sk, m)
            .map_err(|e| e.to_string())
    })
}

fn open(dir: &Path, vk: &VerifyingKey, sk: &SigningKey) -> DurableArtefactRegistry {
    DurableArtefactRegistry::open_signing(dir, vk.clone(), signer(sk)).unwrap()
}

fn older(e: RegistryError) -> bool {
    matches!(e, RegistryError::Rollback(RollbackError::Older { .. }))
}

#[test]
fn an_older_signed_release_is_refused_on_ingest() {
    let (vk, sk) = keys();
    let mut registry = ArtefactRegistry::new(vk);
    registry.ingest(release("1.4.0", b"v1.4.0", &sk)).unwrap();

    // Validly signed by the same release key, and still refused: it is older.
    let e = registry
        .ingest(release("1.3.9", b"v1.3.9 (vulnerable)", &sk))
        .unwrap_err();
    assert!(older(e.clone()), "{e}");
    assert!(registry.get("forge-pipeline", "1.3.9").is_none());

    // The same version with different signed content is equivocation.
    let e = registry
        .ingest(release("1.4.0", b"another 1.4.0", &sk))
        .unwrap_err();
    assert!(
        matches!(e, RegistryError::Rollback(RollbackError::Conflict { .. })),
        "{e}"
    );
    // The original 1.4.0 is untouched, and re-ingesting it is harmless.
    assert_eq!(
        registry.get("forge-pipeline", "1.4.0").unwrap().payload,
        b"v1.4.0"
    );
    registry.ingest(release("1.4.0", b"v1.4.0", &sk)).unwrap();

    // A pre-release of the accepted version is older than it.
    assert!(older(
        registry
            .ingest(release("1.4.0-rc.1", b"rc", &sk))
            .unwrap_err()
    ));
    // A newer release raises the floor; the accepted 1.4.0 stays deployable.
    registry.ingest(release("1.5.0", b"v1.5.0", &sk)).unwrap();
    assert!(registry
        .verify_for_deploy("forge-pipeline", "1.4.0")
        .is_ok());
    assert!(older(
        registry
            .ingest(release("1.4.1", b"v1.4.1", &sk))
            .unwrap_err()
    ));

    // A label that cannot be ordered is refused, not waved through.
    assert!(matches!(
        registry.ingest(release("latest", b"?", &sk)).unwrap_err(),
        RegistryError::Rollback(RollbackError::Unversioned { .. })
    ));
}

#[test]
fn a_tampered_older_release_fails_its_signature_before_the_floor_is_consulted() {
    let (vk, sk) = keys();
    let mut registry = ArtefactRegistry::new(vk);
    registry.ingest(release("1.4.0", b"v1.4.0", &sk)).unwrap();
    // A forged "2.0.0" must not raise the floor: the signature fails first.
    let mut forged = release("1.4.0", b"v1.4.0", &sk);
    forged.manifest.version = "2.0.0".into();
    assert!(matches!(
        registry.ingest(forged).unwrap_err(),
        RegistryError::Verify(_)
    ));
    registry.ingest(release("1.4.1", b"v1.4.1", &sk)).unwrap();
}

#[test]
fn a_durable_registry_keeps_its_floor_across_a_restart() {
    let dir = scratch("durable");
    let (vk, sk) = keys();
    {
        let mut registry = open(&dir, &vk, &sk);
        registry.ingest(release("1.3.0", b"v1.3.0", &sk)).unwrap();
        registry.ingest(release("1.4.0", b"v1.4.0", &sk)).unwrap();
    }
    // Restarted: both releases are back, and the floor still refuses an older one.
    let mut registry = open(&dir, &vk, &sk);
    assert_eq!(registry.len(), 2);
    assert!(registry
        .verify_for_deploy("forge-pipeline", "1.3.0")
        .is_ok());
    let e = registry
        .ingest(release("1.3.5", b"v1.3.5", &sk))
        .unwrap_err();
    assert!(older(e.clone()), "{e}");
    drop(registry);

    // Opened to be read, it cannot admit: raising the floor needs the admission key.
    let mut reader = DurableArtefactRegistry::open(&dir, vk.clone()).unwrap();
    assert_eq!(reader.len(), 2);
    assert!(reader.ingest(release("1.5.0", b"v1.5.0", &sk)).is_err());
    drop(reader);

    // A store that disagrees with its floor — a 1.4.0 that is not the recorded one —
    // fails closed on boot.
    let other = {
        let scratch_dir = scratch("other");
        let mut r = open(&scratch_dir, &vk, &sk);
        r.ingest(release("1.4.0", b"a different 1.4.0", &sk))
            .unwrap();
        drop(r);
        let blob = std::fs::read_dir(&scratch_dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.extension().is_some_and(|e| e == "artefact"))
            .unwrap();
        let bytes = std::fs::read(&blob).unwrap();
        let _ = std::fs::remove_dir_all(&scratch_dir);
        (blob.file_name().unwrap().to_owned(), bytes)
    };
    std::fs::write(dir.join(other.0), other.1).unwrap();
    assert!(matches!(
        DurableArtefactRegistry::open(&dir, vk).err(),
        Some(RegistryError::Rollback(RollbackError::Conflict { .. }))
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

/// AMN-CRY-030 [MG-SEC-14]: the floor is signed by the admission key. A floor edited
/// without it, one put back to an earlier signed copy, or a deleted one, refuses the
/// open; an unsigned floor from an earlier build opens only through the upgrade, which
/// signs it.
#[test]
fn a_forged_rolled_back_or_deleted_floor_refuses_the_open() {
    let dir = scratch("signed-floor");
    let floor = dir.join("release.floor.signed");
    let (vk, sk) = keys();
    {
        let mut registry = open(&dir, &vk, &sk);
        registry.ingest(release("1.3.0", b"v1.3.0", &sk)).unwrap();
    }
    let earlier = std::fs::read(&floor).unwrap();
    {
        let mut registry = open(&dir, &vk, &sk);
        registry.ingest(release("1.4.0", b"v1.4.0", &sk)).unwrap();
    }
    let current = std::fs::read(&floor).unwrap();

    // Lowered by hand: the text no longer matches its signature.
    let forged = String::from_utf8(current.clone())
        .unwrap()
        .replace(" 1.4.0 ", " 1.3.0 ");
    std::fs::write(&floor, forged).unwrap();
    assert!(DurableArtefactRegistry::open(&dir, vk.clone()).is_err());

    // Signed by another key (what anyone could make from the public material).
    let (_, other_sk) = keys();
    {
        let other = scratch("signed-floor-other");
        let mut r = open(&other, &vk, &other_sk);
        // The other key cannot even admit: its artefacts fail verification.
        assert!(r.ingest(release("9.0.0", b"x", &other_sk)).is_err());
        let _ = std::fs::remove_dir_all(other);
    }

    // Put back to the earlier signed copy: 1.4.0 is stored above it.
    std::fs::write(&floor, &earlier).unwrap();
    assert!(matches!(
        DurableArtefactRegistry::open(&dir, vk.clone()).err(),
        Some(RegistryError::Rollback(_))
    ));

    // Deleted: a registry holding artefacts without a signed floor is refused.
    std::fs::remove_file(&floor).unwrap();
    let e = DurableArtefactRegistry::open(&dir, vk.clone())
        .err()
        .unwrap();
    assert!(e.to_string().contains("no signed release floor"), "{e}");
    assert!(DurableArtefactRegistry::open_signing(&dir, vk.clone(), signer(&sk)).is_err());

    // An earlier build's unsigned floor: refused until the upgrade signs it, which
    // raises it to what the registry holds.
    std::fs::write(dir.join("release.floor"), "midgard-release-floor 1\n").unwrap();
    assert!(DurableArtefactRegistry::open(&dir, vk.clone()).is_err());
    let mut upgraded = DurableArtefactRegistry::upgrade(&dir, vk.clone(), signer(&sk)).unwrap();
    assert!(older(
        upgraded
            .ingest(release("1.3.5", b"v1.3.5", &sk))
            .unwrap_err()
    ));
    drop(upgraded);
    assert!(!dir.join("release.floor").exists());
    std::fs::write(&floor, &current).unwrap();
    open(&dir, &vk, &sk);
    let _ = std::fs::remove_dir_all(&dir);
}
