//! `forge-worker` end to end, against a real enclosure: the real worker binary syncs two
//! CSV sources into its sealed dataset store and, over PQ-mTLS through the gateway's
//! mesh door, into the enclosure's fabric — facilities first, then aircraft linked to
//! them. Running again leaves the fabric as it was; a changed source reaches the
//! fabric; every version is kept; and a workload policy does not permit to sync is
//! refused. [FR-F-2] [FR-F-3] [FR-F-4] [RC-11] [NFR-SEC-1]
#![cfg(feature = "backend-fips")]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;

use attest::keystore::test_support::test_passphrase;
use attest::Keystore;
use attest::RootWrap;
use fabric::{DurableObjectStore, ObjectStore, Value};
use forge_dataset_store::DurableDatasetStore;
use http_gateway::boot::open_state_dir;
use http_gateway::mesh_sync::spawn_mesh_listener;
use http_gateway::policy_file::render_policy;
use http_gateway::state_dir::{StateDir, AUDIT_KEY_ID, IDP_KEY_ID, STORE_ID};
use iam::{Idp, IDP_SIG_ALG};
use kms::{Kms, KmsSealer};
use policy::{Action, DefaultPdp, Effect, PolicySet, Role, Rule, RuleId, Selector};
use pq_mtls::{encode_anchor, encode_cert, ServiceId, WorkloadIdentity};
use pqc_agility::backend::fips::provider as fips_provider;
use pqc_agility::OsRng;
use service_runtime::{MeshLimits, ServiceIdentity};

const PURPOSE: &str = "data-integration";

const ONTOLOGY: &str = r#"{
  "version": 1,
  "objectTypes": [
    { "id": "aircraft", "title": "Aircraft",
      "properties": [ { "name": "tail", "type": "text", "required": true },
                      { "name": "flight_hours", "type": "int" } ] },
    { "id": "facility", "title": "Facility",
      "properties": [ { "name": "name", "type": "text", "required": true } ] }
  ],
  "linkTypes": [
    { "id": "aircraft_base", "name": "based at", "from": "aircraft", "to": "facility",
      "cardinality": "many-to-many" }
  ],
  "actions": []
}"#;

const JOBS: &str = r#"{
  "version": 1,
  "jobs": [
    { "id": "facilities", "every": 300,
      "source": { "file": "facilities.csv",
                  "columns": [ { "name": "key", "type": "text" },
                               { "name": "name", "type": "text" } ] },
      "objects": { "type": "facility", "key": "key", "marking": "internal",
                   "purposes": ["operations"], "properties": { "name": "name" } } },
    { "id": "aircraft", "every": 60,
      "source": { "file": "aircraft.csv",
                  "columns": [ { "name": "tail", "type": "text" },
                               { "name": "hours", "type": "int", "nullable": true },
                               { "name": "base", "type": "text" } ] },
      "objects": { "type": "aircraft", "key": "tail", "marking": "internal",
                   "purposes": ["operations"],
                   "properties": { "tail": "tail", "flight_hours": "hours" } },
      "links": [ { "type": "aircraft_base", "from": "tail", "to": "base" } ] }
  ]
}"#;

fn scratch(tag: &str) -> PathBuf {
    let uniq = Box::into_raw(Box::new(0u8)) as usize;
    let dir =
        std::env::temp_dir().join(format!("forge-worker-{tag}-{}-{uniq}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// An enclosure state directory whose policy lets the worker role open the mesh
/// channel and sync, and lets an analyst open the channel only.
fn provision(dir: &Path) -> StateDir {
    let state = StateDir::new(dir);
    std::fs::create_dir_all(state.keys()).unwrap();
    std::fs::create_dir_all(state.trust()).unwrap();
    Keystore::generate(IDP_KEY_ID, IDP_SIG_ALG, &mut OsRng)
        .unwrap()
        .write(
            &state.idp_keystore(),
            &RootWrap::Passphrase(&test_passphrase()),
            &mut OsRng,
        )
        .unwrap();
    Keystore::generate(AUDIT_KEY_ID, governance::GOV_SIG_ALG, &mut OsRng)
        .unwrap()
        .write(
            &state.audit_keystore(),
            &RootWrap::Passphrase(&test_passphrase()),
            &mut OsRng,
        )
        .unwrap();
    // What `mg-admin init` also creates: the ledger and its signed checkpoint.
    http_gateway::boot::init_audit_ledger(&state, &RootWrap::Passphrase(&test_passphrase()))
        .unwrap();
    std::fs::write(state.policy(), render_policy(&policy()).unwrap()).unwrap();
    std::fs::write(state.ontology(), ONTOLOGY).unwrap();
    // The gateway boots only on an approved policy and ontology. (AMN-CRY-021)
    http_gateway::boot::approve_state_files(&state, &RootWrap::Passphrase(&test_passphrase()))
        .unwrap();
    state
}

fn policy() -> PolicySet {
    let rule = |id: &str, role: &str, action: &str| Rule {
        id: RuleId(id.into()),
        role: Role(role.into()),
        action: Action(action.into()),
        purpose: None,
        selector: Selector::Any,
        effect: Effect::Permit,
    };
    PolicySet::new(vec![
        rule("worker-channel", "forge-worker", "OpenChannel"),
        rule("worker-sync", "forge-worker", "SyncRecords"),
        rule("analyst-channel", "analyst", "OpenChannel"),
    ])
    .unwrap()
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
    let crl = idp.sign_crl(1, 0, u64::MAX, Default::default()).unwrap();
    std::fs::write(dir.join("mesh.crl"), pq_mtls::encode_crl(&crl)).unwrap();
    // What `mesh issue` also writes: the pinned audit key and the first-start marker.
    // (AMN-CRY-009) [MG-SEC-05]
    std::fs::write(
        dir.join(format!("{service}.audit.pub")),
        audit.export_verifying_key(),
    )
    .unwrap();
    std::fs::write(dir.join(format!("{service}.ledger.first-start")), b"").unwrap();
}

fn worker(identities: &Path, service: &str, state: &Path, jobs: &Path, gateway: &str) -> Output {
    worker_with(identities, service, state, jobs, gateway, &[])
}

fn worker_with(
    identities: &Path,
    service: &str,
    state: &Path,
    jobs: &Path,
    gateway: &str,
    extra: &[&str],
) -> Output {
    Command::new(env!("CARGO_BIN_EXE_forge-worker"))
        .env(
            "MIDGARD_KEYSTORE_PASSPHRASE_FILE",
            attest::keystore::test_support::shared_test_passphrase_file(),
        )
        .args([
            "--identity-dir",
            &identities.display().to_string(),
            "--service",
            service,
            "--state-dir",
            &state.display().to_string(),
            "--jobs",
            &jobs.display().to_string(),
            "--gateway",
            gateway,
            "--once",
        ])
        .args(extra)
        .output()
        .expect("forge-worker runs")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The `message` of the named job's run line.
fn run_line(stdout: &str, job: &str) -> String {
    stdout
        .lines()
        .find(|l| {
            l.contains("\"message\":\"job run\"") && l.contains(&format!("\"job\":\"{job}\""))
        })
        .unwrap_or_else(|| panic!("no run of {job} in {stdout}"))
        .to_string()
}

fn store(state: &StateDir) -> DurableObjectStore {
    let audit = Keystore::read(
        &state.audit_keystore(),
        &RootWrap::Passphrase(&test_passphrase()),
    )
    .unwrap();
    let sealer = KmsSealer::new(Kms::new(fips_provider(), audit.trust_root()));
    DurableObjectStore::open(state.store(), Box::new(sealer), STORE_ID).unwrap()
}

#[test]
fn the_worker_syncs_versioned_datasets_into_the_enclosure_over_the_mesh() {
    let root = scratch("e2e");
    let state = provision(&root.join("enclosure"));
    let idp = Idp::generate("midgard-idp", &mut OsRng).unwrap();
    let identities = root.join("identities");
    issue(&idp, &identities, "http-gateway", &["fabric-gateway"]);
    issue(&idp, &identities, "forge-worker", &["forge-worker"]);
    issue(&idp, &identities, "rogue-worker", &["analyst"]);

    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(
        data.join("facilities.csv"),
        "key,name\nFAC-N,North\nFAC-S,South\n",
    )
    .unwrap();
    std::fs::write(
        data.join("aircraft.csv"),
        "tail,hours,base\nAC-1,100,FAC-N\nAC-2,,FAC-S\n",
    )
    .unwrap();
    let jobs = data.join("jobs.json");
    std::fs::write(&jobs, JOBS).unwrap();

    let (gateway, _lock) = open_state_dir(
        &state,
        Vec::new(),
        &pin(&state),
        &RootWrap::Passphrase(&test_passphrase()),
    )
    .unwrap()
    .into_parts();
    let mesh = spawn_mesh_listener(
        Arc::new(gateway),
        &ServiceIdentity::load(
            &identities,
            "http-gateway",
            &RootWrap::Passphrase(&test_passphrase()),
        )
        .unwrap(),
        DefaultPdp::new(policy()),
        "127.0.0.1:0",
        PURPOSE,
        MeshLimits::default(),
    )
    .unwrap()
    .to_string();
    let worker_state = root.join("worker");

    let first = worker(&identities, "forge-worker", &worker_state, &jobs, &mesh);
    assert!(
        first.status.success(),
        "{}{}",
        text(&first.stdout),
        text(&first.stderr)
    );
    let out = text(&first.stdout);
    assert!(
        run_line(&out, "facilities").contains("2 created, 0 updated"),
        "{out}"
    );
    let aircraft = run_line(&out, "aircraft");
    assert!(
        aircraft.contains("2 created, 0 updated, 2 link(s) added"),
        "{aircraft}"
    );
    assert!(aircraft.contains("\"changed\":\"true\""), "{aircraft}");

    let again = worker(&identities, "forge-worker", &worker_state, &jobs, &mesh);
    assert!(again.status.success(), "{}", text(&again.stderr));
    let aircraft = run_line(&text(&again.stdout), "aircraft");
    assert!(aircraft.contains("\"changed\":\"false\""), "{aircraft}");
    assert!(
        aircraft.contains("0 created, 2 updated, 0 link(s) added"),
        "{aircraft}"
    );

    std::fs::write(
        data.join("aircraft.csv"),
        "tail,hours,base\nAC-1,100,FAC-N\nAC-2,250,FAC-S\n",
    )
    .unwrap();
    let changed = worker(&identities, "forge-worker", &worker_state, &jobs, &mesh);
    assert!(changed.status.success(), "{}", text(&changed.stderr));
    assert!(run_line(&text(&changed.stdout), "aircraft").contains("\"changed\":\"true\""));

    let rogue = worker(
        &identities,
        "rogue-worker",
        &root.join("rogue"),
        &jobs,
        &mesh,
    );
    assert_eq!(rogue.status.code(), Some(1));
    assert!(
        text(&rogue.stdout).contains("refused the sync"),
        "{}",
        text(&rogue.stdout)
    );

    let fabric = store(&state);
    assert_eq!(
        fabric
            .get_object("aircraft/AC-2")
            .and_then(|o| o.properties.get("flight_hours")),
        Some(&Value::Int(250))
    );
    assert_eq!(
        fabric
            .get_object("facility/FAC-S")
            .and_then(|o| o.properties.get("name")),
        Some(&Value::Text("South".into()))
    );
    assert_eq!(fabric.neighbors("aircraft/AC-1", "aircraft_base").len(), 1);

    // Every distinct version is kept: facilities once, aircraft before and after.
    let worker_identity = ServiceIdentity::load(
        &identities,
        "forge-worker",
        &RootWrap::Passphrase(&test_passphrase()),
    )
    .unwrap();
    let datasets = DurableDatasetStore::open(
        worker_state.join("datasets"),
        worker_identity.data_kms().unwrap(),
        worker_identity.data_sealer().unwrap(),
    )
    .unwrap();
    assert_eq!(datasets.len(), 3);

    let _ = std::fs::remove_dir_all(&root);
}

/// The audit key the operator pins the gateway to, from outside the keystore it
/// checks. [MG-SEC-05]
fn pin(state: &StateDir) -> audit_writer::PinnedKey {
    audit_writer::PinnedKey::new(
        attest::Keystore::read(
            &state.audit_keystore(),
            &RootWrap::Passphrase(&test_passphrase()),
        )
        .unwrap()
        .verifying_key,
    )
}

const S3_ACCESS_KEY: &str = "forge-reader";
const S3_SECRET_KEY: &str = "s3cr3t/key+sealed-for-the-worker";

/// An S3-compatible server holding one object of facilities under `exports/`, which
/// answers only requests signed with [`S3_SECRET_KEY`]; returns its address and the
/// number of requests whose signature verified.
fn fake_s3() -> (String, Arc<std::sync::atomic::AtomicUsize>) {
    use std::io::{BufRead, BufReader, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let verified = Arc::new(AtomicUsize::new(0));
    let counter = verified.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            if reader.read_line(&mut line).is_err() {
                continue;
            }
            let target = line.split_whitespace().nth(1).unwrap_or("").to_string();
            let mut headers = Vec::new();
            loop {
                let mut h = String::new();
                if reader.read_line(&mut h).unwrap_or(0) == 0 {
                    break;
                }
                let h = h.trim_end();
                if h.is_empty() {
                    break;
                }
                let (k, v) = h.split_once(':').unwrap();
                headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
            }
            let header = |name: &str| {
                headers
                    .iter()
                    .find(|(k, _)| k == name)
                    .map(|(_, v)| v.clone())
                    .unwrap_or_default()
            };
            let (path, query_string) = target.split_once('?').unwrap_or((&target, ""));
            let query: Vec<(String, String)> = query_string
                .split('&')
                .filter(|p| !p.is_empty())
                .map(|p| {
                    let (k, v) = p.split_once('=').unwrap_or((p, ""));
                    (k.to_string(), v.replace("%2F", "/"))
                })
                .collect();
            let signed: Vec<(String, String)> = ["host", "x-amz-content-sha256", "x-amz-date"]
                .iter()
                .map(|h| (h.to_string(), header(h)))
                .collect();
            let expected = forge_connector_sdk::sigv4::authorization(
                &forge_connector_sdk::sigv4::Request {
                    method: "GET",
                    path,
                    query: &query,
                    headers: &signed,
                    payload_sha256: &header("x-amz-content-sha256"),
                },
                "eu-west-2",
                "s3",
                &header("x-amz-date"),
                forge_connector_sdk::sigv4::Credentials {
                    access_key: S3_ACCESS_KEY,
                    secret_key: S3_SECRET_KEY,
                },
            );
            let (status, body) = if header("authorization") != expected {
                (
                    "403 Forbidden",
                    "<Error><Code>SignatureDoesNotMatch</Code></Error>".to_string(),
                )
            } else {
                counter.fetch_add(1, Ordering::SeqCst);
                if path == "/fleet" {
                    (
                        "200 OK",
                        "<ListBucketResult><Contents><Key>exports/facilities.csv</Key>\
                         <LastModified>2026-09-01T10:00:00.000Z</LastModified><Size>1</Size>\
                         </Contents><IsTruncated>false</IsTruncated></ListBucketResult>"
                            .to_string(),
                    )
                } else {
                    ("200 OK", "key,name\nFAC-E,East\nFAC-W,West\n".to_string())
                }
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/xml\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (addr, verified)
}

/// The worker binary starts with a credential sealed under its own custody root, as
/// `mg-admin forge seal-credential` writes it, and completes a sync from an S3 source
/// that checks every request's signature; the secrets directory holds nothing in
/// clear. (AMN-CRY-006) [NFR-SEC-1] [NFR-PQ-2] [FR-F-2]
#[test]
fn the_worker_syncs_with_a_sealed_credential() {
    let root = scratch("sealed");
    let state = provision(&root.join("enclosure"));
    let idp = Idp::generate("midgard-idp", &mut OsRng).unwrap();
    let identities = root.join("identities");
    issue(&idp, &identities, "http-gateway", &["fabric-gateway"]);
    issue(&idp, &identities, "forge-worker", &["forge-worker"]);

    let (s3, verified) = fake_s3();
    let (host, port) = s3.rsplit_once(':').unwrap();
    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let jobs = data.join("jobs.json");
    std::fs::write(
        &jobs,
        format!(
            r#"{{ "version": 1, "jobs": [ {{ "id": "facilities", "every": 300,
              "source": {{ "s3": {{ "host": "{host}", "port": {port}, "region": "eu-west-2",
                                   "bucket": "fleet", "prefix": "exports/",
                                   "accessKey": "{S3_ACCESS_KEY}", "secretKey": "fleet-key" }},
                          "columns": [ {{ "name": "key", "type": "text" }},
                                       {{ "name": "name", "type": "text" }} ] }},
              "objects": {{ "type": "facility", "key": "key", "marking": "internal",
                            "purposes": ["operations"], "properties": {{ "name": "name" }} }} }} ] }}"#
        ),
    )
    .unwrap();

    // Sealed for the worker, as `mg-admin forge seal-credential` seals it.
    let secrets = root.join("secrets");
    std::fs::create_dir_all(&secrets).unwrap();
    let worker_identity = ServiceIdentity::load(
        &identities,
        "forge-worker",
        &RootWrap::Passphrase(&test_passphrase()),
    )
    .unwrap();
    let sealed = forge_connector_sdk::seal_credential(
        &worker_identity.data_kms().unwrap(),
        &forge_connector_sdk::CredentialRef::new("fleet-key"),
        S3_SECRET_KEY.as_bytes(),
        &mut OsRng,
    )
    .unwrap();
    std::fs::write(secrets.join("fleet-key.sealed"), sealed.encode()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let sealed_file = secrets.join("fleet-key.sealed");
        std::fs::set_permissions(&sealed_file, std::fs::Permissions::from_mode(0o440)).unwrap();
    }
    let secrets_arg = secrets.display().to_string();

    let (gateway, _lock) = open_state_dir(
        &state,
        Vec::new(),
        &pin(&state),
        &RootWrap::Passphrase(&test_passphrase()),
    )
    .unwrap()
    .into_parts();
    let mesh = spawn_mesh_listener(
        Arc::new(gateway),
        &ServiceIdentity::load(
            &identities,
            "http-gateway",
            &RootWrap::Passphrase(&test_passphrase()),
        )
        .unwrap(),
        DefaultPdp::new(policy()),
        "127.0.0.1:0",
        PURPOSE,
        MeshLimits::default(),
    )
    .unwrap()
    .to_string();

    let run = worker_with(
        &identities,
        "forge-worker",
        &root.join("worker"),
        &jobs,
        &mesh,
        &["--secrets-dir", &secrets_arg],
    );
    assert!(
        run.status.success(),
        "{}{}",
        text(&run.stdout),
        text(&run.stderr)
    );
    assert!(
        run_line(&text(&run.stdout), "facilities").contains("2 created"),
        "{}",
        text(&run.stdout)
    );
    assert!(verified.load(std::sync::atomic::Ordering::SeqCst) >= 2);
    let fabric = store(&state);
    assert_eq!(
        fabric
            .get_object("facility/FAC-W")
            .and_then(|o| o.properties.get("name")),
        Some(&Value::Text("West".into()))
    );

    // A plaintext secret is not read without --plaintext-secrets: the worker stops at
    // start, naming the command that seals it.
    std::fs::remove_file(secrets.join("fleet-key.sealed")).unwrap();
    std::fs::write(secrets.join("fleet-key"), S3_SECRET_KEY).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let plain = secrets.join("fleet-key");
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o400)).unwrap();
    }
    let refused = worker_with(
        &identities,
        "forge-worker",
        &root.join("worker"),
        &jobs,
        &mesh,
        &["--secrets-dir", &secrets_arg],
    );
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        text(&refused.stderr).contains("seal-credential"),
        "{}",
        text(&refused.stderr)
    );

    let _ = std::fs::remove_dir_all(&root);
}

/// A job that names a source across the network, with no egress route, stops the
/// worker at start — before it loads its identity or connects anywhere — unless the
/// operator overrides it; the override is logged as a security event and recorded in
/// the worker's audit ledger. (AMN-CRY-002) [NFR-SEC-1]
#[test]
fn a_source_across_the_network_without_a_route_stops_the_worker() {
    let root = scratch("plaintext");
    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let jobs = data.join("jobs.json");
    std::fs::write(
        &jobs,
        r#"{ "version": 1, "jobs": [ { "id": "warehouse", "every": 60,
          "source": { "postgres": { "host": "db.example.org", "port": 5432, "database": "d",
                                    "user": "u", "password": "pg-reader", "query": "select 1" },
                      "columns": [ { "name": "key", "type": "text" } ] },
          "objects": { "type": "facility", "key": "key", "marking": "internal",
                       "purposes": ["operations"] } } ] }"#,
    )
    .unwrap();

    // No identity at all: the refusal comes first.
    let refused = worker(
        &root.join("no-identities"),
        "forge-worker",
        &root.join("worker"),
        &jobs,
        "127.0.0.1:1",
    );
    assert_eq!(refused.status.code(), Some(1));
    let stderr = text(&refused.stderr);
    assert!(stderr.contains("db.example.org:5432"), "{stderr}");
    assert!(stderr.contains("--allow-plaintext-egress"), "{stderr}");
    assert!(!root.join("worker").join("worker.ledger").exists());

    // Overridden: the worker starts, warns, and audits the override before any run.
    let idp = Idp::generate("midgard-idp", &mut OsRng).unwrap();
    let identities = root.join("identities");
    issue(&idp, &identities, "forge-worker", &["forge-worker"]);
    let overridden = worker_with(
        &identities,
        "forge-worker",
        &root.join("worker"),
        &jobs,
        "127.0.0.1:1",
        &["--allow-plaintext-egress"],
    );
    let stdout = text(&overridden.stdout);
    assert!(
        stdout.contains("SECURITY") && stdout.contains("OVERRIDE plaintext egress"),
        "{stdout}{}",
        text(&overridden.stderr)
    );
    let identity = ServiceIdentity::load(
        &identities,
        "forge-worker",
        &RootWrap::Passphrase(&test_passphrase()),
    )
    .unwrap();
    let ledger = identity
        .audit_writer(
            root.join("worker").join("worker.ledger"),
            "forge-worker-audit",
        )
        .unwrap();
    // The sealed-state record every new ledger starts with (AMN-CRY-001), the
    // override, then the failed run (the source's secret is not configured).
    assert_eq!(ledger.entries().len(), 3, "{stdout}");

    let _ = std::fs::remove_dir_all(&root);
}
