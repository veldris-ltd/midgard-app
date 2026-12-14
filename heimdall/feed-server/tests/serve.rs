//! `heimdall-feed` and `heimdall-source` end to end, as real processes on real sockets:
//! certified sources submit signed observations that fuse into one tracked entity; an
//! observation for another feed, one signed with an uncertified key, a submission by
//! an analyst and a read by a source are all refused and audited; the analyst reads
//! the fused picture; and after a hard kill the sealed picture and the ledger are
//! recovered and fusion continues on the recovered tracks. The analyst reads the
//! picture in pages, and a source bursting past its rate limit is throttled while
//! another is served. The same signed observation submitted in two requests is
//! admitted once, also after a restart. Each feed's observations carry its declared
//! marking, and an analyst reads only the entities their certified clearance
//! dominates, also after a restart raises a picture sealed before the markings.
//! [FR-H-1] [FR-H-3] [NFR-PQ-3] [RC-13] [NFR-SEC-1] [VLD-ANB-MIDGARD-0017] [AC-59.5]
//! [NFR-SEC-2]
#![cfg(feature = "backend-fips")]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

use attest::keystore::test_support::test_passphrase;
use attest::Keystore;
use attest::RootWrap;
use heimdall_feed_gateway::{encode_signed_observation, sign_observation};
use heimdall_feed_server::{outcome, INGEST};
use heimdall_picture::{FeedId, Observation};
use iam::{Idp, IDP_SIG_ALG};
use policy::Role;
use pq_mtls::{encode_anchor, encode_cert, ServiceId, WorkloadIdentity};
use pqc_agility::backend::fips::FipsSig;
use pqc_agility::{OsRng, SignatureScheme};
use service_runtime::json::{parse, Json};
use service_runtime::{client, ServiceIdentity};

const POLICY: &str = r#"{
  "version": 1,
  "rules": [
    { "id": "source-channel", "role": "feed-source", "action": "OpenChannel",
      "resource": "*", "effect": "permit" },
    { "id": "source-ingest", "role": "feed-source", "action": "Ingest",
      "resource": "*", "effect": "permit" },
    { "id": "analyst-channel", "role": "picture-reader", "action": "OpenChannel",
      "resource": "*", "effect": "permit" },
    { "id": "analyst-read", "role": "picture-reader", "action": "ReadPicture",
      "resource": "*", "effect": "permit" }
  ]
}"#;

const PURPOSE: &str = "situational-awareness";

fn scratch(tag: &str) -> PathBuf {
    let uniq = Box::into_raw(Box::new(0u8)) as usize;
    let dir = std::env::temp_dir().join(format!(
        "heimdall-feed-server-{tag}-{}-{uniq}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// What `mg-admin mesh issue` writes, for `service` under `idp`, certified top secret
/// with no compartments.
fn issue(idp: &Idp, dir: &Path, service: &str, roles: &[&str]) {
    issue_at(
        idp,
        dir,
        service,
        roles,
        pq_mtls::Posture::at(policy::ClassificationLevel::TOP_SECRET),
    );
}

/// What `mg-admin mesh issue` writes, for `service` under `idp`, certified at
/// `posture`.
fn issue_at(idp: &Idp, dir: &Path, service: &str, roles: &[&str], posture: pq_mtls::Posture) {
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
            pq_mtls::CertTerms::new(1, 0, u64::MAX, posture),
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
    entities: String,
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

fn start_with(identity: &Path, state: &Path, extra: &[&str]) -> Running {
    let mut child = Command::new(env!("CARGO_BIN_EXE_heimdall-feed"))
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
            // The observations below are dated in logical time (100, 110, ...), so the
            // window behind the server's clock is opened all the way; the window itself
            // is proved in tests/ingest_window.rs. [VLD-ANB-MIDGARD-0015]
            "--max-observation-age",
            &u64::MAX.to_string(),
        ])
        .args(extra)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("heimdall-feed starts");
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
                panic!("heimdall-feed exited before serving: {stderr}");
            }
        }
    };
    std::thread::spawn(move || lines.for_each(drop));
    Running {
        child,
        mesh: field(&serving, "mesh").expect("mesh address"),
        health: field(&serving, "health").expect("health address"),
        recovered: field(&serving, "recovered_audit_entries").expect("recovered count"),
        entities: field(&serving, "entities").expect("entity count"),
    }
}

fn source(dir: &Path, service: &str, addr: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_heimdall-source"))
        .env(
            "MIDGARD_KEYSTORE_PASSPHRASE_FILE",
            attest::keystore::test_support::shared_test_passphrase_file(),
        )
        .args([
            "--identity-dir",
            &dir.display().to_string(),
            "--service",
            service,
            "--addr",
            addr,
        ])
        .args(args)
        .output()
        .expect("heimdall-source runs")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The whole picture, as the analyst reads it: one page of at most `--page-size`
/// entities at a time, joined by `heimdall-source`.
fn picture(dir: &Path, addr: &str) -> Json {
    picture_as(dir, "analyst", addr)
}

/// The whole picture, as `reader` reads it.
fn picture_as(dir: &Path, reader: &str, addr: &str) -> Json {
    let out = source(dir, reader, addr, &["--picture", "--page-size", "1"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    parse(text(&out.stdout).trim()).expect("the picture is JSON")
}

fn entity<'a>(picture: &'a Json, id: &str) -> &'a Json {
    match picture.get("entities") {
        Some(Json::Arr(items)) => items
            .iter()
            .find(|e| e.str_field("id") == Some(id))
            .unwrap_or_else(|| panic!("{id} is not in {}", picture.encode())),
        _ => panic!("no entities in {}", picture.encode()),
    }
}

fn get(addr: &str, path: &str) -> u16 {
    let mut stream = TcpStream::connect(addr).unwrap();
    write!(stream, "GET {path} HTTP/1.1\r\nHost: probe\r\n\r\n").unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap()
}

#[test]
fn sources_feed_the_picture_analysts_read_it_and_it_survives_a_restart() {
    let root = scratch("e2e");
    let idp = Idp::generate("midgard-idp", &mut OsRng).unwrap();
    let server_identity = root.join("server");
    let clients = root.join("clients");
    let state = root.join("state");
    issue(&idp, &server_identity, "heimdall-feed", &["feed-gateway"]);
    issue(&idp, &clients, "radar-1", &["feed-source"]);
    issue(&idp, &clients, "radar-2", &["feed-source"]);
    issue(&idp, &clients, "analyst", &["picture-reader"]);
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("policy.json"), POLICY).unwrap();

    let server = start(&server_identity, &state);
    assert_eq!(server.recovered, "0");
    assert_eq!(get(&server.health, "/readyz"), 200);

    let observe = |service: &str, at: &str, attrs: &str, extra: &[&str]| {
        let mut args = vec![
            "--kind",
            "air-track",
            "--entity",
            "AC-1",
            "--observed-at",
            at,
            "--attrs",
            attrs,
        ];
        args.extend_from_slice(extra);
        source(&clients, service, &server.mesh, &args)
    };

    let first = observe("radar-1", "100", "speed=420,callsign=ALPHA1", &[]);
    assert!(first.status.success(), "{}", text(&first.stderr));
    assert!(
        text(&first.stdout).contains("fused into entity AC-1 at audit sequence 0"),
        "{}",
        text(&first.stdout)
    );
    let second = observe("radar-2", "110", "speed=430", &[]);
    assert!(second.status.success(), "{}", text(&second.stderr));

    let impersonation = observe("radar-2", "111", "speed=999", &["--feed-id", "radar-1"]);
    assert_eq!(impersonation.status.code(), Some(1));
    assert!(
        text(&impersonation.stderr).contains("only its own feed"),
        "{}",
        text(&impersonation.stderr)
    );

    // Signed by a key no certificate binds, sent over radar-1's own channel.
    let (_, rogue_key) = FipsSig::new(IDP_SIG_ALG).keypair(&mut OsRng).unwrap();
    let forged = sign_observation(
        &FipsSig::new(IDP_SIG_ALG),
        &rogue_key,
        Observation::new("forged", FeedId("radar-1".into()), "air-track", "AC-1", 112)
            .with_sequence(1),
    )
    .unwrap();
    let radar_1 = ServiceIdentity::load(
        &clients,
        "radar-1",
        &RootWrap::Passphrase(&test_passphrase()),
    )
    .unwrap();
    let response = client::call(
        &radar_1,
        &server.mesh,
        "heimdall-feed",
        PURPOSE,
        INGEST,
        &encode_signed_observation(&forged),
    )
    .unwrap();
    assert_eq!(response[0], outcome::DENIED);
    assert!(
        text(&response[1..]).contains("rejected"),
        "{}",
        text(&response[1..])
    );

    let analyst_ingest = observe("analyst", "113", "speed=1", &[]);
    assert_eq!(
        analyst_ingest.status.code(),
        Some(1),
        "an analyst is not a source"
    );
    let source_read = source(&clients, "radar-1", &server.mesh, &["--picture"]);
    assert_eq!(
        source_read.status.code(),
        Some(1),
        "a source cannot read the picture"
    );

    let fused = picture(&clients, &server.mesh);
    let ac_1 = entity(&fused, "AC-1");
    assert_eq!(
        ac_1.get("observations"),
        Some(&Json::Int(2)),
        "{}",
        fused.encode()
    );
    assert_eq!(ac_1.get("lastSeen"), Some(&Json::Int(110)));
    assert_eq!(
        ac_1.get("sources"),
        Some(&Json::Arr(vec![Json::s("radar-1"), Json::s("radar-2")]))
    );
    let attributes = ac_1.get("attributes").expect("attributes");
    assert_eq!(attributes.get("speed"), Some(&Json::Int(430)));

    // A hard kill. Audited so far: two submissions, the impersonation and the forgery
    // (each a decision and a refusal), the analyst's submission, the source's read and
    // the analyst's read.
    drop(server);
    let server = start(&server_identity, &state);
    assert_eq!(server.recovered, "9");
    assert_eq!(server.entities, "1");

    let third = source(
        &clients,
        "radar-1",
        &server.mesh,
        &[
            "--kind",
            "air-track",
            "--entity",
            "AC-1",
            "--observed-at",
            "120",
        ],
    );
    assert!(third.status.success(), "{}", text(&third.stderr));
    assert!(text(&third.stdout).contains("audit sequence 9"));
    let fused = picture(&clients, &server.mesh);
    assert_eq!(
        entity(&fused, "AC-1").get("observations"),
        Some(&Json::Int(3)),
        "fusion continues on the recovered track"
    );

    drop(server);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_source_bursting_past_its_rate_limit_is_throttled_and_the_other_is_served() {
    // [VLD-ANB-MIDGARD-0017] [VLD-ANB-MIDGARD-0004] [NFR-SEC-1]
    let root = scratch("burst");
    let idp = Idp::generate("midgard-idp", &mut OsRng).unwrap();
    let server_identity = root.join("server");
    let clients = root.join("clients");
    let state = root.join("state");
    issue(&idp, &server_identity, "heimdall-feed", &["feed-gateway"]);
    issue(&idp, &clients, "radar-1", &["feed-source"]);
    issue(&idp, &clients, "radar-2", &["feed-source"]);
    issue(&idp, &clients, "analyst", &["picture-reader"]);
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("policy.json"), POLICY).unwrap();

    // Five requests an identity, and no refill: the burst is a hard quota. The
    // client's end-of-stream marker is not a request and is not counted
    // [VLD-ANB-MIDGARD-0016], so five calls fit.
    let server = start_with(
        &server_identity,
        &state,
        &["--rate-burst", "5", "--rate-per-sec", "0"],
    );
    let observe = |service: &str, entity: &str| {
        source(
            &clients,
            service,
            &server.mesh,
            &[
                "--kind",
                "air-track",
                "--entity",
                entity,
                "--observed-at",
                "100",
            ],
        )
    };

    for i in 0..5 {
        let out = observe("radar-1", &format!("R1-{i}"));
        assert!(out.status.success(), "{}", text(&out.stderr));
    }
    let throttled = observe("radar-1", "R1-5");
    assert_eq!(throttled.status.code(), Some(1), "the sixth is throttled");
    assert!(
        text(&throttled.stderr).contains("closed the channel"),
        "{}",
        text(&throttled.stderr)
    );
    for entity in ["R2-0", "R2-1"] {
        let out = observe("radar-2", entity);
        assert!(
            out.status.success(),
            "the other source is served: {}",
            text(&out.stderr)
        );
    }

    // Seven entities, read two a page: four calls, within the analyst's own ten records.
    let out = source(
        &clients,
        "analyst",
        &server.mesh,
        &["--picture", "--page-size", "2"],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    let fused = parse(text(&out.stdout).trim()).unwrap();
    assert_eq!(fused.get("total"), Some(&Json::Int(7)));
    match fused.get("entities") {
        Some(Json::Arr(items)) => assert_eq!(items.len(), 7, "{}", fused.encode()),
        _ => panic!("no entities in {}", fused.encode()),
    }

    drop(server);
    let _ = std::fs::remove_dir_all(&root);
}

/// Two Ingest requests carrying the same signed observation: the service holds one
/// replay guard across requests, so the second is DENIED; and it seals each feed's
/// last sequence, so after a restart the same bytes are still DENIED.
/// [VLD-ANB-MIDGARD-0041] [AC-59.5]
#[test]
fn replay_state_persists_across_requests() {
    let root = scratch("replay");
    let idp = Idp::generate("midgard-idp", &mut OsRng).unwrap();
    let server_identity = root.join("server");
    let clients = root.join("clients");
    let state = root.join("state");
    issue(&idp, &server_identity, "heimdall-feed", &["feed-gateway"]);
    issue(&idp, &clients, "radar-1", &["feed-source"]);
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("policy.json"), POLICY).unwrap();

    let radar_1 = ServiceIdentity::load(
        &clients,
        "radar-1",
        &RootWrap::Passphrase(&test_passphrase()),
    )
    .unwrap();
    let signed = sign_observation(
        &FipsSig::new(radar_1.cert.identity.sig_alg),
        &radar_1.signing_key,
        Observation::new("obs-1", FeedId("radar-1".into()), "air-track", "AC-1", 100)
            .with_sequence(1),
    )
    .unwrap();
    let body = encode_signed_observation(&signed);
    let submit = |mesh: &str| {
        let response =
            client::call(&radar_1, mesh, "heimdall-feed", PURPOSE, INGEST, &body).unwrap();
        (response[0], text(&response[1..]))
    };

    let server = start(&server_identity, &state);
    let (code, message) = submit(&server.mesh);
    assert_eq!(code, outcome::ACCEPTED, "{message}");
    let (code, message) = submit(&server.mesh);
    assert_eq!(code, outcome::DENIED, "{message}");
    assert!(message.contains("already been received"), "{message}");

    drop(server);
    let server = start(&server_identity, &state);
    let (code, message) = submit(&server.mesh);
    assert_eq!(
        code,
        outcome::DENIED,
        "a restart does not reopen replay: {message}"
    );

    drop(server);
    let _ = std::fs::remove_dir_all(&root);
}

/// The ids of the entities in a picture, in order.
fn entity_ids(picture: &Json) -> Vec<String> {
    match picture.get("entities") {
        Some(Json::Arr(items)) => items
            .iter()
            .filter_map(|e| e.str_field("id").map(str::to_string))
            .collect(),
        _ => panic!("no entities in {}", picture.encode()),
    }
}

/// Feeds marked as `--feed-markings` declares, read on the wire by analysts certified
/// at different clearances: each sees exactly the entities whose marking (the join of
/// the markings of every feed behind it) their clearance dominates, `total` counts
/// only those, and each entity says its marking. A picture fused before the feeds were
/// marked is raised to their markings when the service restarts with them, so a
/// reader who saw it before no longer does. [NFR-SEC-2] [FR-H-1]
#[test]
fn analysts_read_only_the_entities_their_clearance_dominates() {
    use policy::{ClassificationLevel, Compartment};
    use pq_mtls::Posture;

    let root = scratch("markings");
    let idp = Idp::generate("midgard-idp", &mut OsRng).unwrap();
    let server_identity = root.join("server");
    let clients = root.join("clients");
    let state = root.join("state");
    issue(&idp, &server_identity, "heimdall-feed", &["feed-gateway"]);
    for feed in ["radar-1", "radar-2", "ais"] {
        issue(&idp, &clients, feed, &["feed-source"]);
    }
    let with = |level, compartments: &[&str]| Posture {
        level,
        compartments: compartments
            .iter()
            .map(|c| Compartment(c.to_string()))
            .collect(),
    };
    let reader = &["picture-reader"];
    // restricted (SECRET) with OPS-N: everything.
    issue_at(
        &idp,
        &clients,
        "cleared",
        reader,
        with(ClassificationLevel::SECRET, &["OPS-N"]),
    );
    // top secret, but without OPS-N: not radar-1's.
    issue_at(
        &idp,
        &clients,
        "no-ops-n",
        reader,
        with(ClassificationLevel::TOP_SECRET, &[]),
    );
    // internal (CONFIDENTIAL): radar-2's and the open feed's only.
    issue_at(
        &idp,
        &clients,
        "internal",
        reader,
        with(ClassificationLevel::CONFIDENTIAL, &[]),
    );
    // open (UNCLASSIFIED): the open feed's only.
    issue_at(&idp, &clients, "open", reader, Posture::unclassified());
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("policy.json"), POLICY).unwrap();

    let markings = "radar-1=restricted:OPS-N; radar-2=internal";
    let server = start_with(&server_identity, &state, &["--feed-markings", markings]);
    let observe = |feed: &str, entity: &str, at: &str| {
        let out = source(
            &clients,
            feed,
            &server.mesh,
            &[
                "--kind",
                "air-track",
                "--entity",
                entity,
                "--observed-at",
                at,
            ],
        );
        assert!(out.status.success(), "{}", text(&out.stderr));
    };
    observe("radar-1", "R1", "100");
    observe("radar-2", "R2", "100");
    observe("ais", "OPEN", "100");
    // Fused from both radars: restricted, OPS-N.
    observe("radar-2", "BOTH", "100");
    observe("radar-1", "BOTH", "101");

    let cleared = picture_as(&clients, "cleared", &server.mesh);
    assert_eq!(entity_ids(&cleared), ["BOTH", "OPEN", "R1", "R2"]);
    assert_eq!(cleared.get("total"), Some(&Json::Int(4)));
    let both = entity(&cleared, "BOTH").get("marking").unwrap();
    assert_eq!(both.str_field("band"), Some("restricted"));
    assert_eq!(
        both.get("compartments"),
        Some(&Json::Arr(vec![Json::s("OPS-N")]))
    );
    assert_eq!(
        entity(&cleared, "OPEN")
            .get("marking")
            .unwrap()
            .str_field("band"),
        Some("open")
    );

    let no_ops_n = picture_as(&clients, "no-ops-n", &server.mesh);
    assert_eq!(entity_ids(&no_ops_n), ["OPEN", "R2"]);
    assert_eq!(no_ops_n.get("total"), Some(&Json::Int(2)));
    assert_eq!(
        entity_ids(&picture_as(&clients, "internal", &server.mesh)),
        ["OPEN", "R2"]
    );
    let open = picture_as(&clients, "open", &server.mesh);
    assert_eq!(entity_ids(&open), ["OPEN"]);
    assert_eq!(open.get("total"), Some(&Json::Int(1)));
    drop(server);

    // A picture fused while every feed was open, then the service restarted with the
    // feeds marked: the open reader no longer sees the ais feed's entity once ais is
    // declared internal.
    let server = start_with(
        &server_identity,
        &state,
        &[
            "--feed-markings",
            "radar-1=restricted:OPS-N;radar-2=internal;ais=internal",
        ],
    );
    assert_eq!(server.entities, "4");
    assert!(entity_ids(&picture_as(&clients, "open", &server.mesh)).is_empty());
    assert_eq!(
        entity_ids(&picture_as(&clients, "internal", &server.mesh)),
        ["OPEN", "R2"]
    );
    drop(server);

    // Declared lower again, the entities already marked stay as they are.
    let server = start(&server_identity, &state);
    assert!(entity_ids(&picture_as(&clients, "open", &server.mesh)).is_empty());
    assert_eq!(
        entity_ids(&picture_as(&clients, "no-ops-n", &server.mesh)),
        ["OPEN", "R2"]
    );
}

/// A feed-markings declaration that does not parse stops the service before it
/// serves, rather than leaving the feeds unmarked. [NFR-SEC-2]
#[test]
fn a_bad_feed_marking_stops_the_service() {
    let root = scratch("bad-markings");
    let idp = Idp::generate("midgard-idp", &mut OsRng).unwrap();
    let server_identity = root.join("server");
    let state = root.join("state");
    issue(&idp, &server_identity, "heimdall-feed", &["feed-gateway"]);
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("policy.json"), POLICY).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_heimdall-feed"))
        .env(
            "MIDGARD_KEYSTORE_PASSPHRASE_FILE",
            attest::keystore::test_support::shared_test_passphrase_file(),
        )
        .args([
            "--identity-dir",
            &server_identity.display().to_string(),
            "--state-dir",
            &state.display().to_string(),
            "--bind",
            "127.0.0.1:0",
            "--health-bind",
            "127.0.0.1:0",
            "--feed-markings",
            "radar-1=secret",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        text(&out.stderr).contains("--feed-markings: feed 'radar-1'"),
        "{}",
        text(&out.stderr)
    );
}

/// The rules the decision test runs the service under: analysts read, ask and propose;
/// commanders decide and execute.
const DECIDE_POLICY: &str = r#"{
  "version": 1,
  "rules": [
    { "id": "source-channel", "role": "feed-source", "action": "OpenChannel",
      "resource": "*", "effect": "permit" },
    { "id": "source-ingest", "role": "feed-source", "action": "Ingest",
      "resource": "*", "effect": "permit" },
    { "id": "a-channel", "role": "picture-reader", "action": "OpenChannel",
      "resource": "*", "effect": "permit" },
    { "id": "a-options", "role": "picture-reader", "action": "RequestOptions",
      "resource": "*", "effect": "permit" },
    { "id": "a-list", "role": "picture-reader", "action": "ReadWorkflows",
      "resource": "*", "effect": "permit" },
    { "id": "a-propose", "role": "picture-reader", "action": "ProposeAction",
      "resource": "*", "effect": "permit" },
    { "id": "a-decide", "role": "picture-reader", "action": "DecideAction",
      "resource": "*", "effect": "permit" },
    { "id": "d-channel", "role": "workflow-decider", "action": "OpenChannel",
      "resource": "*", "effect": "permit" },
    { "id": "d-list", "role": "workflow-decider", "action": "ReadWorkflows",
      "resource": "*", "effect": "permit" },
    { "id": "d-decide", "role": "workflow-decider", "action": "DecideAction",
      "resource": "*", "effect": "permit" },
    { "id": "d-execute", "role": "workflow-decider", "action": "ExecuteAction",
      "resource": "*", "effect": "permit" }
  ]
}"#;

fn options(dir: &Path, service: &str, addr: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_heimdall-options"))
        .env(
            "MIDGARD_KEYSTORE_PASSPHRASE_FILE",
            attest::keystore::test_support::shared_test_passphrase_file(),
        )
        .args([
            "--identity-dir",
            &dir.display().to_string(),
            "--service",
            service,
            "--addr",
            addr,
        ])
        .args(args)
        .output()
        .expect("heimdall-options runs")
}

/// The running service: with no Mimir configured an options request is a typed
/// `unavailable` and the picture still reads; an analyst proposes an action citing what
/// they may read; they cannot authorise it, a commander can; the workflow, its sealed
/// ledger and who proposed survive a restart; and execution with no effector is refused
/// and the action stays authorised. [RF-CA-10] [RF-H-4] [NFR-AI-1]
#[test]
fn the_workflow_is_served_and_survives_a_restart() {
    let root = scratch("workflow");
    let idp = Idp::generate("midgard-idp", &mut OsRng).unwrap();
    let server_identity = root.join("server");
    let clients = root.join("clients");
    let state = root.join("state");
    issue(&idp, &server_identity, "heimdall-feed", &["feed-gateway"]);
    issue(&idp, &clients, "radar-1", &["feed-source"]);
    issue(&idp, &clients, "analyst", &["picture-reader"]);
    issue(&idp, &clients, "commander", &["workflow-decider"]);
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("policy.json"), DECIDE_POLICY).unwrap();
    std::fs::write(state.join("actions.catalog"), "cue-sensor consequential\n").unwrap();

    let server = start(&server_identity, &state);
    let out = source(
        &clients,
        "radar-1",
        &server.mesh,
        &[
            "--kind",
            "air-track",
            "--entity",
            "AC-9",
            "--observed-at",
            "100",
        ],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));

    let answer = options(&clients, "analyst", &server.mesh, &["--ask", "What now?"]);
    assert!(answer.status.success(), "{}", text(&answer.stderr));
    let answer = parse(text(&answer.stdout).trim()).unwrap();
    assert_eq!(answer.str_field("status"), Some("unavailable"));

    let proposed = options(
        &clients,
        "analyst",
        &server.mesh,
        &[
            "--propose",
            "cue-sensor",
            "--rationale",
            "look closer",
            "--cite",
            "entity:AC-9",
        ],
    );
    assert!(proposed.status.success(), "{}", text(&proposed.stderr));
    let id = parse(text(&proposed.stdout).trim())
        .unwrap()
        .str_field("id")
        .unwrap()
        .to_string();

    let own = options(&clients, "analyst", &server.mesh, &["--authorise", &id]);
    assert!(!own.status.success());
    assert!(
        text(&own.stderr).contains("same person"),
        "{}",
        text(&own.stderr)
    );
    drop(server);

    // After a restart the proposal, and who made it, are still there.
    let server = start(&server_identity, &state);
    let own = options(&clients, "analyst", &server.mesh, &["--authorise", &id]);
    assert!(
        text(&own.stderr).contains("same person"),
        "{}",
        text(&own.stderr)
    );
    let decided = options(&clients, "commander", &server.mesh, &["--authorise", &id]);
    assert!(decided.status.success(), "{}", text(&decided.stderr));

    let run = options(&clients, "commander", &server.mesh, &["--execute", &id]);
    assert!(!run.status.success());
    assert!(
        text(&run.stderr).starts_with("heimdall-options: refused:"),
        "{}",
        text(&run.stderr)
    );
    let list = options(&clients, "commander", &server.mesh, &["--list"]);
    let list = text(&list.stdout);
    assert!(list.contains(&format!(r#""id":"{id}""#)), "{list}");
    assert!(list.contains(r#""state":"authorised""#), "{list}");
    assert!(list.contains(r#""proposer":"analyst""#), "{list}");
    assert!(list.contains(r#""decidedBy":"commander""#), "{list}");
}
