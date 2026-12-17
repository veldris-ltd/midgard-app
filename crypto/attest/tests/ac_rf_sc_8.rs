//! RF-SC-8 — the release-key trust bundle, with real ML-DSA keys: a bundle signed by
//! a listed release key verifies, anything else is refused, a successor never takes
//! a revocation back, and an artefact signed by a revoked key no longer verifies.
//! [AC-RF-SC-8b] [AC-RF-SC-8c] [RF-SC-8]

#![cfg(feature = "custody")]

use std::path::PathBuf;

use attest::trust_bundle::{fingerprint, now, sig_path, BundleError, TrustBundle};
use attest::trust_pin::{settle, Authenticated, HeldBundle};
use attest::{
    verify_artefact_under, Keystore, KmsSigner, Provenance, ReproEntry, TrustAnchors, VerifyError,
};

const SBOM: &str = r#"{
  "bomFormat": "CycloneDX",
  "specVersion": "1.5",
  "version": 1,
  "components": [
    { "type": "library", "name": "fips204", "version": "0.4.6", "purl": "pkg:cargo/fips204@0.4.6" }
  ]
}"#;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("attest-sc8-{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn keystore(id: &str) -> Keystore {
    Keystore::generate(id, kms::RELEASE_SIG_ALG, &mut pqc_agility::OsRng).expect("keystore")
}

fn signer(k: &Keystore) -> KmsSigner<kms::SoftwareSigningRoot> {
    KmsSigner::new(k.signing_root().expect("signing root"))
}

fn anchors(keys: &[&Keystore]) -> TrustAnchors {
    let mut a = TrustAnchors::new();
    for k in keys {
        a.merge(TrustAnchors::parse(&k.export_verifying_key()).unwrap())
            .unwrap();
    }
    a
}

/// A bundle line for `k`, open from an hour ago for a year.
fn line(k: &Keystore, status: &str) -> String {
    let a = anchors(&[k]);
    let (id, key) = a.iter().next().unwrap();
    let t = now();
    format!(
        "key {id} {} sha256:{} not-before {} not-after {} {status}\n",
        key.alg().as_str(),
        attest::hex::hex(&fingerprint(key)),
        t - 3600,
        t + 365 * 86400
    )
}

fn bundle(version: u64, lines: &[String]) -> Vec<u8> {
    let mut s = format!(
        "midgard-trust-bundle 1\nversion {version}\nissued {}\n",
        now()
    );
    for l in lines {
        s.push_str(l);
    }
    s.into_bytes()
}

fn provenance() -> Provenance {
    Provenance {
        source_revision: "71e2a58".into(),
        toolchain_sha256: "ab".repeat(32),
        rustc_version: "rustc 1.82.0 (f6e511eec 2024-10-15)".into(),
        repro: vec![ReproEntry {
            package: "mg-sbom".into(),
            sha256: "cd".repeat(32),
        }],
    }
}

#[test]
fn a_bundle_signed_by_a_listed_key_verifies_and_nothing_else_does() {
    let a = keystore("release-a");
    let stranger = keystore("release-x");
    let bytes = bundle(1, &[line(&a, "active")]);
    let sig = TrustBundle::sign(&bytes, &signer(&a)).expect("sign");

    let b = TrustBundle::verify(&bytes, &sig, &anchors(&[&a])).expect("verify");
    assert_eq!(b.signed_by.as_deref(), Some("release-a"));

    // A changed byte.
    let mut tampered = bytes.clone();
    *tampered.iter_mut().rev().nth(3).unwrap() ^= 1;
    assert!(TrustBundle::verify(&tampered, &sig, &anchors(&[&a])).is_err());

    // Not anchored.
    assert!(matches!(
        TrustBundle::verify(&bytes, &sig, &anchors(&[&stranger])),
        Err(BundleError::UntrustedSigner(_))
    ));

    // Anchored, but the bundle does not list it: it cannot even be signed, and a
    // signature made over it anyway is refused.
    let unlisted = bundle(1, &[line(&a, "active")]);
    assert!(matches!(
        TrustBundle::sign(&unlisted, &signer(&stranger)),
        Err(BundleError::SignerNotListed(_))
    ));

    // An artefact signature is not a bundle signature.
    let s = Scratch::new("domain");
    let art = s.0.join("mg-sbom");
    std::fs::write(&art, b"bytes").unwrap();
    std::fs::write(attest::sbom::sbom_path(&art), SBOM).unwrap();
    attest::sign_artefact(&art, None, &signer(&a), &provenance()).unwrap();
    let art_sig = std::fs::read(attest::sig_path(&art)).unwrap();
    assert!(matches!(
        TrustBundle::verify(&bytes, &art_sig, &anchors(&[&a])),
        Err(BundleError::BadEnvelope(_))
    ));
}

#[test]
fn a_revoked_key_verifies_nothing_and_signs_no_later_bundle() {
    let old = keystore("release-old");
    let new = keystore("release-new");
    let all = anchors(&[&old, &new]);

    let s = Scratch::new("revoked");
    let art = s.0.join("mimir-server");
    std::fs::write(&art, b"service bytes").unwrap();
    std::fs::write(attest::sbom::sbom_path(&art), SBOM).unwrap();
    attest::sign_artefact(&art, None, &signer(&old), &provenance()).unwrap();

    let v1 = bundle(1, &[line(&old, "active"), line(&new, "active")]);
    let v1 =
        TrustBundle::verify(&v1, &TrustBundle::sign(&v1, &signer(&old)).unwrap(), &all).unwrap();
    verify_artefact_under(&art, &all, Some(&v1)).expect("verifies while the key is active");

    // The old key is compromised; the new one declares it.
    let revoked = format!("revoked {} key-compromise", now());
    let v2_bytes = bundle(2, &[line(&old, &revoked), line(&new, "active")]);
    let v2 = TrustBundle::verify(
        &v2_bytes,
        &TrustBundle::sign(&v2_bytes, &signer(&new)).unwrap(),
        &all,
    )
    .unwrap();
    v2.check_successor(&v1).expect("v2 replaces v1");
    match verify_artefact_under(&art, &all, Some(&v2)) {
        Err(VerifyError::KeyRefused { key_id, .. }) => assert_eq!(key_id, "release-old"),
        other => panic!("expected a refusal, got {other:?}"),
    }

    // The thief re-signs a bundle that takes the revocation back: refused twice over.
    let v3_bytes = bundle(3, &[line(&old, "active"), line(&new, "active")]);
    let v3 = TrustBundle::verify(
        &v3_bytes,
        &TrustBundle::sign(&v3_bytes, &signer(&old)).unwrap(),
        &all,
    )
    .unwrap();
    assert!(matches!(
        v3.check_successor(&v2),
        Err(BundleError::SignerRevoked(_))
    ));

    // A key may sign the bundle that revokes itself.
    let self_revoke = bundle(2, &[line(&old, &revoked), line(&new, "active")]);
    let by_self = TrustBundle::verify(
        &self_revoke,
        &TrustBundle::sign(&self_revoke, &signer(&old)).unwrap(),
        &all,
    )
    .unwrap();
    by_self
        .check_successor(&v1)
        .expect("self-revocation is accepted");
}

#[test]
fn the_bundle_binds_each_id_to_its_key() {
    let a = keystore("release-a");
    let impostor = keystore("release-a");
    let bytes = bundle(1, &[line(&a, "active")]);
    // The impostor holds the same id; the bundle's fingerprint is the real key's.
    assert!(matches!(
        TrustBundle::sign(&bytes, &signer(&impostor)),
        Err(BundleError::SignerNotListed(_))
    ));
    assert_ne!(
        fingerprint(anchors(&[&a]).get("release-a").unwrap()),
        fingerprint(anchors(&[&impostor]).get("release-a").unwrap())
    );
}

/// The newest bundle known is the one applied: an older one replayed, or none given,
/// never takes a revocation back; what is held survives a restart and is authenticated
/// each time; and bundles that contradict each other are refused. [AC-RF-SC-8b]
#[test]
fn the_newest_bundle_known_is_applied_and_held() {
    let s = Scratch::new("pin");
    let old = keystore("release-old");
    let new = keystore("release-new");
    let trusted = anchors(&[&old, &new]);
    let write = |name: &str, version: u64, lines: &[String], by: &Keystore| {
        let path = s.0.join(name);
        let bytes = bundle(version, lines);
        std::fs::write(&path, &bytes).unwrap();
        let sig = TrustBundle::sign(&bytes, &signer(by)).unwrap();
        std::fs::write(sig_path(&path), sig).unwrap();
        path
    };
    let revoked = format!("revoked {} key-compromise", now());
    let keep = line(&new, "active");
    let v1 = write("v1", 1, &[line(&old, "active"), keep.clone()], &old);
    // The windows must match v1's lines only in key and fingerprint; the status differs.
    let v2 = write("v2", 2, &[line(&old, &revoked), keep.clone()], &new);
    let read = |p: &PathBuf| Authenticated::read(p, &trusted).unwrap();

    let file = s.0.join("held");
    let held = HeldBundle::at(&file);
    let version = |given: Vec<Authenticated>| {
        settle(given, Some(&held), &trusted)
            .unwrap()
            .map(|b| (b.version, b.admit_signature("release-old").is_ok()))
    };
    assert_eq!(version(vec![]), None);
    assert!(!file.exists(), "nothing to hold");
    assert_eq!(version(vec![read(&v1)]), Some((1, true)));
    assert_eq!(version(vec![read(&v2)]), Some((2, false)));
    // Replayed, left out, or given beside the newer one: version 2 still applies.
    assert_eq!(version(vec![read(&v1)]), Some((2, false)));
    assert_eq!(version(vec![]), Some((2, false)));
    assert_eq!(version(vec![read(&v2), read(&v1)]), Some((2, false)));
    // With nothing held, the newest of those given, in any order.
    let b = settle(vec![read(&v2), read(&v1)], None, &trusted).unwrap();
    assert_eq!(b.unwrap().version, 2);

    // A later version that takes the revocation back, or a second version 2.
    let back = write("back", 3, &[line(&old, "active"), keep.clone()], &new);
    let rival = write("rival", 2, &[line(&old, "active"), keep], &new);
    for bad in [&back, &rival] {
        let e = settle(vec![read(bad)], Some(&held), &trusted).unwrap_err();
        assert!(e.contains("contradict"), "{e}");
        assert_eq!(
            version(vec![]),
            Some((2, false)),
            "what is held is unchanged"
        );
    }

    // A held file that does not verify is a refusal, never "nothing held".
    let good = std::fs::read(&file).unwrap();
    for cut in [0, 10, good.len() - 1] {
        std::fs::write(&file, &good[..cut]).unwrap();
        assert!(
            settle(vec![read(&v2)], Some(&held), &trusted).is_err(),
            "{cut}"
        );
    }
    let mut forged = good.clone();
    forged[60] ^= 1;
    std::fs::write(&file, &forged).unwrap();
    assert!(settle(vec![], Some(&held), &trusted).is_err());
    std::fs::write(&file, &good).unwrap();
    assert_eq!(version(vec![]), Some((2, false)));
    // Nor one that cannot be kept: no verdict is given under it.
    let nowhere = HeldBundle::at(s.0.join("no/such/dir/held"));
    assert!(settle(vec![read(&v1)], Some(&nowhere), &trusted).is_err());
}
