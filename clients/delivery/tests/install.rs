//! AC-C-7 — a client artefact is verified before install/update and fails closed on
//! tamper — and AC-C-12 — air-gapped install from a signed offline bundle, offline.
//! [AC-C-7] [AC-C-12] Anti-rollback, per artefact and per bundle, with the floor kept
//! sealed in the client store: (AMN-CRY-007).
#![cfg(feature = "backend-fips")]

use attest::ReleaseFloor;
use bifrost_artefact::{build_and_sign, generate_sbom, SbomComponent, SignedArtefact};
use bifrost_bundle::{build_bundle, build_sequenced_bundle};
use midgard_client_delivery::{
    install_from_bundle, open_floor, seal_floor, verify_and_install, verify_and_update,
    DeliveryError,
};
use pqc_agility::backend::fips::FipsSig;
use pqc_agility::{Rng, SignatureScheme, SigningKey, VerifyingKey};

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

fn keys(seed: u64) -> (VerifyingKey, SigningKey) {
    FipsSig::new(bifrost_artefact::BIFROST_SIG_ALG)
        .keypair(&mut SeedRng(seed))
        .unwrap()
}

fn client_artefact(id: &str, version: &str, sk: &SigningKey) -> SignedArtefact {
    let sbom = generate_sbom(id, version, "client", vec![SbomComponent::new("core", "1")]);
    build_and_sign(
        id,
        version,
        "client",
        format!("{id}-{version}-app-payload").into_bytes(),
        sbom,
        sk,
    )
}

#[test]
fn a_signed_client_artefact_installs() {
    let (vk, sk) = keys(1);
    let art = client_artefact("midgard-desktop", "1.0.0", &sk);
    let installed = verify_and_install(&vk, &art, &mut ReleaseFloor::in_memory()).unwrap();
    assert_eq!(installed.id, "midgard-desktop");
    assert_eq!(installed.version, "1.0.0");
    assert_eq!(installed.component, "client");
}

#[test]
fn a_tampered_artefact_fails_closed_before_install() {
    let (vk, sk) = keys(2);
    let mut art = client_artefact("midgard-desktop", "1.0.0", &sk);
    // Tamper with the payload after signing.
    art.payload.push(0xff);
    let err = verify_and_install(&vk, &art, &mut ReleaseFloor::in_memory()).unwrap_err();
    assert!(matches!(err, DeliveryError::Verify(_)));
}

#[test]
fn an_artefact_signed_by_an_untrusted_key_fails_closed() {
    let (_vk, sk) = keys(3);
    let (attacker_vk, _attacker_sk) = keys(999); // not the pinned release key
    let art = client_artefact("midgard-desktop", "1.0.0", &sk);
    let err = verify_and_install(&attacker_vk, &art, &mut ReleaseFloor::in_memory()).unwrap_err();
    assert!(matches!(err, DeliveryError::Verify(_)));
}

#[test]
fn a_non_client_artefact_is_refused() {
    let (vk, sk) = keys(4);
    // A model bundle, not a client app — the client must not install it.
    let sbom = generate_sbom(
        "mistral-int4",
        "3.2",
        "model-bundle",
        vec![SbomComponent::new("mistral-int4", "3.2")],
    );
    let art = build_and_sign(
        "mistral-int4",
        "3.2",
        "model-bundle",
        b"weights".to_vec(),
        sbom,
        &sk,
    );
    let err = verify_and_install(&vk, &art, &mut ReleaseFloor::in_memory()).unwrap_err();
    assert!(matches!(err, DeliveryError::WrongComponent { .. }));
}

#[test]
fn an_update_must_target_the_installed_artefact() {
    let (vk, sk) = keys(5);
    let v1 = client_artefact("midgard-desktop", "1.0.0", &sk);
    let installed = verify_and_install(&vk, &v1, &mut ReleaseFloor::in_memory()).unwrap();

    // A genuine update to the same artefact is accepted.
    let v2 = client_artefact("midgard-desktop", "1.1.0", &sk);
    let updated = verify_and_update(&vk, &installed, &v2, &mut ReleaseFloor::in_memory()).unwrap();
    assert_eq!(updated.version, "1.1.0");

    // An artefact for a different app is refused as an update.
    let other = client_artefact("some-other-app", "9.9.9", &sk);
    let err =
        verify_and_update(&vk, &installed, &other, &mut ReleaseFloor::in_memory()).unwrap_err();
    assert!(matches!(err, DeliveryError::WrongArtefact { .. }));
}

#[test]
fn air_gapped_install_from_a_signed_bundle_offline() {
    let (vk, sk) = keys(6);
    let bundle = build_bundle(
        "client-release-2026.07",
        "stable",
        vec![
            client_artefact("midgard-desktop", "1.0.0", &sk),
            client_artefact("midgard-mobile", "1.0.0", &sk),
        ],
        &sk,
    );

    // No network, no store — the bundle is verified and installed entirely offline.
    let installed = install_from_bundle(&vk, &bundle, &mut ReleaseFloor::in_memory()).unwrap();
    assert_eq!(installed.len(), 2);
    assert!(installed.iter().all(|a| a.component == "client"));
}

#[test]
fn a_tampered_bundle_fails_closed_offline() {
    let (vk, sk) = keys(7);
    let mut bundle = build_bundle(
        "client-release-2026.07",
        "stable",
        vec![client_artefact("midgard-desktop", "1.0.0", &sk)],
        &sk,
    );
    // Tamper with a contained artefact after the bundle was signed.
    bundle.artefacts[0].payload.push(0x00);
    let err = install_from_bundle(&vk, &bundle, &mut ReleaseFloor::in_memory()).unwrap_err();
    assert!(matches!(err, DeliveryError::Bundle(_)));
}

// AC (AMN-CRY-007): verify_and_update refuses a validly signed artefact with a lower
// version than the installed one, and the same version with a different digest; the
// floor refuses them even when the caller no longer holds what is installed.
#[test]
fn an_update_never_goes_backwards() {
    let (vk, sk) = keys(8);
    let mut floor = ReleaseFloor::in_memory();
    let v11 = client_artefact("midgard-desktop", "1.1.0", &sk);
    let installed = verify_and_install(&vk, &v11, &mut floor).unwrap();

    let v10 = client_artefact("midgard-desktop", "1.0.0", &sk);
    let err = verify_and_update(&vk, &installed, &v10, &mut floor).unwrap_err();
    assert!(matches!(err, DeliveryError::Rollback(_)), "{err}");

    // 1.1.0 again, but other bytes: equivocation, not an update.
    let twin = build_and_sign(
        "midgard-desktop",
        "1.1.0",
        "client",
        b"other bytes claiming 1.1.0".to_vec(),
        generate_sbom(
            "midgard-desktop",
            "1.1.0",
            "client",
            vec![SbomComponent::new("core", "1")],
        ),
        &sk,
    );
    let err = verify_and_update(&vk, &installed, &twin, &mut floor).unwrap_err();
    assert!(matches!(err, DeliveryError::Rollback(_)), "{err}");

    // The floor alone refuses the older one at install, too.
    let err = verify_and_install(&vk, &v10, &mut floor).unwrap_err();
    assert!(matches!(err, DeliveryError::Rollback(_)), "{err}");

    // Re-installing what is installed, and a newer one, pass.
    verify_and_update(&vk, &installed, &v11, &mut floor).unwrap();
    let v12 = client_artefact("midgard-desktop", "1.2.0", &sk);
    assert_eq!(
        verify_and_update(&vk, &installed, &v12, &mut floor)
            .unwrap()
            .version,
        "1.2.0"
    );
}

// AC (AMN-CRY-007): install_from_bundle returns only client artefacts; a bundle with
// none is refused.
#[test]
fn a_bundle_installs_only_its_client_artefacts() {
    let (vk, sk) = keys(9);
    let sbom = generate_sbom(
        "mistral",
        "3.2",
        "model-bundle",
        vec![SbomComponent::new("m", "1")],
    );
    let model = build_and_sign("mistral", "3.2", "model-bundle", b"w".to_vec(), sbom, &sk);
    let bundle = build_bundle(
        "mixed",
        "stable",
        vec![
            client_artefact("midgard-desktop", "1.0.0", &sk),
            model.clone(),
        ],
        &sk,
    );
    let installed = install_from_bundle(&vk, &bundle, &mut ReleaseFloor::in_memory()).unwrap();
    assert_eq!(installed.len(), 1);
    assert_eq!(installed[0].id, "midgard-desktop");

    let only_model = build_bundle("models", "stable", vec![model], &sk);
    let err = install_from_bundle(&vk, &only_model, &mut ReleaseFloor::in_memory()).unwrap_err();
    assert!(matches!(err, DeliveryError::WrongComponent { .. }), "{err}");
}

// AC (AMN-CRY-007): importing an older signed bundle after a newer one is refused, and a
// refused bundle moves no floor.
#[test]
fn an_older_bundle_is_refused_after_a_newer_one() {
    let (vk, sk) = keys(10);
    let mut floor = ReleaseFloor::in_memory();
    let newer = build_sequenced_bundle(
        "client",
        "2026.12",
        2,
        vec![client_artefact("midgard-desktop", "1.1.0", &sk)],
        &sk,
    );
    let older = build_sequenced_bundle(
        "client",
        "2026.11",
        1,
        vec![client_artefact("midgard-desktop", "1.2.0", &sk)],
        &sk,
    );
    install_from_bundle(&vk, &newer, &mut floor).unwrap();
    let err = install_from_bundle(&vk, &older, &mut floor).unwrap_err();
    assert!(matches!(err, DeliveryError::Bundle(_)), "{err}");
    assert_eq!(floor.get("midgard-desktop").map(|(v, _)| v), Some("1.1.0"));
}

// The floor is kept sealed in the client store and refuses a rolled-back copy.
// [AC-C-2] (AMN-CRY-007)
#[test]
fn the_floor_is_sealed_in_the_client_store() {
    use midgard_client_keystore::{SecurityFloor, SoftwareKeystore};
    use midgard_client_store::LocalStore;
    use policy::{ClassificationLevel, Clearance};

    let provider = pqc_agility::backend::fips::provider();
    let ks = SoftwareKeystore::generate(&provider, "device-root", &mut SeedRng(11)).unwrap();
    let clearance = Clearance {
        level: ClassificationLevel::SECRET,
        compartments: Default::default(),
    };
    let store =
        LocalStore::open_scoped(provider, ks, clearance, SecurityFloor::NonExtractable, "p")
            .unwrap();

    let (vk, sk) = keys(12);
    let mut floor = ReleaseFloor::in_memory();
    verify_and_install(&vk, &client_artefact("app", "1.0.0", &sk), &mut floor).unwrap();
    let first = seal_floor(&store, &floor, 1, &mut SeedRng(13)).unwrap();
    verify_and_install(&vk, &client_artefact("app", "2.0.0", &sk), &mut floor).unwrap();
    let second = seal_floor(&store, &floor, 2, &mut SeedRng(14)).unwrap();

    let (generation, back) = open_floor(&store, &second, 2).unwrap();
    assert_eq!(generation, 2);
    assert_eq!(back.get("app").map(|(v, _)| v), Some("2.0.0"));
    // The older sealed floor, put back, is refused.
    assert!(matches!(
        open_floor(&store, &first, 2),
        Err(DeliveryError::FloorStore(_))
    ));
}
