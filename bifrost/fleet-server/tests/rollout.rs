//! A ringed rollout driven by `bifrost-fleet` and carried out by `bifrost-agent --apply`,
//! as real processes on real sockets, with real signed release artefacts. Each host
//! verifies and installs the release itself, from signed assignments; a canary that
//! passes promotes the next ring; a host whose health check fails switches itself back
//! and the rollout rolls every reached ring back; the state survives a restart; and the
//! kill switch, engaged and cleared under dual control, stops all work.
//! [RF-B-2] [RF-B-3] [AC-RF-B-2a] [AC-RF-B-2c] [AC-RF-B-3b] [AC-RF-B-3c] [AC-RF-B-3d]
#![cfg(feature = "backend-fips")]

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

use attest::keystore::test_support::test_passphrase;
use attest::{Keystore, KmsSigner, Provenance, ReproEntry, RootWrap};
use iam::{Idp, IDP_SIG_ALG};
use policy::Role;
use pq_mtls::{encode_anchor, encode_cert, ServiceId, WorkloadIdentity};
use pqc_agility::OsRng;
use service_runtime::json::{parse, Json};

const POLICY: &str = r#"{
  "version": 1,
  "rules": [
    { "id": "agent-channel", "role": "fleet-agent", "action": "OpenChannel",
      "resource": "*", "effect": "permit" },
    { "id": "agent-check-in", "role": "fleet-agent", "action": "CheckIn",
      "resource": "*", "effect": "permit" },
    { "id": "agent-fetch", "role": "fleet-agent", "action": "FetchAssignment",
      "resource": "*", "effect": "permit" },
    { "id": "operator-channel", "role": "fleet-operator", "action": "OpenChannel",
      "resource": "*", "effect": "permit" },
    { "id": "operator-read", "role": "fleet-operator", "action": "ReadFleet",
      "resource": "*", "effect": "permit" },
    { "id": "operator-rollout", "role": "fleet-operator", "action": "StartRollout",
      "resource": "*", "effect": "permit" },
    { "id": "operator-kill", "role": "fleet-operator", "action": "KillSwitch",
      "resource": "*", "effect": "permit" }
  ]
}"#;

const SBOM: &str = r#"{
  "bomFormat": "CycloneDX",
  "specVersion": "1.5",
  "version": 1,
  "components": [
    { "type": "library", "name": "fips204", "version": "0.4.6", "purl": "pkg:cargo/fips204@0.4.6" }
  ]
}"#;

fn scratch(tag: &str) -> PathBuf {
    let uniq = Box::into_raw(Box::new(0u8)) as usize;
    let dir = std::env::temp_dir().join(format!(
        "bifrost-rollout-e2e-{tag}-{}-{uniq}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// What `mg-admin mesh issue` writes, for `service` under `idp`.
fn issue(idp: &Idp, dir: &Path, service: &str, roles: &[&str]) {
    std::fs::create_dir_all(dir).unwrap();
    let key = Keystore::generate(service, IDP_SIG_ALG, &mut OsRng).unwrap();
    let audit = Keystore::generate(&format!("{service}-audit"), IDP_SIG_ALG, &mut OsRng).unwrap();
    let cert = idp
        .certify(
            &WorkloadIdentity {
                id: ServiceId(service.into()),
                roles: roles.iter().map(|r| Role(r.to_string())).collect(),
                sig_alg: IDP_SIG_ALG,
                verifying_key: key.verifying_key.clone(),
            },
            pq_mtls::CertTerms::new(
                1,
                0,
                u64::MAX,
                pq_mtls::Posture::at(policy::ClassificationLevel::TOP_SECRET),
            ),
        )
        .unwrap();
    let passphrase = test_passphrase();
    let wrap = RootWrap::Passphrase(&passphrase);
    key.write(&dir.join(format!("{service}.keystore")), &wrap, &mut OsRng)
        .unwrap();
    audit
        .write(
            &dir.join(format!("{service}.audit.keystore")),
            &wrap,
            &mut OsRng,
        )
        .unwrap();
    std::fs::write(dir.join(format!("{service}.cert")), encode_cert(&cert)).unwrap();
    std::fs::write(dir.join("mesh.anchor"), encode_anchor(&idp.trust_anchor())).unwrap();
    let crl = idp.sign_crl(1, 0, Default::default()).unwrap();
    std::fs::write(dir.join("mesh.crl"), pq_mtls::encode_crl(&crl)).unwrap();
}

/// Sign `name` (holding `bytes`) as a release into `dir`; returns its SHA-256 in hex.
fn release(dir: &Path, key: &Keystore, name: &str, bytes: &[u8]) -> String {
    let art = dir.join(name);
    std::fs::write(&art, bytes).unwrap();
    std::fs::write(attest::sbom::sbom_path(&art), SBOM).unwrap();
    let signer = KmsSigner::new(key.signing_root().unwrap());
    let provenance = Provenance {
        source_revision: "71e2a58".into(),
        toolchain_sha256: "ab".repeat(32),
        rustc_version: "rustc 1.82.0 (f6e511eec 2024-10-15)".into(),
        repro: vec![ReproEntry {
            package: "mg-sbom".into(),
            sha256: "cd".repeat(32),
        }],
    };
    attest::sign_artefact(&art, None, &signer, &provenance).unwrap();
    attest::hex::hex(&pqc_agility::sha256(bytes))
}

fn field(line: &str, key: &str) -> Option<String> {
    let start = line.find(&format!("\"{key}\":\""))? + key.len() + 4;
    let len = line[start..].find('"')?;
    Some(line[start..start + len].to_string())
}

struct Running(Child, String);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(identity: &Path, state: &Path) -> Running {
    let mut child = Command::new(env!("CARGO_BIN_EXE_bifrost-fleet"))
        .env(
            "MIDGARD_KEYSTORE_PASSPHRASE_FILE",
            attest::keystore::test_support::shared_test_passphrase_file(),
        )
        .args([
            "--identity-dir",
            &identity.display().to_string(),
            "--state-dir",
            &state.display().to_string(),
            "--bind",
            "127.0.0.1:0",
            "--health-bind",
            "127.0.0.1:0",
            "--rate-burst",
            "1000",
            "--rate-per-sec",
            "1000",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("bifrost-fleet starts");
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let serving = loop {
        match lines.next() {
            Some(Ok(line)) if line.contains("\"message\":\"serving\"") => break line,
            Some(_) => continue,
            None => {
                let mut stderr = String::new();
                child
                    .stderr
                    .take()
                    .unwrap()
                    .read_to_string(&mut stderr)
                    .unwrap();
                panic!("bifrost-fleet exited before serving: {stderr}");
            }
        }
    };
    std::thread::spawn(move || lines.for_each(drop));
    let mesh = field(&serving, "mesh").expect("mesh address");
    Running(child, mesh)
}

fn agent(clients: &Path, service: &str, addr: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_bifrost-agent"))
        .env(
            "MIDGARD_KEYSTORE_PASSPHRASE_FILE",
            attest::keystore::test_support::shared_test_passphrase_file(),
        )
        .args([
            "--identity-dir",
            &clients.display().to_string(),
            "--service",
            service,
            "--addr",
            addr,
        ])
        .args(args)
        .output()
        .expect("bifrost-agent runs")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

struct Site {
    clients: PathBuf,
    hosts: PathBuf,
    source: PathBuf,
    anchors: PathBuf,
}

impl Site {
    /// One `--apply` round for `host`, which reports `version` until it has installed
    /// something; `sick` gives it a health check that fails.
    fn apply(&self, addr: &str, host: &str, version: &str, sick: bool) -> Output {
        let root = self.hosts.join(host);
        let missing = self.hosts.join("no-such-health-check");
        let mut args = vec![
            "--apply".to_string(),
            "--channel".into(),
            "stable".into(),
            "--version".into(),
            version.into(),
            "--root".into(),
            root.display().to_string(),
            "--artefact-source".into(),
            self.source.display().to_string(),
            "--trust-anchor".into(),
            self.anchors.display().to_string(),
        ];
        if sick {
            args.push("--health-cmd".into());
            args.push(missing.display().to_string());
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        agent(&self.clients, host, addr, &args)
    }

    fn status(&self, addr: &str) -> Json {
        let out = agent(&self.clients, "ops-1", addr, &["--status"]);
        assert!(out.status.success(), "{}", text(&out.stderr));
        parse(text(&out.stdout).trim()).expect("the fleet is JSON")
    }

    fn operator(&self, who: &str, addr: &str, args: &[&str]) -> Output {
        agent(&self.clients, who, addr, args)
    }
}

fn running(site: &Site, host: &str) -> String {
    let state = std::fs::read_to_string(site.hosts.join(host).join("host.state")).unwrap();
    state
        .lines()
        .find_map(|l| l.strip_prefix("current "))
        .unwrap_or("")
        .to_string()
}

fn rollout(fleet: &Json, id: i64) -> &Json {
    match fleet.get("rollouts") {
        Some(Json::Arr(items)) => items
            .iter()
            .find(|r| r.get("id") == Some(&Json::Int(id)))
            .unwrap_or_else(|| panic!("no rollout {id} in {}", fleet.encode())),
        _ => panic!("no rollouts in {}", fleet.encode()),
    }
}

fn ok(out: &Output) -> String {
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        text(&out.stdout),
        text(&out.stderr)
    );
    text(&out.stdout)
}

fn refused(out: &Output) -> String {
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stdout));
    text(&out.stderr)
}

#[test]
fn a_ringed_rollout_installs_rolls_back_and_halts_on_real_hosts() {
    let root = scratch("e2e");
    let idp = Idp::generate("midgard-idp", &mut OsRng).unwrap();
    let server_identity = root.join("server");
    let clients = root.join("clients");
    let state = root.join("state");
    issue(&idp, &server_identity, "bifrost-fleet", &["fleet-manager"]);
    for host in ["host-a", "host-b", "host-c"] {
        issue(&idp, &clients, host, &["fleet-agent"]);
    }
    for ops in ["ops-1", "ops-2"] {
        issue(&idp, &clients, ops, &["fleet-operator"]);
    }
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("policy.json"), POLICY).unwrap();
    let channels = |v: &str| {
        std::fs::write(
            state.join("channels.json"),
            format!(r#"{{ "version": 1, "channels": {{ "stable": "{v}" }} }}"#),
        )
        .unwrap();
    };

    let source = root.join("releases");
    std::fs::create_dir_all(&source).unwrap();
    let key = Keystore::generate("midgard-release", kms::RELEASE_SIG_ALG, &mut OsRng).unwrap();
    let anchors = root.join("release.pub");
    std::fs::write(&anchors, key.export_verifying_key()).unwrap();
    let sha_10 = release(&source, &key, "app-1.0.0.tar", b"release 1.0.0");
    let sha_11 = release(&source, &key, "app-1.1.0.tar", b"release 1.1.0");
    let site = Site {
        clients,
        hosts: root.join("hosts"),
        source,
        anchors,
    };

    // --- 1.0.0 everywhere, in one broad ring -------------------------------------------
    channels("1.0.0");
    let server = start(&server_identity, &state);
    for host in ["host-a", "host-b", "host-c"] {
        let out = site.apply(&server.1, host, "0.9.0", false);
        assert!(ok(&out).contains("no assignment"), "{}", text(&out.stdout));
    }
    let start_10 = site.operator(
        "ops-1",
        &server.1,
        &[
            "--start-rollout",
            "stable",
            "--version",
            "1.0.0",
            "--artefact",
            "app-1.0.0.tar",
            "--sha256",
            &sha_10,
            "--max-in-flight",
            "1",
        ],
    );
    assert!(
        ok(&start_10).contains("rollout 0"),
        "{}",
        text(&start_10.stdout)
    );
    for host in ["host-a", "host-b", "host-c"] {
        let out = site.apply(&server.1, host, "0.9.0", false);
        assert!(
            ok(&out).contains("installed (0.9.0 -> 1.0.0)"),
            "{}",
            text(&out.stdout)
        );
        assert_eq!(running(&site, host), "1.0.0");
    }
    let fleet = site.status(&server.1);
    assert_eq!(rollout(&fleet, 0).str_field("state"), Some("completed"));
    assert_eq!(rollout(&fleet, 0).get("maxInFlight"), Some(&Json::Int(1)));
    assert_eq!(fleet.get("converged"), Some(&Json::Bool(true)));

    // --- restart, declare 1.1.0, roll it out canary first ------------------------------
    drop(server);
    // Where the lock cannot name a dead holder (only Linux records its start time),
    // the operator removes it after confirming nothing runs, as the refusal says.
    #[cfg(not(target_os = "linux"))]
    std::fs::remove_file(state.join("fleet.lock")).unwrap();
    channels("1.1.0");
    let server = start(&server_identity, &state);
    assert_eq!(
        rollout(&site.status(&server.1), 0).str_field("state"),
        Some("completed"),
        "the rollout survived the restart"
    );
    let start_11 = site.operator(
        "ops-1",
        &server.1,
        &[
            "--start-rollout",
            "stable",
            "--version",
            "1.1.0",
            "--artefact",
            "app-1.1.0.tar",
            "--sha256",
            &sha_11,
            "--rings",
            "1",
        ],
    );
    assert!(
        ok(&start_11).contains("rings 1+2"),
        "{}",
        text(&start_11.stdout)
    );

    // The broad ring waits for the canary.
    assert!(ok(&site.apply(&server.1, "host-b", "1.0.0", false)).contains("no assignment"));
    let canary = site.apply(&server.1, "host-a", "1.0.0", false);
    assert!(
        ok(&canary).contains("installed (1.0.0 -> 1.1.0)"),
        "{}",
        text(&canary.stdout)
    );
    assert_eq!(
        rollout(&site.status(&server.1), 1).get("ring"),
        Some(&Json::Int(1))
    );

    // host-b's health check fails: it switches itself back, and the rollout rolls back.
    let sick = site.apply(&server.1, "host-b", "1.0.0", true);
    assert!(
        refused(&sick).contains("rolled-back (1.0.0 -> 1.0.0)"),
        "{}",
        text(&sick.stderr)
    );
    assert_eq!(running(&site, "host-b"), "1.0.0");
    let fleet = site.status(&server.1);
    let r = rollout(&fleet, 1);
    assert_eq!(r.str_field("state"), Some("rolled-back"));
    assert_eq!(r.str_field("failedInstall"), Some("host-b"));

    // The promoted canary is told to go back, and does, from the release it holds.
    let back = site.apply(&server.1, "host-a", "1.0.0", false);
    assert!(
        ok(&back).contains("installed (1.1.0 -> 1.0.0)"),
        "{}",
        text(&back.stdout)
    );
    assert_eq!(running(&site, "host-a"), "1.0.0");
    // host-c was never reached.
    assert!(ok(&site.apply(&server.1, "host-c", "1.0.0", false)).contains("no assignment"));
    assert_eq!(running(&site, "host-c"), "1.0.0");

    // --- the kill switch, under dual control --------------------------------------------
    let engage = |who: &str, reason: &str| {
        site.operator(
            who,
            &server.1,
            &["--kill-switch", "engage", "--reason", reason],
        )
    };
    assert!(ok(&engage("ops-1", "incident 42")).contains("a different operator must approve"));
    assert!(refused(&engage("ops-1", "incident 42")).contains("a different operator"));
    assert!(ok(&engage("ops-2", "")).contains("engaged (requested by ops-1, approved by ops-2)"));
    let fleet = site.status(&server.1);
    let switch = fleet.get("killSwitch").unwrap();
    assert_eq!(switch.get("engaged"), Some(&Json::Bool(true)));
    assert_eq!(switch.str_field("reason"), Some("incident 42"));

    // Nothing starts and nothing is handed out while it is engaged.
    let blocked = site.operator(
        "ops-1",
        &server.1,
        &[
            "--start-rollout",
            "stable",
            "--version",
            "1.1.0",
            "--artefact",
            "app-1.1.0.tar",
            "--sha256",
            &sha_11,
        ],
    );
    assert!(refused(&blocked).contains("the kill switch is engaged"));

    let clear = |who: &str| site.operator(who, &server.1, &["--kill-switch", "clear"]);
    assert!(ok(&clear("ops-2")).contains("a different operator must approve"));
    assert!(ok(&clear("ops-1")).contains("clear (requested by ops-2, approved by ops-1)"));
    let fleet = site.status(&server.1);
    assert_eq!(
        fleet.get("killSwitch").unwrap().get("engaged"),
        Some(&Json::Bool(false))
    );
    let _ = std::fs::remove_dir_all(&root);
}
