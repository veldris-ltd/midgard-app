//! Where each edge route's marking is enforced, and proof that no route returning
//! object data bypasses the fabric's per-object read check (`can_read_object`).
//!
//! The edge decision on a route with no configured marking is role-only, and its
//! ledger row says so (`reason: role-only`), so it is never read as a clearance check.
//! Every route the edge serves must be listed below under where its data's marking is
//! enforced: adding a route without classifying it fails `every_route_is_classified`.
//! `no_route_leaks_an_object_the_caller_cannot_read` then calls every route as the
//! development operator, who lacks the SIG compartment, and fails if any response
//! carries the seeded SIG-compartmented sensor feed. [NFR-SEC-2] [AC-M-4] (AMN-CRY-022)
#![cfg(feature = "backend-fips")]

use std::time::{SystemTime, UNIX_EPOCH};

use http_gateway::http::{Request, Response};
use http_gateway::json::{parse, Json};
use http_gateway::{edge_routes, SecuredGateway, DEMO_PASSWORD, DEMO_USERNAME};

/// Answered without a token: carry no object data.
const PUBLIC: &[(&str, &str)] = &[
    ("GET", "/"),
    ("GET", "/api/v1/health"),
    ("GET", "/api/v1/ready"),
    ("GET", "/metrics"),
    ("POST", "/api/v1/login"),
];

/// Administration under dual control: principals and enrolments, no object data.
const ADMINISTRATION: &[(&str, &str)] = &[
    ("POST", "/api/v1/admin/challenge"),
    ("POST", "/api/v1/admin/enrolments"),
    ("POST", "/api/v1/admin/enrolments/approve"),
    ("POST", "/api/v1/admin/enrolments/list"),
    // Principal lifecycle under dual control (AMN-CRY-004).
    ("POST", "/api/v1/admin/principals"),
];

/// Object data, read through the fabric, which filters every object with
/// `can_read_object` (its marking, compartments and purposes) for the caller.
const FABRIC: &[(&str, &str)] = &[
    ("GET", "/api/v1/object-types"),
    ("POST", "/api/v1/query"),
    ("POST", "/api/v1/search-around"),
    ("POST", "/api/v1/actions"),
];

/// Governance views scoped to the caller by the governance spine (its own approvals,
/// the ledger rows it may read, the policy), carrying no object bodies.
const GOVERNANCE: &[(&str, &str)] = &[
    ("GET", "/api/v1/whoami"),
    // The caller changes its own password, with both factors (AMN-CRY-004).
    ("POST", "/api/v1/password"),
    ("GET", "/api/v1/approvals"),
    ("POST", "/api/v1/approvals"),
    ("GET", "/api/v1/audit"),
    ("GET", "/api/v1/policies"),
    ("POST", "/api/v1/policy/simulate"),
];

/// Static platform read models: role-only, and they hold no object data.
const STATIC_MODELS: &[(&str, &str)] = &[
    ("GET", "/api/v1/identities"),
    ("GET", "/api/v1/keys"),
    ("GET", "/api/v1/compute"),
    ("GET", "/api/v1/observability"),
    ("GET", "/api/v1/resilience"),
    ("GET", "/api/v1/sdk-surface"),
];

/// The SIG-compartmented sensor feed the development gateway seeds, which the demo
/// operator (OPS-N, no SIG) may never see.
const SIG_FEED: &[&str] = &["SF-NORTH-2", "North radar 2"];

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after epoch")
        .as_secs()
}

fn call(
    gw: &SecuredGateway,
    method: &str,
    path: &str,
    body: &str,
    token: Option<&str>,
) -> Response {
    gw.handle(
        &Request {
            method: method.into(),
            path: path.into(),
            query: "limit=500".into(),
            body: body.into(),
            authorization: token.map(|t| format!("Bearer {t}")),
            origin: None,
            forwarded_for: None,
        },
        now(),
    )
}

fn token(gw: &SecuredGateway) -> String {
    let body = format!(r#"{{"username":"{DEMO_USERNAME}","password":"{DEMO_PASSWORD}"}}"#);
    let r = call(gw, "POST", "/api/v1/login", &body, None);
    assert_eq!(r.status, 200, "login: {}", r.body);
    parse(&r.body)
        .unwrap()
        .str_field("token")
        .expect("token")
        .to_string()
}

#[test]
fn every_route_is_classified() {
    let classified: Vec<&(&str, &str)> = PUBLIC
        .iter()
        .chain(ADMINISTRATION)
        .chain(FABRIC)
        .chain(GOVERNANCE)
        .chain(STATIC_MODELS)
        .collect();
    for route in edge_routes() {
        let n = classified.iter().filter(|r| **r == route).count();
        assert_eq!(
            n, 1,
            "{route:?} is served by the edge but listed {n} times in tests/route_marking.rs: \
             classify it once; a route returning object data must read through the fabric \
             (can_read_object) or have an edge marking (with_marking)"
        );
    }
    for route in &classified {
        assert!(
            edge_routes().contains(route),
            "{route:?} is classified but the edge does not serve it"
        );
    }
}

/// Every route, called as the operator with bodies that reach the SIG feed where a
/// route takes one: none returns it. A route added to the edge that serves objects
/// without the fabric's per-object check fails here.
#[test]
fn no_route_leaks_an_object_the_caller_cannot_read() {
    let gw = SecuredGateway::dev();
    let t = token(&gw);
    let mut bodies: Vec<(&str, &str, String)> = Vec::new();
    for &(method, path) in edge_routes() {
        let body = match path {
            "/api/v1/query" => r#"{"objectType":"sensor_feed","maxResults":500}"#.to_string(),
            "/api/v1/search-around" => r#"{"seedId":"aircraft/AC-2261","hops":3}"#.to_string(),
            "/api/v1/actions" => {
                r#"{"actionType":"recalibrate","params":{"target":"sensor_feed/SF-NORTH-2"}}"#
                    .to_string()
            }
            "/api/v1/approvals" => {
                r#"{"actionType":"recalibrate","target":"sensor_feed/SF-NORTH-2"}"#.to_string()
            }
            "/api/v1/login" => continue,
            _ => "{}".to_string(),
        };
        bodies.push((method, path, body));
    }
    // The approval decision routes are templates; reach them with a made-up id.
    bodies.push(("POST", "/api/v1/approvals/APR-1/approve", String::new()));
    for (method, path, body) in &bodies {
        let r = call(&gw, method, path, body, Some(&t));
        for marker in SIG_FEED {
            assert!(
                !r.body.contains(marker),
                "{method} {path} returned {marker}, an object the caller cannot read: {}",
                r.body
            );
        }
    }
    // The control: the feed exists, and a query does reach the sensor feeds.
    let r = call(
        &gw,
        "POST",
        "/api/v1/query",
        r#"{"objectType":"sensor_feed","maxResults":500}"#,
        Some(&t),
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.body.contains("SF-TRANSPONDER-4"), "{}", r.body);
}

/// The development gateway configures no edge marking, so its edge decisions are
/// role-only and their ledger rows say so; the fabric's own row for the same query
/// (the per-object check) is not marked role-only.
#[test]
fn a_role_only_edge_decision_is_recorded_as_role_only() {
    let gw = SecuredGateway::dev();
    let t = token(&gw);
    let r = call(
        &gw,
        "POST",
        "/api/v1/query",
        r#"{"objectType":"aircraft","maxResults":5}"#,
        Some(&t),
    );
    assert_eq!(r.status, 200, "{}", r.body);
    let fabric_row = parse(&r.body)
        .unwrap()
        .str_field("auditId")
        .expect("auditId")
        .to_string();
    let ledger = call(&gw, "GET", "/api/v1/audit", "", Some(&t));
    assert_eq!(ledger.status, 200, "{}", ledger.body);
    let rows = parse(&ledger.body).unwrap();
    let Json::Arr(rows) = rows else {
        panic!("the ledger view is an array")
    };
    let resource = fabric::type_resource_id("aircraft").0;
    assert!(
        rows.iter().any(|row| {
            row.str_field("action") == Some("PERMIT Read")
                && row
                    .str_field("resource")
                    .is_some_and(|r| r.contains(resource.as_str()))
                && row.str_field("reason") == Some(policy::ROLE_ONLY_REASON)
        }),
        "no role-only edge row for {resource}: {}",
        ledger.body
    );
    let fabric = rows
        .iter()
        .find(|row| row.str_field("id") == Some(fabric_row.as_str()))
        .expect("the fabric's row");
    assert_ne!(fabric.str_field("reason"), Some(policy::ROLE_ONLY_REASON));
}
