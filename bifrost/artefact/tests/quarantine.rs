//! A revoked release key quarantines what it signed: the deploy gate refuses an
//! artefact verified and admitted earlier once the trust bundle revokes the key its
//! release signature was made by, and the quarantine survives a restart.
//! [AC-RF-SC-8c] [AC-RF-B-1b] [RF-SC-8]
#![cfg(feature = "backend-fips")]

use std::path::PathBuf;

use attest::accept;
use attest::envelope::SigEnvelope;
use attest::trust_bundle::{fingerprint, now, TRUST_BUNDLE};
use attest::TrustAnchors;
use bifrost_artefact::{
    build_and_sign, generate_sbom, DurableArtefactRegistry, RegistryError, SbomComponent,
};
use pqc_agility::backend::fips::FipsSig;
use pqc_agility::{OsRng, SigId, SignatureScheme, SigningKey, VerifyingKey};

fn keypair(alg: SigId) -> (VerifyingKey, SigningKey) {
    FipsSig::new(alg).keypair(&mut OsRng).unwrap()
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bifrost-quarantine-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A `.sig` envelope as a release signature carries it; only its key id matters here.
fn release_sig(key_id: &str, release: &SigningKey) -> Vec<u8> {
    let signature = FipsSig::new(SigId::MlDsa87)
        .sign(release, b"stand-in for the artefact preimage")
        .unwrap();
    SigEnvelope {
        domain: attest::DOMAIN_LABEL.to_vec(),
        key_id: key_id.into(),
        signature,
    }
    .encode()
}

fn bundle(version: u64, key: &VerifyingKey, status: &str, sk: &SigningKey) -> (Vec<u8>, Vec<u8>) {
    let t = now();
    let bytes = format!(
        "midgard-trust-bundle 1\nversion {version}\nissued {t}\n\
         key release-1 ML-DSA-87 sha256:{} not-before {} not-after {} {status}\n",
        attest::hex::hex(&fingerprint(key)),
        t - 60,
        t + 86400
    )
    .into_bytes();
    let signature = FipsSig::new(SigId::MlDsa87)
        .sign(sk, &accept::preimage(&TRUST_BUNDLE, &bytes))
        .unwrap();
    let sig = SigEnvelope {
        domain: TRUST_BUNDLE.label().to_vec(),
        key_id: "release-1".into(),
        signature,
    }
    .encode();
    (bytes, sig)
}

#[test]
fn the_deploy_gate_refuses_what_a_revoked_key_signed() {
    let dir = scratch("deploy");
    let (admission_vk, admission_sk) = keypair(bifrost_artefact::BIFROST_SIG_ALG);
    let (release_vk, release_sk) = keypair(SigId::MlDsa87);
    let mut anchors = TrustAnchors::new();
    anchors.insert("release-1", release_vk.clone());

    let admit = |id: &str, component: &str, payload: Vec<u8>| {
        let sbom = generate_sbom(
            id,
            "1.0.0",
            component,
            vec![SbomComponent::new(id, "1.0.0")],
        );
        build_and_sign(id, "1.0.0", component, payload, sbom, &admission_sk)
    };
    let mut reg = DurableArtefactRegistry::open(&dir, admission_vk.clone()).unwrap();
    reg.ingest(admit("mimir-server", "service", b"binary".to_vec()))
        .unwrap();
    reg.ingest(admit(
        "mimir-server.sig",
        "attestation",
        release_sig("release-1", &release_sk),
    ))
    .unwrap();

    // With no bundle, and under one that keeps the key active, it deploys.
    assert!(reg.verify_for_deploy("mimir-server", "1.0.0").is_ok());
    let (b1, s1) = bundle(1, &release_vk, "active", &release_sk);
    assert!(reg
        .adopt_trust_bundle(&b1, &s1, &anchors)
        .unwrap()
        .is_empty());
    assert!(reg.verify_for_deploy("mimir-server", "1.0.0").is_ok());

    // Revoked: it was verified and admitted before, and is refused now.
    let (b2, s2) = bundle(
        2,
        &release_vk,
        &format!("revoked {} key-compromise", now()),
        &release_sk,
    );
    let q = reg.adopt_trust_bundle(&b2, &s2, &anchors).unwrap();
    assert_eq!(q.len(), 2, "{q:?}");
    assert!(matches!(
        reg.verify_for_deploy("mimir-server", "1.0.0"),
        Err(RegistryError::Quarantined { .. })
    ));

    // A restart keeps the bundle, and with it the quarantine.
    drop(reg);
    let reg = DurableArtefactRegistry::open(&dir, admission_vk).unwrap();
    assert_eq!(reg.quarantined().len(), 2);
    assert!(matches!(
        reg.verify_for_deploy("mimir-server", "1.0.0"),
        Err(RegistryError::Quarantined { .. })
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn under_a_bundle_an_artefact_with_no_release_signature_is_not_deployed() {
    let dir = scratch("unsigned");
    let (admission_vk, admission_sk) = keypair(bifrost_artefact::BIFROST_SIG_ALG);
    let (release_vk, release_sk) = keypair(SigId::MlDsa87);
    let mut anchors = TrustAnchors::new();
    anchors.insert("release-1", release_vk.clone());
    let sbom = generate_sbom(
        "orphan",
        "1.0.0",
        "service",
        vec![SbomComponent::new("orphan", "1.0.0")],
    );
    let mut reg = DurableArtefactRegistry::open(&dir, admission_vk).unwrap();
    reg.ingest(build_and_sign(
        "orphan",
        "1.0.0",
        "service",
        b"x".to_vec(),
        sbom,
        &admission_sk,
    ))
    .unwrap();
    let (b1, s1) = bundle(1, &release_vk, "active", &release_sk);
    reg.adopt_trust_bundle(&b1, &s1, &anchors).unwrap();
    assert!(matches!(
        reg.verify_for_deploy("orphan", "1.0.0"),
        Err(RegistryError::Quarantined { .. })
    ));
    let _ = std::fs::remove_dir_all(&dir);
}
