//! The Heimdall routes: the gateway relays a signed-in user's request to
//! heimdall-feed, naming the user, their roles and their clearance; a decision needs
//! the user's one-time code first, and a refused step-up never reaches Heimdall and is
//! in the gateway's ledger; heimdall-feed's answer becomes the HTTP status; with no
//! relay configured, or Heimdall unreachable, the routes answer 503. The Bifrost console's
//! read is relayed to bifrost-fleet the same way. [RF-CA-10]
//! [RF-H-4] [NFR-AI-1]
#![cfg(feature = "backend-fips")]

use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use http_gateway::http::{Request, Response};
use http_gateway::json::{parse, Json};
use http_gateway::relay::Transport;
use http_gateway::{demo_approver, demo_operator, SecuredGateway};
use iam::TotpSecret;

const PASSWORD: &str = "a long test password";

/// Records each envelope and answers with the outcome byte and body it is given.
struct Fake {
    seen: Mutex<Vec<Json>>,
    answer: Mutex<Result<Vec<u8>, String>>,
}

impl Fake {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            seen: Mutex::new(Vec::new()),
            answer: Mutex::new(Ok(b"\x00{\"ok\":true}".to_vec())),
        })
    }
    fn answer(&self, code: u8, body: &str) {
        let mut bytes = vec![code];
        bytes.extend_from_slice(body.as_bytes());
        *self.answer.lock().unwrap() = Ok(bytes);
    }
    fn last(&self) -> Json {
        self.seen.lock().unwrap().last().cloned().expect("relayed")
    }
    fn count(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

struct Shared(Arc<Fake>);

impl Transport for Shared {
    fn relay(&self, envelope: &[u8]) -> Result<Vec<u8>, String> {
        let json = parse(std::str::from_utf8(envelope).unwrap()).unwrap();
        self.0.seen.lock().unwrap().push(json);
        self.0.answer.lock().unwrap().clone()
    }
}

fn t0() -> u64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after epoch")
        .as_secs();
    now - now % 30
}

fn secret(name: &str) -> TotpSecret {
    TotpSecret::new(format!("midgard-heimdall-relay-test-{name}").into_bytes())
}

fn gateway(fake: Option<&Arc<Fake>>) -> SecuredGateway {
    let mut gw = SecuredGateway::dev().with_step_up_required(true);
    if let Some(fake) = fake {
        gw = gw.with_heimdall(Arc::new(Shared(fake.clone())));
    }
    gw.provision_login_with_totp("olive", PASSWORD, demo_operator(), secret("olive"))
        .unwrap();
    gw.provision_login_with_totp("abel", PASSWORD, demo_approver(), secret("abel"))
        .unwrap();
    gw
}

fn call(
    gw: &SecuredGateway,
    method: &str,
    path: &str,
    query: &str,
    body: &str,
    token: Option<&str>,
    at: u64,
) -> Response {
    gw.handle(
        &Request {
            method: method.into(),
            path: path.into(),
            query: query.into(),
            body: body.into(),
            authorization: token.map(|t| format!("Bearer {t}")),
            origin: None,
            forwarded_for: None,
            cookie: None,
        },
        at,
    )
}

fn login(gw: &SecuredGateway, user: &str, at: u64) -> String {
    let body = format!(
        r#"{{"username":"{user}","password":"{PASSWORD}","totp":"{}"}}"#,
        secret(user).code_at(at)
    );
    let r = call(gw, "POST", "/api/v1/login", "", &body, None, at);
    assert_eq!(r.status, 200, "login {user}: {}", r.body);
    parse(&r.body)
        .unwrap()
        .str_field("token")
        .unwrap()
        .to_string()
}

#[test]
fn a_picture_read_is_relayed_for_the_user_and_answered_as_heimdall_answers() {
    let fake = Fake::new();
    let gw = gateway(Some(&fake));
    let at = t0();
    let token = login(&gw, "olive", at);

    fake.answer(0, r#"{"entities":[],"total":0}"#);
    let r = call(
        &gw,
        "GET",
        "/api/v1/heimdall/picture",
        "offset=10&limit=5",
        "",
        Some(&token),
        at + 1,
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body, r#"{"entities":[],"total":0}"#);
    let sent = fake.last();
    assert_eq!(sent.str_field("method"), Some("ReadPicture"));
    assert_eq!(
        sent.str_field("payload"),
        Some(r#"{"offset":10,"limit":5}"#)
    );
    let user = sent.get("user").unwrap();
    assert_eq!(user.str_field("subject"), Some("olive"));
    assert_eq!(
        user.get("roles"),
        Some(&Json::Arr(vec![Json::s("operator")]))
    );
    assert_eq!(user.str_field("clearance"), Some("confidential:OPS-N"));
    assert!(sent.get("stepUp").is_none());

    for (code, status) in [(1u8, 403u16), (2, 400), (4, 409), (3, 502)] {
        fake.answer(code, "no");
        let r = call(
            &gw,
            "GET",
            "/api/v1/heimdall/workflows",
            "",
            "",
            Some(&token),
            at + 2,
        );
        assert_eq!(r.status, status, "outcome {code}: {}", r.body);
    }
    *fake.answer.lock().unwrap() = Err("connection refused".into());
    let r = call(
        &gw,
        "POST",
        "/api/v1/heimdall/options",
        "",
        r#"{"decisionPoint":"q"}"#,
        Some(&token),
        at + 3,
    );
    assert_eq!(r.status, 503, "{}", r.body);
    assert_eq!(
        fake.last().str_field("payload"),
        Some(r#"{"decisionPoint":"q"}"#)
    );
}

#[test]
fn without_a_relay_the_heimdall_routes_answer_503() {
    let gw = gateway(None);
    let at = t0();
    let token = login(&gw, "olive", at);
    let r = call(
        &gw,
        "GET",
        "/api/v1/heimdall/picture",
        "",
        "",
        Some(&token),
        at + 1,
    );
    assert_eq!(r.status, 503, "{}", r.body);
}

/// The Bifrost console reads the fleet through bifrost-fleet, as the user, and there is no
/// route that changes anything. [RC-37]
#[test]
fn the_fleet_is_read_through_bifrost_as_the_user() {
    let fake = Fake::new();
    let at = t0();
    let path = "/api/v1/bifrost/fleet";
    let gw = gateway(None);
    let token = login(&gw, "olive", at);
    assert_eq!(
        call(&gw, "GET", path, "", "", Some(&token), at + 1).status,
        503
    );

    let gw = gateway(None).with_bifrost(Arc::new(Shared(fake.clone())));
    let token = login(&gw, "olive", at);
    fake.answer(0, r#"{"channels":[]}"#);
    let r = call(&gw, "GET", path, "", "", Some(&token), at + 1);
    assert_eq!((r.status, r.body.as_str()), (200, r#"{"channels":[]}"#));
    let sent = fake.last();
    assert_eq!(sent.str_field("method"), Some("FleetStatus"));
    let user = sent.get("user").unwrap();
    assert_eq!(user.str_field("subject"), Some("olive"));
    assert_eq!(user.str_field("clearance"), Some("confidential:OPS-N"));

    fake.answer(1, "policy does not permit this identity to read the fleet");
    let r = call(&gw, "GET", path, "", "", Some(&token), at + 2);
    assert_eq!(r.status, 403, "{}", r.body);

    let relayed = fake.count();
    assert_eq!(call(&gw, "GET", path, "", "", None, at + 3).status, 401);
    let r = call(&gw, "POST", path, "", "{}", Some(&token), at + 3);
    assert_ne!(r.status, 200, "{}", r.body);
    assert_eq!(fake.count(), relayed);
}

/// The apps the console offers are the ones served here: Heimdall only when it is
/// connected (the development gateway hosts the agent loop, so Mimir always is), and
/// nothing to someone who is not signed in. [RC-37]
#[test]
fn only_connected_apps_are_listed() {
    let fake = Fake::new();
    let bifrost = |gw: SecuredGateway| gw.with_bifrost(Arc::new(Shared(fake.clone())));
    for (gw, expected) in [
        (
            gateway(Some(&fake)),
            r#"{"apps":["midgard","heimdall","mimir"]}"#,
        ),
        (gateway(None), r#"{"apps":["midgard","mimir"]}"#),
        (
            bifrost(gateway(None)),
            r#"{"apps":["midgard","mimir","bifrost"]}"#,
        ),
    ] {
        let token = login(&gw, "olive", t0());
        let answer = call(&gw, "GET", "/api/v1/apps", "", "", Some(&token), t0());
        assert_eq!(answer.status, 200);
        assert_eq!(answer.body, expected);
        let answer = call(&gw, "GET", "/api/v1/apps", "", "", None, t0());
        assert_eq!(answer.status, 401);
    }
}

#[test]
fn a_decision_steps_up_before_it_reaches_heimdall() {
    let fake = Fake::new();
    let gw = gateway(Some(&fake));
    let at = t0();
    let approver = login(&gw, "abel", at);
    let path = "/api/v1/heimdall/workflows/wf-1/authorise";

    // No code: refused at the edge, recorded, and Heimdall never asked.
    let r = call(&gw, "POST", path, "", "", Some(&approver), at + 30);
    assert_eq!(r.status, 403, "{}", r.body);
    let wrong = call(
        &gw,
        "POST",
        path,
        "",
        r#"{"totp":"000000"}"#,
        Some(&approver),
        at + 30,
    );
    assert_eq!(wrong.status, 403, "{}", wrong.body);
    assert_eq!(fake.count(), 0, "nothing relayed");
    let audit = call(
        &gw,
        "GET",
        "/api/v1/audit",
        "limit=500",
        "",
        Some(&approver),
        at + 30,
    );
    assert!(
        audit.body.contains("REFUSED Approve (step-up-missing)"),
        "{}",
        audit.body
    );
    assert!(
        audit.body.contains("heimdall-workflow:wf-1"),
        "{}",
        audit.body
    );

    // With a fresh code: relayed, saying how they stepped up.
    fake.answer(0, r#"{"id":"wf-1","state":"authorised"}"#);
    let body = format!(r#"{{"totp":"{}"}}"#, secret("abel").code_at(at + 60));
    let r = call(&gw, "POST", path, "", &body, Some(&approver), at + 60);
    assert_eq!(r.status, 200, "{}", r.body);
    let sent = fake.last();
    assert_eq!(sent.str_field("method"), Some("DecideAction"));
    assert_eq!(sent.str_field("stepUp"), Some("totp"));
    assert_eq!(
        sent.str_field("payload"),
        Some(r#"{"id":"wf-1","approve":true}"#)
    );

    // The same code again is spent.
    let again = call(
        &gw,
        "POST",
        "/api/v1/heimdall/workflows/wf-1/deny",
        "",
        &body,
        Some(&approver),
        at + 61,
    );
    assert_eq!(again.status, 403, "{}", again.body);

    let deny = format!(r#"{{"totp":"{}"}}"#, secret("abel").code_at(at + 90));
    let r = call(
        &gw,
        "POST",
        "/api/v1/heimdall/workflows/wf-1/deny",
        "",
        &deny,
        Some(&approver),
        at + 90,
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(
        fake.last().str_field("payload"),
        Some(r#"{"id":"wf-1","approve":false}"#)
    );
}

#[test]
fn deciding_is_an_approval_at_the_edge_and_executing_is_applying() {
    let fake = Fake::new();
    let gw = gateway(Some(&fake));
    let at = t0();
    let operator = login(&gw, "olive", at);
    let approver = login(&gw, "abel", at);

    // An operator holds no Approve: refused at the edge, never relayed.
    let body = format!(r#"{{"totp":"{}"}}"#, secret("olive").code_at(at + 30));
    let r = call(
        &gw,
        "POST",
        "/api/v1/heimdall/workflows/wf-2/authorise",
        "",
        &body,
        Some(&operator),
        at + 30,
    );
    assert_eq!(r.status, 403, "{}", r.body);
    assert_eq!(fake.count(), 0);

    // An approver holds no Apply: may not propose or execute.
    let r = call(
        &gw,
        "POST",
        "/api/v1/heimdall/workflows",
        "",
        "{}",
        Some(&approver),
        at + 31,
    );
    assert_eq!(r.status, 403, "{}", r.body);
    assert_eq!(fake.count(), 0);

    // The operator executes; no step-up is asked.
    let r = call(
        &gw,
        "POST",
        "/api/v1/heimdall/workflows/wf-2/execute",
        "",
        "",
        Some(&operator),
        at + 32,
    );
    assert_eq!(r.status, 200, "{}", r.body);
    let sent = fake.last();
    assert_eq!(sent.str_field("method"), Some("ExecuteAction"));
    assert_eq!(sent.str_field("payload"), Some(r#"{"id":"wf-2"}"#));

    let r = call(
        &gw,
        "POST",
        "/api/v1/heimdall/workflows/wf-2/delete",
        "",
        "",
        Some(&operator),
        at + 33,
    );
    assert_eq!(r.status, 404, "{}", r.body);
}

/// Whoever authorised may execute, with a fresh one-time code; anyone who may read can
/// ask for every order to be held; releasing is an approval and takes a code.
/// [RF-H-4] [FR-H-5]
#[test]
fn an_approver_executes_and_releases_orders_with_a_code() {
    let fake = Fake::new();
    let gw = gateway(Some(&fake));
    let at = t0();
    let operator = login(&gw, "olive", at);
    let approver = login(&gw, "abel", at);
    let post = |path: &str, body: &str, token: &str, at: u64| {
        call(&gw, "POST", path, "", body, Some(token), at)
    };
    let execute = "/api/v1/heimdall/workflows/wf-3/execute";

    let wrong = post(execute, r#"{"totp":"000000"}"#, &approver, at + 30);
    assert_eq!(wrong.status, 403, "{}", wrong.body);
    // An operator's code does not make an operator an approver.
    let code = format!(r#"{{"totp":"{}"}}"#, secret("olive").code_at(at + 30));
    assert_eq!(post(execute, &code, &operator, at + 30).status, 403);
    assert_eq!(fake.count(), 0);
    let code = format!(r#"{{"totp":"{}"}}"#, secret("abel").code_at(at + 30));
    let r = post(execute, &code, &approver, at + 30);
    assert_eq!(r.status, 200, "{}", r.body);
    let sent = fake.last();
    assert_eq!(sent.str_field("method"), Some("ExecuteAction"));
    assert_eq!(sent.str_field("payload"), Some(r#"{"id":"wf-3"}"#));
    assert!(sent.str_field("stepUp").is_some());

    for who in [&operator, &approver] {
        let r = post("/api/v1/heimdall/orders/hold", "", who, at + 31);
        assert_eq!(r.status, 200, "{}", r.body);
        let sent = fake.last();
        assert_eq!(sent.str_field("method"), Some("HoldOrders"));
        assert_eq!(sent.str_field("payload"), Some(r#"{"hold":true}"#));
    }
    let release = "/api/v1/heimdall/orders/release";
    let count = fake.count();
    assert_eq!(post(release, "{}", &approver, at + 60).status, 403);
    assert_eq!(post(release, "{}", &operator, at + 60).status, 403);
    assert_eq!(fake.count(), count);
    let code = format!(r#"{{"totp":"{}"}}"#, secret("abel").code_at(at + 60));
    let r = post(release, &code, &approver, at + 60);
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(fake.last().str_field("payload"), Some(r#"{"hold":false}"#));
}
