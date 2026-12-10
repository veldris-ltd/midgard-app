//! AMN-CRY-013 — key replacement on a state directory, driving the real binary.
//!
//! - `keystore rotate-data-root` gives the audit and issuer keystores new custody
//!   roots: the gateway still boots over everything sealed before (ledgers, object
//!   store, identity directory), new data is sealed under the new roots, and without
//!   the retired roots the old data no longer opens.
//! - `audit roll-key` replaces the audit signing key: the gateway boots under the new
//!   pin set with every earlier entry verifying, refuses the old pin, and a second
//!   roll works the same way. [NFR-PQ-3] [NFR-PQ-2] [MG-SEC-05] [AC-M-4]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use attest::keystore::retired_dir;
use attest::keystore::test_support::test_passphrase;
use attest::{Keystore, RootWrap};
use audit_writer::PinnedKey;
use http_gateway::boot::{open_state_dir, read_audit_pin};
use http_gateway::state_dir::StateDir;

const PASSWORD: &str = "plum tractor anvil sky 7";

fn scratch(tag: &str) -> PathBuf {
    let uniq = Box::into_raw(Box::new(0u8)) as usize;
    let dir = std::env::temp_dir().join(format!(
        "mg-admin-rotation-{tag}-{}-{}",
        std::process::id(),
        uniq
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn mg_admin(args: &[&str], stdin: &str) -> Output {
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
    match child.stdin.take().unwrap().write_all(stdin.as_bytes()) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => {}
        Err(e) => panic!("stdin: {e}"),
    }
    child.wait_with_output().unwrap()
}

fn ok(o: Output) -> String {
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn add_user(state: &StateDir, subject: &str) {
    ok(mg_admin(
        &[
            "user",
            "add",
            "--state-dir",
            &state.root().display().to_string(),
            "--subject",
            subject,
            "--roles",
            "operator",
            "--clearance",
            "internal",
            "--purposes",
            "operations",
        ],
        &format!("{PASSWORD}\n"),
    ));
}

fn boots(state: &StateDir, pin: &PinnedKey) -> Result<usize, String> {
    open_state_dir(
        state,
        Vec::new(),
        pin,
        &RootWrap::Passphrase(&test_passphrase()),
    )
    .map(|served| served.principals)
}

fn read(path: &Path) -> Keystore {
    Keystore::read(path, &RootWrap::Passphrase(&test_passphrase())).unwrap()
}

fn rotate_data_root(state: &StateDir, keystore: &Path) -> String {
    ok(mg_admin(
        &[
            "keystore",
            "rotate-data-root",
            "--keystore",
            &keystore.display().to_string(),
            "--state-dir",
            &state.root().display().to_string(),
        ],
        "",
    ))
}

#[test]
fn a_data_sealing_root_rotates_with_old_data_readable_and_new_data_under_the_new_root() {
    let dir = scratch("data-root");
    let state = StateDir::new(dir.join("state"));
    ok(mg_admin(
        &["init", "--state-dir", &state.root().display().to_string()],
        "",
    ));
    add_user(&state, "alice");
    let pin = read_audit_pin(&state.audit_trust_anchor()).unwrap();
    assert_eq!(boots(&state, &pin).unwrap(), 1);

    let (audit_root, idp_root) = (
        read(&state.audit_keystore()).root_key_id().to_string(),
        read(&state.idp_keystore()).root_key_id().to_string(),
    );
    rotate_data_root(&state, &state.audit_keystore());
    rotate_data_root(&state, &state.idp_keystore());
    for (path, old) in [
        (state.audit_keystore(), &audit_root),
        (state.idp_keystore(), &idp_root),
    ] {
        let k = read(&path);
        assert_ne!(k.root_key_id(), old, "a new current root");
        assert_eq!(
            k.retired_root_ids(),
            vec![old.as_str()],
            "the old one retired"
        );
    }

    // Everything sealed before still opens, and new data is sealed from here.
    assert_eq!(boots(&state, &pin).unwrap(), 1);
    add_user(&state, "bob");
    assert_eq!(boots(&state, &pin).unwrap(), 2);

    // The old data needs the retired roots: without them the enclosure does not open.
    let aside = dir.join("aside");
    std::fs::rename(retired_dir(&state.audit_keystore()), &aside).unwrap();
    assert!(boots(&state, &pin).is_err());
    std::fs::rename(&aside, retired_dir(&state.audit_keystore())).unwrap();
    assert_eq!(boots(&state, &pin).unwrap(), 2);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_audit_key_rolls_with_earlier_entries_still_verifying() {
    let dir = scratch("roll");
    let state = StateDir::new(dir.join("state"));
    let state_arg = state.root().display().to_string();
    ok(mg_admin(&["init", "--state-dir", &state_arg], ""));
    add_user(&state, "alice");
    let pin_file = dir.join("audit.pin");
    std::fs::copy(state.audit_trust_anchor(), &pin_file).unwrap();
    let old_pin = read_audit_pin(&pin_file).unwrap();
    let old_vk = read(&state.audit_keystore()).verifying_key;

    let roll = |from: &Path, to: &Path| {
        ok(mg_admin(
            &[
                "audit",
                "roll-key",
                "--state-dir",
                &state_arg,
                "--audit-pin",
                &from.display().to_string(),
                "--new-pin-out",
                &to.display().to_string(),
            ],
            "",
        ))
    };
    let new_pin_file = dir.join("audit.pin.2");
    let said = roll(&pin_file, &new_pin_file);
    assert!(said.contains("rolled at entry"), "{said}");
    let new_pin = read_audit_pin(&new_pin_file).unwrap();
    assert_eq!(new_pin.generations().len(), 2);
    assert_eq!(new_pin.generations()[0], &old_vk);
    let new_vk = read(&state.audit_keystore()).verifying_key;
    assert_ne!(new_vk, old_vk, "the keystore holds the new key");
    assert_eq!(new_pin.key(), &new_vk);
    assert_eq!(
        read_audit_pin(&state.audit_trust_anchor()).unwrap(),
        new_pin,
        "trust/audit.pub is the new pin set"
    );

    // Every entry before the roll verifies under the pin set, and the gateway appends.
    assert_eq!(boots(&state, &new_pin).unwrap(), 1);
    add_user(&state, "bob");
    assert_eq!(boots(&state, &new_pin).unwrap(), 2);
    // The old pin alone is refused.
    assert!(boots(&state, &old_pin).is_err());

    // Rolled again: three generations, all verifying.
    std::fs::remove_file(state.audit_keystore().with_extension("keystore.rolled")).unwrap();
    let third_pin_file = dir.join("audit.pin.3");
    roll(&new_pin_file, &third_pin_file);
    let third = read_audit_pin(&third_pin_file).unwrap();
    assert_eq!(third.generations().len(), 3);
    assert_eq!(boots(&state, &third).unwrap(), 2);

    let _ = std::fs::remove_dir_all(&dir);
}
