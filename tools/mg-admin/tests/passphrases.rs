//! AMN-CRY-035 — a state directory's issuer and audit keystores under different
//! passphrases, driving the real binary: `init` refuses one passphrase named twice,
//! wraps the audit keystore under its own, every later command opens each keystore
//! under its own, and the gateway boots with both; a directory made with one passphrase
//! is split by re-wrapping the audit keystore. [NFR-SEC-1] [NFR-PQ-2]

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use attest::keystore::test_support::{shared_test_passphrase_file, test_passphrase};
use attest::{Keystore, RootWrap};
use http_gateway::boot::{open_state_dir, read_audit_pin};
use http_gateway::state_dir::{StateDir, AUDIT_KEY_ID};
use pqc_agility::SecretBytes;

fn scratch(tag: &str) -> PathBuf {
    let uniq = Box::into_raw(Box::new(0u8)) as usize;
    let dir = std::env::temp_dir().join(format!(
        "mg-admin-passphrases-{tag}-{}-{}",
        std::process::id(),
        uniq
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A strong passphrase file of its own, owner-only.
fn passphrase_file(dir: &Path, text: &str) -> PathBuf {
    let path = dir.join("audit.passphrase");
    std::fs::write(&path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    path
}

fn mg_admin(audit: Option<&Path>, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mg-admin"));
    cmd.env(
        "MIDGARD_KEYSTORE_PASSPHRASE_FILE",
        shared_test_passphrase_file(),
    )
    .env_remove("MIDGARD_AUDIT_KEYSTORE_PASSPHRASE_FILE");
    if let Some(audit) = audit {
        cmd.env("MIDGARD_AUDIT_KEYSTORE_PASSPHRASE_FILE", audit);
    }
    cmd.args(args).stdin(Stdio::null()).output().unwrap()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

const AUDIT_PASSPHRASE: &str = "audit only, apart: 7c1f 93ab e4d2 5508";

#[test]
fn init_refuses_one_passphrase_for_both_keystores() {
    let dir = scratch("same");
    let state = dir.join("state").display().to_string();
    let same = shared_test_passphrase_file();
    let refused = mg_admin(Some(&same), &["init", "--state-dir", &state]);
    assert_eq!(refused.status.code(), Some(2), "{}", stderr(&refused));
    assert!(
        stderr(&refused).contains("different passphrases"),
        "{}",
        stderr(&refused)
    );
    assert!(
        !dir.join("state").join("keys").exists(),
        "nothing was written"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_audit_keystore_opens_only_under_its_own_passphrase() {
    let dir = scratch("split");
    let state = StateDir::new(dir.join("state"));
    let state_arg = state.root().display().to_string();
    let audit_file = passphrase_file(&dir, AUDIT_PASSPHRASE);
    let made = mg_admin(Some(&audit_file), &["init", "--state-dir", &state_arg]);
    assert!(made.status.success(), "{}", stderr(&made));
    assert!(!stderr(&made).contains("WARNING"), "{}", stderr(&made));

    let default = test_passphrase();
    let audit = SecretBytes::new(AUDIT_PASSPHRASE.as_bytes().to_vec());
    // Each keystore under its own passphrase, and not the other's.
    assert!(Keystore::read(&state.audit_keystore(), &RootWrap::Passphrase(&audit)).is_ok());
    assert!(Keystore::read(&state.audit_keystore(), &RootWrap::Passphrase(&default)).is_err());
    assert!(Keystore::read(&state.idp_keystore(), &RootWrap::Passphrase(&default)).is_ok());
    assert!(Keystore::read(&state.idp_keystore(), &RootWrap::Passphrase(&audit)).is_err());

    // Commands open both; without the audit passphrase they cannot open the ledger.
    let listed = mg_admin(
        Some(&audit_file),
        &["user", "list", "--state-dir", &state_arg],
    );
    assert!(listed.status.success(), "{}", stderr(&listed));
    let approved = mg_admin(None, &["policy", "approve", "--state-dir", &state_arg]);
    assert!(
        !approved.status.success(),
        "the audit keystore needs its own passphrase"
    );

    // The gateway boots with both.
    let wrap = RootWrap::Keyed {
        default: &default,
        key_id: AUDIT_KEY_ID,
        passphrase: &audit,
    };
    let pin = read_audit_pin(&state.audit_trust_anchor()).unwrap();
    assert!(open_state_dir(&state, Vec::new(), &pin, &wrap).is_ok());
    assert!(open_state_dir(&state, Vec::new(), &pin, &RootWrap::Passphrase(&default)).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_directory_made_with_one_passphrase_is_split_by_rewrapping_the_audit_keystore() {
    let dir = scratch("migrate");
    let state = StateDir::new(dir.join("state"));
    let state_arg = state.root().display().to_string();
    let made = mg_admin(None, &["init", "--state-dir", &state_arg]);
    assert!(made.status.success(), "{}", stderr(&made));
    assert!(
        stderr(&made).contains("WARNING"),
        "init says the keystores share one"
    );

    let audit_file = passphrase_file(&dir, AUDIT_PASSPHRASE);
    let audit_arg = audit_file.display().to_string();
    let keystore = state.audit_keystore().display().to_string();
    let rewrapped = mg_admin(
        None,
        &[
            "keystore",
            "rewrap",
            "--keystore",
            &keystore,
            "--new-passphrase-file",
            &audit_arg,
        ],
    );
    assert!(rewrapped.status.success(), "{}", stderr(&rewrapped));
    let listed = mg_admin(
        Some(&audit_file),
        &["user", "list", "--state-dir", &state_arg],
    );
    assert!(listed.status.success(), "{}", stderr(&listed));
    let _ = std::fs::remove_dir_all(&dir);
}
