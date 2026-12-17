//! `mg-sign` and the release-key trust bundle, through the actual binary: a bundle is
//! signed and checked, a successor that takes a revocation back is not signed, and
//! `sign` refuses a key outside its window. [AC-RF-SC-8b] [RF-SC-8]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use attest::keystore::test_support::{shared_test_passphrase_file, test_passphrase};
use attest::trust_bundle::{fingerprint, now};
use attest::{Keystore, RootWrap, TrustAnchors};

const EXE: &str = env!("CARGO_BIN_EXE_mg-sign");

struct Fixture {
    dir: PathBuf,
    line_key: String,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("mg-sign-bundle-{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ks = Keystore::generate(
            "release-key-1",
            kms::RELEASE_SIG_ALG,
            &mut pqc_agility::OsRng,
        )
        .unwrap();
        ks.write(
            &dir.join("release.keystore"),
            &RootWrap::Passphrase(&test_passphrase()),
            &mut pqc_agility::OsRng,
        )
        .unwrap();
        std::fs::write(dir.join("release.pub"), ks.export_verifying_key()).unwrap();
        let anchors = TrustAnchors::parse(&ks.export_verifying_key()).unwrap();
        let key = anchors.get("release-key-1").unwrap();
        let line_key = format!(
            "key release-key-1 ML-DSA-87 sha256:{}",
            attest::hex::hex(&fingerprint(key))
        );
        Self { dir, line_key }
    }

    fn write(&self, name: &str, version: u64, window: (u64, u64), status: &str) -> PathBuf {
        let p = self.dir.join(name);
        std::fs::write(
            &p,
            format!(
                "midgard-trust-bundle 1\nversion {version}\nissued {}\n{} not-before {} not-after {} {status}\n",
                now(),
                self.line_key,
                window.0,
                window.1
            ),
        )
        .unwrap();
        p
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(EXE)
            .env(
                "MIDGARD_KEYSTORE_PASSPHRASE_FILE",
                shared_test_passphrase_file(),
            )
            .current_dir(&self.dir)
            .args(args)
            .output()
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn open() -> (u64, u64) {
    (now() - 60, now() + 86400)
}

#[test]
fn a_bundle_is_signed_checked_and_never_signed_backwards() {
    let f = Fixture::new("successor");
    let v1 = f.write("v1.bundle", 1, open(), "active");
    let out = f.run(&[
        "trust-bundle",
        "sign",
        s(&v1),
        "--keystore",
        "release.keystore",
    ]);
    assert!(out.status.success(), "{}", err(&out));
    let out = f.run(&[
        "trust-bundle",
        "check",
        s(&v1),
        "--trust-anchor",
        "release.pub",
    ]);
    assert!(out.status.success(), "{}", err(&out));
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        said.contains("ok bundle version=1 signed-by=release-key-1"),
        "{said}"
    );
    assert!(said.contains("may sign now"), "{said}");

    let revoked = format!("revoked {} superseded", now());
    let v2 = f.write("v2.bundle", 2, open(), &revoked);
    let out = f.run(&[
        "trust-bundle",
        "sign",
        s(&v2),
        "--keystore",
        "release.keystore",
        "--previous",
        s(&v1),
        "--trust-anchor",
        "release.pub",
    ]);
    assert!(out.status.success(), "{}", err(&out));

    // v3 takes the revocation back, and is signed by the key v2 revokes.
    let v3 = f.write("v3.bundle", 3, open(), "active");
    let out = f.run(&[
        "trust-bundle",
        "sign",
        s(&v3),
        "--keystore",
        "release.keystore",
        "--previous",
        s(&v2),
        "--trust-anchor",
        "release.pub",
    ]);
    assert_eq!(out.status.code(), Some(1), "{}", err(&out));
    assert!(
        !attest::trust_bundle::sig_path(&v3).exists(),
        "nothing written"
    );
}

#[test]
fn sign_refuses_a_key_outside_its_window() {
    let f = Fixture::new("window");
    std::fs::write(f.dir.join("art"), b"bytes").unwrap();
    std::fs::write(
        f.dir.join("art.sbom.cdx.json"),
        r#"{"bomFormat":"CycloneDX","specVersion":"1.5","version":1,"components":[{"type":"library","name":"x","version":"1","purl":"pkg:cargo/x@1"}]}"#,
    )
    .unwrap();
    let expired = f.write("old.bundle", 1, (now() - 7200, now() - 3600), "active");
    assert!(f
        .run(&[
            "trust-bundle",
            "sign",
            s(&expired),
            "--keystore",
            "release.keystore"
        ])
        .status
        .success());
    let sign = |bundle: &Path| {
        f.run(&[
            "sign",
            "--keystore",
            "release.keystore",
            "--source-revision",
            "abc",
            "--rustc-version",
            "rustc 1.82.0",
            "--toolchain-sha256",
            &"ab".repeat(32),
            "--trust-bundle",
            s(bundle),
            "--trust-anchor",
            "release.pub",
            "art",
        ])
    };
    let out = sign(&expired);
    assert_eq!(out.status.code(), Some(1), "{}", err(&out));
    assert!(err(&out).contains("may sign only in"), "{}", err(&out));
    assert!(!f.dir.join("art.sig").exists(), "nothing signed");

    let current = f.write("new.bundle", 2, open(), "active");
    assert!(f
        .run(&[
            "trust-bundle",
            "sign",
            s(&current),
            "--keystore",
            "release.keystore"
        ])
        .status
        .success());
    let out = sign(&current);
    assert!(out.status.success(), "{}", err(&out));
}

#[test]
fn a_drafted_bundle_lists_the_anchors_and_signs() {
    let f = Fixture::new("draft");
    let (nb, na) = open();
    let out = f.run(&[
        "trust-bundle",
        "draft",
        "--trust-anchor",
        "release.pub",
        "--not-before",
        &nb.to_string(),
        "--not-after",
        &na.to_string(),
    ]);
    assert!(out.status.success(), "{}", err(&out));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains(&f.line_key), "{text}");
    std::fs::write(f.dir.join("first.bundle"), &text).unwrap();
    assert!(f
        .run(&[
            "trust-bundle",
            "sign",
            "first.bundle",
            "--keystore",
            "release.keystore"
        ])
        .status
        .success());
    let out = f.run(&[
        "trust-bundle",
        "check",
        "first.bundle",
        "--trust-anchor",
        "release.pub",
    ]);
    assert!(out.status.success(), "{}", err(&out));
}
