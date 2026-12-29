//! `bifrost-fleet` and `bifrost-agent` end to end, as real processes on real sockets:
//! agents check in over PQ-mTLS and every request is audited; an agent reporting for
//! another installation, an agent reading the fleet and an operator checking in are
//! refused; the operator sees each installation's version and liveness, the drift and
//! convergence; and after a hard kill the service recovers its check-ins and ledger.
//! A check-in on an unconfigured channel, or on another channel than the
//! installation registered on, is refused and audited until an operator moves it; and
//! one identity checking in in a burst is throttled while others are served.
//! The gateway relays a signed-in user's read of the fleet, and nothing else, by that
//! user's own permission; a peer policy does not permit to relay is refused.
//! [FR-B-3] [RC-12] [RC-17] [NFR-SEC-1] [VLD-ANB-MIDGARD-0042]
#![cfg(feature = "backend-fips")]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

use attest::keystore::test_support::test_passphrase;
use attest::Keystore;
use attest::RootWrap;
use iam::{Idp, IDP_SIG_ALG};
use policy::Role;
use pq_mtls::{encode_anchor, encode_cert, ServiceId, WorkloadIdentity};
use pqc_agility::OsRng;
use service_runtime::json::{parse, Json};
use service_runtime::ServiceIdentity;

const POLICY: &str = r#"{
  "version": 1,
  "rules": [
    { "id": "agent-channel", "role": "fleet-agent", "action": "OpenChannel",
      "resource": "*", "effect": "permit" },
    { "id": "agent-check-in", "role": "fleet-agent", "action": "CheckIn",
      "resource": "*", "effect": "permit" },
    { "id": "operator-channel", "role": "fleet-operator", "action": "OpenChannel",
      "resource": "*", "effect": "permit" },
    { "id": "operator-read", "role": "fleet-operator", "action": "ReadFleet",
      "resource": "*", "effect": "permit" },
    { "id": "operator-set-channel", "role": "fleet-operator", "action": "SetChannel",
      "resource": "*", "effect": "permit" },
    { "id": "gateway-channel", "role": "fabric-gateway", "action": "OpenChannel",
      "resource": "*", "effect": "permit" },
    { "id": "gateway-relay", "role": "fabric-gateway", "action": "Relay",
      "resource": "*", "effect": "permit" },
    { "id": "console-read", "role": "operator", "action": "ReadFleet",
      "resource": "*", "effect": "permit" }
  ]
}"#;

const CHANNELS: &str = r#"{ "version": 1, "channels": { "stable": "1.5.0", "canary": "1.6.0" } }"#;

fn scratch(tag: &str) -> PathBuf {
    let uniq = Box::into_raw(Box::new(0u8)) as usize;
    let dir = std::env::temp_dir().join(format!(
        "bifrost-fleet-server-{tag}-{}-{uniq}",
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
    key.write(
        &dir.join(format!("{service}.keystore")),
        &RootWrap::Passphrase(&test_passphrase()),
        &mut OsRng,
    )
    .unwrap();
    audit
        .write(
            &dir.join(format!("{service}.audit.keystore")),
            &RootWrap::Passphrase(&test_passphrase()),
            &mut OsRng,
        )
        .unwrap();
    std::fs::write(dir.join(format!("{service}.cert")), encode_cert(&cert)).unwrap();
    std::fs::write(dir.join("mesh.anchor"), encode_anchor(&idp.trust_anchor())).unwrap();
    let crl = idp.sign_crl(1, 0, Default::default()).unwrap();
    std::fs::write(dir.join("mesh.crl"), pq_mtls::encode_crl(&crl)).unwrap();
}

/// A field of a JSON log line (the sink writes every field as a string).
fn field(line: &str, key: &str) -> Option<String> {
    let start = line.find(&format!("\"{key}\":\""))? + key.len() + 4;
    let len = line[start..].find('"')?;
    Some(line[start..start + len].to_string())
}

struct Running {
    child: Child,
    mesh: String,
    health: String,
    recovered: String,
    installations: String,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start(identity: &Path, state: &Path) -> Running {
    start_with(identity, state, &[])
}

fn start_with(identity: &Path, state: &Path, more: &[&str]) -> Running {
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
        ])
        .args(more)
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
    Running {
        child,
        mesh: field(&serving, "mesh").expect("mesh address"),
        health: field(&serving, "health").expect("health address"),
        recovered: field(&serving, "recovered_audit_entries").expect("recovered count"),
        installations: field(&serving, "installations").expect("installation count"),
    }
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

fn fleet_status(clients: &Path, addr: &str) -> Json {
    let out = agent(clients, "ops-console", addr, &["--status"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    parse(text(&out.stdout).trim()).expect("the fleet is JSON")
}

fn installation<'a>(fleet: &'a Json, id: &str) -> &'a Json {
    match fleet.get("installations") {
        Some(Json::Arr(items)) => items
            .iter()
            .find(|i| i.str_field("id") == Some(id))
            .unwrap_or_else(|| panic!("{id} is not in {}", fleet.encode())),
        _ => panic!("no installations in {}", fleet.encode()),
    }
}

fn get(addr: &str, path: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).unwrap();
    write!(stream, "GET {path} HTTP/1.1\r\nHost: probe\r\n\r\n").unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let status = response
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap();
    (status, response)
}

#[test]
fn agents_check_in_operators_read_the_fleet_and_it_survives_a_restart() {
    let root = scratch("e2e");
    let idp = Idp::generate("midgard-idp", &mut OsRng).unwrap();
    let server_identity = root.join("server");
    let clients = root.join("clients");
    let state = root.join("state");
    issue(&idp, &server_identity, "bifrost-fleet", &["fleet-manager"]);
    issue(&idp, &clients, "host-a", &["fleet-agent"]);
    issue(&idp, &clients, "host-b", &["fleet-agent"]);
    issue(&idp, &clients, "host-c", &["fleet-agent"]);
    issue(&idp, &clients, "ops-console", &["fleet-operator"]);
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("policy.json"), POLICY).unwrap();
    std::fs::write(state.join("channels.json"), CHANNELS).unwrap();

    let server = start(&server_identity, &state);
    assert_eq!(server.recovered, "0");
    assert_eq!(get(&server.health, "/readyz").0, 200);

    let a = agent(
        &clients,
        "host-a",
        &server.mesh,
        &["--channel", "stable", "--version", "1.4.0"],
    );
    assert!(a.status.success(), "{}", text(&a.stderr));
    assert!(
        text(&a.stdout).contains("recorded at audit sequence 0"),
        "{}",
        text(&a.stdout)
    );
    let b = agent(
        &clients,
        "host-b",
        &server.mesh,
        &["--channel", "stable", "--version", "1.5.0", "--unhealthy"],
    );
    assert!(b.status.success(), "{}", text(&b.stderr));

    let impersonation = agent(
        &clients,
        "host-b",
        &server.mesh,
        &[
            "--channel",
            "stable",
            "--version",
            "1.5.0",
            "--install-id",
            "host-a",
        ],
    );
    assert_eq!(impersonation.status.code(), Some(1));
    assert!(
        text(&impersonation.stderr).contains("only for its own installation"),
        "{}",
        text(&impersonation.stderr)
    );
    // [VLD-ANB-MIDGARD-0042] [AC-45.2] A channel the fleet does not serve is refused,
    // and the refusal is audited (counted in the recovered ledger below).
    let unconfigured = agent(
        &clients,
        "host-a",
        &server.mesh,
        &["--channel", "edge", "--version", "1.5.0"],
    );
    assert_eq!(unconfigured.status.code(), Some(1));
    assert!(
        text(&unconfigured.stderr).contains("denied: the check-in names a channel"),
        "{}",
        text(&unconfigured.stderr)
    );
    let agent_read = agent(&clients, "host-a", &server.mesh, &["--status"]);
    assert_eq!(
        agent_read.status.code(),
        Some(1),
        "an agent cannot read the fleet"
    );
    assert!(text(&agent_read.stderr).contains("denied"));
    let operator_check_in = agent(
        &clients,
        "ops-console",
        &server.mesh,
        &["--channel", "stable", "--version", "1.5.0"],
    );
    assert_eq!(
        operator_check_in.status.code(),
        Some(1),
        "an operator is not an agent"
    );

    let fleet = fleet_status(&clients, &server.mesh);
    let host_a = installation(&fleet, "host-a");
    assert_eq!(host_a.str_field("version"), Some("1.4.0"));
    assert_eq!(host_a.str_field("status"), Some("live"));
    assert_eq!(
        installation(&fleet, "host-b").str_field("status"),
        Some("unhealthy")
    );
    match fleet.get("drift") {
        Some(Json::Arr(drift)) => {
            assert_eq!(drift.len(), 1, "{}", fleet.encode());
            assert_eq!(drift[0].str_field("installId"), Some("host-a"));
            assert_eq!(drift[0].str_field("to"), Some("1.5.0"));
        }
        _ => panic!("no drift in {}", fleet.encode()),
    }
    assert_eq!(fleet.get("converged"), Some(&Json::Bool(false)));
    let (_, metrics) = get(&server.health, "/metrics");
    assert!(metrics.contains("fleet_requests_total{"), "{metrics}");
    assert!(metrics.contains("outcome=\"denied\""), "{metrics}");

    // A hard kill. Audited so far: two check-ins, the impersonation (its decision and
    // its refusal), the unconfigured channel (its decision and its refusal), the
    // agent's read, the operator's check-in and the operator's read.
    drop(server);
    let server = start(&server_identity, &state);
    assert_eq!(server.recovered, "9");
    assert_eq!(server.installations, "2");
    let fleet = fleet_status(&clients, &server.mesh);
    assert_eq!(
        installation(&fleet, "host-b").str_field("status"),
        Some("unhealthy"),
        "check-ins, not just installations, are recovered"
    );

    let upgraded = agent(
        &clients,
        "host-a",
        &server.mesh,
        &["--channel", "stable", "--version", "1.5.0"],
    );
    assert!(upgraded.status.success(), "{}", text(&upgraded.stderr));
    assert!(text(&upgraded.stdout).contains("recorded at audit sequence 10"));
    let fleet = fleet_status(&clients, &server.mesh);
    assert_eq!(fleet.get("converged"), Some(&Json::Bool(true)));

    // [VLD-ANB-MIDGARD-0042] [AC-45.2] host-b registered on stable: a report on canary
    // (configured) is refused and audited, and host-b stays on stable.
    let mismatch = agent(
        &clients,
        "host-b",
        &server.mesh,
        &["--channel", "canary", "--version", "1.6.0"],
    );
    assert_eq!(mismatch.status.code(), Some(1));
    assert!(
        text(&mismatch.stderr).contains("only on the channel it is registered on"),
        "{}",
        text(&mismatch.stderr)
    );
    // An agent cannot move an installation; the operator can.
    let agent_move = agent(
        &clients,
        "host-a",
        &server.mesh,
        &["--set-channel", "host-b", "--channel", "canary"],
    );
    assert_eq!(agent_move.status.code(), Some(1));
    assert!(text(&agent_move.stderr).contains("denied"));
    let moved = agent(
        &clients,
        "ops-console",
        &server.mesh,
        &["--set-channel", "host-b", "--channel", "canary"],
    );
    assert!(moved.status.success(), "{}", text(&moved.stderr));
    assert!(text(&moved.stdout).contains("host-b moved to canary"));
    let on_canary = agent(
        &clients,
        "host-b",
        &server.mesh,
        &["--channel", "canary", "--version", "1.6.0"],
    );
    assert!(on_canary.status.success(), "{}", text(&on_canary.stderr));

    // [VLD-ANB-MIDGARD-0042] [AC-45.5] host-c checks in 20 times at once. The fleet's
    // default limit is a burst of 10 per identity, refilled at one every 10 s, so at
    // most 10 are served (each call spends at least one); the rest are dropped by the
    // gateway before the service sees them.
    let burst: Vec<_> = (0..20)
        .map(|_| {
            let clients = clients.clone();
            let mesh = server.mesh.clone();
            std::thread::spawn(move || {
                agent(
                    &clients,
                    "host-c",
                    &mesh,
                    &["--channel", "stable", "--version", "1.5.0"],
                )
                .status
                .success()
            })
        })
        .collect();
    let served = burst
        .into_iter()
        .map(|t| t.join().unwrap())
        .filter(|ok| *ok)
        .count();
    assert!(served >= 1, "the first of the burst is served");
    assert!(
        served <= 10,
        "{served} of 20 served: the burst is throttled"
    );
    // Another agent, at its normal rate, is served meanwhile.
    let other = agent(
        &clients,
        "host-b",
        &server.mesh,
        &["--channel", "canary", "--version", "1.6.0"],
    );
    assert!(other.status.success(), "{}", text(&other.stderr));
    // The operator still sees the right fleet: host-b on canary, nothing drifted.
    let fleet = fleet_status(&clients, &server.mesh);
    assert_eq!(
        installation(&fleet, "host-b").str_field("channel"),
        Some("canary")
    );
    assert_eq!(
        installation(&fleet, "host-c").str_field("version"),
        Some("1.5.0")
    );
    assert_eq!(fleet.get("drift"), Some(&Json::Arr(vec![])));
    assert_eq!(fleet.get("converged"), Some(&Json::Bool(true)));

    drop(server);
    let _ = std::fs::remove_dir_all(&root);
}

/// The Bifrost console's read: relayed by the gateway for a user, decided by that user's
/// roles, and on the ledger as theirs. A peer that may not relay cannot, nor can anything
/// but a read be relayed. The gateway reads for many people, so it is not held to one
/// installation's rate. [RC-37] [NFR-SEC-1] [AC-M-4]
#[test]
fn the_gateway_relays_a_users_read_of_the_fleet_and_nothing_else() {
    const FLEET: &str = "fleet-management";
    let root = scratch("relay");
    let idp = Idp::generate("midgard-idp", &mut OsRng).unwrap();
    let server_identity = root.join("server");
    let clients = root.join("clients");
    let state = root.join("state");
    issue(&idp, &server_identity, "bifrost-fleet", &["fleet-manager"]);
    issue(&idp, &clients, "http-gateway", &["fabric-gateway"]);
    issue(&idp, &clients, "host-a", &["fleet-agent"]);
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("policy.json"), POLICY).unwrap();
    std::fs::write(state.join("channels.json"), CHANNELS).unwrap();
    let server = start(&server_identity, &state);

    let checked_in = agent(
        &clients,
        "host-a",
        &server.mesh,
        &["--channel", "stable", "--version", "1.4.0"],
    );
    assert!(checked_in.status.success(), "{}", text(&checked_in.stderr));

    let passphrase = test_passphrase();
    let wrap = RootWrap::Passphrase(&passphrase);
    let peer = |name| ServiceIdentity::load(&clients, name, &wrap).unwrap();
    let relay = |peer: &ServiceIdentity, role: &str, method: &str| {
        let envelope = format!(
            r#"{{"user":{{"subject":"olive","roles":["{role}"],"clearance":"open"}},"method":"{method}","payload":""}}"#
        );
        let answer = service_runtime::client::call_cleared(
            peer,
            &server.mesh,
            "bifrost-fleet",
            FLEET,
            "Relay",
            envelope.as_bytes(),
        )
        .unwrap();
        (answer[0], text(&answer[1..]))
    };
    let gateway = peer("http-gateway");

    let (code, body) = relay(&gateway, "operator", "FleetStatus");
    assert_eq!(code, 0, "{body}");
    let fleet = parse(&body).unwrap();
    assert_eq!(
        installation(&fleet, "host-a").str_field("version"),
        Some("1.4.0")
    );
    assert!(matches!(fleet.get("now"), Some(Json::Int(n)) if *n > 1_700_000_000));
    assert!(matches!(fleet.get("staleAfter"), Some(Json::Int(n)) if *n > 0));

    assert_eq!(
        relay(&gateway, "approver", "FleetStatus").0,
        1,
        "the user may not"
    );
    assert_eq!(relay(&gateway, "fleet-operator", "KillSwitch").0, 2);
    assert_eq!(relay(&gateway, "fleet-operator", "SetChannel").0, 2);
    assert_eq!(
        relay(&peer("host-a"), "operator", "FleetStatus").0,
        1,
        "no relay"
    );

    // More, at once, than one installation is allowed.
    for _ in 0..15 {
        assert_eq!(relay(&gateway, "operator", "FleetStatus").0, 0);
    }

    drop(server);
    let ledger = ServiceIdentity::load(&server_identity, "bifrost-fleet", &wrap)
        .unwrap()
        .audit_writer(state.join("fleet.ledger"), "bifrost-fleet-audit")
        .unwrap();
    let rows: Vec<(String, String, Option<String>)> = ledger
        .entries()
        .iter()
        .map(|e| {
            let r = &e.record;
            (
                r.actor.0.clone(),
                r.action.0.clone(),
                r.context.source.clone(),
            )
        })
        .collect();
    let row = |actor: &str, action: &str, source: Option<&str>| {
        (
            actor.to_string(),
            action.to_string(),
            source.map(String::from),
        )
    };
    let by = Some("relay:http-gateway");
    assert_eq!(
        rows[1..6],
        [
            row("user:olive", "PERMIT ReadFleet", by),
            row("user:olive", "DENY ReadFleet", by),
            row("http-gateway", "Relay: MALFORMED", None),
            row("http-gateway", "Relay: MALFORMED", None),
            row("host-a", "DENY Relay", None),
        ]
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// A fleet whose policy file an earlier release wrote. Started with the update named, the
/// service adds the console's rules to the file itself and serves them, with a row in its
/// ledger. A rule removed afterwards is not brought back. [NFR-SEC-2] [RC-37]
#[test]
fn a_named_policy_update_lets_the_console_read_an_older_fleet() {
    const OLD: &str = r#"{ "version": 1, "rules": [
        { "id": "agent-channel", "role": "fleet-agent", "action": "OpenChannel",
          "resource": "*", "effect": "permit" } ] }"#;
    let root = scratch("policy-update");
    let idp = Idp::generate("midgard-idp", &mut OsRng).unwrap();
    let (server_identity, clients, state) = (
        root.join("server"),
        root.join("clients"),
        root.join("state"),
    );
    issue(&idp, &server_identity, "bifrost-fleet", &["fleet-manager"]);
    issue(&idp, &clients, "http-gateway", &["fabric-gateway"]);
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("policy.json"), OLD).unwrap();
    std::fs::write(state.join("channels.json"), CHANNELS).unwrap();
    let passphrase = test_passphrase();
    let wrap = RootWrap::Passphrase(&passphrase);
    let gateway = ServiceIdentity::load(&clients, "http-gateway", &wrap).unwrap();
    // The outcome byte of a relayed read, or none when the channel does not open.
    let read = |server: &Running| {
        service_runtime::client::call_cleared(
            &gateway,
            &server.mesh,
            "bifrost-fleet",
            "fleet-management",
            "Relay",
            br#"{"user":{"subject":"olive","roles":["operator"],"clearance":"open"},"method":"FleetStatus","payload":""}"#,
        )
        .ok()
        .map(|answer| answer[0])
    };
    let update = ["--policy-updates", "breakglass-alerts,bifrost-console"];

    assert_eq!(read(&start(&server_identity, &state)), None, "not named");
    assert_eq!(
        std::fs::read_to_string(state.join("policy.json")).unwrap(),
        OLD
    );

    assert_eq!(
        read(&start_with(&server_identity, &state, &update)),
        Some(0)
    );
    let updated = std::fs::read_to_string(state.join("policy.json")).unwrap();
    assert!(updated.contains("console-operator-read"), "{updated}");

    let without: Vec<&str> = updated
        .lines()
        .filter(|l| !l.contains("console-operator-read"))
        .collect();
    std::fs::write(state.join("policy.json"), without.join("\n")).unwrap();
    assert_eq!(
        read(&start_with(&server_identity, &state, &update)),
        Some(1),
        "removed, and it stays removed"
    );

    let ledger = ServiceIdentity::load(&server_identity, "bifrost-fleet", &wrap)
        .unwrap()
        .audit_writer(state.join("fleet.ledger"), "bifrost-fleet-audit")
        .unwrap();
    let made = ledger
        .entries()
        .iter()
        .filter(|e| e.record.action.0 == "UPDATE policy: bifrost-console")
        .count();
    assert_eq!(made, 1);
    let _ = std::fs::remove_dir_all(&root);
}
