//! `mg-admin forge seal-credential` end to end, driving the real binary: a credential
//! piped in is written sealed for one worker, unseals under that worker's custody root
//! as the name it was sealed for and no other, holds nothing in clear, and is never
//! overwritten; an empty value and a name that is not a plain file name are refused.
//! (AMN-CRY-006) [NFR-SEC-1] [NFR-PQ-2]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use attest::keystore::test_support::test_passphrase;
use attest::{Keystore, RootWrap};
use forge_connector_sdk::{unseal_credential, CredentialRef};
use kms::{Kms, SealedBlob};
use pqc_agility::backend::fips::provider as fips_provider;

fn scratch(tag: &str) -> PathBuf {
    let uniq = Box::into_raw(Box::new(0u8)) as usize;
    std::env::temp_dir().join(format!(
        "mg-admin-forge-{tag}-{}-{}",
        std::process::id(),
        uniq
    ))
}

fn mg_admin(args: &[&str], stdin: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mg-admin"))
        .env(
            "MIDGARD_KEYSTORE_PASSPHRASE_FILE",
            attest::keystore::test_support::shared_test_passphrase_file(),
        )
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("mg-admin starts");
    child.stdin.take().expect("piped").write_all(stdin).unwrap();
    child.wait_with_output().expect("mg-admin exits")
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn a_credential_is_sealed_for_one_worker_and_its_name() {
    let dir = scratch("seal");
    let state = dir.join("state").display().to_string();
    let identity = dir.join("identity");
    let identity_arg = identity.display().to_string();
    let secrets = dir.join("secrets");
    std::fs::create_dir_all(&secrets).unwrap();
    let secrets_arg = secrets.display().to_string();
    assert!(mg_admin(&["init", "--state-dir", &state], b"")
        .status
        .success());
    // A service's keystores take a passphrase of their own (AMN-CRY-035); the tests
    // use the shared test passphrase for both.
    let identity_passphrase = attest::keystore::test_support::shared_test_passphrase_file()
        .display()
        .to_string();
    let issued = mg_admin(
        &[
            "mesh",
            "issue",
            "--identity-passphrase-file",
            &identity_passphrase,
            "--state-dir",
            &state,
            "--service",
            "forge-worker",
            "--roles",
            "forge-worker",
            "--out",
            &identity_arg,
        ],
        b"",
    );
    assert!(issued.status.success(), "{}", stderr(&issued));

    let seal = |name: &str, value: &[u8]| {
        mg_admin(
            &[
                "forge",
                "seal-credential",
                "--identity-dir",
                &identity_arg,
                "--name",
                name,
                "--out",
                &secrets_arg,
            ],
            value,
        )
    };
    let sealed = seal("pg-reader", b"correct horse battery\n");
    assert!(sealed.status.success(), "{}", stderr(&sealed));

    let path = secrets.join("pg-reader.sealed");
    let bytes = std::fs::read(&path).unwrap();
    assert!(!bytes
        .windows(b"correct horse".len())
        .any(|w| w == b"correct horse"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode & 0o007, 0, "{mode:o}");
    }

    let keystore = Keystore::read(
        &identity.join("forge-worker.audit.keystore"),
        &RootWrap::Passphrase(&test_passphrase()),
    )
    .unwrap();
    let kms = Kms::new(fips_provider(), keystore.trust_root());
    let blob = SealedBlob::decode(&bytes).unwrap();
    let secret = unseal_credential(&kms, &CredentialRef::new("pg-reader"), &blob).unwrap();
    assert_eq!(secret.expose(), b"correct horse battery");
    assert!(unseal_credential(&kms, &CredentialRef::new("other"), &blob).is_err());

    // Never overwritten; nothing empty; only plain names.
    let again = seal("pg-reader", b"another");
    assert_eq!(again.status.code(), Some(1), "{}", stderr(&again));
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!(seal("empty", b"\n").status.code(), Some(2));
    assert_eq!(seal("../escape", b"x").status.code(), Some(2));
    assert!(!secrets.join("empty.sealed").exists());

    let _ = std::fs::remove_dir_all(&dir);
}
