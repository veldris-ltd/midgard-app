//! Deciding a human-gate approval needs a fresh second factor from the person deciding:
//! a one-time code from their own authenticator, checked and spent by the gateway
//! before the decision reaches the enclosure. With it, the requester may decide their
//! own request (the owner's decision of 11 Dec 2026) unless the deployment requires two
//! people. Every refusal is in the ledger. Only the development gateway waives the
//! code, and its ledger says so. [NFR-AI-1] [RF-UID-3] [VLD-ANB-MIDGARD-0026]
#![cfg(feature = "backend-fips")]

use std::time::{SystemTime, UNIX_EPOCH};

use http_gateway::http::{Request, Response};
use http_gateway::json::{parse, Json};
use http_gateway::{
    demo_approver, demo_operator, SecuredGateway, DEMO_APPROVER_PASSWORD, DEMO_APPROVER_USERNAME,
    DEMO_PASSWORD, DEMO_USERNAME, STEP_UP_MAX_FAILURES,
};
use iam::{TotpSecret, UserRecord};

const PASSWORD: &str = "a long test password";

/// A time on a step boundary, so each `t0 + 30 * k` is its own TOTP step.
fn t0() -> u64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after epoch")
        .as_secs();
    now - now % 30
}

fn call(
    gw: &SecuredGateway,
    method: &str,
    path: &str,
    body: &str,
    token: Option<&str>,
    at: u64,
) -> Response {
    gw.handle(
        &Request {
            method: method.into(),
            path: path.into(),
            query: if path == "/api/v1/audit" {
                "limit=500".into()
            } else {
                String::new()
            },
            body: body.into(),
            authorization: token.map(|t| format!("Bearer {t}")),
            origin: None,
            forwarded_for: None,
            cookie: None,
        },
        at,
    )
}

fn json(r: &Response) -> Json {
    parse(&r.body).unwrap_or_else(|e| panic!("not JSON ({e}): {}", r.body))
}

fn secret(name: &str) -> TotpSecret {
    TotpSecret::new(format!("midgard-step-up-test-{name}").into_bytes())
}

/// Someone who can both ask for a human gate and decide one.
fn both_roles() -> UserRecord {
    let mut user = demo_operator();
    user.roles.extend(demo_approver().roles);
    user
}

/// A development gateway with step-up required, and two people with authenticators:
/// `alice` may ask and decide, `bob` may decide; `carol` may decide but has none.
fn gateway() -> SecuredGateway {
    let mut gw = SecuredGateway::dev().with_step_up_required(true);
    gw.provision_login_with_totp("alice", PASSWORD, both_roles(), secret("alice"))
        .expect("alice provisions");
    gw.provision_login_with_totp("bob", PASSWORD, demo_approver(), secret("bob"))
        .expect("bob provisions");
    gw.provision_login("carol", PASSWORD, demo_approver())
        .expect("carol provisions");
    gw
}

fn login(gw: &SecuredGateway, user: &str, at: u64) -> String {
    let body = match user {
        "carol" => format!(r#"{{"username":"carol","password":"{PASSWORD}"}}"#),
        _ => format!(
            r#"{{"username":"{user}","password":"{PASSWORD}","totp":"{}"}}"#,
            secret(user).code_at(at)
        ),
    };
    let r = call(gw, "POST", "/api/v1/login", &body, None, at);
    assert_eq!(r.status, 200, "login {user}: {}", r.body);
    json(&r).str_field("token").expect("token").to_string()
}

fn request(gw: &SecuredGateway, token: &str, at: u64) -> String {
    let r = call(
        gw,
        "POST",
        "/api/v1/approvals",
        r#"{"actionType":"Ground aircraft","target":"aircraft/AC-2214"}"#,
        Some(token),
        at,
    );
    assert_eq!(r.status, 200, "request: {}", r.body);
    json(&r).str_field("id").expect("id").to_string()
}

fn decide(
    gw: &SecuredGateway,
    token: &str,
    id: &str,
    verb: &str,
    code: Option<&str>,
    at: u64,
) -> Response {
    let body = code
        .map(|c| format!(r#"{{"totp":"{c}"}}"#))
        .unwrap_or_default();
    call(
        gw,
        "POST",
        &format!("/api/v1/approvals/{id}/{verb}"),
        &body,
        Some(token),
        at,
    )
}

fn ledger(gw: &SecuredGateway, token: &str, at: u64) -> String {
    let r = call(gw, "GET", "/api/v1/audit", "", Some(token), at);
    assert_eq!(r.status, 200, "audit: {}", r.body);
    r.body
}

fn wrong(code: &str) -> String {
    let n: u64 = code.parse().expect("numeric code");
    format!("{:06}", (n + 500_000) % 1_000_000)
}

#[test]
fn a_decision_needs_a_fresh_code_and_each_refusal_is_recorded() {
    let gw = gateway();
    let t = t0();
    let alice = login(&gw, "alice", t);
    let bob = login(&gw, "bob", t);
    let id = request(&gw, &alice, t);

    let none = decide(&gw, &bob, &id, "approve", None, t + 30);
    assert_eq!(none.status, 403, "{}", none.body);
    assert!(none.body.contains("one-time code"), "{}", none.body);

    let bad = decide(
        &gw,
        &bob,
        &id,
        "approve",
        Some(&wrong(&secret("bob").code_at(t + 30))),
        t + 30,
    );
    assert_eq!(bad.status, 403, "{}", bad.body);

    // The code bob signed in with at t is already spent.
    let reused = decide(
        &gw,
        &bob,
        &id,
        "approve",
        Some(&secret("bob").code_at(t)),
        t + 5,
    );
    assert_eq!(
        reused.status, 403,
        "a login's code is not accepted again: {}",
        reused.body
    );

    let ok = decide(
        &gw,
        &bob,
        &id,
        "approve",
        Some(&secret("bob").code_at(t + 30)),
        t + 30,
    );
    assert_eq!(ok.status, 200, "{}", ok.body);
    assert_eq!(json(&ok).str_field("status"), Some("approved"));

    let rows = ledger(&gw, &bob, t + 31);
    for refused in [
        "REFUSED Approve (step-up-missing)",
        "REFUSED Approve (step-up-refused)",
    ] {
        assert!(rows.contains(refused), "{refused} recorded");
    }
    assert!(
        rows.contains("APPROVAL approved (step-up totp)"),
        "the step-up is in the ledger"
    );

    // And the requester can then run the action, once.
    let act = call(
        &gw,
        "POST",
        "/api/v1/actions",
        &format!(
            r#"{{"actionType":"Ground aircraft","params":{{"target":"aircraft/AC-2214"}},"humanGateToken":"{id}"}}"#
        ),
        Some(&alice),
        t + 40,
    );
    assert_eq!(act.status, 200, "{}", act.body);
}

#[test]
fn the_requester_may_decide_their_own_with_a_code_unless_two_people_are_required() {
    let gw = gateway();
    let t = t0();
    let alice = login(&gw, "alice", t);
    let id = request(&gw, &alice, t);
    let mine = decide(
        &gw,
        &alice,
        &id,
        "approve",
        Some(&secret("alice").code_at(t + 30)),
        t + 30,
    );
    assert_eq!(mine.status, 200, "{}", mine.body);
    assert!(
        ledger(&gw, &alice, t + 31).contains("APPROVAL approved (self, step-up totp)"),
        "a self-approval is marked as such"
    );

    let strict = gateway().with_two_person_approvals(true);
    let alice = login(&strict, "alice", t);
    let id = request(&strict, &alice, t);
    let own = decide(
        &strict,
        &alice,
        &id,
        "approve",
        Some(&secret("alice").code_at(t + 30)),
        t + 30,
    );
    assert_eq!(own.status, 403, "{}", own.body);
    assert!(
        own.body.contains("someone other than its requester"),
        "{}",
        own.body
    );
}

#[test]
fn someone_with_no_authenticator_cannot_decide() {
    let gw = gateway();
    let t = t0();
    let alice = login(&gw, "alice", t);
    let carol = login(&gw, "carol", t);
    let id = request(&gw, &alice, t);
    let r = decide(&gw, &carol, &id, "approve", Some("123456"), t + 30);
    assert_eq!(r.status, 403, "{}", r.body);
    assert!(r.body.contains("needs an authenticator"), "{}", r.body);
    assert!(ledger(&gw, &alice, t + 31).contains("REFUSED Approve (step-up-not-enrolled)"));
}

#[test]
fn repeated_wrong_codes_lock_decisions_for_a_while() {
    let gw = gateway();
    let t = t0();
    let alice = login(&gw, "alice", t);
    let bob = login(&gw, "bob", t);
    let id = request(&gw, &alice, t);
    for k in 0..u64::from(STEP_UP_MAX_FAILURES) {
        let at = t + 30 + k;
        let r = decide(
            &gw,
            &bob,
            &id,
            "approve",
            Some(&wrong(&secret("bob").code_at(at))),
            at,
        );
        assert_eq!(r.status, 403, "{}", r.body);
    }
    // Now even the right code is refused until the window ends.
    let locked = decide(
        &gw,
        &bob,
        &id,
        "approve",
        Some(&secret("bob").code_at(t + 60)),
        t + 60,
    );
    assert_eq!(locked.status, 429, "{}", locked.body);
    assert!(ledger(&gw, &bob, t + 61).contains("REFUSED Approve (step-up-locked)"));
    let later = t + 30 + 15 * 60 + 30;
    let fresh = login(&gw, "bob", later);
    let after = decide(
        &gw,
        &fresh,
        &id,
        "reject",
        Some(&secret("bob").code_at(later + 30)),
        later + 30,
    );
    assert_eq!(
        after.status, 200,
        "decisions resume after the window: {}",
        after.body
    );
}

#[test]
fn an_unknown_or_unreadable_approval_reads_the_same_whatever_the_code() {
    let gw = gateway();
    let t = t0();
    let bob = login(&gw, "bob", t);
    let r = decide(&gw, &bob, "APR-999", "approve", None, t + 30);
    assert_eq!(r.status, 404, "{}", r.body);
}

#[test]
fn the_development_gateway_waives_the_code_and_says_so() {
    let gw = SecuredGateway::dev();
    let t = t0();
    let login = |user: &str, password: &str| {
        let r = call(
            &gw,
            "POST",
            "/api/v1/login",
            &format!(r#"{{"username":"{user}","password":"{password}"}}"#),
            None,
            t,
        );
        assert_eq!(r.status, 200, "{}", r.body);
        json(&r).str_field("token").expect("token").to_string()
    };
    let operator = login(DEMO_USERNAME, DEMO_PASSWORD);
    let approver = login(DEMO_APPROVER_USERNAME, DEMO_APPROVER_PASSWORD);
    let id = request(&gw, &operator, t);
    let r = decide(&gw, &approver, &id, "approve", None, t + 1);
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(ledger(&gw, &approver, t + 2)
        .contains("APPROVAL approved (step-up waived: development gateway)"));
}
