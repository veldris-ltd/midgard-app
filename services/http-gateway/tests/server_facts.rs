//! `GET /api/v1/server`: a signed-in user reads what the gateway knows of itself, and
//! nothing it does not: no private key, no user, no figure it did not measure, and no
//! call it has nothing behind. [AC-M-4] [RC-33] [NFR-SEC-2]
#![cfg(feature = "backend-fips")]

use http_gateway::http::{Request, Response};
use http_gateway::json::{parse, Json};
use http_gateway::{now_secs, SecuredGateway};

fn call(
    gw: &SecuredGateway,
    method: &str,
    path: &str,
    body: &str,
    token: Option<&str>,
) -> Response {
    let req = Request {
        method: method.into(),
        path: path.into(),
        query: String::new(),
        body: body.into(),
        authorization: token.map(|t| format!("Bearer {t}")),
        origin: None,
        forwarded_for: None,
        cookie: None,
    };
    gw.handle(&req, now_secs())
}

fn login(gw: &SecuredGateway) -> String {
    let body = r#"{"username":"operator","password":"midgard-demo"}"#;
    let r = call(gw, "POST", "/api/v1/login", body, None);
    assert_eq!(r.status, 200, "{}", r.body);
    let token = parse(&r.body).unwrap();
    token.str_field("token").unwrap().to_string()
}

fn list<'a>(json: &'a Json, name: &str) -> &'a [Json] {
    match json.get(name) {
        Some(Json::Arr(items)) => items,
        other => panic!("{name}: {other:?}"),
    }
}

#[test]
fn a_signed_in_user_reads_what_the_gateway_knows_of_itself() {
    let gw = SecuredGateway::dev();
    assert_eq!(call(&gw, "GET", "/api/v1/server", "", None).status, 401);
    let token = login(&gw);
    gw.set_ready(false);
    let r = call(&gw, "GET", "/api/v1/server", "", Some(&token));
    assert_eq!(r.status, 200, "{}", r.body);
    let facts = parse(&r.body).unwrap();

    let int = |json: &Json, name: &str| json.get(name).and_then(Json::as_i64);
    assert!(int(&facts, "started") <= int(&facts, "now"));
    // The refused read and the login were counted; neither failed.
    let requests = facts.get("requests").unwrap();
    assert_eq!(int(requests, "total"), Some(2));
    assert_eq!(int(requests, "failed"), Some(0));
    // A check that does not hold is said not to.
    let check = &list(&facts, "checks")[0];
    assert_eq!(check.get("healthy"), Some(&Json::Bool(false)));

    // What was not measured, or is not held, is null rather than a figure.
    assert_eq!(facts.get("storage"), Some(&Json::Null));
    assert_eq!(facts.get("certificate"), Some(&Json::Null));

    // Two public keys, by fingerprint; each is a different key.
    let keys = list(&facts, "keys");
    let prints: Vec<&str> = keys
        .iter()
        .map(|k| k.str_field("fingerprint").unwrap())
        .collect();
    assert_eq!(prints.len(), 2);
    assert_ne!(prints[0], prints[1]);
    for (key, print) in keys.iter().zip(&prints) {
        assert!(key.str_field("alg").unwrap().starts_with("ML-DSA-"));
        let hex = print.strip_prefix("sha256:").unwrap();
        assert!(hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()));
    }
}

#[test]
fn only_calls_with_something_behind_them_are_listed() {
    let gw = SecuredGateway::dev();
    let token = login(&gw);
    let r = call(&gw, "GET", "/api/v1/server", "", Some(&token));
    let facts = parse(&r.body).unwrap();
    let access = |method: &str, path: &str| {
        list(&facts, "calls")
            .iter()
            .find(|c| c.str_field("method") == Some(method) && c.str_field("path") == Some(path))
            .and_then(|c| c.str_field("access"))
    };
    assert_eq!(access("POST", "/api/v1/query"), Some("signed-in"));
    assert_eq!(access("POST", "/api/v1/logout"), Some("signed-in"));
    assert_eq!(access("POST", "/api/v1/login"), Some("anyone"));
    assert_eq!(
        access("POST", "/api/v1/approvals/{id}/approve"),
        Some("signed-in")
    );
    // Not connected here, or a read that holds only examples.
    assert_eq!(access("GET", "/api/v1/bifrost/fleet"), None);
    assert_eq!(access("GET", "/api/v1/forge/jobs"), None);
    assert_eq!(access("GET", "/api/v1/identities"), None);

    // What is listed as open to anyone is, and nothing else answers without a session.
    for c in list(&facts, "calls") {
        let (method, path) = (c.str_field("method").unwrap(), c.str_field("path").unwrap());
        let r = call(&gw, method, &path.replace("{id}", "A-1"), "{}", None);
        let refused = r.status == 401 && r.body.contains("token");
        match c.str_field("access").unwrap() {
            "signed-in" => assert_eq!(r.status, 401, "{method} {path}: {}", r.body),
            _ => assert!(!refused, "{method} {path}: {}", r.body),
        }
    }
}
