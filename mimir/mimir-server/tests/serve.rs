//! `mimir-server` and `mimir-probe` end to end, as real processes on real sockets: a
//! certified consumer's call is served over PQ-mTLS and audited; a consumer whose roles
//! policy does not permit, and one certified by another issuer, are refused and counted;
//! the service reports ready and holds its state directory; and after a hard kill it
//! restarts on the same ledger, recovering and continuing its audit sequence. A prompt
//! marked above the model's accreditation is refused, and the refusal audited.
//! [FR-MI-8] [NFR-SEC-1] [RC-33] [RC-09] [AC-MI-8] [VLD-ANB-MIDGARD-0034]
//!
//! While it serves, a revoked model id, an operator's stop file or a withdrawn model
//! trust key stops inference within the reload interval, after the completions in
//! flight drain, and serving resumes once they are gone; so does removing a revocation
//! list that existed, until it is restored. [VLD-ANB-MIDGARD-0057]
//! [AC-67.1] [AC-67.2] [AC-67.3] [AC-67.4]
#![cfg(feature = "backend-fips")]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use attest::keystore::test_support::test_passphrase;
use attest::Keystore;
use attest::RootWrap;
use iam::{Idp, IDP_SIG_ALG};
use policy::Role;
use pq_mtls::{encode_anchor, encode_cert, ServiceId, WorkloadIdentity};
use pqc_agility::OsRng;

const POLICY: &str = r#"{
  "version": 1,
  "rules": [
    { "id": "consumer-channel", "role": "inference-consumer", "action": "OpenChannel",
      "resource": "*", "effect": "permit" },
    { "id": "consumer-infer", "role": "inference-consumer", "action": "Infer",
      "resource": "*", "effect": "permit" }
  ]
}"#;

fn scratch(tag: &str) -> PathBuf {
    let uniq = Box::into_raw(Box::new(0u8)) as usize;
    let dir =
        std::env::temp_dir().join(format!("mimir-server-{tag}-{}-{uniq}", std::process::id()));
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
    // What `mesh issue` also writes: the pinned audit key and the first-start marker.
    // (AMN-CRY-009) [MG-SEC-05]
    std::fs::write(
        dir.join(format!("{service}.audit.pub")),
        audit.export_verifying_key(),
    )
    .unwrap();
    std::fs::write(dir.join(format!("{service}.ledger.first-start")), b"").unwrap();
    std::fs::write(dir.join(format!("{service}.cert")), encode_cert(&cert)).unwrap();
    std::fs::write(dir.join("mesh.anchor"), encode_anchor(&idp.trust_anchor())).unwrap();
    let crl = idp.sign_crl(1, 0, u64::MAX, Default::default()).unwrap();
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
    log: Arc<Mutex<Vec<String>>>,
}

impl Running {
    /// The first log line with `message` so far.
    fn logged(&self, message: &str) -> Option<String> {
        let needle = format!("\"message\":\"{message}\"");
        self.log
            .lock()
            .unwrap()
            .iter()
            .find(|line| line.contains(&needle))
            .cloned()
    }

    /// The last line logged with `message`.
    fn logged_last(&self, message: &str) -> Option<String> {
        let needle = format!("\"message\":\"{message}\"");
        self.log
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|line| line.contains(&needle))
            .cloned()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn server_args<'a>(identity: &'a str, state: &'a str) -> Vec<&'a str> {
    vec![
        "--identity-dir",
        identity,
        "--state-dir",
        state,
        "--purposes",
        "investigation",
        "--bind",
        "127.0.0.1:0",
        "--health-bind",
        "127.0.0.1:0",
    ]
}

fn start(identity: &Path, state: &Path) -> Running {
    start_with(identity, state, &[])
}

fn start_with(identity: &Path, state: &Path, extra: &[&str]) -> Running {
    let (identity, state) = (identity.display().to_string(), state.display().to_string());
    let mut child = Command::new(env!("CARGO_BIN_EXE_mimir-server"))
        .env(
            "MIDGARD_KEYSTORE_PASSPHRASE_FILE",
            attest::keystore::test_support::shared_test_passphrase_file(),
        )
        .args(server_args(&identity, &state))
        .args(extra)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("mimir-server starts");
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
                panic!("mimir-server exited before serving: {stderr}");
            }
        }
    };
    // Keep draining the log so the pipe never fills, and keep it for the test.
    let log = Arc::new(Mutex::new(vec![serving.clone()]));
    let kept = log.clone();
    std::thread::spawn(move || {
        lines
            .map_while(Result::ok)
            .for_each(|line| kept.lock().unwrap().push(line))
    });
    Running {
        child,
        mesh: field(&serving, "mesh").expect("mesh address"),
        health: field(&serving, "health").expect("health address"),
        recovered: field(&serving, "recovered_audit_entries").expect("recovered count"),
        log,
    }
}

fn probe(identity: &Path, service: &str, addr: &str) -> Output {
    probe_with(identity, service, addr, &[])
}

fn probe_with(identity: &Path, service: &str, addr: &str, extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mimir-probe"))
        .env(
            "MIDGARD_KEYSTORE_PASSPHRASE_FILE",
            attest::keystore::test_support::shared_test_passphrase_file(),
        )
        .args([
            "--identity-dir",
            &identity.display().to_string(),
            "--service",
            service,
            "--addr",
            addr,
            "--purpose",
            "investigation",
            "--system",
            "You are Mimir.",
            "--prompt",
            "who is assigned to case 42?",
        ])
        .args(extra)
        .output()
        .expect("mimir-probe runs")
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
    let body = response
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_string())
        .unwrap_or_default();
    (status, body)
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn inference_is_served_over_pqmtls_audited_and_survives_a_restart() {
    let root = scratch("e2e");
    let idp = Idp::generate("midgard-idp", &mut OsRng).unwrap();
    let rogue_idp = Idp::generate("midgard-idp", &mut OsRng).unwrap();
    let server_identity = root.join("server");
    let consumers = root.join("consumers");
    let rogue = root.join("rogue");
    let state = root.join("state");
    issue(
        &idp,
        &server_identity,
        "mimir-server",
        &["inference-server"],
    );
    issue(&idp, &consumers, "forge-worker", &["inference-consumer"]);
    issue(&idp, &consumers, "analyst-tool", &["analyst"]);
    issue(&rogue_idp, &rogue, "forge-worker", &["inference-consumer"]);
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("policy.json"), POLICY).unwrap();

    let server = start(&server_identity, &state);
    assert_eq!(server.recovered, "1");
    let (status, body) = get(&server.health, "/readyz");
    assert_eq!(status, 200, "{body}");

    let served = probe(&consumers, "forge-worker", &server.mesh);
    assert!(served.status.success(), "{}", text(&served.stderr));
    let out = text(&served.stdout);
    assert!(out.contains("locality=InEnclosure"), "{out}");
    assert!(out.contains("audit_seq=1"), "{out}");

    let unpermitted = probe(&consumers, "analyst-tool", &server.mesh);
    assert_eq!(
        unpermitted.status.code(),
        Some(1),
        "a role policy does not permit"
    );
    let forged = probe(&rogue, "forge-worker", &server.mesh);
    assert_eq!(
        forged.status.code(),
        Some(1),
        "another issuer's certificate"
    );

    // The refusals are counted once their connections finish.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (status, metrics) = get(&server.health, "/metrics");
        assert_eq!(status, 200);
        if metrics.contains("mesh_connections_total{outcome=\"served\"} 1")
            && metrics.contains("mesh_connections_total{outcome=\"refused\"} 2")
        {
            break;
        }
        assert!(Instant::now() < deadline, "{metrics}");
        std::thread::sleep(Duration::from_millis(50));
    }

    let (identity_arg, state_arg) = (
        server_identity.display().to_string(),
        state.display().to_string(),
    );
    let second = Command::new(env!("CARGO_BIN_EXE_mimir-server"))
        .env(
            "MIDGARD_KEYSTORE_PASSPHRASE_FILE",
            attest::keystore::test_support::shared_test_passphrase_file(),
        )
        .args(server_args(&identity_arg, &state_arg))
        .output()
        .unwrap();
    assert_eq!(second.status.code(), Some(1));
    assert!(
        text(&second.stderr).contains("in use"),
        "{}",
        text(&second.stderr)
    );

    // A hard kill leaves the lock behind; the restart takes it over and recovers the
    // ledger — only the served call was audited (its decision and its completion
    // digests), the refused channels never reached it. [VLD-ANB-MIDGARD-0034]
    drop(server);
    let server = start(&server_identity, &state);
    assert_eq!(server.recovered, "3");
    let again = probe(&consumers, "forge-worker", &server.mesh);
    assert!(again.status.success(), "{}", text(&again.stderr));
    assert!(text(&again.stdout).contains("audit_seq=3"));

    drop(server);
    let _ = std::fs::remove_dir_all(&root);
}

// [VLD-ANB-MIDGARD-0034] [AC-65.5]
#[test]
fn a_prompt_marked_above_the_model_accreditation_is_refused_and_audited() {
    let root = scratch("marking");
    let idp = Idp::generate("midgard-idp", &mut OsRng).unwrap();
    let server_identity = root.join("server");
    let consumers = root.join("consumers");
    let state = root.join("state");
    issue(
        &idp,
        &server_identity,
        "mimir-server",
        &["inference-server"],
    );
    issue(&idp, &consumers, "forge-worker", &["inference-consumer"]);
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("policy.json"), POLICY).unwrap();

    // The book's OFFICIAL-SENSITIVE accreditation, in the policy lattice's names.
    let server = start_with(&server_identity, &state, &["--model-marking", "SECRET"]);

    // An unmarked prompt is within the accreditation: served (decision + completion).
    let served = probe(&consumers, "forge-worker", &server.mesh);
    assert!(served.status.success(), "{}", text(&served.stderr));
    assert!(text(&served.stdout).contains("audit_seq=1"));

    // A prompt marked above it is refused by policy, on the decision entry after the
    // completion entry.
    let marked = probe_with(
        &consumers,
        "forge-worker",
        &server.mesh,
        &["--marking", "TOP_SECRET"],
    );
    assert_eq!(marked.status.code(), Some(1));
    let err = text(&marked.stderr);
    assert!(err.contains("POLICY_DENIED"), "{err}");

    // So is a compartment the model does not hold.
    let compartmented = probe_with(
        &consumers,
        "forge-worker",
        &server.mesh,
        &["--marking", "SECRET:ALPHA"],
    );
    assert_eq!(compartmented.status.code(), Some(1));

    // Both refusals were audited: the restart recovers the served call's two entries
    // and one DENY entry for each refusal.
    drop(server);
    let server = start_with(&server_identity, &state, &["--model-marking", "SECRET"]);
    assert_eq!(server.recovered, "5");

    // An unknown level is refused at startup.
    drop(server);
    let (identity_arg, state_arg) = (
        server_identity.display().to_string(),
        state.display().to_string(),
    );
    let bad = Command::new(env!("CARGO_BIN_EXE_mimir-server"))
        .args(server_args(&identity_arg, &state_arg))
        .args(["--model-marking", "OFFICIAL-SENSITIVE"])
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(1));
    assert!(
        text(&bad.stderr).contains("--model-marking"),
        "{}",
        text(&bad.stderr)
    );

    let _ = std::fs::remove_dir_all(&root);
}

/// A `llama-server` stand-in on loopback: healthy, streaming `reply` for every
/// completion, and recording each request body it was sent.
fn fake_sidecar(reply: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
    fake_sidecar_holding(reply, Gate::open())
}

/// Holds a fake sidecar's completions until the test releases it, so a test about a
/// completion in flight does not depend on how fast the runner is.
#[derive(Clone)]
struct Gate(Arc<(Mutex<bool>, Condvar)>);

impl Gate {
    fn open() -> Gate {
        Gate(Arc::new((Mutex::new(true), Condvar::new())))
    }
    fn shut() -> Gate {
        Gate(Arc::new((Mutex::new(false), Condvar::new())))
    }
    fn release(&self) {
        *self.0 .0.lock().unwrap() = true;
        self.0 .1.notify_all();
    }
    fn wait(&self) {
        let (open, released) = &*self.0;
        let mut open = open.lock().unwrap();
        while !*open {
            open = released.wait(open).unwrap();
        }
    }
}

/// [`fake_sidecar`], holding each completion open until `gate` is released before it
/// answers. Each connection is served on a thread of its own, so health checks are
/// answered meanwhile.
fn fake_sidecar_holding(reply: &'static str, gate: Gate) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let seen = seen.clone();
            let gate = gate.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request_line = String::new();
                if reader.read_line(&mut request_line).is_err() {
                    return;
                }
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    let lower = line.to_ascii_lowercase();
                    if let Some(value) = lower.strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; length];
                let _ = reader.read_exact(&mut body);
                if request_line.starts_with("GET /health") {
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 15\r\n\r\n{\"status\":\"ok\"}",
                    );
                    return;
                }
                seen.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&body).into_owned());
                gate.wait();
                let events = format!(
                "data: {{\"choices\":[{{\"text\":\"{reply}\"}}]}}\n\n\
                 data: {{\"choices\":[{{\"text\":\"\"}}],\"usage\":{{\"prompt_tokens\":9,\"completion_tokens\":4}}}}\n\n\
                 data: [DONE]\n\n"
            );
                let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{events}",
                events.len()
            );
            });
        }
    });
    (addr, requests)
}

fn strs(args: &[String]) -> Vec<&str> {
    args.iter().map(String::as_str).collect()
}

/// A signed Granite model directory, and the trust file for its signing key.
fn signed_model(root: &Path) -> (PathBuf, PathBuf) {
    let (dir, trust, _) = signed_model_with_key(root);
    (dir, trust)
}

/// [`signed_model`], and the model-signing key, which also signs revocation lists.
fn signed_model_with_key(root: &Path) -> (PathBuf, PathBuf, pqc_agility::SigningKey) {
    use model_server::{
        sign_manifest_file, HwProfile, Licence, ModelManifest, WeightFormat, WeightsFile,
        MANIFEST_FILE, VELDRIS_MODEL_SIG_ALG,
    };
    use pqc_agility::backend::fips::FipsSig;
    use pqc_agility::SignatureScheme;

    let dir = root.join("model");
    std::fs::create_dir_all(&dir).unwrap();
    let mut weights = b"GGUF\x03\x00\x00\x00".to_vec();
    weights.extend((0..65_536u32).map(|i| (i % 251) as u8));
    std::fs::write(dir.join("granite-test.gguf"), &weights).unwrap();
    let (vk, sk) = FipsSig::new(VELDRIS_MODEL_SIG_ALG)
        .keypair(&mut OsRng)
        .unwrap();
    let manifest = ModelManifest {
        id: "granite-test".into(),
        family: "Granite".into(),
        version: "1".into(),
        sha256: pqc_agility::hash::sha256(&weights),
        hw: HwProfile::none(),
        licence: Licence {
            name: "Apache-2.0".into(),
            osi_approved: true,
            redistribution_ok: true,
        },
        weights: Some(WeightsFile {
            name: "granite-test.gguf".into(),
            format: WeightFormat::Gguf,
            quantisation: "Q4_K_M".into(),
            size: weights.len() as u64,
        }),
    };
    let text = sign_manifest_file(&manifest, &sk).unwrap();
    std::fs::write(dir.join(MANIFEST_FILE), text).unwrap();
    let hex = vk.as_bytes().iter().fold(String::new(), |mut s, b| {
        use std::fmt::Write;
        let _ = write!(s, "{b:02x}");
        s
    });
    let trust = root.join("model-signing.pub");
    std::fs::write(
        &trust,
        format!("{} model-signing {hex}\n", VELDRIS_MODEL_SIG_ALG.as_str()),
    )
    .unwrap();
    (dir, trust, sk)
}

#[test]
fn a_signed_model_is_served_through_its_sidecar_and_a_tampered_one_never_starts() {
    let root = scratch("sidecar");
    let idp = Idp::generate("midgard-idp", &mut OsRng).unwrap();
    let server_identity = root.join("server");
    let consumers = root.join("consumers");
    let state = root.join("state");
    issue(
        &idp,
        &server_identity,
        "mimir-server",
        &["inference-server"],
    );
    issue(&idp, &consumers, "forge-worker", &["inference-consumer"]);
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("policy.json"), POLICY).unwrap();

    let (model, trust) = signed_model(&root);
    let serve = root.join("serve");
    std::fs::create_dir_all(&serve).unwrap();
    let (model_arg, trust_arg, serve_arg) = (
        model.display().to_string(),
        trust.display().to_string(),
        serve.display().to_string(),
    );
    let (sidecar, requests) = fake_sidecar("Olsen holds case 42.");
    let engine = |sidecar: &str| -> Vec<String> {
        [
            "--engine",
            "llama-cpp",
            "--model-dir",
            &model_arg,
            "--model-trust",
            &trust_arg,
            "--serve-dir",
            &serve_arg,
            "--sidecar",
            sidecar,
        ]
        .map(String::from)
        .to_vec()
    };

    let args = engine(&sidecar);
    let server = start_with(&server_identity, &state, &strs(&args));
    let (status, body) = get(&server.health, "/readyz");
    assert_eq!(status, 200, "{body}");
    // The accepted release is the floor from now on, sealed and never a plain file.
    // [MG-SEC-14] (AMN-CRY-030)
    assert!(state.join("model-release.floor.sealed").exists());
    assert!(!state.join("model-release.floor").exists());
    let served = probe(&consumers, "forge-worker", &server.mesh);
    assert!(served.status.success(), "{}", text(&served.stderr));
    let out = text(&served.stdout);
    assert!(out.contains("Olsen holds case 42."), "{out}");
    assert!(out.contains("llama-cpp/granite-test"), "{out}");
    {
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        // The probe's system text arrives in Granite's system turn, its prompt in the
        // user turn after it. [VLD-ANB-MIDGARD-0060] [AC-61.4]
        let system = requests[0]
            .find("<|start_of_role|>system<|end_of_role|>You are Mimir.<|end_of_text|>")
            .unwrap_or_else(|| panic!("no system turn: {}", requests[0]));
        let user = requests[0]
            .find("<|start_of_role|>user<|end_of_role|>who is assigned to case 42?")
            .unwrap_or_else(|| panic!("no user turn: {}", requests[0]));
        assert!(system < user, "{}", requests[0]);
    }
    drop(server);

    // With no sidecar answering, the service is not ready and refuses to infer.
    let closed = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string();
    let args = engine(&closed);
    let server = start_with(&server_identity, &state, &strs(&args));
    let (status, _) = get(&server.health, "/readyz");
    assert_ne!(status, 200, "ready without a sidecar");
    let refused = probe(&consumers, "forge-worker", &server.mesh);
    assert_eq!(refused.status.code(), Some(1), "{}", text(&refused.stdout));
    drop(server);

    // One changed weight byte: the service never starts.
    let weights = model.join("granite-test.gguf");
    let mut bytes = std::fs::read(&weights).unwrap();
    bytes[1_000] ^= 1;
    std::fs::write(&weights, &bytes).unwrap();
    let (identity_arg, state_arg) = (
        server_identity.display().to_string(),
        state.display().to_string(),
    );
    let args = engine(&sidecar);
    let tampered = Command::new(env!("CARGO_BIN_EXE_mimir-server"))
        .env(
            "MIDGARD_KEYSTORE_PASSPHRASE_FILE",
            attest::keystore::test_support::shared_test_passphrase_file(),
        )
        .args(server_args(&identity_arg, &state_arg))
        .args(strs(&args))
        .output()
        .unwrap();
    assert_eq!(tampered.status.code(), Some(1));
    assert!(
        text(&tampered.stderr).contains("do not match the signed digest"),
        "{}",
        text(&tampered.stderr)
    );
    // The marker the sidecar waits on was withdrawn before the check. [MG-SEC-14]
    assert!(!serve.join(model_server::STAGED_MARKER).exists());

    // AMN-CRY-030: with the weights put right, deleting the sealed floor (and its head)
    // does not reset it to nothing: the ledger records one, so the start is refused.
    bytes[1_000] ^= 1;
    std::fs::write(&weights, &bytes).unwrap();
    for f in [
        "model-release.floor.sealed",
        "model-release.floor.sealed.head",
    ] {
        std::fs::remove_file(state.join(f)).unwrap();
    }
    let deleted = Command::new(env!("CARGO_BIN_EXE_mimir-server"))
        .env(
            "MIDGARD_KEYSTORE_PASSPHRASE_FILE",
            attest::keystore::test_support::shared_test_passphrase_file(),
        )
        .args(server_args(&identity_arg, &state_arg))
        .args(strs(&args))
        .output()
        .unwrap();
    assert_eq!(deleted.status.code(), Some(1));
    assert!(
        text(&deleted.stderr).contains("release floor"),
        "{}",
        text(&deleted.stderr)
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// The sidecar is given a read-only copy staged from the verified handle, never the
/// model directory: a file swapped into the model directory after the check changes
/// nothing it can load, and a staged copy that is replaced takes the service out of
/// rotation. A sidecar engine needs a serve directory apart from the model directory.
/// [MG-SEC-14]
#[test]
fn the_sidecar_loads_a_staged_copy_that_a_swap_in_the_model_directory_never_reaches() {
    let root = scratch("staged");
    let idp = Idp::generate("midgard-idp", &mut OsRng).unwrap();
    let server_identity = root.join("server");
    let state = root.join("state");
    issue(
        &idp,
        &server_identity,
        "mimir-server",
        &["inference-server"],
    );
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("policy.json"), POLICY).unwrap();
    let (model, trust) = signed_model(&root);
    let serve = root.join("serve");
    std::fs::create_dir_all(&serve).unwrap();
    let (sidecar, _) = fake_sidecar("ok");
    let (model_arg, trust_arg, serve_arg) = (
        model.display().to_string(),
        trust.display().to_string(),
        serve.display().to_string(),
    );
    let engine = |serve: Option<&str>| -> Vec<String> {
        let mut args = vec![
            "--engine",
            "llama-cpp",
            "--model-dir",
            &model_arg,
            "--model-trust",
            &trust_arg,
            "--sidecar",
            &sidecar,
        ];
        if let Some(serve) = serve {
            args.extend(["--serve-dir", serve]);
        }
        args.into_iter().map(String::from).collect()
    };
    let (identity_arg, state_arg) = (
        server_identity.display().to_string(),
        state.display().to_string(),
    );
    let refused = |extra: &[String]| -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_mimir-server"))
            .env(
                "MIDGARD_KEYSTORE_PASSPHRASE_FILE",
                attest::keystore::test_support::shared_test_passphrase_file(),
            )
            .args(server_args(&identity_arg, &state_arg))
            .args(extra)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{}", text(&out.stdout));
        text(&out.stderr)
    };

    // No serve directory, the model directory itself, or one inside it: refused.
    let e = refused(&engine(None));
    assert!(e.contains("--serve-dir is required"), "{e}");
    let e = refused(&engine(Some(&model_arg)));
    assert!(e.contains("apart from --model-dir"), "{e}");
    let inside = model.join("serve");
    std::fs::create_dir_all(&inside).unwrap();
    let e = refused(&engine(Some(&inside.display().to_string())));
    assert!(e.contains("apart from --model-dir"), "{e}");
    std::fs::remove_dir(&inside).unwrap();
    // And the reference engine takes none.
    let e = refused(&["--serve-dir".to_string(), serve_arg.clone()]);
    assert!(e.contains("--serve-dir needs --engine"), "{e}");

    let weights = model.join("granite-test.gguf");
    let signed = std::fs::read(&weights).unwrap();
    let staged = serve.join("granite-test.gguf");
    let server = start_with(&server_identity, &state, &strs(&engine(Some(&serve_arg))));
    assert_eq!(std::fs::read(&staged).unwrap(), signed);
    assert!(std::fs::metadata(&staged).unwrap().permissions().readonly());
    assert!(serve.join(model_server::STAGED_MARKER).exists());
    let (status, body) = get(&server.health, "/readyz");
    assert_eq!(status, 200, "{body}");

    // A file swapped into the model directory after the check: the staged copy, which
    // is all the sidecar is given, is untouched, and the service stays ready.
    let mut evil = signed.clone();
    evil[2_000..2_100].fill(0x41);
    std::fs::write(model.join("evil.gguf"), &evil).unwrap();
    std::fs::rename(model.join("evil.gguf"), &weights).unwrap();
    assert_eq!(std::fs::read(&staged).unwrap(), signed);
    let (status, body) = get(&server.health, "/readyz");
    assert_eq!(status, 200, "{body}");

    // The staged copy replaced underneath the sidecar: out of rotation.
    std::fs::write(serve.join("other.gguf"), &signed).unwrap();
    std::fs::rename(serve.join("other.gguf"), &staged).unwrap();
    let (status, body) = get(&server.health, "/readyz");
    assert_ne!(status, 200, "{body}");
    assert!(body.contains("model-weights-unchanged"), "{body}");
    drop(server);
    let _ = std::fs::remove_dir_all(&root);
}

/// With a burst of three requests and no refill, a consumer's fourth call is refused
/// at the gateway and counted as `inference_refused_total{reason="throttled"}`; an
/// inference limit that is not a whole number of at least 1 is a usage error. [VLD-ANB-MIDGARD-0016] [AC-62.4]
/// [AC-62.5]
#[test]
fn a_burst_over_the_rate_limit_is_throttled() {
    let root = scratch("throttle");
    let idp = Idp::generate("midgard-idp", &mut OsRng).unwrap();
    let server_identity = root.join("server");
    let consumers = root.join("consumers");
    let state = root.join("state");
    issue(
        &idp,
        &server_identity,
        "mimir-server",
        &["inference-server"],
    );
    issue(&idp, &consumers, "forge-worker", &["inference-consumer"]);
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("policy.json"), POLICY).unwrap();

    let server = start_with(
        &server_identity,
        &state,
        &["--rate-burst", "3", "--rate-per-sec", "0"],
    );
    for call in 1..=3 {
        let served = probe(&consumers, "forge-worker", &server.mesh);
        assert!(
            served.status.success(),
            "call {call}: {}",
            text(&served.stderr)
        );
    }
    let throttled = probe(&consumers, "forge-worker", &server.mesh);
    assert!(!throttled.status.success(), "the fourth call is throttled");

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (status, metrics) = get(&server.health, "/metrics");
        assert_eq!(status, 200);
        if metrics.contains("inference_refused_total{reason=\"throttled\"} 1") {
            break;
        }
        assert!(Instant::now() < deadline, "{metrics}");
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(server);

    let (identity_arg, state_arg) = (
        server_identity.display().to_string(),
        state.display().to_string(),
    );
    for junk in [
        ["--max-tokens", "0"],
        ["--max-concurrent", "many"],
        ["--infer-timeout", "1.5"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_mimir-server"))
            .env(
                "MIDGARD_KEYSTORE_PASSPHRASE_FILE",
                attest::keystore::test_support::shared_test_passphrase_file(),
            )
            .args(server_args(&identity_arg, &state_arg))
            .args(junk)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{junk:?}");
        assert!(text(&out.stderr).contains(junk[0]), "{}", text(&out.stderr));
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// [`within_10s`] for waits that include a full PQ-mTLS call or a reload on a slow
/// runner. Only the drain test uses it: its sidecar is held by a gate, so how long
/// these waits take never decides what the test proves.
fn within_60s(what: &str, mut ready: impl FnMut() -> bool) -> Duration {
    let start = Instant::now();
    while !ready() {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "not within 60 s: {what}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    start.elapsed()
}

/// Poll `ready` every 50 ms for up to 10 s; how long it took.
fn within_10s(what: &str, mut ready: impl FnMut() -> bool) -> Duration {
    let start = Instant::now();
    while !ready() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "not within 10 s: {what}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    start.elapsed()
}

/// A served Granite model behind a fake sidecar, re-checked every second.
struct ModelFixture {
    root: PathBuf,
    server_identity: PathBuf,
    consumers: PathBuf,
    state: PathBuf,
    trust: PathBuf,
    args: Vec<String>,
    /// The model-signing key, which signs revocation lists. (AMN-CRY-030)
    sk: pqc_agility::SigningKey,
}

impl ModelFixture {
    /// Revocation list `issue`, revoking `ids`, signed by the model-signing key.
    /// (AMN-CRY-030)
    fn revocations(&self, issue: u64, ids: &[&str]) -> String {
        model_server::sign_revocation_list(
            issue,
            &ids.iter().map(|s| s.to_string()).collect(),
            &self.sk,
        )
        .unwrap()
    }

    fn new(tag: &str, sidecar: &str) -> Self {
        let root = scratch(tag);
        let idp = Idp::generate("midgard-idp", &mut OsRng).unwrap();
        let server_identity = root.join("server");
        let consumers = root.join("consumers");
        let state = root.join("state");
        issue(
            &idp,
            &server_identity,
            "mimir-server",
            &["inference-server"],
        );
        issue(&idp, &consumers, "forge-worker", &["inference-consumer"]);
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join("policy.json"), POLICY).unwrap();
        let (model, trust, sk) = signed_model_with_key(&root);
        let serve = root.join("serve");
        std::fs::create_dir_all(&serve).unwrap();
        let args = [
            "--engine",
            "llama-cpp",
            "--model-dir",
            &model.display().to_string(),
            "--model-trust",
            &trust.display().to_string(),
            "--serve-dir",
            &serve.display().to_string(),
            "--sidecar",
            sidecar,
            "--reload-interval",
            "1",
        ]
        .map(String::from)
        .to_vec();
        Self {
            root,
            server_identity,
            consumers,
            state,
            trust,
            args,
            sk,
        }
    }

    fn start(&self) -> Running {
        start_with(&self.server_identity, &self.state, &strs(&self.args))
    }

    fn probe(&self, server: &Running) -> Output {
        probe(&self.consumers, "forge-worker", &server.mesh)
    }
}

/// `/readyz` is 503 with the `model-verified` check failing.
fn not_ready(server: &Running) -> bool {
    let (status, body) = get(&server.health, "/readyz");
    status == 503 && body.contains("model-verified")
}

fn ready(server: &Running) -> bool {
    get(&server.health, "/readyz").0 == 200
}

/// The probe was refused with `code`.
fn refused_with(out: &Output, code: &str) {
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stdout));
    assert!(text(&out.stderr).contains(code), "{}", text(&out.stderr));
}

#[test]
fn a_revoked_model_stops_serving_within_the_interval() {
    // [VLD-ANB-MIDGARD-0057] [AC-67.1]
    let (sidecar, _) = fake_sidecar("ok");
    let fx = ModelFixture::new("revoked", &sidecar);
    let server = fx.start();
    let serving = server.logged("serving").unwrap();
    assert_eq!(field(&serving, "reload_interval").as_deref(), Some("1s"));
    let served = fx.probe(&server);
    assert!(served.status.success(), "{}", text(&served.stderr));

    let list = fx.state.join("revoked.list");
    std::fs::write(&list, fx.revocations(1, &["granite-test"])).unwrap();
    let took = within_10s("readiness drops", || not_ready(&server));
    eprintln!("revocation took effect in {took:?}");
    refused_with(&fx.probe(&server), "MODEL_REVOKED");
    let stopped = server.logged("serving stopped").unwrap();
    assert_eq!(field(&stopped, "reason").as_deref(), Some("MODEL_REVOKED"));
    assert!(
        field(&stopped, "detail").unwrap().contains("revoked"),
        "{stopped}"
    );
    within_10s("the refusal is counted", || {
        get(&server.health, "/metrics")
            .1
            .contains("inference_refused_total{reason=\"model_revoked\"} 1")
    });

    // Another model's revocation is not this one's: serving resumes.
    std::fs::write(&list, fx.revocations(2, &["some-other-model"])).unwrap();
    within_10s("readiness returns", || ready(&server));
    assert!(server.logged("serving resumed").is_some());
    let served = fx.probe(&server);
    assert!(served.status.success(), "{}", text(&served.stderr));
    drop(server);

    // The refusal is in the ledger: a served call and its Infer:COMPLETE entry, the
    // refused call's decision and its refusal, and the call after the resume and its
    // Infer:COMPLETE entry; and, since the release floor is anchored in the ledger, the
    // floor's first two generations (created, then raised to this model). [VLD-ANB-MIDGARD-0034]
    // (AMN-CRY-030)
    let server = fx.start();
    assert_eq!(server.recovered, "9");
    drop(server);
    let _ = std::fs::remove_dir_all(&fx.root);
}

#[test]
fn removing_the_revocation_list_stops_serving() {
    // Deleting the list must not undo every revocation in it: a list present at
    // start-up that is later missing fails closed, and restoring it resumes.
    // [VLD-ANB-MIDGARD-0057] [AC-67.1]
    let (sidecar, _) = fake_sidecar("ok");
    let fx = ModelFixture::new("revocation-removed", &sidecar);
    let list = fx.state.join("revoked.list");
    std::fs::write(&list, fx.revocations(1, &["some-other-model"])).unwrap();
    let server = fx.start();
    within_60s("ready", || ready(&server));
    let served = fx.probe(&server);
    assert!(served.status.success(), "{}", text(&served.stderr));

    std::fs::remove_file(&list).unwrap();
    within_60s("readiness drops", || not_ready(&server));
    refused_with(&fx.probe(&server), "MODEL_REVOKED");
    let stopped = server.logged("serving stopped").unwrap();
    assert_eq!(field(&stopped, "reason").as_deref(), Some("MODEL_REVOKED"));
    let detail = field(&stopped, "detail").unwrap();
    assert!(
        detail.contains("revocation list") && detail.contains("removed"),
        "{stopped}"
    );

    std::fs::write(&list, fx.revocations(1, &["some-other-model"])).unwrap();
    within_60s("readiness returns", || ready(&server));
    let served = fx.probe(&server);
    assert!(served.status.success(), "{}", text(&served.stderr));
    drop(server);

    // AMN-CRY-030: the fact that a list was accepted outlives the process, so after a
    // restart a missing list still stops serving.
    std::fs::remove_file(&list).unwrap();
    let server = fx.start();
    within_60s("not ready after a restart", || not_ready(&server));
    refused_with(&fx.probe(&server), "MODEL_REVOKED");
    drop(server);
    let _ = std::fs::remove_dir_all(&fx.root);
}

/// AMN-CRY-030 acceptance: an unsigned list, a list signed by another key, and an older
/// signed list are refused and stop serving; a newer signed list resumes it.
/// [VLD-ANB-MIDGARD-0057]
#[test]
fn an_unsigned_forged_or_older_revocation_list_stops_serving() {
    let (sidecar, _) = fake_sidecar("ok");
    let fx = ModelFixture::new("revocation-signed", &sidecar);
    let list = fx.state.join("revoked.list");
    std::fs::write(&list, fx.revocations(3, &["some-other-model"])).unwrap();
    let server = fx.start();
    within_60s("ready", || ready(&server));

    // The plain list of an earlier build: unsigned.
    std::fs::write(&list, "some-other-model\n").unwrap();
    within_60s("an unsigned list stops serving", || not_ready(&server));
    let detail = field(&server.logged("serving stopped").unwrap(), "detail").unwrap();
    assert!(detail.contains("not signed"), "{detail}");

    // Back to the accepted list: serving resumes.
    std::fs::write(&list, fx.revocations(3, &["some-other-model"])).unwrap();
    within_60s("the accepted list resumes", || ready(&server));

    // Signed by a key that is not the model-signing key.
    let other = scratch("revocation-other-key");
    let (_, _, other_sk) = signed_model_with_key(&other);
    let forged = model_server::sign_revocation_list(
        9,
        &["some-other-model".to_string()].into_iter().collect(),
        &other_sk,
    )
    .unwrap();
    std::fs::write(&list, forged).unwrap();
    within_60s("a forged list stops serving", || not_ready(&server));
    std::fs::write(&list, fx.revocations(4, &[])).unwrap();
    within_60s("a newer list resumes", || ready(&server));

    // An older issue, genuinely signed: refused.
    std::fs::write(&list, fx.revocations(2, &[])).unwrap();
    within_60s("an older list stops serving", || not_ready(&server));
    let detail = field(&server.logged_last("serving stopped").unwrap(), "detail").unwrap();
    assert!(detail.contains("older"), "{detail}");
    drop(server);
    let _ = std::fs::remove_dir_all(&other);
    let _ = std::fs::remove_dir_all(&fx.root);
}

#[test]
fn the_stop_file_disengages_and_removing_it_resumes() {
    // [VLD-ANB-MIDGARD-0057] [AC-67.2]
    let (sidecar, _) = fake_sidecar("ok");
    let fx = ModelFixture::new("stop", &sidecar);
    let reference = ["--reload-interval".to_string(), "1".to_string()].to_vec();
    for args in [fx.args.clone(), reference] {
        let server = start_with(&fx.server_identity, &fx.state, &strs(&args));
        within_10s("ready", || ready(&server));
        let served = fx.probe(&server);
        assert!(served.status.success(), "{}", text(&served.stderr));

        let stop = fx.state.join("STOP");
        std::fs::write(&stop, "").unwrap();
        let took = within_10s("readiness drops", || not_ready(&server));
        eprintln!("the stop file took effect in {took:?}");
        refused_with(&fx.probe(&server), "SERVING_STOPPED");
        let stopped = server.logged("serving stopped").unwrap();
        assert_eq!(
            field(&stopped, "reason").as_deref(),
            Some("SERVING_STOPPED")
        );
        within_10s("the refusal is counted", || {
            get(&server.health, "/metrics")
                .1
                .contains("inference_refused_total{reason=\"serving_stopped\"} 1")
        });

        std::fs::remove_file(&stop).unwrap();
        within_10s("readiness returns", || ready(&server));
        assert!(server.logged("serving resumed").is_some());
        let served = fx.probe(&server);
        assert!(served.status.success(), "{}", text(&served.stderr));
        drop(server);
    }

    // A service started while the stop file is there is never ready, and the reference
    // engine takes no revocation list.
    std::fs::write(fx.state.join("STOP"), "").unwrap();
    let server = start_with(&fx.server_identity, &fx.state, &strs(&fx.args));
    assert!(not_ready(&server));
    refused_with(&fx.probe(&server), "SERVING_STOPPED");
    drop(server);
    let (identity_arg, state_arg) = (
        fx.server_identity.display().to_string(),
        fx.state.display().to_string(),
    );
    let out = Command::new(env!("CARGO_BIN_EXE_mimir-server"))
        .env(
            "MIDGARD_KEYSTORE_PASSPHRASE_FILE",
            attest::keystore::test_support::shared_test_passphrase_file(),
        )
        .args(server_args(&identity_arg, &state_arg))
        .args(["--revocation-file", "revoked.list"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("--revocation-file needs --engine"),
        "{}",
        text(&out.stderr)
    );
    let out = Command::new(env!("CARGO_BIN_EXE_mimir-server"))
        .env(
            "MIDGARD_KEYSTORE_PASSPHRASE_FILE",
            attest::keystore::test_support::shared_test_passphrase_file(),
        )
        .args(server_args(&identity_arg, &state_arg))
        .args(["--reload-interval", "0"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(
        text(&out.stderr).contains("--reload-interval"),
        "{}",
        text(&out.stderr)
    );
    let _ = std::fs::remove_dir_all(&fx.root);
}

#[test]
fn a_replaced_trust_anchor_stops_serving() {
    // [VLD-ANB-MIDGARD-0057] [AC-67.3]
    let (sidecar, _) = fake_sidecar("ok");
    let fx = ModelFixture::new("anchor", &sidecar);
    let server = fx.start();
    let served = fx.probe(&server);
    assert!(served.status.success(), "{}", text(&served.stderr));

    // Another ML-DSA-65 key in the trust file: the manifest no longer verifies.
    let original = std::fs::read(&fx.trust).unwrap();
    let other = fx.root.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let (_, other_trust) = signed_model(&other);
    std::fs::copy(&other_trust, &fx.trust).unwrap();
    let took = within_10s("readiness drops", || not_ready(&server));
    eprintln!("the replaced anchor took effect in {took:?}");
    let stopped = server.logged("serving stopped").unwrap();
    assert_eq!(field(&stopped, "reason").as_deref(), Some("MODEL_REVOKED"));
    assert!(
        field(&stopped, "detail")
            .unwrap()
            .contains("the manifest signature does not verify"),
        "{stopped}"
    );
    refused_with(&fx.probe(&server), "MODEL_REVOKED");

    std::fs::write(&fx.trust, original).unwrap();
    within_10s("readiness returns", || ready(&server));
    let served = fx.probe(&server);
    assert!(served.status.success(), "{}", text(&served.stderr));
    drop(server);
    let _ = std::fs::remove_dir_all(&fx.root);
}

#[test]
fn in_flight_completion_drains_before_stop_is_logged() {
    // [VLD-ANB-MIDGARD-0057] [AC-67.4]
    let gate = Gate::shut();
    let (sidecar, requests) = fake_sidecar_holding("Olsen holds case 42.", gate.clone());
    let fx = ModelFixture::new("drain", &sidecar);
    let server = fx.start();
    let (consumers, mesh) = (fx.consumers.clone(), server.mesh.clone());
    let in_flight = std::thread::spawn(move || probe(&consumers, "forge-worker", &mesh));
    within_60s("the completion reaches the sidecar", || {
        !requests.lock().unwrap().is_empty()
    });

    std::fs::write(fx.state.join("STOP"), "").unwrap();
    within_60s("serving stops", || {
        server.logged("serving stopped").is_some()
    });
    assert!(
        server.logged("drained").is_none(),
        "not drained while the completion is held"
    );
    assert!(!in_flight.is_finished(), "the completion is still running");
    refused_with(&fx.probe(&server), "SERVING_STOPPED");

    gate.release();
    let completed = in_flight.join().unwrap();
    assert!(completed.status.success(), "{}", text(&completed.stderr));
    assert!(text(&completed.stdout).contains("Olsen holds case 42."));
    within_60s("drained is logged", || server.logged("drained").is_some());
    let drained = server.logged("drained").unwrap();
    assert_eq!(field(&drained, "completions").as_deref(), Some("1"));
    refused_with(&fx.probe(&server), "SERVING_STOPPED");
    assert_eq!(
        requests.lock().unwrap().len(),
        1,
        "nothing served after the stop"
    );
    drop(server);
    let _ = std::fs::remove_dir_all(&fx.root);
}

/// The trust key never lives beside the weights it vouches for: a `--model-trust` inside
/// `--model-dir` is refused at start, before anything is verified or staged. The other
/// signed-model tests keep the trust file outside the directory. [VLD-ANB-MIDGARD-0028]
/// [AC-66.1]
#[test]
fn a_trust_anchor_inside_the_model_dir_is_refused_at_start() {
    let root = scratch("trust-inside");
    let idp = Idp::generate("midgard-idp", &mut OsRng).unwrap();
    let server_identity = root.join("server");
    let state = root.join("state");
    issue(
        &idp,
        &server_identity,
        "mimir-server",
        &["inference-server"],
    );
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("policy.json"), POLICY).unwrap();
    let (model, trust) = signed_model(&root);
    let inside = model.join("model-signing.pub");
    std::fs::copy(&trust, &inside).unwrap();
    let serve = root.join("serve");
    std::fs::create_dir_all(&serve).unwrap();
    let (sidecar, _) = fake_sidecar("never served");
    let (identity_arg, state_arg) = (
        server_identity.display().to_string(),
        state.display().to_string(),
    );
    let (model_arg, inside_arg, serve_arg) = (
        model.display().to_string(),
        inside.display().to_string(),
        serve.display().to_string(),
    );
    let out = Command::new(env!("CARGO_BIN_EXE_mimir-server"))
        .env(
            "MIDGARD_KEYSTORE_PASSPHRASE_FILE",
            attest::keystore::test_support::shared_test_passphrase_file(),
        )
        .args(server_args(&identity_arg, &state_arg))
        .args([
            "--engine",
            "llama-cpp",
            "--model-dir",
            &model_arg,
            "--model-trust",
            &inside_arg,
            "--serve-dir",
            &serve_arg,
            "--sidecar",
            &sidecar,
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stdout));
    let e = text(&out.stderr);
    assert!(
        e.contains(
            "--model-trust must not live inside --model-dir: the anchor and the weights it \
             vouches for cannot share a writable location"
        ),
        "{e}"
    );
    // Refused before anything was verified: no plain floor, nothing staged.
    assert!(!state.join("model-release.floor").exists());
    assert!(!serve.join(model_server::STAGED_MARKER).exists());
    let _ = std::fs::remove_dir_all(&root);
}
