//! `mg-model` end to end: a key is generated once, weights are signed only when they
//! are GGUF or safetensors and match the published digest, and `verify` accepts the
//! signed directory and refuses a changed byte or another key. [AC-MI-7] [FR-MS-4]
#![cfg(feature = "backend-fips")]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use pqc_agility::hash::sha256;

fn scratch(tag: &str) -> PathBuf {
    let uniq = Box::into_raw(Box::new(0u8)) as usize;
    let dir = std::env::temp_dir().join(format!("mg-model-{tag}-{}-{uniq}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn mg_model(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mg-model"))
        .env(
            "MIDGARD_KEYSTORE_PASSPHRASE_FILE",
            attest::keystore::test_support::shared_test_passphrase_file(),
        )
        .args(args)
        .output()
        .unwrap()
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn s(path: &Path) -> &str {
    path.to_str().unwrap()
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

#[test]
fn keygen_sign_verify_and_refuse_tampering() {
    let dir = scratch("flow");
    let keys = dir.join("keys");
    let model = dir.join("model");
    std::fs::create_dir_all(&model).unwrap();
    let weights = model.join("tiny-Q4_K_M.gguf");
    let mut bytes = b"GGUF\x03\x00\x00\x00".to_vec();
    bytes.extend((0..3_000_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8));
    std::fs::write(&weights, &bytes).unwrap();
    let digest = hex(&sha256(&bytes));

    let out = mg_model(&["keygen", "--out", s(&keys)]);
    assert!(out.status.success(), "{}", text(&out));
    let again = mg_model(&["keygen", "--out", s(&keys)]);
    assert_eq!(
        again.status.code(),
        Some(1),
        "keygen must never overwrite a key"
    );

    let keystore = keys.join("model-signing.keystore");
    let sign = |extra: &[&str]| {
        let mut args = vec![
            "sign",
            "--weights",
            s(&weights),
            "--id",
            "tiny-q4km",
            "--family",
            "Granite",
            "--version",
            "1",
            "--quantisation",
            "Q4_K_M",
            "--licence",
            "Apache-2.0",
            "--osi-approved",
            "--redistributable",
            "--keystore",
            s(&keystore),
        ];
        args.extend_from_slice(extra);
        mg_model(&args)
    };

    let wrong = "00".repeat(32);
    let out = sign(&["--sha256", &wrong]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(text(&out).contains("nothing signed"));
    assert!(!model.join("model.manifest").exists());

    let out = sign(&["--sha256", &digest]);
    assert!(out.status.success(), "{}", text(&out));
    let out = sign(&["--sha256", &digest]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "sign must never overwrite a manifest"
    );

    let trust = keys.join("model-signing.pub");
    let out = mg_model(&["verify", "--dir", s(&model), "--trust", s(&trust)]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("verified tiny-q4km (Granite)"),
        "{}",
        text(&out)
    );
    assert!(text(&out).contains(&digest));

    // One changed byte in the weights.
    let mut tampered = bytes.clone();
    tampered[1_500_000] ^= 1;
    std::fs::write(&weights, &tampered).unwrap();
    let out = mg_model(&["verify", "--dir", s(&model), "--trust", s(&trust)]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out).contains("do not match the signed digest"),
        "{}",
        text(&out)
    );
    std::fs::write(&weights, &bytes).unwrap();

    // Another key.
    let other = dir.join("other-keys");
    assert!(mg_model(&["keygen", "--out", s(&other)]).status.success());
    let out = mg_model(&[
        "verify",
        "--dir",
        s(&model),
        "--trust",
        s(&other.join("model-signing.pub")),
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out).contains("signature does not verify"),
        "{}",
        text(&out)
    );

    // A pickled checkpoint is never signed.
    let pickle = dir.join("pickle").join("model.bin");
    std::fs::create_dir_all(pickle.parent().unwrap()).unwrap();
    std::fs::write(
        &pickle,
        b"\x80\x04\x95\x10\x00\x00\x00\x00\x00\x00\x00}\x94.",
    )
    .unwrap();
    let out = mg_model(&[
        "sign",
        "--weights",
        s(&pickle),
        "--id",
        "evil",
        "--family",
        "Granite",
        "--version",
        "1",
        "--quantisation",
        "none",
        "--licence",
        "MIT",
        "--keystore",
        s(&keystore),
        "--sha256",
        &wrong,
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out).contains("neither GGUF nor safetensors"),
        "{}",
        text(&out)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Tiny GGUF weights in `dir/model`, and their SHA-256 in hex.
fn tiny_model(dir: &Path) -> (PathBuf, PathBuf, String) {
    let model = dir.join("model");
    std::fs::create_dir_all(&model).unwrap();
    let weights = model.join("tiny-Q4_K_M.gguf");
    let mut bytes = b"GGUF\x03\x00\x00\x00".to_vec();
    bytes.extend((0..65_536u32).map(|i| (i % 251) as u8));
    std::fs::write(&weights, &bytes).unwrap();
    (model, weights, hex(&sha256(&bytes)))
}

fn sign_args<'a>(weights: &'a Path, keystore: &'a Path) -> Vec<&'a str> {
    vec![
        "sign",
        "--weights",
        s(weights),
        "--id",
        "tiny-q4km",
        "--family",
        "Granite",
        "--version",
        "1",
        "--quantisation",
        "Q4_K_M",
        "--licence",
        "Apache-2.0",
        "--osi-approved",
        "--redistributable",
        "--keystore",
        s(keystore),
    ]
}

/// A download whose digest was never checked is never signed: `sign` without `--sha256`
/// is a usage error, and no manifest is written. [VLD-ANB-MIDGARD-0028] [AC-66.3]
#[test]
fn sign_without_sha256_is_a_usage_error() {
    let dir = scratch("no-sha256");
    let keys = dir.join("keys");
    assert!(mg_model(&["keygen", "--out", s(&keys)]).status.success());
    let (model, weights, digest) = tiny_model(&dir);
    let keystore = keys.join("model-signing.keystore");

    let out = mg_model(&sign_args(&weights, &keystore));
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(text(&out).contains("--sha256"), "{}", text(&out));
    assert!(!model.join("model.manifest").exists(), "nothing is signed");

    // With the published digest, it signs.
    let mut args = sign_args(&weights, &keystore);
    args.extend(["--sha256", &digest]);
    let out = mg_model(&args);
    assert!(out.status.success(), "{}", text(&out));
    assert!(model.join("model.manifest").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// `verify` refuses a trust file inside the model directory, as mimir-server does: the
/// anchor and the weights it vouches for never share a writable location. The same key
/// outside the directory verifies. [VLD-ANB-MIDGARD-0028] [AC-66.1]
#[test]
fn verify_refuses_a_trust_file_inside_the_model_dir() {
    let dir = scratch("trust-inside");
    let keys = dir.join("keys");
    assert!(mg_model(&["keygen", "--out", s(&keys)]).status.success());
    let (model, weights, digest) = tiny_model(&dir);
    let keystore = keys.join("model-signing.keystore");
    let mut args = sign_args(&weights, &keystore);
    args.extend(["--sha256", &digest]);
    assert!(mg_model(&args).status.success());
    let trust = keys.join("model-signing.pub");
    let inside = model.join("model-signing.pub");
    std::fs::copy(&trust, &inside).unwrap();

    let out = mg_model(&["verify", "--dir", s(&model), "--trust", s(&inside)]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(
        text(&out).contains("must not live inside the model directory"),
        "{}",
        text(&out)
    );
    let out = mg_model(&["verify", "--dir", s(&model), "--trust", s(&trust)]);
    assert!(out.status.success(), "{}", text(&out));
    let _ = std::fs::remove_dir_all(&dir);
}

/// `keygen` writes the model-signing key as a keystore version 3, its custody root
/// wrapped under the keystore passphrase, read back through the same Keystore API; a
/// wrong passphrase does not open it, and keygen refuses to run without a passphrase.
/// [VLD-ANB-MIDGARD-0028] [VLD-ANB-MIDGARD-0007] [AC-66.5]
#[test]
fn keygen_writes_keystore_v2_under_a_passphrase() {
    use attest::keystore::test_support::test_passphrase;
    use attest::keystore::{format_version, VERSION};
    use attest::{Keystore, RootWrap};
    use pqc_agility::SecretBytes;

    let dir = scratch("keygen-v2");
    let keys = dir.join("keys");
    let out = mg_model(&["keygen", "--out", s(&keys)]);
    assert!(out.status.success(), "{}", text(&out));
    let path = keys.join("model-signing.keystore");
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(format_version(&bytes), Some(VERSION));
    assert_eq!(VERSION, 3);

    let keystore = Keystore::read(&path, &RootWrap::Passphrase(&test_passphrase())).unwrap();
    assert_eq!(keystore.alg, model_server::VELDRIS_MODEL_SIG_ALG);
    // The public half is what keygen exported beside it.
    assert_eq!(
        std::fs::read_to_string(keys.join("model-signing.pub")).unwrap(),
        keystore.export_verifying_key()
    );
    let wrong = SecretBytes::new(b"not-the-passphrase-at-all".to_vec());
    assert!(Keystore::read(&path, &RootWrap::Passphrase(&wrong)).is_err());

    // No passphrase, no key.
    let bare = dir.join("bare");
    let out = Command::new(env!("CARGO_BIN_EXE_mg-model"))
        .env_remove("MIDGARD_KEYSTORE_PASSPHRASE_FILE")
        .args(["keygen", "--out", s(&bare)])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(
        text(&out).contains("MIDGARD_KEYSTORE_PASSPHRASE_FILE"),
        "{}",
        text(&out)
    );
    assert!(!bare.join("model-signing.keystore").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

// AC (AMN-CRY-038): keygen creates the key directory 0700 and the keystore 0600, and the
// keypair it leaves has passed its sign-and-verify self-test (the keystore signs, read
// back from disk, under the exported trust key). A weak passphrase is refused before
// anything is written. (AMN-CRY-036) [NFR-PQ-3]
#[test]
fn keygen_writes_an_owner_only_directory_and_a_self_tested_key() {
    use attest::keystore::test_support::test_passphrase;
    use attest::{Keystore, KmsSigner, RootWrap};

    let dir = scratch("keygen-perms");
    let keys = dir.join("keys");
    let out = mg_model(&["keygen", "--out", s(&keys)]);
    assert!(out.status.success(), "{}", text(&out));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&keys), 0o700);
        assert_eq!(mode(&keys.join("model-signing.keystore")), 0o600);
    }
    // What the self-test proved, shown again from outside.
    let ks = Keystore::read(
        &keys.join("model-signing.keystore"),
        &RootWrap::Passphrase(&test_passphrase()),
    )
    .unwrap();
    let anchors = attest::TrustAnchors::parse(
        &std::fs::read_to_string(keys.join("model-signing.pub")).unwrap(),
    )
    .unwrap();
    let signer = KmsSigner::new(ks.into_signing_root().unwrap());
    let sig = attest::accept::sign_with(&attest::accept::MIMIR_MODEL_FILE, b"x", &signer).unwrap();
    let (_, key) = anchors.iter().next().unwrap();
    attest::accept::accept(
        &attest::accept::MIMIR_MODEL_FILE,
        b"x",
        key,
        &sig,
        &[model_server::VELDRIS_MODEL_SIG_ALG],
    )
    .unwrap();

    // A weak passphrase: refused, nothing written.
    let weak = dir.join("weak.passphrase");
    std::fs::write(&weak, "aaaaaaaaaaaaaaaaaaaa").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&weak, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let other = dir.join("other");
    let out = mg_model(&[
        "keygen",
        "--out",
        s(&other),
        "--keystore-passphrase-file",
        s(&weak),
    ]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(!other.join("model-signing.keystore").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

// AC (AMN-CRY-013): `mg-model rewrap` moves the model keystore to a new passphrase with
// the same keys, keeps the original as a backup, and never leaves the keystore half
// written. (AMN-CRY-016)
#[test]
fn rewrap_changes_the_passphrase_and_keeps_a_backup() {
    use attest::keystore::test_support::{shared_test_passphrase_file, test_passphrase};
    use attest::{Keystore, RootWrap};
    use pqc_agility::SecretBytes;

    let dir = scratch("rewrap");
    let keys = dir.join("keys");
    assert!(mg_model(&["keygen", "--out", s(&keys)]).status.success());
    let path = keys.join("model-signing.keystore");
    let before = Keystore::read(&path, &RootWrap::Passphrase(&test_passphrase())).unwrap();

    let new_pass = b"7d1e93a05c4b28f6e0a9b3c7d2f8e4a1".to_vec();
    let new_file = dir.join("new.passphrase");
    std::fs::write(&new_file, &new_pass).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&new_file, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let old_file = shared_test_passphrase_file();
    let out = mg_model(&[
        "rewrap",
        "--keystore",
        s(&path),
        "--keystore-passphrase-file",
        s(&old_file),
        "--new-passphrase-file",
        s(&new_file),
    ]);
    assert!(out.status.success(), "{}", text(&out));
    let after = Keystore::read(&path, &RootWrap::Passphrase(&SecretBytes::new(new_pass))).unwrap();
    assert_eq!(after.verifying_key, before.verifying_key);
    assert!(Keystore::read(&path, &RootWrap::Passphrase(&test_passphrase())).is_err());
    let backup = keys.join("model-signing.keystore.pre-rewrap");
    Keystore::read(&backup, &RootWrap::Passphrase(&test_passphrase()))
        .expect("the original is kept under the old passphrase");
    let _ = std::fs::remove_dir_all(&dir);
}

/// AMN-CRY-030 [VLD-ANB-MIDGARD-0057]: `revoke` signs each change to the model
/// revocation list as its next issue under the model-signing key, and refuses to
/// re-sign a list it did not sign.
#[test]
fn revoke_signs_each_issue_and_refuses_a_foreign_list() {
    let dir = scratch("revoke");
    let keys = dir.join("keys");
    let out = mg_model(&["keygen", "--out", s(&keys)]);
    assert!(out.status.success(), "{}", text(&out));
    let keystore = keys.join("model-signing.keystore");
    let trust = model_server::parse_trust_key(
        &std::fs::read_to_string(keys.join("model-signing.pub")).unwrap(),
    )
    .unwrap();
    let list = dir.join("revoked.list");
    let revoke = |args: &[&str]| {
        let mut all = vec!["revoke", "--keystore", s(&keystore), "--list", s(&list)];
        all.extend_from_slice(args);
        mg_model(&all)
    };

    let out = revoke(&["--add", "granite-a,granite-b"]);
    assert!(out.status.success(), "{}", text(&out));
    let first =
        model_server::verify_revocation_list(&std::fs::read(&list).unwrap(), &trust).unwrap();
    assert_eq!(first.issue, 1);
    assert_eq!(first.revoked.len(), 2);

    let out = revoke(&["--remove", "granite-a"]);
    assert!(out.status.success(), "{}", text(&out));
    let second =
        model_server::verify_revocation_list(&std::fs::read(&list).unwrap(), &trust).unwrap();
    assert_eq!(second.issue, 2);
    assert!(second.revoked.contains("granite-b") && !second.revoked.contains("granite-a"));

    // Neither or both of --add and --remove is a usage error.
    assert_eq!(revoke(&[]).status.code(), Some(2));
    // A plain (unsigned) list is never re-signed.
    std::fs::write(&list, "granite-b\n").unwrap();
    let out = revoke(&["--add", "granite-c"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(text(&out).contains("not signed"), "{}", text(&out));
    let _ = std::fs::remove_dir_all(&dir);
}
