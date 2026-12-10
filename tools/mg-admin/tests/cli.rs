//! `mg-admin` end to end, driving the real binary: `init` lays out a state directory
//! the gateway can serve, `user add` enrols principals from a piped password and
//! refuses everything it should, `user list` shows them, and a principal it enrolled
//! logs in through a real gateway over the same directory. [RC-29] [NFR-SEC-2]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use attest::keystore::test_support::test_passphrase;
use attest::Keystore;
use attest::RootWrap;
use audit_writer::{verify_chain, FileLedger, LedgerId, LedgerStore};
use governance::Governance;
use http_gateway::http::Request;
use http_gateway::ontology_file::parse_ontology;
use http_gateway::policy_file::parse_policy;
use http_gateway::state_dir::{StateDir, LEDGER_ID};
use http_gateway::SecuredGateway;
use iam::{DurableDirectory, Idp, TotpSecret};
use kms::{Kms, KmsSealer};
use policy::DefaultPdp;
use pqc_agility::backend::fips::provider as fips_provider;
use pqc_agility::{OsRng, SigId, VerifyingKey};

// Not on the deny list of known-compromised passwords, as "correct horse battery
// staple" is. (AMN-CRY-026)
const PASSWORD: &str = "plum tractor anvil sky 7";

fn scratch(tag: &str) -> PathBuf {
    let uniq = Box::into_raw(Box::new(0u8)) as usize;
    std::env::temp_dir().join(format!("mg-admin-{tag}-{}-{}", std::process::id(), uniq))
}

/// Run `mg-admin` with `args`, feeding `stdin` through a pipe.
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
    // A refusal made before the password is read — an unknown option, a duplicate
    // subject, a clearance outside the bands, a held lock — can close the pipe before
    // this write lands, and the write then fails with EPIPE. That is the command
    // refusing early, which is what those cases test, not the pipe failing.
    match child
        .stdin
        .take()
        .expect("stdin is piped")
        .write_all(stdin.as_bytes())
    {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => {}
        Err(e) => panic!("stdin accepts input: {e}"),
    }
    child.wait_with_output().expect("mg-admin exits")
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn init(dir: &Path) {
    let o = mg_admin(&["init", "--state-dir", &dir.display().to_string()], "");
    assert!(o.status.success(), "init: {}", stderr(&o));
}

fn add_user(dir: &Path, subject: &str, extra: &[&str], password: &str) -> Output {
    let dir = dir.display().to_string();
    let mut args = vec![
        "user",
        "add",
        "--state-dir",
        &dir,
        "--subject",
        subject,
        "--roles",
        "operator",
        "--clearance",
        "internal",
        "--purposes",
        "operations",
    ];
    args.extend_from_slice(extra);
    mg_admin(&args, &format!("{password}\n"))
}

#[test]
fn init_lays_out_a_state_directory_and_never_overwrites_one() {
    let dir = scratch("init");
    init(&dir);
    let state = StateDir::new(&dir);

    for path in [
        state.idp_keystore(),
        state.audit_keystore(),
        state.idp_trust_anchor(),
        state.audit_trust_anchor(),
        state.policy(),
        state.ontology(),
    ] {
        assert!(path.is_file(), "{} exists", path.display());
    }
    for (anchor, key_id) in [
        (state.idp_trust_anchor(), "midgard-idp"),
        (state.audit_trust_anchor(), "midgard-audit"),
    ] {
        let line = std::fs::read_to_string(&anchor).unwrap();
        assert!(
            line.starts_with(&format!("ML-DSA-65 {key_id} ")),
            "{}: {line}",
            anchor.display()
        );
    }
    let policy = parse_policy(&std::fs::read_to_string(state.policy()).unwrap())
        .expect("the starter policy loads");
    // Read, Apply and Approve, and ReadAudit on the ledger view. [VLD-ANB-MIDGARD-0031]
    assert_eq!(policy.rules().len(), 7);
    let ontology = parse_ontology(&std::fs::read_to_string(state.ontology()).unwrap())
        .expect("the starter ontology loads");
    assert!(ontology.object_types.is_empty());

    let again = mg_admin(&["init", "--state-dir", &dir.display().to_string()], "");
    assert_eq!(again.status.code(), Some(1), "{}", stderr(&again));
    assert!(stderr(&again).contains("not empty"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn user_add_enrols_and_refuses_what_it_should() {
    let dir = scratch("users");
    init(&dir);
    let dir_arg = dir.display().to_string();

    // Every principal gets a second factor, asked for or not. (AMN-CRY-005)
    // [AC-RF-IAM-1a]
    let plain = add_user(&dir, "alice", &[], PASSWORD);
    assert!(plain.status.success(), "{}", stderr(&plain));
    assert!(stdout(&plain).contains("enrolled 'alice'"));
    assert!(stdout(&plain).contains("otpauth://totp/Midgard:alice?secret="));

    let with_totp = add_user(&dir, "bob", &["--totp"], PASSWORD);
    assert!(with_totp.status.success(), "{}", stderr(&with_totp));
    assert!(stdout(&with_totp).contains("otpauth://totp/Midgard:bob?secret="));

    let duplicate = add_user(&dir, "alice", &[], PASSWORD);
    assert_eq!(duplicate.status.code(), Some(1));
    assert!(stderr(&duplicate).contains("already enrolled"));

    let short = add_user(&dir, "carol", &[], "short");
    assert_eq!(short.status.code(), Some(2));
    // A known-compromised password is refused (AMN-CRY-026), and so is a subject
    // outside the enrolment alphabet (AMN-CRY-045). [AC-RF-IAM-1e]
    let listed_password = add_user(&dir, "carol", &[], "Password1234");
    assert_eq!(listed_password.status.code(), Some(2));
    assert!(stderr(&listed_password).contains("known-compromised"));
    let reserved = add_user(&dir, "carol?secret=AAAA", &[], PASSWORD);
    assert_eq!(reserved.status.code(), Some(2));

    let bad_band = mg_admin(
        &[
            "user",
            "add",
            "--state-dir",
            &dir_arg,
            "--subject",
            "dave",
            "--roles",
            "operator",
            "--clearance",
            "top-secret",
            "--purposes",
            "operations",
        ],
        &format!("{PASSWORD}\n"),
    );
    assert_eq!(bad_band.status.code(), Some(2));

    let typo = mg_admin(
        &["user", "add", "--state-dir", &dir_arg, "--subjet", "erin"],
        &format!("{PASSWORD}\n"),
    );
    assert_eq!(typo.status.code(), Some(2));
    assert!(stderr(&typo).contains("unknown option"));

    let listed = mg_admin(&["user", "list", "--state-dir", &dir_arg], "");
    assert!(listed.status.success(), "{}", stderr(&listed));
    let text = stdout(&listed);
    assert!(text.starts_with("2 principal(s)"), "{text}");
    assert!(text.contains(
        "alice  roles=operator  clearance=internal  purposes=operations  second-factor=yes  \
         state=active"
    ));
    assert!(text.contains(
        "bob  roles=operator  clearance=internal  purposes=operations  second-factor=yes"
    ));

    // Exactly the two enrolments are in the governance ledger — none of the refused
    // attempts — and the chain verifies under the audit key.
    let state = StateDir::new(&dir);
    let audit = Keystore::read(
        &state.audit_keystore(),
        &RootWrap::Passphrase(&test_passphrase()),
    )
    .expect("audit keystore");
    let sealer = KmsSealer::new(Kms::new(fips_provider(), audit.trust_root()));
    let ledger = FileLedger::open(state.ledger(), Box::new(sealer), LedgerId(LEDGER_ID.into()))
        .expect("the ledger opens");
    let rows: Vec<(&str, &str, &str)> = ledger
        .entries()
        .iter()
        .map(|e| {
            (
                e.record.actor.0.as_str(),
                e.record.action.0.as_str(),
                e.record.resource.0.as_str(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            // A new ledger's first entry. (AMN-CRY-001) [RC-29]
            (
                "system",
                "STATE sealed records authenticated",
                "ledger:midgard-governance"
            ),
            ("mg-admin", "ENROLL principal", "principal:alice"),
            ("mg-admin", "ENROLL principal", "principal:bob"),
        ]
    );
    let audit_vk = audit.verifying_key.clone();
    let vk_for = move |alg: SigId| -> Option<VerifyingKey> {
        (alg == governance::GOV_SIG_ALG).then(|| audit_vk.clone())
    };
    verify_chain(
        ledger.entries(),
        &fips_provider(),
        &LedgerId(LEDGER_ID.into()),
        &vk_for,
    )
    .expect("the enrolment chain verifies");
    drop(ledger);

    // A held lock — a running gateway — refuses the write.
    let state = StateDir::new(&dir);
    std::fs::write(state.lock(), "http-gateway (pid 1)\n").unwrap();
    let locked = add_user(&dir, "frank", &[], PASSWORD);
    assert_eq!(locked.status.code(), Some(1));
    assert!(stderr(&locked).contains("in use"), "{}", stderr(&locked));
    std::fs::remove_file(state.lock()).unwrap();

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_principal_enrolled_by_mg_admin_logs_in_through_the_gateway() {
    let dir = scratch("login");
    init(&dir);
    let added = add_user(&dir, "alice", &[], PASSWORD);
    assert!(added.status.success(), "{}", stderr(&added));
    let uri = stdout(&added)
        .split_whitespace()
        .find(|w| w.starts_with("otpauth://"))
        .expect("a provisioning URI")
        .to_string();
    let totp = totp_of(&uri);

    // Open the directory the way a gateway serving this state directory does.
    let state = StateDir::new(&dir);
    let keystore = Keystore::read(
        &state.idp_keystore(),
        &RootWrap::Passphrase(&test_passphrase()),
    )
    .expect("issuer keystore");
    let sealer = KmsSealer::new(Kms::new(fips_provider(), keystore.trust_root()));
    let directory =
        DurableDirectory::open(state.directory(), Box::new(sealer)).expect("directory opens");

    let idp = Idp::generate("test-idp", &mut OsRng).expect("idp");
    let issuer_vk = idp.verifying_key().clone();
    let governance = Governance::new(
        DefaultPdp::new(http_gateway::dev_login_policy()),
        &mut OsRng,
    )
    .expect("governance");
    let gateway = SecuredGateway::new(fips_provider(), issuer_vk, governance, Vec::new())
        // The state directory's hasher, with the pepper init wrote. (AMN-CRY-026)
        .with_idp(
            idp,
            http_gateway::credentials::password_hasher(&state).expect("the pepper reads"),
        )
        .with_directory(directory);

    let now = 1_800_000_000;
    let login = |password: &str, code: Option<&str>| {
        let code = code.map_or(String::new(), |c| format!(r#","totp":"{c}""#));
        gateway
            .handle(
                &Request {
                    method: "POST".into(),
                    path: "/api/v1/login".into(),
                    query: String::new(),
                    body: format!(r#"{{"username":"alice","password":"{password}"{code}}}"#),
                    authorization: None,
                    origin: None,
                    forwarded_for: None,
                },
                now,
            )
            .status
    };
    // The second factor is required. (AMN-CRY-005)
    assert_eq!(login(PASSWORD, None), 401);
    assert_eq!(login("not the password", Some(&totp.code_at(now))), 401);
    assert_eq!(login(PASSWORD, Some(&totp.code_at(now))), 200);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn audit_checkpoint_adopts_a_ledger_written_before_checkpoints_and_is_safe_to_repeat() {
    let dir = scratch("checkpoint");
    init(&dir);
    let state = StateDir::new(&dir);
    assert!(state.ledger().exists(), "init creates the audit ledger");
    let checkpoint = audit_writer::checkpoint_path(&state.ledger());
    assert!(checkpoint.exists(), "...vouched for by a signed checkpoint");
    let o = add_user(&dir, "alice", &[], PASSWORD);
    assert!(o.status.success(), "user add: {}", stderr(&o));

    // A ledger from before checkpoints: the same entries, no checkpoint. Nothing
    // that appends to it opens it.
    std::fs::remove_file(&checkpoint).unwrap();
    let o = add_user(&dir, "bob", &[], PASSWORD);
    assert!(
        !o.status.success(),
        "a ledger without a checkpoint is refused"
    );

    let dir_arg = dir.display().to_string();
    let pin = state.audit_trust_anchor().display().to_string();
    let wrong = dir.join("wrong.pub");
    let other = Keystore::generate("other", governance::GOV_SIG_ALG, &mut OsRng).unwrap();
    std::fs::write(&wrong, other.export_verifying_key()).unwrap();
    let wrong = wrong.display().to_string();
    let adopt = |pin: &str| {
        mg_admin(
            &[
                "audit",
                "checkpoint",
                "--state-dir",
                &dir_arg,
                "--audit-pin",
                pin,
            ],
            "",
        )
    };

    // Under a key that is not the audit key, it is not adopted. [MG-SEC-05]
    let o = adopt(&wrong);
    assert!(!o.status.success(), "a wrong pin must not adopt the ledger");
    assert!(stderr(&o).contains("pinned audit key"), "{}", stderr(&o));
    assert!(!checkpoint.exists());

    // Under the pinned key, it is, once.
    let o = adopt(&pin);
    assert!(o.status.success(), "audit checkpoint: {}", stderr(&o));
    // The sealed-state record and alice's enrolment. (AMN-CRY-001) [MG-SEC-05]
    assert!(
        stdout(&o).contains("vouches for 2 entries"),
        "{}",
        stdout(&o)
    );
    // Running it again is safe: an already-checkpointed ledger is left alone.
    let o = adopt(&pin);
    assert!(o.status.success(), "audit checkpoint again: {}", stderr(&o));
    assert!(
        stdout(&o).contains("governance ledger already has a checkpoint"),
        "{}",
        stdout(&o)
    );

    let o = add_user(&dir, "bob", &[], PASSWORD);
    assert!(
        o.status.success(),
        "user add after adoption: {}",
        stderr(&o)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn init_and_audit_checkpoint_keep_a_checkpoint_mirror() {
    let root = scratch("mirror");
    let dir = root.join("state");
    let mirror = root.join("mirror");
    std::fs::create_dir_all(&mirror).unwrap();
    let dir_arg = dir.display().to_string();
    let mirror_arg = mirror.display().to_string();
    let mirrored = || {
        audit_writer::CheckpointMirror::latest(
            &audit_writer::FileCheckpointMirror::new(&mirror).unwrap(),
            &LedgerId(LEDGER_ID.into()),
        )
        .unwrap()
        .map(|c| c.count)
    };

    // A mirror directory that is not there is refused before anything is written.
    let missing = root.join("not-mounted").display().to_string();
    let o = mg_admin(
        &[
            "init",
            "--state-dir",
            &dir_arg,
            "--checkpoint-mirror",
            &missing,
        ],
        "",
    );
    assert!(!o.status.success(), "a missing mirror is refused");
    assert!(!dir.exists(), "{}", stderr(&o));

    // init mirrors the ledger's first, empty checkpoint. [MG-SEC-05]
    let o = mg_admin(
        &[
            "init",
            "--state-dir",
            &dir_arg,
            "--checkpoint-mirror",
            &mirror_arg,
        ],
        "",
    );
    assert!(o.status.success(), "init: {}", stderr(&o));
    // The ledger's first entry is the sealed-state record. (AMN-CRY-001)
    // [MG-SEC-05]
    assert_eq!(mirrored(), Some(1));
    // A second enclosure does not share the mirror.
    let other = root.join("other").display().to_string();
    let o = mg_admin(
        &[
            "init",
            "--state-dir",
            &other,
            "--checkpoint-mirror",
            &mirror_arg,
        ],
        "",
    );
    assert!(!o.status.success(), "a mirror already in use is refused");
    assert!(stderr(&o).contains("already holds"), "{}", stderr(&o));

    // `user add` writes the ledger without the mirror: the mirror falls behind,
    // which is not an error, and `audit checkpoint --checkpoint-mirror` catches it up.
    let o = add_user(&dir, "alice", &[], PASSWORD);
    assert!(o.status.success(), "user add: {}", stderr(&o));
    assert_eq!(mirrored(), Some(1));
    let pin = StateDir::new(&dir)
        .audit_trust_anchor()
        .display()
        .to_string();
    let reseed = || {
        mg_admin(
            &[
                "audit",
                "checkpoint",
                "--state-dir",
                &dir_arg,
                "--audit-pin",
                &pin,
                "--checkpoint-mirror",
                &mirror_arg,
            ],
            "",
        )
    };
    let o = reseed();
    assert!(o.status.success(), "audit checkpoint: {}", stderr(&o));
    assert!(
        stdout(&o).contains("vouches for 2 entries"),
        "{}",
        stdout(&o)
    );
    assert_eq!(mirrored(), Some(2));

    // A lost mirror is re-seeded the same way.
    std::fs::remove_dir_all(&mirror).unwrap();
    std::fs::create_dir_all(&mirror).unwrap();
    let o = reseed();
    assert!(o.status.success(), "re-seed: {}", stderr(&o));
    assert_eq!(mirrored(), Some(2));

    let _ = std::fs::remove_dir_all(&root);
}

/// The TOTP secret in an `otpauth://` URI (RFC 4648 base32, unpadded).
fn totp_of(uri: &str) -> TotpSecret {
    let encoded = uri
        .split(['?', '&'])
        .find_map(|part| part.strip_prefix("secret="))
        .expect("a secret parameter");
    let (mut bits, mut acc, mut out) = (0u32, 0u32, Vec::new());
    for c in encoded.chars() {
        let v = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"
            .find(c.to_ascii_uppercase())
            .expect("base32") as u32;
        acc = (acc << 5) | v;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    TotpSecret::new(out)
}
