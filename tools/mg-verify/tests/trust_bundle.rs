//! `mg-verify` under a release-key trust bundle, through the actual binary: an
//! artefact signed by a revoked or unlisted key is refused, and a release image's
//! entrypoint applies the bundle it carries beside its anchor. [AC-RF-SC-8b] [RF-SC-8]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use attest::trust_bundle::{fingerprint, now, sig_path, BUNDLE_FILE};
use attest::{Keystore, KmsSigner, Provenance, TrustAnchors, TrustBundle};

const EXE: &str = env!("CARGO_BIN_EXE_mg-verify");

const SBOM: &str = r#"{
  "bomFormat": "CycloneDX",
  "specVersion": "1.5",
  "version": 1,
  "components": [
    { "type": "library", "name": "fips204", "version": "0.4.6", "purl": "pkg:cargo/fips204@0.4.6" }
  ]
}"#;

/// A signed service binary `svc`, the anchor file `release-trust.pub` beside it, and
/// the keystore that signed it.
struct Fixture {
    dir: PathBuf,
    keystore: Keystore,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("mg-verify-bundle-{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let keystore = Keystore::generate(
            "release-key-1",
            kms::RELEASE_SIG_ALG,
            &mut pqc_agility::OsRng,
        )
        .unwrap();
        let f = Self { dir, keystore };
        std::fs::write(f.anchors(), f.keystore.export_verifying_key()).unwrap();
        std::fs::write(f.svc(), b"service bytes").unwrap();
        std::fs::write(attest::sbom::sbom_path(&f.svc()), SBOM).unwrap();
        attest::sign_artefact(
            &f.svc(),
            None,
            &f.signer(),
            &Provenance {
                source_revision: "71e2a58".into(),
                toolchain_sha256: "ab".repeat(32),
                rustc_version: "rustc 1.82.0".into(),
                repro: Vec::new(),
            },
        )
        .unwrap();
        f
    }

    fn signer(&self) -> KmsSigner<kms::SoftwareSigningRoot> {
        KmsSigner::new(self.keystore.signing_root().unwrap())
    }

    fn svc(&self) -> PathBuf {
        self.dir.join("svc")
    }

    fn anchors(&self) -> PathBuf {
        self.dir.join("release-trust.pub")
    }

    /// Write a bundle listing this fixture's key with `status` at `path`, signed, and
    /// return the path.
    fn bundle_at(&self, path: &Path, status: &str) -> PathBuf {
        self.bundle_version_at(path, 1, status)
    }

    fn bundle_version_at(&self, path: &Path, version: u64, status: &str) -> PathBuf {
        let anchors = TrustAnchors::parse(&self.keystore.export_verifying_key()).unwrap();
        let key = anchors.get("release-key-1").unwrap();
        let t = now();
        let text = format!(
            "midgard-trust-bundle 1\nversion {version}\nissued {t}\n\
             key release-key-1 ML-DSA-87 sha256:{} not-before {} not-after {} {status}\n",
            attest::hex::hex(&fingerprint(key)),
            t - 60,
            t + 86400
        );
        std::fs::write(path, &text).unwrap();
        let sig = TrustBundle::sign(text.as_bytes(), &self.signer()).unwrap();
        std::fs::write(sig_path(path), sig).unwrap();
        path.to_path_buf()
    }

    fn verify(&self, bundle: Option<&Path>) -> Output {
        let mut cmd = Command::new(EXE);
        cmd.arg(self.svc())
            .arg("--trust-anchor")
            .arg(self.anchors());
        if let Some(b) = bundle {
            cmd.arg("--trust-bundle").arg(b);
        }
        cmd.output().unwrap()
    }

    fn run_service(&self) -> Output {
        Command::new(EXE)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("MIDGARD_APP_DIR", &self.dir)
            .env("MIDGARD_SERVICE", "svc")
            .arg("--trust-anchor")
            .arg(self.anchors())
            .arg("--run-service")
            .arg("--help")
            .output()
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn an_artefact_signed_by_a_revoked_key_is_refused() {
    let f = Fixture::new("revoked");
    let active = f.bundle_at(&f.dir.join("active.bundle"), "active");
    let out = f.verify(Some(&active));
    assert!(out.status.success(), "{}", stderr(&out));

    let revoked = f.bundle_at(
        &f.dir.join("revoked.bundle"),
        &format!("revoked {} key-compromise", now()),
    );
    let out = f.verify(Some(&revoked));
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("revoked"), "{}", stderr(&out));
    // Without the bundle the signature alone still verifies: the bundle is what
    // carries the revocation.
    assert!(f.verify(None).status.success());
}

#[test]
fn a_bundle_that_does_not_verify_is_a_refusal_not_a_skip() {
    let f = Fixture::new("tampered");
    let b = f.bundle_at(&f.dir.join("b.bundle"), "active");
    let mut bytes = std::fs::read(&b).unwrap();
    bytes.extend_from_slice(b"# appended\n");
    std::fs::write(&b, bytes).unwrap();
    let out = f.verify(Some(&b));
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("trust bundle refused"),
        "{}",
        stderr(&out)
    );

    let missing = f.dir.join("absent.bundle");
    assert_eq!(f.verify(Some(&missing)).status.code(), Some(1));
}

#[test]
fn the_entrypoint_applies_the_bundle_beside_its_anchor() {
    let f = Fixture::new("entrypoint");
    f.bundle_at(
        &f.dir.join(BUNDLE_FILE),
        &format!("revoked {} key-compromise", now()),
    );
    let out = f.run_service();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("revoked"), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("refusing to start"),
        "{}",
        stderr(&out)
    );
}

/// `mg-verify svc --trust-anchor A` with more arguments.
fn verify_with(f: &Fixture, more: &[&Path], flags: &[&str]) -> Output {
    let mut cmd = Command::new(EXE);
    cmd.arg(f.svc()).arg("--trust-anchor").arg(f.anchors());
    for (flag, path) in flags.iter().zip(more) {
        cmd.arg(flag).arg(path);
    }
    cmd.output().unwrap()
}

/// A machine that has applied a revocation keeps applying it, whatever bundle comes with
/// the next artefact. [AC-RF-SC-8b]
#[test]
fn a_machine_that_keeps_a_bundle_never_goes_back_to_an_older_one() {
    let f = Fixture::new("state");
    let state = f.dir.join("held");
    let v1 = f.bundle_version_at(&f.dir.join("v1.bundle"), 1, "active");
    let revoked = format!("revoked {} key-compromise", now());
    let v2 = f.bundle_version_at(&f.dir.join("v2.bundle"), 2, &revoked);
    let both = ["--trust-bundle", "--trust-state"];
    assert!(verify_with(&f, &[&v1, &state], &both).status.success());

    // The revocation arrives on its own, with no artefact and no release.
    let adopt = |bundle: &Path| {
        Command::new(EXE)
            .arg("--adopt-trust-bundle")
            .arg(bundle)
            .arg("--trust-anchor")
            .arg(f.anchors())
            .arg("--trust-state")
            .arg(&state)
            .output()
            .unwrap()
    };
    let line = |o: &Output| String::from_utf8_lossy(&o.stdout).trim().to_string();
    let said = adopt(&v2);
    assert!(said.status.success(), "{}", stderr(&said));
    let held = "trust-bundle version=2 signed-by=release-key-1 revoked=release-key-1";
    assert_eq!(line(&said), held);
    assert_eq!(line(&adopt(&v1)), held, "an older one changes nothing");

    for out in [
        verify_with(&f, &[&v1, &state], &both),
        verify_with(&f, &[&state], &["--trust-state"]),
    ] {
        assert!(!out.status.success());
        assert!(stderr(&out).contains("revoked"), "{}", stderr(&out));
    }
    // Without the state the older bundle still passes: the state is what remembers.
    assert!(f.verify(Some(&v1)).status.success());
}

/// A release image's command line: the bundle it was built with, where no mount covers
/// it, and an update the operator mounts. Either may be absent; the newest applies.
/// [AC-RF-SC-8b]
#[test]
fn an_update_beside_an_image_reaches_one_built_before_the_revocation() {
    let f = Fixture::new("update");
    let built = f.dir.join("image/release-trust.bundle");
    let mounted = f.dir.join("update/release-trust.bundle");
    for p in [&built, &mounted] {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    }
    let run = || {
        verify_with(
            &f,
            &[&built, &mounted],
            &["--trust-update", "--trust-update"],
        )
    };
    assert!(run().status.success(), "neither is there");
    f.bundle_version_at(&built, 1, "active");
    assert!(run().status.success());
    let revoked = format!("revoked {} key-compromise", now());
    f.bundle_version_at(&mounted, 2, &revoked);
    let out = run();
    assert!(!out.status.success());
    assert!(stderr(&out).contains("revoked"), "{}", stderr(&out));
    // One that is there and cannot be authenticated stops the start.
    std::fs::remove_file(sig_path(&mounted)).unwrap();
    assert!(!run().status.success());
}
