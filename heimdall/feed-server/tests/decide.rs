//! RF-CA-10 and RF-H-4, in the service: options generated only from what the caller
//! may read, refused whole when ungrounded, explicit when Mimir cannot answer, and
//! recorded with their lineage; the human-gated workflow, where the proposer cannot
//! decide and a proposal is seen only by those cleared for what it cites; and the
//! relay that carries a signed-in user at the meet of their clearance and the
//! gateway's. [AC-RF-CA-10a] [AC-RF-CA-10b] [AC-RF-CA-10c] [AC-RF-CA-10d]
//! [AC-RF-CA-10e] [NFR-AI-1] [NFR-SEC-2]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use attest::Keystore;
use audit_writer::{AuditError, LedgerId, Outcome, Sealer};
use governance::Governance;
use heimdall_connector::receiver::{Accepts, Driver, Receiver, Setup};
use heimdall_connector::{Connectors, Order, Sender};
use heimdall_decision_support::{
    AssembledPrompt, DecisionError, ModelTrace, OptionProvider, UnavailableOptionProvider,
};
use heimdall_feed_gateway::{encode_signed_observation, sign_observation, FeedSequencer};
use heimdall_feed_server::{
    outcome, parse_feed_markings, FeedService, IngestLimits, OptionsProviderFactory, OrderHold,
    PictureState, SequenceFile, DECIDE_ACTION, LIST_WORKFLOWS, READ_PICTURE, REQUEST_OPTIONS,
};
use heimdall_picture::{FeedId, Observation};
use heimdall_store::{DurablePicture, DurableWorkflow};
use heimdall_workflow::{ActionClass, ActionTypeCatalog};
use iam::IDP_SIG_ALG;
use policy::{
    ClassificationLevel, Compartment, DefaultPdp, Marking, Purpose, Resource, ResourceId, Role,
};
use pq_mtls::{Authorization, Posture, ServiceId, WorkloadIdentity};
use pqc_agility::backend::fips::{provider as fips_provider, FipsSig};
use pqc_agility::{OsRng, SignatureScheme, SigningKey};
use service_runtime::json::{parse, Json};
use service_runtime::marking::open_marking;
use service_runtime::policy_file::parse_policy;
use service_runtime::ServiceIdentity;
use telemetry::MetricsRegistry;

const POLICY: &str = r#"{
  "version": 1,
  "rules": [
    { "id": "source-ingest", "role": "feed-source", "action": "Ingest",
      "resource": "*", "effect": "permit" },
    { "id": "r-read", "role": "picture-reader", "action": "ReadPicture",
      "resource": "*", "effect": "permit" },
    { "id": "r-options", "role": "picture-reader", "action": "RequestOptions",
      "resource": "*", "effect": "permit" },
    { "id": "r-list", "role": "picture-reader", "action": "ReadWorkflows",
      "resource": "*", "effect": "permit" },
    { "id": "r-propose", "role": "picture-reader", "action": "ProposeAction",
      "resource": "*", "effect": "permit" },
    { "id": "r-decide", "role": "picture-reader", "action": "DecideAction",
      "resource": "*", "effect": "permit" },
    { "id": "d-list", "role": "workflow-decider", "action": "ReadWorkflows",
      "resource": "*", "effect": "permit" },
    { "id": "d-decide", "role": "workflow-decider", "action": "DecideAction",
      "resource": "*", "effect": "permit" },
    { "id": "d-execute", "role": "workflow-decider", "action": "ExecuteAction",
      "resource": "*", "effect": "permit" },
    { "id": "r-execute", "role": "picture-reader", "action": "ExecuteAction",
      "resource": "*", "effect": "permit" },
    { "id": "d-hold", "role": "workflow-decider", "action": "HoldOrders",
      "resource": "*", "effect": "permit" },
    { "id": "r-hold", "role": "picture-reader", "action": "HoldOrders",
      "resource": "*", "effect": "permit" },
    { "id": "ap-hold", "role": "approver", "action": "HoldOrders",
      "resource": "*", "effect": "permit" },
    { "id": "relay", "role": "heimdall-relay", "action": "Relay",
      "resource": "*", "effect": "permit" },
    { "id": "op-read", "role": "operator", "action": "ReadPicture",
      "resource": "*", "effect": "permit" },
    { "id": "op-options", "role": "operator", "action": "RequestOptions",
      "resource": "*", "effect": "permit" },
    { "id": "op-propose", "role": "operator", "action": "ProposeAction",
      "resource": "*", "effect": "permit" },
    { "id": "ap-list", "role": "approver", "action": "ReadWorkflows",
      "resource": "*", "effect": "permit" },
    { "id": "ap-decide", "role": "approver", "action": "DecideAction",
      "resource": "*", "effect": "permit" }
  ]
}"#;

const PURPOSE: &str = "situational-awareness";
const NOW: u64 = 1_800_000_000;

/// Binds the AAD without a KEM backend: these tests are about decisions, not sealing.
struct AadSealer;
impl Sealer for AadSealer {
    fn seal(&self, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, AuditError> {
        let mut o = (aad.len() as u32).to_le_bytes().to_vec();
        o.extend_from_slice(aad);
        o.extend_from_slice(plaintext);
        Ok(o)
    }
    fn unseal(&self, aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>, AuditError> {
        let n = sealed
            .get(..4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
            .ok_or_else(|| AuditError::Store("short".into()))?;
        if sealed.get(4..4 + n) != Some(aad) {
            return Err(AuditError::Store("aad mismatch".into()));
        }
        Ok(sealed[4 + n..].to_vec())
    }
}

/// What the stand-in model was asked: the marking declared and the prompt body.
type Seen = Arc<Mutex<Vec<(Marking, String)>>>;

/// A stand-in for Mimir: records each prompt and answers `response`, as model
/// `granite-test` at Mimir audit sequence 7.
struct Recording {
    seen: Seen,
    marking: Marking,
    response: Arc<Mutex<String>>,
}

impl OptionProvider for Recording {
    fn generate(&self, prompt: &AssembledPrompt) -> Result<String, DecisionError> {
        self.generate_traced(prompt).map(|(t, _)| t)
    }
    fn generate_traced(
        &self,
        prompt: &AssembledPrompt,
    ) -> Result<(String, Option<ModelTrace>), DecisionError> {
        self.seen
            .lock()
            .unwrap()
            .push((self.marking.clone(), prompt.full_text()));
        Ok((
            self.response.lock().unwrap().clone(),
            Some(ModelTrace {
                model_id: "granite-test".into(),
                audit_seq: 7,
            }),
        ))
    }
}

struct Peer {
    identity: WorkloadIdentity,
    channel: Authorization,
}

fn peer(service: &str, role: &str, level: ClassificationLevel, compartments: &[&str]) -> Peer {
    let (verifying_key, _) = FipsSig::new(IDP_SIG_ALG).keypair(&mut OsRng).unwrap();
    Peer {
        identity: WorkloadIdentity {
            id: ServiceId(service.into()),
            roles: [Role(role.into())].into_iter().collect(),
            sig_alg: IDP_SIG_ALG,
            verifying_key,
        },
        channel: Authorization {
            clearance: Posture {
                level,
                compartments: compartments
                    .iter()
                    .map(|c| Compartment(c.to_string()))
                    .collect(),
            },
            purpose: Purpose(PURPOSE.into()),
            purposes: None,
        },
    }
}

struct Source {
    peer: Peer,
    key: SigningKey,
    sequence: FeedSequencer,
}

fn source(feed: &str) -> Source {
    let (verifying_key, key) = FipsSig::new(IDP_SIG_ALG).keypair(&mut OsRng).unwrap();
    Source {
        peer: Peer {
            identity: WorkloadIdentity {
                id: ServiceId(feed.into()),
                roles: [Role("feed-source".into())].into_iter().collect(),
                sig_alg: IDP_SIG_ALG,
                verifying_key,
            },
            channel: Authorization {
                clearance: Posture::unclassified(),
                purpose: Purpose(PURPOSE.into()),
                purposes: None,
            },
        },
        key,
        sequence: FeedSequencer::new(),
    }
}

struct Fixture {
    service: Arc<FeedService<audit_writer::InMemoryLedger>>,
    seen: Seen,
    response: Arc<Mutex<String>>,
    dir: PathBuf,
    clock: Arc<AtomicU64>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A service whose `radar-1` observations are marked restricted:OPS-N and whose `ais`
/// observations are open, holding entity `R` from radar-1 and `O` from ais, with the
/// stand-in model, the workflow and a catalogue of `cue-sensor` (consequential) and
/// `annotate-track` (informational).
fn fixture(tag: &str) -> Fixture {
    fixture_with(tag, Provider::Recording)
}

/// Which Mimir the fixture's service asks.
enum Provider {
    /// The recording stand-in.
    Recording,
    /// One that fails as an unreachable Mimir does.
    Unreachable,
    /// None configured.
    None,
}

fn fixture_with(tag: &str, provider: Provider) -> Fixture {
    let uniq = Box::into_raw(Box::new(0u8)) as usize;
    let dir = std::env::temp_dir().join(format!(
        "heimdall-feed-decide-{tag}-{}-{uniq}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let durable = DurablePicture::open(dir.join("picture.sealed"), Box::new(AadSealer)).unwrap();
    let (file, sequences) =
        SequenceFile::open(dir.join("feed-sequences.sealed"), Box::new(AadSealer)).unwrap();
    let markings = parse_feed_markings(open_marking(), "radar-1=restricted:OPS-N").unwrap();
    let state = PictureState::recover(durable)
        .with_sequences(file, sequences)
        .with_feed_markings(markings)
        .unwrap();
    let governance =
        Governance::new(DefaultPdp::new(parse_policy(POLICY).unwrap()), &mut OsRng).unwrap();
    let clock = Arc::new(AtomicU64::new(NOW));
    let service = FeedService::new(
        state,
        governance,
        Arc::new(RwLock::new(fips_provider())),
        Resource {
            id: ResourceId("heimdall-feed".into()),
            marking: open_marking(),
            allowed_purposes: [Purpose(PURPOSE.into())].into_iter().collect(),
        },
        Purpose(PURPOSE.into()),
        {
            let clock = clock.clone();
            Arc::new(move || clock.load(Ordering::SeqCst))
        },
        Arc::new(MetricsRegistry::new()),
        IngestLimits::default(),
    );
    let (vk, sk) = FipsSig::new(IDP_SIG_ALG).keypair(&mut OsRng).unwrap();
    let workflow = DurableWorkflow::open(
        dir.join("workflow"),
        Box::new(AadSealer),
        Box::new(AadSealer),
        Box::new(FipsSig::new(IDP_SIG_ALG)),
        sk,
        vk,
        LedgerId("heimdall-workflow-audit".into()),
    )
    .unwrap();
    service.set_workflow(
        workflow,
        ActionTypeCatalog::new()
            .with("cue-sensor", ActionClass::Consequential)
            .with("annotate-track", ActionClass::Informational),
    );
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let response = Arc::new(Mutex::new(String::new()));
    let (s, r) = (seen.clone(), response.clone());
    match provider {
        Provider::Recording => service.set_options_provider(Arc::new(move |marking| {
            Box::new(Recording {
                seen: s.clone(),
                marking,
                response: r.clone(),
            })
        })),
        Provider::Unreachable => {
            let factory: OptionsProviderFactory = Arc::new(|_| Box::new(UnavailableOptionProvider));
            service.set_options_provider(factory)
        }
        Provider::None => {}
    }

    let f = Fixture {
        service,
        seen,
        response,
        dir,
        clock,
    };
    for (feed, entity) in [("radar-1", "R"), ("ais", "O")] {
        let s = source(feed);
        let obs = Observation::new(
            format!("{feed}-{entity}"),
            FeedId(feed.into()),
            "air-track",
            entity,
            NOW,
        )
        .with_sequence(s.sequence.next());
        let signed = sign_observation(&FipsSig::new(IDP_SIG_ALG), &s.key, obs).unwrap();
        let reply = f.service.ingest(
            &s.peer.identity,
            &s.peer.channel,
            &encode_signed_observation(&signed),
        );
        assert_eq!(reply[0], outcome::ACCEPTED, "{}", text(&reply));
    }
    f
}

fn text(reply: &[u8]) -> String {
    String::from_utf8_lossy(&reply[1..]).into_owned()
}

fn json(reply: &[u8]) -> Json {
    assert_eq!(reply[0], outcome::ACCEPTED, "{}", text(reply));
    parse(&text(reply)).expect("JSON")
}

fn open_analyst() -> Peer {
    peer(
        "analyst-open",
        "picture-reader",
        ClassificationLevel::UNCLASSIFIED,
        &[],
    )
}

fn cleared_analyst() -> Peer {
    peer(
        "analyst-ops",
        "picture-reader",
        ClassificationLevel::SECRET,
        &["OPS-N"],
    )
}

fn commander() -> Peer {
    peer(
        "commander",
        "workflow-decider",
        ClassificationLevel::SECRET,
        &["OPS-N"],
    )
}

impl Fixture {
    fn answer(&self, response: &str) {
        *self.response.lock().unwrap() = response.to_string();
    }

    fn call(&self, who: &Peer, method: &str, body: &str) -> Vec<u8> {
        let caller = heimdall_feed_server::Caller::direct(&who.identity, &who.channel);
        match method {
            REQUEST_OPTIONS => self.service.request_options_as(&caller, body.as_bytes()),
            LIST_WORKFLOWS => self.service.list_workflows_as(&caller, body.as_bytes()),
            "ProposeAction" => self.service.propose_as(&caller, body.as_bytes()),
            DECIDE_ACTION => self.service.decide_as(&caller, body.as_bytes()),
            "ExecuteAction" => self.service.execute_as(&caller, body.as_bytes()),
            "HoldOrders" => self.service.hold_orders_as(&caller, body.as_bytes()),
            "Relay" => self
                .service
                .relay(&who.identity, &who.channel, body.as_bytes()),
            READ_PICTURE => self.service.read_picture_as(&caller, body.as_bytes()),
            other => panic!("{other}"),
        }
    }

    fn ask(&self, who: &Peer) -> Json {
        json(&self.call(who, REQUEST_OPTIONS, r#"{"decisionPoint": "What now?"}"#))
    }

    fn last_prompt(&self) -> (Marking, String) {
        self.seen
            .lock()
            .unwrap()
            .last()
            .cloned()
            .expect("the model was asked")
    }

    fn workflow_ids(&self, who: &Peer) -> Vec<String> {
        let list = json(&self.call(who, LIST_WORKFLOWS, ""));
        match list.get("workflows") {
            Some(Json::Arr(rows)) => rows
                .iter()
                .map(|r| r.str_field("id").unwrap().to_string())
                .collect(),
            _ => panic!("no workflows"),
        }
    }

    fn last_entry(&self) -> audit_writer::SealedEntry {
        self.service.audit_entries().last().cloned().unwrap()
    }
}

fn one_option(cite: &str) -> String {
    format!(
        r#"{{"options": [{{"rank": 1, "title": "Cue the sensor", "summary": "Look closer.",
            "citations": ["{cite}"], "expected_effect": "a tighter track",
            "risks": ["tasking cost"]}}], "unsupported": null}}"#
    )
}

/// AC-RF-CA-10d: an entity above the caller's clearance is in neither the prompt nor
/// any citation, and the prompt declares the marking of what it holds.
#[test]
fn options_are_generated_only_from_what_the_caller_may_read() {
    let f = fixture("bounded");
    f.answer(&one_option("entity:O"));

    let open = f.ask(&open_analyst());
    assert_eq!(open.str_field("status"), Some("options"), "{open:?}");
    let (marking, prompt) = f.last_prompt();
    assert!(prompt.contains("entity:O"), "{prompt}");
    assert!(
        !prompt.contains("entity:R"),
        "R is above the reader: {prompt}"
    );
    assert!(!prompt.contains("radar-1"), "nor its feed: {prompt}");
    assert_eq!(marking, open_marking());

    let cleared = f.ask(&cleared_analyst());
    assert_eq!(cleared.str_field("status"), Some("options"));
    let (marking, prompt) = f.last_prompt();
    assert!(
        prompt.contains("entity:R") && prompt.contains("entity:O"),
        "{prompt}"
    );
    assert_eq!(marking.level, ClassificationLevel::SECRET);
    assert!(marking.compartments.contains(&Compartment("OPS-N".into())));

    // A model that cites what the open reader may not read is refused whole.
    f.answer(&one_option("entity:R"));
    let refused = f.ask(&open_analyst());
    assert_eq!(refused.str_field("status"), Some("rejected"));
    assert_eq!(refused.str_field("reason"), Some("unresolved"));
    assert!(refused.get("options").is_none(), "no option is offered");
}

/// AC-RF-CA-10b: one uncited option refuses the response, and the refusal is audited.
#[test]
fn an_ungrounded_response_is_refused_whole_and_audited() {
    let f = fixture("ungrounded");
    f.answer(
        r#"{"options": [
            {"rank": 1, "title": "Good", "summary": "s", "citations": ["entity:O"],
             "expected_effect": "e", "risks": ["r"]},
            {"rank": 2, "title": "Bare", "summary": "s", "citations": [],
             "expected_effect": "e", "risks": ["r"]}], "unsupported": null}"#,
    );
    let refused = f.ask(&cleared_analyst());
    assert_eq!(refused.str_field("status"), Some("rejected"));
    assert_eq!(refused.str_field("reason"), Some("uncited"));
    let entry = f.last_entry();
    assert_eq!(entry.record.action.0, "RequestOptions: rejected");
    assert_eq!(entry.record.context.outcome, Outcome::Refused);
    assert_eq!(entry.record.context.reason.as_deref(), Some("uncited"));
    assert_eq!(
        refused.str_field("id"),
        Some(format!("opt-{}", entry.seq).as_str())
    );

    f.answer("not json at all");
    assert_eq!(
        f.ask(&cleared_analyst()).str_field("reason"),
        Some("malformed")
    );

    f.answer(r#"{"options": [], "unsupported": "the picture does not bear on it"}"#);
    let none = f.ask(&cleared_analyst());
    assert_eq!(none.str_field("status"), Some("insufficient-evidence"));
    assert_eq!(
        none.str_field("reason"),
        Some("the picture does not bear on it")
    );
}

/// AC-RF-CA-10c: with Mimir unreachable, or not configured, the answer is a typed
/// `unavailable`, recorded, and the picture is still read.
#[test]
fn unavailable_is_explicit_and_the_picture_is_unaffected() {
    for (tag, provider) in [
        ("unreachable", Provider::Unreachable),
        ("unconfigured", Provider::None),
    ] {
        let f = fixture_with(tag, provider);
        let reply = f.ask(&open_analyst());
        assert_eq!(
            reply.str_field("status"),
            Some("unavailable"),
            "{tag}: {reply:?}"
        );
        assert!(reply.get("options").is_none());
        let entry = f.last_entry();
        assert_eq!(entry.record.action.0, "RequestOptions: unavailable");
        assert_eq!(entry.record.context.outcome, Outcome::Failed);
        assert_eq!(
            reply.str_field("id"),
            Some(format!("opt-{}", entry.seq).as_str())
        );

        let picture = json(&f.call(&open_analyst(), READ_PICTURE, ""));
        assert_eq!(
            picture.get("total"),
            Some(&Json::Int(1)),
            "{tag}: {picture:?}"
        );
    }
}

/// AC-RF-CA-10e: the ledger entry names the prompt and its version, the picture the
/// prompt held, the model and Mimir's sequence, the caller and the time.
#[test]
fn the_lineage_reconstructs_the_response() {
    let f = fixture("lineage");
    f.answer(&one_option("entity:O"));
    let offered = f.ask(&open_analyst());
    let entry = f.last_entry();
    assert_eq!(
        offered.str_field("id"),
        Some(format!("opt-{}", entry.seq).as_str())
    );
    assert_eq!(entry.record.action.0, "RequestOptions: options");
    assert_eq!(entry.record.actor.0, "analyst-open");
    assert_eq!(entry.record.ts.0, NOW.to_string());
    let line = entry.record.context.target.clone().unwrap();
    for part in [
        "prompt=A.8@sha256:",
        ";picture=sha256:",
        ";entities=1;",
        ";decision-point=sha256:",
        ";model=granite-test;mimir-seq=7",
    ] {
        assert!(line.contains(part), "{part} in {line}");
    }
    let lineage = offered.get("lineage").unwrap();
    assert_eq!(lineage.str_field("model"), Some("granite-test"));
    assert_eq!(lineage.get("mimirAuditSeq"), Some(&Json::Int(7)));
    assert_eq!(lineage.get("entities"), Some(&Json::Int(1)));
}

/// RF-H-4: an offered option becomes a proposal; its proposer cannot decide it;
/// someone else can; execution with no effector fails closed and stays authorised.
#[test]
fn an_option_becomes_a_proposal_someone_else_decides() {
    let f = fixture("workflow");
    f.answer(&one_option("entity:R"));
    let analyst = cleared_analyst();
    let offered = f.ask(&analyst);
    let options_id = offered.str_field("id").unwrap().to_string();

    let proposed = json(&f.call(
        &analyst,
        "ProposeAction",
        &format!(r#"{{"actionType": "cue-sensor", "options": "{options_id}", "rank": 1}}"#),
    ));
    let id = proposed.str_field("id").unwrap().to_string();
    assert!(id.starts_with("wf-"));

    let row = json(&f.call(&commander(), LIST_WORKFLOWS, ""));
    let row = match row.get("workflows") {
        Some(Json::Arr(rows)) => rows[0].clone(),
        _ => panic!(),
    };
    assert_eq!(row.str_field("state"), Some("proposed"));
    assert_eq!(row.str_field("proposer"), Some("analyst-ops"));
    assert_eq!(row.str_field("class"), Some("consequential"));
    assert_eq!(
        row.str_field("option"),
        Some(format!("{options_id}#1").as_str())
    );
    assert_eq!(row.str_field("rationale"), Some("Look closer."));

    // The proposer cannot decide their own action.
    let own = f.call(
        &analyst,
        DECIDE_ACTION,
        &format!(r#"{{"id": "{id}", "approve": true}}"#),
    );
    assert_eq!(own[0], outcome::REFUSED, "{}", text(&own));
    assert!(text(&own).contains("same person"), "{}", text(&own));

    let decided = json(&f.call(
        &commander(),
        DECIDE_ACTION,
        &format!(r#"{{"id": "{id}", "approve": true}}"#),
    ));
    assert_eq!(decided.str_field("state"), Some("authorised"));
    let entry = f.last_entry();
    assert_eq!(entry.record.action.0, "DecideAction: authorise");
    assert_eq!(entry.record.context.approver.as_deref(), Some("commander"));

    // No effector is registered: execution fails closed and the action stays
    // authorised.
    let run = f.call(
        &commander(),
        "ExecuteAction",
        &format!(r#"{{"id": "{id}"}}"#),
    );
    assert_eq!(run[0], outcome::REFUSED, "{}", text(&run));
    let again = json(&f.call(&commander(), LIST_WORKFLOWS, ""));
    assert!(
        again.encode().contains(r#""state":"authorised""#),
        "{again:?}"
    );

    // An option set the service does not hold, or an unknown action type, is refused.
    let stale = f.call(
        &analyst,
        "ProposeAction",
        r#"{"actionType": "cue-sensor", "options": "opt-99999", "rank": 1}"#,
    );
    assert_eq!(stale[0], outcome::REFUSED);
    let unknown = f.call(
        &analyst,
        "ProposeAction",
        &format!(r#"{{"actionType": "launch", "options": "{options_id}", "rank": 1}}"#),
    );
    assert_eq!(unknown[0], outcome::REFUSED, "{}", text(&unknown));
}

/// A proposal is marked with what it cites: only callers cleared for that marking see
/// it, decide it or build on its option; a citation the proposer may not read is
/// refused.
#[test]
fn a_proposal_is_seen_only_by_those_cleared_for_what_it_cites() {
    let f = fixture("marked");
    let analyst = cleared_analyst();
    let marked = json(&f.call(
        &analyst,
        "ProposeAction",
        r#"{"actionType": "annotate-track", "rationale": "note it", "citations": ["entity:R"]}"#,
    ));
    let id = marked.str_field("id").unwrap().to_string();
    let open = json(&f.call(
        &analyst,
        "ProposeAction",
        r#"{"actionType": "annotate-track", "rationale": "note it", "citations": ["feed:ais"]}"#,
    ));
    let open_id = open.str_field("id").unwrap().to_string();

    let low = peer(
        "commander-low",
        "workflow-decider",
        ClassificationLevel::UNCLASSIFIED,
        &[],
    );
    assert_eq!(f.workflow_ids(&low), vec![open_id.clone()]);
    let mut both = f.workflow_ids(&commander());
    both.sort();
    let mut expected = vec![id.clone(), open_id];
    expected.sort();
    assert_eq!(both, expected);
    let hidden = f.call(
        &low,
        DECIDE_ACTION,
        &format!(r#"{{"id": "{id}", "approve": true}}"#),
    );
    assert_eq!(hidden[0], outcome::REFUSED);
    assert!(
        text(&hidden).contains("unknown action"),
        "{}",
        text(&hidden)
    );

    // The open analyst cannot cite R, which it may not read.
    let above = f.call(
        &open_analyst(),
        "ProposeAction",
        r#"{"actionType": "annotate-track", "rationale": "x", "citations": ["entity:R"]}"#,
    );
    assert_eq!(above[0], outcome::REFUSED, "{}", text(&above));

    // Nor build on an option that cites it.
    f.answer(&one_option("entity:R"));
    let offered = f.ask(&analyst);
    let options_id = offered.str_field("id").unwrap();
    let borrowed = f.call(
        &open_analyst(),
        "ProposeAction",
        &format!(r#"{{"actionType": "cue-sensor", "options": "{options_id}", "rank": 1}}"#),
    );
    assert_eq!(borrowed[0], outcome::REFUSED);
}

fn relay_body(
    user: &str,
    roles: &[&str],
    clearance: &str,
    method: &str,
    payload: &str,
    step_up: Option<&str>,
) -> Vec<u8> {
    let mut fields = vec![
        (
            "user",
            Json::obj(vec![
                ("subject", Json::s(user)),
                (
                    "roles",
                    Json::Arr(roles.iter().map(|r| Json::s(r)).collect()),
                ),
                ("clearance", Json::s(clearance)),
            ]),
        ),
        ("method", Json::s(method)),
        ("payload", Json::s(payload)),
    ];
    if let Some(s) = step_up {
        fields.push(("stepUp", Json::s(s)));
    }
    Json::obj(fields).encode().into_bytes()
}

/// The relay: only a peer policy permits to relay may; the user is audited as
/// `user:<subject>`, relayed by the gateway, at the meet of their clearance and the
/// gateway's; a relayed decision must have stepped up; ingest is never relayed.
#[test]
fn a_relayed_user_reads_at_the_meet_of_their_clearance_and_the_relays() {
    let f = fixture("relay");
    let gateway_open = peer(
        "http-gateway",
        "heimdall-relay",
        ClassificationLevel::UNCLASSIFIED,
        &[],
    );
    let gateway = peer(
        "http-gateway",
        "heimdall-relay",
        ClassificationLevel::SECRET,
        &["OPS-N"],
    );
    let relay = |g: &Peer, body: Vec<u8>| f.service.relay(&g.identity, &g.channel, &body);
    let total = |reply: Vec<u8>| json(&reply).get("total").cloned();

    // A user cleared for R, through a gateway that is not: they read only O.
    let read = relay_body(
        "alice",
        &["operator"],
        "restricted:OPS-N",
        READ_PICTURE,
        "",
        None,
    );
    assert_eq!(
        total(relay(&gateway_open, read.clone())),
        Some(Json::Int(1))
    );
    // Through a gateway cleared for it: both.
    assert_eq!(total(relay(&gateway, read)), Some(Json::Int(2)));
    let entry = f.last_entry();
    assert_eq!(entry.record.actor.0, "user:alice");
    assert_eq!(entry.record.action.0, "PERMIT ReadPicture");
    assert_eq!(
        entry.record.context.source.as_deref(),
        Some("relay:http-gateway")
    );
    // An open user through a cleared gateway: only O.
    let low = relay_body("bob", &["operator"], "open", READ_PICTURE, "", None);
    assert_eq!(total(relay(&gateway, low)), Some(Json::Int(1)));

    // A peer that may not relay is refused, and so is relaying ingest.
    let analyst = cleared_analyst();
    let refused = f.service.relay(
        &analyst.identity,
        &analyst.channel,
        &relay_body("alice", &["operator"], "open", READ_PICTURE, "", None),
    );
    assert_eq!(refused[0], outcome::DENIED);
    let ingest = relay(
        &gateway,
        relay_body("alice", &["operator"], "open", "Ingest", "", None),
    );
    assert_eq!(ingest[0], outcome::MALFORMED);

    // A relayed user proposes; another decides, and only after stepping up.
    let proposed = json(&relay(
        &gateway,
        relay_body(
            "alice",
            &["operator"],
            "restricted:OPS-N",
            "ProposeAction",
            r#"{"actionType": "cue-sensor", "rationale": "look", "citations": ["entity:R"]}"#,
            None,
        ),
    ));
    let id = proposed.str_field("id").unwrap().to_string();
    let decide = format!(r#"{{"id": "{id}", "approve": true}}"#);
    let unstepped = relay(
        &gateway,
        relay_body(
            "carol",
            &["approver"],
            "restricted:OPS-N",
            DECIDE_ACTION,
            &decide,
            None,
        ),
    );
    assert_eq!(unstepped[0], outcome::DENIED, "{}", text(&unstepped));
    let own = relay(
        &gateway,
        relay_body(
            "alice",
            &["approver"],
            "restricted:OPS-N",
            DECIDE_ACTION,
            &decide,
            Some("totp"),
        ),
    );
    assert_eq!(own[0], outcome::REFUSED, "{}", text(&own));
    let decided = json(&relay(
        &gateway,
        relay_body(
            "carol",
            &["approver"],
            "restricted:OPS-N",
            DECIDE_ACTION,
            &decide,
            Some("totp"),
        ),
    ));
    assert_eq!(decided.str_field("state"), Some("authorised"));
    let entry = f.last_entry();
    assert_eq!(entry.record.actor.0, "user:carol");
    assert_eq!(entry.record.context.reason.as_deref(), Some("step-up:totp"));
    assert_eq!(
        entry.record.context.source.as_deref(),
        Some("relay:http-gateway")
    );

    // The user's roles are what policy checks: an operator may not decide.
    let operator = relay(
        &gateway,
        relay_body(
            "dave",
            &["operator"],
            "restricted:OPS-N",
            DECIDE_ACTION,
            &decide,
            Some("totp"),
        ),
    );
    assert_eq!(operator[0], outcome::DENIED);
}

/// AC-RF-H-4a, by construction: heimdall-feed depends on nothing that writes the
/// fabric or runs the governed loop, so no option can reach a fabric mutation from
/// here; an option is acted on only through the human-gated workflow.
#[test]
fn no_path_from_an_option_to_the_fabric() {
    let manifest =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")).unwrap();
    let deps: Vec<&str> = manifest
        .lines()
        .map(str::trim)
        .filter(|l| l.contains("path ="))
        .collect();
    for forbidden in ["fabric", "agent-runtime", "http-gateway", "forge"] {
        assert!(
            !deps
                .iter()
                .any(|l| l.split('=').next().unwrap_or("").contains(forbidden)),
            "heimdall-feed depends on {forbidden}: {deps:?}"
        );
    }
}

// ---- carrying authorised actions out -------------------------------------------------

/// A mesh identity on disk, as `mg-admin mesh issue` writes it, loaded.
fn issued(idp: &iam::Idp, dir: &std::path::Path, service: &str, role: &str) -> ServiceIdentity {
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
    let passphrase = attest::keystore::test_support::test_passphrase();
    let wrap = attest::RootWrap::Passphrase(&passphrase);
    for (name, store) in [("keystore", &key), ("audit.keystore", &audit)] {
        let path = dir.join(format!("{service}.{name}"));
        store.write(&path, &wrap, &mut OsRng).unwrap();
    }
    std::fs::write(
        dir.join(format!("{service}.cert")),
        pq_mtls::encode_cert(&cert),
    )
    .unwrap();
    std::fs::write(
        dir.join("mesh.anchor"),
        pq_mtls::encode_anchor(&idp.trust_anchor()),
    )
    .unwrap();
    let crl = idp.sign_crl(1, 0, Default::default()).unwrap();
    std::fs::write(dir.join("mesh.crl"), pq_mtls::encode_crl(&crl)).unwrap();
    ServiceIdentity::load(dir, service, &wrap).unwrap()
}

/// Equipment that notes each order it is given.
#[derive(Clone, Default)]
struct Equipment(Arc<Mutex<Vec<Order>>>);

impl Driver for Equipment {
    fn act(&self, order: &Order, _: &[u8]) -> Result<String, String> {
        self.0.lock().unwrap().push(order.clone());
        Ok("pointed".into())
    }
}

/// Serve a receiver named `sensors` over PQ-mTLS on a local port, and give `f` the
/// connectors that reach it: `cue-sensor` by direct control, `annotate-track` as a note.
fn connect(f: &Fixture) -> Equipment {
    connect_over(f, std::time::Duration::ZERO)
}

/// [`connect`], over a link that delivers everything sent to the receiver `late`.
fn connect_over(f: &Fixture, late: std::time::Duration) -> Equipment {
    let idp = iam::Idp::generate("midgard-idp", &mut OsRng).unwrap();
    let feed = issued(&idp, &f.dir, "heimdall-feed", "feed-gateway");
    let sensors = issued(&idp, &f.dir, "sensors", "order-receiver");
    let policy = r#"{ "version": 1, "rules": [
        { "id": "c", "role": "feed-gateway", "action": "OpenChannel",
          "resource": "*", "effect": "permit" },
        { "id": "o", "role": "feed-gateway", "action": "SubmitOrder",
          "resource": "*", "effect": "permit" } ] }"#;
    let pdp = || DefaultPdp::new(parse_policy(policy).unwrap());
    let resource = Resource {
        id: ResourceId("receiver".into()),
        marking: open_marking(),
        allowed_purposes: [Purpose(PURPOSE.into())].into_iter().collect(),
    };
    let equipment = Equipment::default();
    let metrics = Arc::new(MetricsRegistry::new());
    let clock = f.clock.clone();
    let receiver = Receiver::open(
        Setup {
            cert: sensors.cert.clone(),
            key: sensors.signing_key.clone(),
            anchor: sensors.anchor.clone(),
            accepts: Accepts::parse(
                r#"{ "version": 1, "from": "heimdall-feed", "accepts": [
                    { "actionType": "cue-sensor", "mode": "direct",
                      "params": { "bearing": { "min": 0, "max": 180 } } } ] }"#,
            )
            .unwrap(),
            handoff: None,
            direct: Some(Box::new(equipment.clone())),
            stop_file: None,
            resource: resource.clone(),
            purpose: Purpose(PURPOSE.into()),
            clock: Arc::new(move || clock.load(Ordering::SeqCst)),
            metrics: metrics.clone(),
        },
        Governance::new(pdp(), &mut OsRng).unwrap(),
        f.dir.join("orders.journal"),
        Box::new(AadSealer),
    )
    .unwrap();
    let gateway = gateway::Gateway::new(
        Arc::new(fips_provider()),
        sensors.cert.clone(),
        sensors.signing_key.clone(),
        sensors.anchor.clone(),
        Arc::new(pdp()),
        resource,
        Arc::new(receiver.router()),
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || service_runtime::serve_mesh("sensors", listener, gateway, metrics));
    let addr = if late.is_zero() {
        addr
    } else {
        slow_link(addr, late)
    };
    let connectors = Connectors::parse(
        &format!(
            r#"{{ "version": 1, "connectors": [
                {{ "actionType": "annotate-track", "mode": "note" }},
                {{ "actionType": "cue-sensor", "mode": "direct", "addr": "{addr}",
                   "server": "sensors", "maxMarking": "open",
                   "params": {{ "bearing": {{ "min": 0, "max": 359 }} }} }} ] }}"#
        ),
        &ActionTypeCatalog::new()
            .with("cue-sensor", ActionClass::Consequential)
            .with("annotate-track", ActionClass::Informational),
    )
    .unwrap();
    f.service
        .set_connectors(connectors, Some(Sender::new(Arc::new(feed))));
    f.service.set_order_hold(Arc::new(
        OrderHold::open(f.dir.join("orders.hold"), Box::new(AadSealer)).unwrap(),
    ));
    equipment
}

/// A local address whose connections reach `to` with everything sent there `late`.
fn slow_link(to: std::net::SocketAddr, late: std::time::Duration) -> std::net::SocketAddr {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    fn pump(mut from: TcpStream, mut to: TcpStream, late: std::time::Duration) {
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 64 << 10];
            while let Ok(n @ 1..) = from.read(&mut buf) {
                std::thread::sleep(late);
                if to.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
            let _ = to.shutdown(std::net::Shutdown::Write);
        });
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for client in listener.incoming().flatten() {
            let server = TcpStream::connect(to).unwrap();
            pump(
                client.try_clone().unwrap(),
                server.try_clone().unwrap(),
                late,
            );
            pump(server, client, std::time::Duration::ZERO);
        }
    });
    addr
}

/// Propose as `who`; the ticket.
fn propose(f: &Fixture, who: &Peer, body: &str) -> String {
    json(&f.call(who, "ProposeAction", body))
        .str_field("id")
        .unwrap()
        .to_string()
}

fn cue(bearing: &str, cites: &str) -> String {
    format!(
        r#"{{"actionType": "cue-sensor", "rationale": "look closer", "citations": ["entity:{cites}"],
            "params": {{"bearing": {bearing}}}}}"#
    )
}

fn authorise(f: &Fixture, id: &str) {
    let body = format!(r#"{{"id": "{id}", "approve": true}}"#);
    json(&f.call(&commander(), DECIDE_ACTION, &body));
}

fn execute(f: &Fixture, who: &Peer, id: &str) -> Vec<u8> {
    f.call(who, "ExecuteAction", &format!(r#"{{"id": "{id}"}}"#))
}

fn row(f: &Fixture, id: &str) -> Json {
    let list = json(&f.call(&commander(), LIST_WORKFLOWS, ""));
    match list.get("workflows") {
        Some(Json::Arr(rows)) => rows
            .iter()
            .find(|r| r.str_field("id") == Some(id))
            .cloned()
            .unwrap(),
        _ => panic!("{list:?}"),
    }
}

/// From a proposal to equipment and back: the parameters are bounded when proposed and
/// again by the receiver, the proposer cannot execute, the authoriser can, and the
/// equipment is told who authorised it. [RF-H-4] [FR-H-5] [AC-H-4]
#[test]
fn an_authorised_order_reaches_the_equipment_and_its_receipt_is_the_outcome() {
    let f = fixture("order");
    let equipment = connect(&f);
    let analyst = cleared_analyst();
    // A client is told what each type takes and who receives it.
    let types = json(&f.call(&analyst, LIST_WORKFLOWS, "")).encode();
    assert!(
        types.contains(
            r#"{"actionType":"cue-sensor","class":"consequential","mode":"direct","receiver":"sensors","params":{"bearing":{"min":0,"max":359}}}"#
        ),
        "{types}"
    );
    for bad in [cue("360", "O"), cue("\"north\"", "O")] {
        let r = f.call(&analyst, "ProposeAction", &bad);
        assert_eq!(r[0], outcome::MALFORMED, "{}", text(&r));
    }
    let marking = cue(r#"90, "_marking": "open""#, "R");
    let r = f.call(&analyst, "ProposeAction", &marking);
    assert_eq!(r[0], outcome::MALFORMED, "{}", text(&r));

    let id = propose(&f, &analyst, &cue("90", "O"));
    assert_eq!(execute(&f, &commander(), &id)[0], outcome::REFUSED);
    authorise(&f, &id);
    let own = execute(&f, &analyst, &id);
    assert_eq!(own[0], outcome::REFUSED);
    assert!(
        text(&own).contains("someone else must execute"),
        "{}",
        text(&own)
    );
    assert!(equipment.0.lock().unwrap().is_empty());

    let done = json(&execute(&f, &commander(), &id));
    assert_eq!(done.str_field("outcome"), Some("succeeded"));
    assert_eq!(
        done.str_field("detail"),
        Some("completed by sensors: pointed")
    );
    let order = equipment.0.lock().unwrap()[0].clone();
    assert_eq!(order.ticket, id);
    assert_eq!(order.params["bearing"], "90");
    assert_eq!(order.authorised_by, "commander");
    assert_eq!(order.expires_at, NOW + 900);
    assert_eq!(execute(&f, &commander(), &id)[0], outcome::REFUSED);

    // Executed by someone other than its authoriser: each is named for what they did.
    let id = propose(&f, &analyst, &cue("10", "O"));
    authorise(&f, &id);
    let operator = peer(
        "duty-operator",
        "workflow-decider",
        ClassificationLevel::SECRET,
        &["OPS-N"],
    );
    json(&execute(&f, &operator, &id));
    let listed = row(&f, &id);
    assert_eq!(listed.str_field("decidedBy"), Some("commander"));
    assert_eq!(listed.str_field("executedBy"), Some("duty-operator"));

    // Within Heimdall's limit and outside the site's own: declined, and final.
    let id = propose(&f, &analyst, &cue("270", "O"));
    authorise(&f, &id);
    let done = json(&execute(&f, &commander(), &id));
    assert_eq!(done.str_field("outcome"), Some("failed"));
    assert!(done.str_field("detail").unwrap().contains("from 0 to 180"));

    // Resting on something marked above what the receiver may be sent: never sent.
    let id = propose(&f, &analyst, &cue("90", "R"));
    authorise(&f, &id);
    let r = execute(&f, &commander(), &id);
    assert!(text(&r).contains("marked above"), "{}", text(&r));
    assert_eq!(row(&f, &id).str_field("state"), Some("authorised"));
    assert_eq!(equipment.0.lock().unwrap().len(), 2);
}

/// An authorisation not used in its lifetime must be given again. [RF-H-4] [FR-H-5]
#[test]
fn an_order_is_not_sent_on_an_expired_authorisation() {
    let f = fixture("expiry");
    let equipment = connect(&f);
    let id = propose(&f, &cleared_analyst(), &cue("90", "O"));
    authorise(&f, &id);
    assert_eq!(row(&f, &id).get("expired"), Some(&Json::Bool(false)));
    f.clock.store(NOW + 900, Ordering::SeqCst);
    assert_eq!(row(&f, &id).get("expired"), Some(&Json::Bool(true)));
    let r = execute(&f, &commander(), &id);
    assert_eq!(r[0], outcome::REFUSED);
    assert!(text(&r).contains("expired"), "{}", text(&r));
    assert!(equipment.0.lock().unwrap().is_empty());
    authorise(&f, &id);
    json(&execute(&f, &commander(), &id));
    assert_eq!(equipment.0.lock().unwrap().len(), 1);
}

/// One person stops every order; only someone else lets them go; it survives a restart;
/// and a relayed release needs a step-up. Notes are not orders. [RF-H-4] [FR-H-5]
#[test]
fn held_orders_do_not_leave_until_someone_else_releases_them() {
    let f = fixture("hold");
    let equipment = connect(&f);
    let analyst = cleared_analyst();
    let id = propose(&f, &analyst, &cue("90", "O"));
    authorise(&f, &id);
    let hold = |who: &Peer, on: bool| f.call(who, "HoldOrders", &format!(r#"{{"hold": {on}}}"#));
    let held = json(&hold(&commander(), true));
    assert_eq!(held.str_field("ordersHeldBy"), Some("commander"));
    let r = execute(&f, &commander(), &id);
    assert_eq!(r[0], outcome::REFUSED);
    assert!(text(&r).contains("held by commander"), "{}", text(&r));
    assert_eq!(hold(&commander(), false)[0], outcome::REFUSED);
    let list = json(&f.call(&commander(), LIST_WORKFLOWS, ""));
    assert_eq!(list.str_field("ordersHeldBy"), Some("commander"));
    let reopened = OrderHold::open(f.dir.join("orders.hold"), Box::new(AadSealer)).unwrap();
    assert_eq!(reopened.held_by().as_deref(), Some("commander"));
    std::fs::write(f.dir.join("damaged.hold"), b"x").unwrap();
    assert!(OrderHold::open(f.dir.join("damaged.hold"), Box::new(AadSealer)).is_err());

    let note =
        r#"{"actionType": "annotate-track", "rationale": "ours", "citations": ["entity:O"]}"#;
    let note = propose(&f, &analyst, note);
    authorise(&f, &note);
    json(&execute(&f, &commander(), &note));

    let relay = peer(
        "http-gateway",
        "heimdall-relay",
        ClassificationLevel::UNCLASSIFIED,
        &[],
    );
    let release = |step_up: &str| {
        let body = format!(
            r#"{{"user": {{"subject": "carol", "roles": ["approver"], "clearance": "open"}},
                "method": "HoldOrders", "payload": "{{\"hold\": false}}"{step_up}}}"#
        );
        f.call(&relay, "Relay", &body)
    };
    assert_eq!(release("")[0], outcome::DENIED);
    json(&release(r#", "stepUp": "totp""#));
    assert!(equipment.0.lock().unwrap().is_empty());
    json(&execute(&f, &commander(), &id));
    assert_eq!(equipment.0.lock().unwrap().len(), 1);
}

/// A hold set while an order's channel is still opening stops that order: nobody is told
/// every order is held and then has one leave. The answer names what was under way, and
/// the action is still authorised, not lost. [RF-H-4] [FR-H-5]
#[test]
fn a_hold_stops_an_order_whose_channel_is_still_opening() {
    let f = fixture("slow");
    let equipment = connect_over(&f, std::time::Duration::from_millis(800));
    let id = propose(&f, &cleared_analyst(), &cue("90", "O"));
    authorise(&f, &id);
    std::thread::scope(|s| {
        let executing = s.spawn(|| execute(&f, &commander(), &id));
        while row(&f, &id).str_field("state") != Some("executing") {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let held = json(&f.call(&commander(), "HoldOrders", r#"{"hold": true}"#));
        assert_eq!(held.str_field("ordersHeldBy"), Some("commander"));
        assert_eq!(held.get("executing"), Some(&Json::Arr(vec![Json::s(&id)])));
        let answer = executing.join().unwrap();
        assert_eq!(answer[0], outcome::REFUSED);
        assert!(
            text(&answer).contains("held by commander"),
            "{}",
            text(&answer)
        );
    });
    assert!(equipment.0.lock().unwrap().is_empty());
    assert_eq!(row(&f, &id).str_field("state"), Some("authorised"));
}

/// A note shows on the track it cites once carried out, and only to readers cleared for
/// what it rests on. [RF-H-4] [NFR-SEC-2]
#[test]
fn a_note_shows_on_its_track_to_those_cleared_for_it() {
    let f = fixture("note");
    connect(&f);
    let analyst = cleared_analyst();
    let feed_only =
        r#"{"actionType": "annotate-track", "rationale": "x", "citations": ["feed:ais"]}"#;
    assert_eq!(
        f.call(&analyst, "ProposeAction", feed_only)[0],
        outcome::REFUSED
    );
    let id = propose(
        &f,
        &analyst,
        r#"{"actionType": "annotate-track", "rationale": "seen with R",
            "citations": ["entity:O", "entity:R"]}"#,
    );
    authorise(&f, &id);
    let picture = |who: &Peer| text(&f.call(who, READ_PICTURE, ""));
    assert!(
        !picture(&analyst).contains("seen with R"),
        "not before it is carried out"
    );
    let done = json(&execute(&f, &commander(), &id));
    assert_eq!(done.str_field("detail"), Some("noted on O, R"));
    assert_eq!(picture(&analyst).matches("seen with R").count(), 2);
    let open = picture(&open_analyst());
    assert!(open.contains(r#""id":"O""#), "{open}");
    assert!(!open.contains("seen with R"), "the note rests on R: {open}");
}
