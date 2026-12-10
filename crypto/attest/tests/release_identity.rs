//! Verify-before-run binds identity, version and the anchor's lifetime.
//! (AMN-CRY-014) (AMN-CRY-015) [AC-B-1] [AC-RF-SC-2d]
//!
//! A valid signature used to prove only that the release key signed *something*: a
//! validly signed binary of another service, or an older release, passed as well as the
//! right one, and a release key could be neither retired nor revoked. These tests are
//! the contract that says each of those is now refused, and that an artefact signed
//! before the release identity existed still verifies where no identity is required.

#![cfg(feature = "custody")]

use std::path::{Path, PathBuf};

use attest::anchors::parse_time;
use attest::{
    verify_artefact, verify_artefact_with, Keystore, KmsSigner, Provenance, TrustAnchors,
    VerifyError, VerifyPolicy,
};

const SBOM: &str = r#"{
  "bomFormat": "CycloneDX",
  "specVersion": "1.5",
  "version": 1,
  "components": [
    { "type": "library", "name": "aes-gcm", "version": "0.10.3", "purl": "pkg:cargo/aes-gcm@0.10.3" }
  ]
}"#;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("attest-release-identity-{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        Self(dir)
    }

    fn artefact(&self, name: &str, contents: &[u8]) -> PathBuf {
        let p = self.0.join(name);
        std::fs::write(&p, contents).expect("write artefact");
        std::fs::write(attest::sbom::sbom_path(&p), SBOM).expect("write sbom");
        p
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn keystore(key_id: &str) -> Keystore {
    Keystore::generate(key_id, kms::RELEASE_SIG_ALG, &mut pqc_agility::OsRng).expect("generate")
}

fn sign(artefact: &Path, k: &Keystore, version: &str, role: &str) {
    let prov = Provenance {
        source_revision: "71e2a58".into(),
        toolchain_sha256: "ab".repeat(32),
        rustc_version: "rustc 1.82.0".into(),
        version: version.into(),
        role: role.into(),
        ..Default::default()
    };
    let signer = KmsSigner::new(k.signing_root().expect("unseal"));
    attest::sign_artefact(artefact, None, &signer, &prov).expect("sign");
}

fn with(f: impl FnOnce(&mut VerifyPolicy)) -> VerifyPolicy {
    let mut p = VerifyPolicy::default();
    f(&mut p);
    p
}

fn verify(
    art: &Path,
    anchors: &TrustAnchors,
    policy: &VerifyPolicy,
) -> Result<String, VerifyError> {
    let bytes = std::fs::read(art).unwrap();
    verify_artefact_with(&bytes, art, anchors, policy).map(|v| v.line())
}

// AC (AMN-CRY-014): a validly signed binary whose signed name differs from the service
// requested is refused, even when renamed (with its sidecars) to the requested name.
#[test]
fn a_validly_signed_binary_of_another_name_is_refused() {
    let s = Scratch::new("name");
    let k = keystore("release-key-1");
    let anchors = TrustAnchors::parse(&k.export_verifying_key()).unwrap();
    let audit = s.artefact("audit-service", b"the audit service binary");
    sign(&audit, &k, "0.2.0", "service");

    // Pass it off as the gateway: the binary and all three sidecars renamed.
    let gateway = s.0.join("http-gateway");
    for ext in ["", ".sig", ".att", ".sbom.cdx.json"] {
        std::fs::rename(
            format!("{}{ext}", audit.display()),
            format!("{}{ext}", gateway.display()),
        )
        .unwrap();
    }
    // The signature still holds, so without an expected name it verifies...
    assert!(verify(&gateway, &anchors, &VerifyPolicy::default()).is_ok());
    // ...and a launcher asking for the gateway refuses it.
    let e = verify(
        &gateway,
        &anchors,
        &with(|p| p.expect_name = Some("http-gateway".into())),
    )
    .unwrap_err();
    assert!(
        matches!(e, VerifyError::IdentityMismatch { field: "name", .. }),
        "{e}"
    );
    // Asked for by its own name, it passes.
    assert!(verify(
        &gateway,
        &anchors,
        &with(|p| p.expect_name = Some("audit-service".into()))
    )
    .is_ok());
    // A role it was not signed for is refused too.
    assert!(matches!(
        verify(
            &gateway,
            &anchors,
            &with(|p| p.expect_role = Some("tool".into()))
        ),
        Err(VerifyError::IdentityMismatch { field: "role", .. })
    ));
}

// AC (AMN-CRY-014): a validly signed release older than the configured minimum, or one
// that records no version at all, is refused; the minimum itself and newer pass.
#[test]
fn a_release_older_than_the_minimum_is_refused() {
    let s = Scratch::new("minimum");
    let k = keystore("release-key-1");
    let anchors = TrustAnchors::parse(&k.export_verifying_key()).unwrap();
    let old = s.artefact("old", b"rc.3 bytes");
    sign(&old, &k, "0.1.0-rc.3", "service");
    let current = s.artefact("current", b"rc.4 bytes");
    sign(&current, &k, "0.1.0-rc.4", "service");
    let unversioned = s.artefact("unversioned", b"signed before versions were bound");
    sign(&unversioned, &k, "", "");

    let min = with(|p| p.min_version = Some("0.1.0-rc.4".into()));
    assert!(matches!(
        verify(&old, &anchors, &min),
        Err(VerifyError::BelowMinimum(_))
    ));
    assert!(matches!(
        verify(&unversioned, &anchors, &min),
        Err(VerifyError::BelowMinimum(_))
    ));
    let line = verify(&current, &anchors, &min).expect("the minimum itself passes");
    assert!(line.ends_with(" version=0.1.0-rc.4"), "{line}");

    // Without a minimum an unversioned artefact verifies as it always did, and its
    // verdict line is the one scripts already parse.
    let line = verify_artefact(&unversioned, &anchors).unwrap().line();
    assert!(!line.contains("version="), "{line}");
}

// AC (AMN-CRY-015): an artefact signed under a revoked key, or under a key outside its
// validity, is refused; inside the validity it verifies.
#[test]
fn a_revoked_or_out_of_validity_key_is_refused() {
    let s = Scratch::new("anchors");
    let k = keystore("release-key-1");
    let art = s.artefact("svc", b"service bytes");
    sign(&art, &k, "1.0.0", "service");
    let line = k.export_verifying_key();
    let line = line.trim_end();

    let bounded = TrustAnchors::parse(&format!(
        "{line} not-before=2026-01-01 not-after=2026-12-31\n"
    ))
    .unwrap();
    let at = |t: u64| with(|p| p.now = Some(t));
    let inside = parse_time("2026-06-01", false).unwrap();
    assert!(verify(&art, &bounded, &at(inside)).is_ok());
    for outside in [
        parse_time("2025-12-31", true).unwrap(),
        parse_time("2027-01-01", false).unwrap(),
    ] {
        assert!(
            matches!(
                verify(&art, &bounded, &at(outside)),
                Err(VerifyError::KeyNotUsable { .. })
            ),
            "{outside}"
        );
    }

    // Revoked in a second anchor file: the revocation wins over the anchor.
    let mut revoked = TrustAnchors::parse(&format!("{line}\n")).unwrap();
    revoked
        .merge(
            TrustAnchors::parse("revoked release-key-1 compromised\nML-DSA-87 other-key aabb\n")
                .unwrap(),
        )
        .unwrap();
    assert!(matches!(
        verify(&art, &revoked, &at(inside)),
        Err(VerifyError::KeyNotUsable { .. })
    ));
}

// The committed anchors carry no validity and must keep verifying what they verified:
// each parses, and each key is open-ended. (AMN-CRY-015)
#[test]
fn the_committed_anchors_still_parse_and_are_open_ended() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/trust");
    for file in [
        "release-trust.pub",
        "bifrost-trust.pub",
        "model-signing.pub",
    ] {
        let text = std::fs::read_to_string(root.join(file)).expect(file);
        let anchors = TrustAnchors::parse(&text).unwrap_or_else(|e| panic!("{file}: {e}"));
        assert!(!anchors.is_empty(), "{file}");
        for (id, _) in anchors.iter() {
            assert!(
                anchors.check(id, attest::anchors::now()).is_ok(),
                "{file}: {id}"
            );
        }
    }
}
