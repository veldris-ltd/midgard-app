//! [RF-AD-1] [FR-AD-5] No administration path bypasses the guarded transaction. The gateway
//! serves exactly these administration routes, and the only ones that change who may
//! do what, those on enrolments, role grants, users and sign-in with Microsoft, reach the
//! dual-control service
//! only through the orchestrator, whose commit token alone writes the directory. A new
//! administration route, or a call that reaches the privilege service around the
//! orchestrator, fails this test until it is routed and listed here. The offline side
//! is `tools/mg-admin/tests/enrol.rs::a_sealed_enclosure_refuses_offline_changes_to_who_may_do_what`;
//! the transaction as sealed is
//! `admin_enrolment.rs::a_failed_approval_can_be_retried_and_a_parked_enrolment_can_be_rejected`.

use std::collections::BTreeSet;

fn source(file: &str) -> String {
    std::fs::read_to_string(format!("{}/src/{file}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// `text` with every run of whitespace removed, so a call split over lines reads as
/// one.
fn squeezed(text: &str) -> String {
    text.split_whitespace().collect()
}

#[test]
fn the_gateway_serves_exactly_the_listed_administration_routes() {
    let lib = source("lib.rs");
    let served: BTreeSet<&str> = lib
        .split('"')
        .filter(|s| s.starts_with("/api/v1/admin/") && s.len() > "/api/v1/admin/".len())
        .collect();
    let listed: BTreeSet<&str> = [
        // Reads and sign-in: change nothing.
        "/api/v1/admin/challenge",
        "/api/v1/admin/enrolments/list",
        "/api/v1/admin/grants/list",
        "/api/v1/admin/alerts",
        "/api/v1/admin/breakglass/list",
        "/api/v1/admin/microsoft/list",
        "/api/v1/admin/users/list",
        // Break-glass windows: two people and a ledger of their own, and no write to who
        // may do what (the test below). [RF-AD-2]
        "/api/v1/admin/breakglass",
        "/api/v1/admin/breakglass/approve",
        "/api/v1/admin/breakglass/close",
        "/api/v1/admin/breakglass/review",
        "/api/v1/admin/breakglass/acknowledge",
        // Changes: each runs through the guarded transaction.
        "/api/v1/admin/enrolments",
        "/api/v1/admin/enrolments/approve",
        "/api/v1/admin/enrolments/reject",
        "/api/v1/admin/grants",
        "/api/v1/admin/grants/approve",
        "/api/v1/admin/grants/reject",
        "/api/v1/admin/microsoft",
        "/api/v1/admin/microsoft/approve",
        "/api/v1/admin/microsoft/reject",
        // Only takes access away, which one administrator may do (the last test here). [RF-IAM-4]
        "/api/v1/admin/microsoft/remove",
        "/api/v1/admin/users/remove",
        "/api/v1/admin/users/reset",
        "/api/v1/admin/users/reset/approve",
        "/api/v1/admin/users/reset/reject",
    ]
    .into_iter()
    .collect();
    assert_eq!(
        served, listed,
        "an administration route must be listed here"
    );
}

/// A break-glass window lends a capability; what it is used for still goes through the
/// guarded transaction. Its own code submits, approves, commits and binds nothing.
/// [RF-AD-2]
#[test]
fn break_glass_changes_nothing_itself() {
    let code = squeezed(&source("admin_api/breakglass.rs"));
    for write in [
        "orchestrator.submit(",
        "orchestrator.approve(",
        "orchestrator.commit_with(",
        "privilege_mut(",
        "roles.grant(",
        "roles.bind(",
        "enroll(",
    ] {
        assert!(!code.contains(write), "{write}");
    }
}

#[test]
fn administration_reaches_dual_control_only_through_the_orchestrator() {
    // Enrolments, delegated grants of administrator roles [RF-IAM-5], removing and
    // resetting users [FR-AD-5], and who may sign in with Microsoft [RF-IAM-4].
    let grants = squeezed(&source("admin_api/grants.rs"));
    let users = squeezed(&source("admin_api/users.rs"));
    let microsoft = squeezed(&source("admin_api/microsoft.rs"));
    let admin = squeezed(&source("admin_api.rs")) + &grants + &users + &microsoft;
    // The privilege service is held only inside the orchestrator.
    assert!(
        admin.contains("orchestrator:GuardedActionOrchestrator<DurablePrivilege>"),
        "the administration state holds the orchestrator"
    );
    assert!(
        !admin.contains("self.privilege."),
        "no field reaches it directly"
    );
    for (call, times) in [
        ("self.orchestrator.submit(", 6),
        // One for grants, one for Microsoft, and one enrolments and resets share.
        ("self.orchestrator.approve(", 3),
        ("self.orchestrator.commit_with(", 6),
    ] {
        assert_eq!(admin.matches(call).count(), times, "{call}");
    }
    // Only reads, and rejection (which writes nothing), go around submit/approve.
    let around: Vec<&str> = admin
        .match_indices("self.orchestrator.privilege")
        .map(|(i, _)| &admin[i..(i + 60).min(admin.len())])
        .collect();
    for use_ in around {
        assert!(
            use_.starts_with("self.orchestrator.privilege().service().record(")
                || use_.starts_with("self.orchestrator.privilege().service().state_of(")
                || use_.starts_with("self.orchestrator.privilege().audit_entries(")
                || use_.starts_with("self.orchestrator.privilege_mut().reject("),
            "{use_}"
        );
    }
    // The directory write an approval makes is the commit's own.
    let commit = admin.find("self.orchestrator.commit_with(").unwrap();
    let write = admin
        .find("||enrol(&subject,enrollment)")
        .expect("the write");
    assert!(
        write > commit && write - commit < 200,
        "the write runs inside commit_with"
    );
    // So is the role binding a grant's approval writes.
    let commit = grants.find("self.orchestrator.commit_with(").unwrap();
    let write = grants
        .find("||{roles.grant(&requester,grant,now)")
        .expect("the grant write");
    assert!(
        write > commit && write - commit < 200,
        "the grant runs inside commit_with"
    );
    assert_eq!(grants.matches("roles.grant(").count(), 1, "one write");
    // So are a removal and a reset's new credentials. Outside a commit a user is only
    // held or released, which gives nobody access they did not have.
    for write in [
        "directory.remove(&subject,now)",
        "directory.enroll(&subject,enrollment)",
    ] {
        let at = users.find(write).expect(write);
        let commit = users[..at]
            .rfind("self.orchestrator.commit_with(")
            .expect("a commit before it");
        assert!(at - commit < 300, "{write} runs inside commit_with");
        assert_eq!(users.matches(write).count(), 1, "one write: {write}");
    }
    for write in ["directory.remove(", "directory.enroll("] {
        assert_eq!(users.matches(write).count(), 1, "one write: {write}");
    }
}

/// Letting anyone in with Microsoft is written only by the commit of an approved change;
/// what one administrator may do alone only takes access away. [RF-IAM-4]
#[test]
fn microsoft_access_is_given_only_by_an_approved_commit() {
    let code = squeezed(&source("admin_api/microsoft.rs"));
    let commit = code.find("self.orchestrator.commit_with(").unwrap();
    let call = code.find("||commit(&change,store,").expect("the write");
    assert!(
        call > commit && call - commit < 200,
        "the write runs inside commit_with"
    );
    // Its definition and that one call; every write that gives access is inside it.
    assert_eq!(code.matches("commit(&change,").count(), 1, "one call");
    let start = code.find("fncommit(").expect("the definition");
    let end = start + code[start..].find("fnclass_of(").expect("what follows it");
    for (write, times) in [
        (".set_organisation(", 1),
        (".enroll(", 1),
        ("store.link(", 2),
    ] {
        assert_eq!(code[start..end].matches(write).count(), times, "{write}");
        assert_eq!(code.matches(write).count(), times, "{write} outside commit");
    }
}
