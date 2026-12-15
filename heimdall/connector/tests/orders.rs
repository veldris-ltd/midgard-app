//! Orders from Heimdall, on the receiving side: what is accepted, that each ticket is
//! acted on at most once whatever is repeated, interrupted or concurrent, and that the
//! limits declared here hold whatever the order says. The last tests run the
//! `heimdall-receiver` binary and reach it over PQ-mTLS. [RF-H-4] [FR-H-5] [NFR-PQ-3]
#![cfg(feature = "backend-fips")]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use attest::keystore::test_support::test_passphrase;
use attest::{Keystore, RootWrap};
use governance::Governance;
use heimdall_connector::receiver::{reply, Accepts, Driver, Receiver, Setup};
use heimdall_connector::{Connectors, Mode, Order, OrderError, Receipt, ReceiptStatus, Sender};
use heimdall_workflow::{ActionClass, ActionTypeCatalog, EffectError, Execution, ProposedAction};
use iam::{Idp, IDP_SIG_ALG};
use policy::{DefaultPdp, Purpose, Resource, ResourceId, Role};
use pq_mtls::{encode_anchor, encode_cert, Authorization, Posture, ServiceId, WorkloadIdentity};
use pqc_agility::backend::fips::provider as fips_provider;
use pqc_agility::OsRng;
use service_runtime::marking::open_marking;
use service_runtime::policy_file::parse_policy;
use service_runtime::{unix_seconds, ServiceIdentity};
use telemetry::MetricsRegistry;

const PURPOSE: &str = "situational-awareness";
const POLICY: &str = r#"{ "version": 1, "rules": [
    { "id": "channel", "role": "feed-gateway", "action": "OpenChannel",
      "resource": "*", "effect": "permit" },
    { "id": "order", "role": "feed-gateway", "action": "SubmitOrder",
      "resource": "*", "effect": "permit" } ] }"#;
const ACCEPTS: &str = r#"{ "version": 1, "from": "heimdall-feed", "accepts": [
    { "actionType": "cue-sensor", "mode": "direct",
      "params": { "bearing": { "min": 0, "max": 180 } } },
    { "actionType": "dispatch-asset", "mode": "handoff",
      "params": { "asset": { "text": 32 } } } ] }"#;

fn scratch(tag: &str) -> PathBuf {
    let uniq = Box::into_raw(Box::new(0u8)) as usize;
    let dir = std::env::temp_dir().join(format!(
        "heimdall-connector-{tag}-{}-{uniq}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// What `mg-admin mesh issue` writes, for `service` under `idp`, loaded.
fn identity(idp: &Idp, dir: &Path, service: &str, role: &str) -> ServiceIdentity {
    let key = Keystore::generate(service, IDP_SIG_ALG, &mut OsRng).unwrap();
    let audit = Keystore::generate(&format!("{service}-audit"), IDP_SIG_ALG, &mut OsRng).unwrap();
    let cert = idp
        .certify(
            &WorkloadIdentity {
                id: ServiceId(service.into()),
                roles: [Role(role.into())].into_iter().collect(),
                sig_alg: IDP_SIG_ALG,
                verifying_key: key.verifying_key.clone(),
            },
            pq_mtls::CertTerms::new(1, 0, u64::MAX, Posture::unclassified()),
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
    ServiceIdentity::load(dir, service, &wrap).unwrap()
}

/// Records what it was asked to do; can be told to panic or to wait.
#[derive(Clone, Default)]
struct Recorder {
    acted: Arc<Mutex<Vec<String>>>,
    panics: Arc<Mutex<bool>>,
    gate: Arc<Mutex<()>>,
}

impl Driver for Recorder {
    fn act(&self, order: &Order, _: &[u8]) -> Result<String, String> {
        self.acted.lock().unwrap().push(order.ticket.clone());
        let _open = self.gate.lock();
        if *self.panics.lock().unwrap() {
            panic!("the power went");
        }
        Ok(format!("did {}", order.action_type))
    }
}

struct Site {
    dir: PathBuf,
    feed: ServiceIdentity,
    sensors: ServiceIdentity,
    driver: Recorder,
    clock: Arc<AtomicU64>,
}

impl Drop for Site {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

type Service = Arc<Receiver<audit_writer::InMemoryLedger>>;

impl Site {
    fn new(tag: &str) -> Self {
        let dir = scratch(tag);
        let idp = Idp::generate("midgard-idp", &mut OsRng).unwrap();
        Self {
            feed: identity(&idp, &dir, "heimdall-feed", "feed-gateway"),
            sensors: identity(&idp, &dir, "sensors", "order-receiver"),
            dir,
            driver: Recorder::default(),
            clock: Arc::new(AtomicU64::new(1_000)),
        }
    }

    /// The receiver as a (re)start opens it.
    fn open(&self) -> Service {
        let clock = self.clock.clone();
        let setup = Setup {
            cert: self.sensors.cert.clone(),
            key: self.sensors.signing_key.clone(),
            anchor: self.sensors.anchor.clone(),
            accepts: Accepts::parse(ACCEPTS).unwrap(),
            handoff: Some(Box::new(self.driver.clone())),
            direct: Some(Box::new(self.driver.clone())),
            stop_file: Some(self.dir.join("STOP")),
            resource: Resource {
                id: ResourceId("heimdall-receiver".into()),
                marking: open_marking(),
                allowed_purposes: [Purpose(PURPOSE.into())].into_iter().collect(),
            },
            purpose: Purpose(PURPOSE.into()),
            clock: Arc::new(move || clock.load(Ordering::SeqCst)),
            metrics: Arc::new(MetricsRegistry::new()),
        };
        let governance =
            Governance::new(DefaultPdp::new(parse_policy(POLICY).unwrap()), &mut OsRng).unwrap();
        Receiver::open(
            setup,
            governance,
            self.dir.join("orders.journal"),
            self.sensors.data_sealer().unwrap(),
        )
        .unwrap()
    }

    fn order(&self, ticket: &str) -> Order {
        Order {
            ticket: ticket.into(),
            receiver: "sensors".into(),
            action_type: "cue-sensor".into(),
            mode: Mode::Direct,
            params: BTreeMap::from([("bearing".to_string(), "90".to_string())]),
            rationale: "look closer".into(),
            marking: "open".into(),
            authorised_by: "user:carol".into(),
            executed_by: "user:carol".into(),
            authorised_at: 900,
            expires_at: 1_800,
        }
    }

    fn signed(&self, order: &Order) -> Vec<u8> {
        order.sign(&self.feed.cert, &self.feed.signing_key).unwrap()
    }

    fn submit(&self, service: &Service, body: &[u8]) -> Vec<u8> {
        service.submit(
            &self.feed.cert.identity,
            &Authorization {
                clearance: Posture::unclassified(),
                purpose: Purpose(PURPOSE.into()),
                purposes: None,
            },
            body,
        )
    }

    /// Submit `order` and verify the receipt.
    fn receipt(&self, service: &Service, order: &Order) -> Receipt {
        let answer = self.submit(service, &self.signed(order));
        assert_eq!(
            answer[0],
            reply::RECEIPT,
            "{}",
            String::from_utf8_lossy(&answer[1..])
        );
        Receipt::verify(
            &answer[1..],
            &self.feed.anchor,
            order,
            &fips_provider(),
            unix_seconds(),
        )
        .unwrap()
    }

    fn acted(&self) -> Vec<String> {
        self.driver.acted.lock().unwrap().clone()
    }
}

#[test]
fn an_order_is_acted_on_once_however_often_it_is_sent() {
    let site = Site::new("once");
    let service = site.open();
    let order = site.order("wf-1");
    let first = site.receipt(&service, &order);
    assert_eq!(first.status, ReceiptStatus::Completed);
    assert_eq!(first.detail, "did cue-sensor");
    // Again, after its expiry, and after a restart: the same receipt, nothing done.
    site.clock.store(9_000, Ordering::SeqCst);
    assert_eq!(site.receipt(&service, &order), first);
    drop(service);
    let service = site.open();
    assert_eq!(site.receipt(&service, &order), first);
    assert_eq!(site.acted(), ["wf-1"]);

    // Another order under the same ticket is told of the conflict, never that nothing was
    // done, and does not disturb the first.
    let mut other = order.clone();
    other.params.insert("bearing".into(), "91".into());
    let answer = site.submit(&service, &site.signed(&other));
    assert_eq!(answer[0], reply::CONFLICT);
    assert_eq!(site.receipt(&service, &order), first);
    assert_eq!(site.acted(), ["wf-1"]);
}

#[test]
fn an_order_interrupted_while_acting_is_never_run_again() {
    let site = Site::new("interrupted");
    let service = site.open();
    let order = site.order("wf-2");
    *site.driver.panics.lock().unwrap() = true;
    let signed = site.signed(&order);
    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        site.submit(&service, &signed)
    }));
    assert!(crashed.is_err());
    *site.driver.panics.lock().unwrap() = false;
    drop(service);

    let service = site.open();
    let receipt = site.receipt(&service, &order);
    assert_eq!(receipt.status, ReceiptStatus::Failed);
    assert!(
        receipt.detail.contains("check what was done"),
        "{receipt:?}"
    );
    assert_eq!(site.receipt(&service, &order), receipt);
    assert_eq!(site.acted(), ["wf-2"], "acted on once, before the crash");
}

#[test]
fn a_copy_sent_while_the_order_runs_is_told_to_ask_again() {
    let site = Site::new("concurrent");
    let service = site.open();
    let order = site.order("wf-3");
    let held = site.driver.gate.lock().unwrap();
    std::thread::scope(|s| {
        let running = s.spawn(|| site.receipt(&service, &order));
        while site.acted().is_empty() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let copy = site.submit(&service, &site.signed(&order));
        assert_eq!(copy[0], reply::IN_PROGRESS);
        drop(held);
        assert_eq!(running.join().unwrap().status, ReceiptStatus::Completed);
    });
    assert_eq!(site.acted(), ["wf-3"]);
}

#[test]
fn an_order_outside_this_receivers_own_terms_is_declined() {
    let site = Site::new("terms");
    let service = site.open();
    let case = |ticket: &str, change: &dyn Fn(&mut Order), why: &str| {
        let mut order = site.order(ticket);
        change(&mut order);
        let r = site.receipt(&service, &order);
        assert_eq!(r.status, ReceiptStatus::Declined, "{ticket}");
        assert!(r.detail.contains(why), "{ticket}: {}", r.detail);
    };
    // Heimdall may allow 359; this site allows 180.
    case(
        "t-limit",
        &|o| {
            o.params.insert("bearing".into(), "270".into());
        },
        "from 0 to 180",
    );
    case(
        "t-extra",
        &|o| {
            o.params.insert("power".into(), "9".into());
        },
        "not declared",
    );
    case("t-none", &|o| o.params.clear(), "required");
    case(
        "t-type",
        &|o| o.action_type = "other".into(),
        "not accepted",
    );
    case(
        "t-mode",
        &|o| o.mode = Mode::Handoff,
        "accepted here as direct",
    );
    case(
        "t-marking",
        &|o| o.marking = "restricted:OPS-N".into(),
        "clearance",
    );
    case("t-expired", &|o| o.expires_at = 1_000, "expired");
    case("t-future", &|o| o.authorised_at = 1_301, "future");
    std::fs::write(site.dir.join("STOP"), b"").unwrap();
    case("t-stop", &|_| {}, "stopped");
    std::fs::remove_file(site.dir.join("STOP")).unwrap();
    // A refusal is final for its ticket, even once the reason has gone.
    case("t-stop", &|_| {}, "stopped");
    assert!(site.acted().is_empty());
}

#[test]
fn only_the_trusted_heimdall_can_order_and_only_this_receiver() {
    let site = Site::new("trust");
    let service = site.open();
    let order = site.order("wf-4");

    let mut tampered = site.signed(&order);
    let at = tampered
        .windows(2)
        .position(|w| w == b"90")
        .expect("the bearing");
    tampered[at] = b'1';
    assert_eq!(site.submit(&service, &tampered)[0], reply::MALFORMED);

    // Signed by another mesh identity, though sent by the right peer.
    let forged = order
        .sign(&site.sensors.cert, &site.sensors.signing_key)
        .unwrap();
    assert_eq!(site.submit(&service, &forged)[0], reply::MALFORMED);

    let mut elsewhere = order.clone();
    elsewhere.receiver = "dispatch".into();
    let answer = site.submit(&service, &site.signed(&elsewhere));
    assert_eq!(answer[0], reply::MALFORMED);

    // A ticket that would name a file elsewhere.
    let escape = site.order("../../etc/passwd");
    assert_eq!(
        site.submit(&service, &site.signed(&escape))[0],
        reply::MALFORMED
    );

    // The right order from another peer.
    let answer = service.submit(
        &site.sensors.cert.identity,
        &Authorization {
            clearance: Posture::unclassified(),
            purpose: Purpose(PURPOSE.into()),
            purposes: None,
        },
        &site.signed(&order),
    );
    assert_eq!(answer[0], reply::DENIED);
    assert!(site.acted().is_empty());
}

#[test]
fn a_receipt_counts_only_for_its_order_from_its_receiver() {
    let site = Site::new("receipt");
    let order = site.order("wf-5");
    let check = |r: &Receipt, by: &ServiceIdentity| {
        Receipt::verify(
            &r.sign(&by.cert, &by.signing_key).unwrap(),
            &site.feed.anchor,
            &order,
            &fips_provider(),
            unix_seconds(),
        )
    };
    let good = Receipt {
        ticket: "wf-5".into(),
        order: order.digest(),
        status: ReceiptStatus::Completed,
        detail: "done".into(),
        at: 1_000,
    };
    assert_eq!(check(&good, &site.sensors), Ok(good.clone()));
    assert!(matches!(
        check(&good, &site.feed),
        Err(OrderError::WrongSigner(_))
    ));
    let mut other = good.clone();
    other.order[0] ^= 1;
    assert_eq!(check(&other, &site.sensors), Err(OrderError::WrongOrder));
    // Direct control cannot be answered with a mere "taken".
    let mut taken = good;
    taken.status = ReceiptStatus::Accepted;
    assert!(check(&taken, &site.sensors).is_err());
}

#[test]
fn a_receiver_file_that_is_not_exact_is_refused() {
    let parse = |s: &str| Accepts::parse(s);
    assert!(parse(ACCEPTS).unwrap().uses(Mode::Direct));
    for bad in [
        ACCEPTS.replace("\"from\"", "\"form\""),
        ACCEPTS.replace("\"mode\": \"direct\"", "\"mode\": \"note\""),
        ACCEPTS.replace("dispatch-asset", "cue-sensor"),
        ACCEPTS.replace("\"version\": 1", "\"version\": 2"),
    ] {
        assert!(parse(&bad).is_err(), "{bad}");
    }
}

// ---- the binary, over PQ-mTLS ------------------------------------------------------

struct Running(Child, String);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(site: &Site, extra: &[&str]) -> Running {
    let state = site.dir.join("state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("policy.json"), POLICY).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_heimdall-receiver"))
        .env(
            "MIDGARD_KEYSTORE_PASSPHRASE_FILE",
            attest::keystore::test_support::shared_test_passphrase_file(),
        )
        .args([
            "--identity-dir",
            &site.dir.display().to_string(),
            "--state-dir",
            &state.display().to_string(),
            "--service",
            "sensors",
            "--bind",
            "127.0.0.1:0",
            "--health-bind",
            "127.0.0.1:0",
        ])
        .args(extra)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("heimdall-receiver starts");
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let serving = loop {
        match lines.next() {
            Some(Ok(l)) if l.contains("\"message\":\"serving\"") => break l,
            Some(_) => continue,
            None => {
                let mut e = String::new();
                let _ = child.stderr.take().unwrap().read_to_string(&mut e);
                panic!("heimdall-receiver exited before serving: {e}");
            }
        }
    };
    std::thread::spawn(move || lines.for_each(drop));
    let from = serving.find("\"mesh\":\"").unwrap() + 8;
    let addr = serving[from..].split('"').next().unwrap().to_string();
    Running(child, addr)
}

fn connectors(addr: &str, server: &str, mode: &str, timeout: u64) -> Connectors {
    let params = match mode {
        "direct" => r#"{ "bearing": { "min": 0, "max": 359 } }"#,
        _ => r#"{ "asset": { "text": 32 } }"#,
    };
    Connectors::parse(
        &format!(
            r#"{{ "version": 1, "connectors": [ {{ "actionType": "act", "mode": "{mode}",
               "addr": "{addr}", "server": "{server}", "timeout": {timeout},
               "params": {params} }} ] }}"#
        ),
        &ActionTypeCatalog::new().with("act", ActionClass::Consequential),
    )
    .unwrap()
}

fn execution(ticket: &str, key: &str, value: &str) -> Execution {
    let now = unix_seconds();
    Execution {
        action: ProposedAction::new(ticket, "act", "look closer")
            .with_param(key, value)
            .with_param("_marking", "open"),
        authorised_by: "user:carol".into(),
        executed_by: "user:carol".into(),
        authorised_at: now,
        expires_at: now + 900,
    }
}

/// A hand-off lands in the inbox beside its signed original, which verifies, and the
/// sender learns whether nothing was sent or the answer was lost.
#[test]
fn the_binary_takes_a_hand_off_into_its_inbox() {
    let site = Site::new("inbox");
    let state = site.dir.join("state");
    let inbox = site.dir.join("inbox");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(
        state.join("receiver.json"),
        r#"{ "version": 1, "from": "heimdall-feed", "accepts": [
            { "actionType": "act", "mode": "handoff", "params": { "asset": { "text": 32 } } } ] }"#,
    )
    .unwrap();
    let running = start(&site, &["--inbox", &inbox.display().to_string()]);
    let feed = reload(&site, "heimdall-feed");
    let sender = Sender::new(Arc::new(feed));

    let route = connectors(&running.1, "sensors", "handoff", 20);
    let act = route.get("act").unwrap();
    let e = execution("wf-1", "asset", "team-7");
    let said = sender.send(act, &e, "open", &|| Ok(())).unwrap();
    assert!(said.contains("accepted by sensors"), "{said}");
    let json = std::fs::read_to_string(inbox.join("wf-1.json")).unwrap();
    assert!(json.contains(r#""asset":"team-7""#), "{json}");
    assert!(json.contains(r#""authorisedBy":"user:carol""#), "{json}");
    assert!(!json.contains("_marking"), "{json}");
    let evidence = std::fs::read(inbox.join("wf-1.order")).unwrap();
    let order = Order::verify(
        &evidence,
        &site.feed.anchor,
        "heimdall-feed",
        "sensors",
        &fips_provider(),
        unix_seconds(),
    )
    .unwrap();
    assert_eq!(order.ticket, "wf-1");

    // Marked above what may be sent there, or outside the limits: it never leaves.
    for (marking, value) in [("internal", "team-7"), ("open", "")] {
        let e = execution("wf-2", "asset", value);
        assert!(matches!(
            sender.send(act, &e, marking, &|| Ok(())),
            Err(EffectError::NotSent(_))
        ));
    }
    // Stopped once the channel is open: not sent, and the receiver never hears of it.
    let stopped = sender.send(act, &execution("wf-4", "asset", "team-7"), "open", &|| {
        Err("held".into())
    });
    assert_eq!(stopped, Err(EffectError::NotSent("held".into())));
    assert!(!inbox.join("wf-4.json").exists());

    // Another identity answering at the address, or nobody: not sent.
    let wrong = connectors(&running.1, "dispatch", "handoff", 20);
    let e = execution("wf-3", "asset", "team-7");
    let sent = sender.send(wrong.get("act").unwrap(), &e, "open", &|| Ok(()));
    assert!(matches!(sent, Err(EffectError::NotSent(_))), "{sent:?}");
    drop(running);
    let gone = connectors("127.0.0.1:1", "sensors", "handoff", 2);
    let sent = sender.send(gone.get("act").unwrap(), &e, "open", &|| Ok(()));
    assert!(matches!(sent, Err(EffectError::NotSent(_))), "{sent:?}");
}

fn reload(site: &Site, service: &str) -> ServiceIdentity {
    ServiceIdentity::load(
        &site.dir,
        service,
        &RootWrap::Passphrase(&test_passphrase()),
    )
    .unwrap()
}

/// Direct control runs the site's command with the order on its input; its exit status
/// is the result; one that overruns is stopped; and an answer lost to a short wait is
/// recovered by asking again, with the command run once.
#[cfg(target_os = "linux")]
#[test]
fn the_binary_drives_a_command_once_and_reports_what_came_of_it() {
    use std::os::unix::fs::PermissionsExt;
    let site = Site::new("driver");
    let state = site.dir.join("state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(
        state.join("receiver.json"),
        r#"{ "version": 1, "from": "heimdall-feed", "accepts": [ { "actionType": "act",
            "mode": "direct", "params": { "bearing": { "min": 0, "max": 359 } } } ] }"#,
    )
    .unwrap();
    let log = site.dir.join("ran");
    let command = site.dir.join("drive.sh");
    std::fs::write(
        &command,
        format!(
            "#!/bin/sh\nread -r order\necho \"$order\" >> {}\ncase \"$order\" in\n\
             *'\"bearing\":\"1\"'*) echo jammed; exit 3;;\n\
             *'\"bearing\":\"2\"'*) /bin/sleep 2; echo slow;;\n\
             *'\"bearing\":\"3\"'*) exec /bin/sleep 30;;\n*) echo pointed;;\nesac\n",
            log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&command, std::fs::Permissions::from_mode(0o755)).unwrap();
    let running = start(
        &site,
        &[
            "--driver",
            &command.display().to_string(),
            "--driver-timeout",
            "4",
        ],
    );
    let feed = reload(&site, "heimdall-feed");
    let sender = Sender::new(Arc::new(feed));
    let patient = connectors(&running.1, "sensors", "direct", 20);
    let hasty = connectors(&running.1, "sensors", "direct", 1);
    let send =
        |c: &Connectors, e: &Execution| sender.send(c.get("act").unwrap(), e, "open", &|| Ok(()));

    let said = send(&patient, &execution("wf-0", "bearing", "90")).unwrap();
    assert!(said.contains("completed by sensors: pointed"), "{said}");
    match send(&patient, &execution("wf-1", "bearing", "1")) {
        Err(EffectError::Rejected(m)) => assert!(m.contains("jammed"), "{m}"),
        other => panic!("{other:?}"),
    }
    let slow = execution("wf-2", "bearing", "2");
    let lost = send(&hasty, &slow);
    assert!(matches!(lost, Err(EffectError::Unconfirmed(_))), "{lost:?}");
    let said = loop {
        match send(&patient, &slow) {
            Err(EffectError::Unconfirmed(_)) => {
                std::thread::sleep(std::time::Duration::from_millis(200))
            }
            other => break other.unwrap(),
        }
    };
    assert!(said.contains("slow"), "{said}");
    match send(&patient, &execution("wf-3", "bearing", "3")) {
        Err(EffectError::Rejected(m)) => assert!(m.contains("stopped after 4 s"), "{m}"),
        other => panic!("{other:?}"),
    }
    let ran = std::fs::read_to_string(&log).unwrap();
    assert_eq!(ran.matches("\"wf-2\"").count(), 1, "{ran}");
}

/// A wrapper that starts a tool and waits for it, or leaves it running: the order is over
/// only when the tool is, and an order that overruns takes the tool down with it, so the
/// next order never runs beside it. [RF-H-4] [FR-H-5]
#[cfg(target_os = "linux")]
#[test]
fn stopping_a_command_stops_all_it_started_before_the_next_order() {
    use std::os::unix::fs::PermissionsExt;
    let site = Site::new("group");
    let state = site.dir.join("state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(
        state.join("receiver.json"),
        r#"{ "version": 1, "from": "heimdall-feed", "accepts": [ { "actionType": "act",
            "mode": "direct", "params": { "bearing": { "min": 0, "max": 359 } } } ] }"#,
    )
    .unwrap();
    let log = site.dir.join("tool.log");
    let script = |name: &str, body: String| {
        let path = site.dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.display().to_string()
    };
    let l = log.display();
    let tool = script(
        "tool.sh",
        format!("echo start-$1 >> {l}\n/bin/sleep $2\necho moved-$1 >> {l}"),
    );
    // Bearing 1 overruns and waits for its tool; 2 leaves its tool running and returns.
    let drive = script(
        "drive.sh",
        format!(
            "read -r order\ncase \"$order\" in\n\
             *'\"bearing\":\"1\"'*) {tool} A 6; echo late;;\n\
             *'\"bearing\":\"2\"'*) {tool} B 1 & echo left;;\n\
             *) {tool} C 0;;\nesac"
        ),
    );
    let running = start(&site, &["--driver", &drive, "--driver-timeout", "3"]);
    let sender = Sender::new(Arc::new(reload(&site, "heimdall-feed")));
    let connectors = connectors(&running.1, "sensors", "direct", 20);
    let send = |ticket: &str, bearing: &str| {
        sender.send(
            connectors.get("act").unwrap(),
            &execution(ticket, "bearing", bearing),
            "open",
            &|| Ok(()),
        )
    };
    let read = || std::fs::read_to_string(&log).unwrap();

    match send("wf-a", "1") {
        Err(EffectError::Rejected(m)) => assert!(m.contains("stopped after 3 s"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(read(), "start-A\n");
    let said = send("wf-b", "2").unwrap();
    assert!(said.contains("left"), "{said}");
    assert_eq!(read(), "start-A\nstart-B\nmoved-B\n", "B ended first");
    send("wf-c", "3").unwrap();
    // Long enough for A's tool to have moved, had it been left running.
    std::thread::sleep(std::time::Duration::from_secs(6));
    assert_eq!(read(), "start-A\nstart-B\nmoved-B\nstart-C\nmoved-C\n");
}
