//! RF-IAM-5: the role-conflict matrix. One administrator may not hold two roles that
//! defeat separation of duties: the auditor with any role that changes something, and
//! the break-glass approver with any role that requests it. The matrix is derived from
//! the roles' capabilities, is the one `docs/security/ROLE_CONFLICTS.md` publishes,
//! and is enforced when a role is bound, for overlapping windows in any scope.

use admin_identity::{
    AdminId, Capability, IdentityDirectory, IdentityError, ResourceScope, RoleBinding, RoleCatalog,
    ROLE_AUDITOR, ROLE_IAM_ADMIN, ROLE_MODEL_STEWARD, ROLE_RELEASE_MANAGER, ROLE_SECURITY_OFFICER,
};

fn binding(admin: &str, role: &str, subsystem: &str, from: u64, to: u64) -> RoleBinding {
    RoleBinding {
        admin: AdminId(admin.into()),
        role: role.into(),
        scope: ResourceScope::all(subsystem),
        not_before: from,
        not_after: to,
        granted_by: None,
    }
}

#[test]
fn the_matrix_follows_from_what_each_role_can_do() {
    let catalog = RoleCatalog::standard();
    let names = [
        ROLE_IAM_ADMIN,
        ROLE_SECURITY_OFFICER,
        ROLE_MODEL_STEWARD,
        ROLE_RELEASE_MANAGER,
        ROLE_AUDITOR,
    ];
    let request = Capability::new("breakglass.request");
    let approve = Capability::new("breakglass.approve");
    for a in names {
        for b in names {
            let (ra, rb) = (catalog.get(a).unwrap(), catalog.get(b).unwrap());
            let auditor = (ra.read_only && rb.has_mutating_capability())
                || (rb.read_only && ra.has_mutating_capability());
            let breakglass = (ra.grants(&approve) && rb.grants(&request))
                || (rb.grants(&approve) && ra.grants(&request));
            let expected = a != b && (auditor || breakglass);
            assert_eq!(catalog.conflict(a, b).is_some(), expected, "{a} × {b}");
            assert_eq!(catalog.conflict(a, b), catalog.conflict(b, a), "symmetric");
        }
    }
    // Spelled out, so a change to the catalogue that moves the matrix is seen.
    let pairs: Vec<(String, String)> = catalog
        .conflicts()
        .into_iter()
        .map(|(a, b, _)| (a, b))
        .collect();
    let expected = [
        (ROLE_IAM_ADMIN, ROLE_SECURITY_OFFICER),
        (ROLE_IAM_ADMIN, ROLE_AUDITOR),
        (ROLE_SECURITY_OFFICER, ROLE_MODEL_STEWARD),
        (ROLE_SECURITY_OFFICER, ROLE_RELEASE_MANAGER),
        (ROLE_SECURITY_OFFICER, ROLE_AUDITOR),
        (ROLE_MODEL_STEWARD, ROLE_AUDITOR),
        (ROLE_RELEASE_MANAGER, ROLE_AUDITOR),
    ];
    let expected: Vec<(String, String)> = expected
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
    assert_eq!(pairs, expected);
}

#[test]
fn a_conflicting_role_is_refused_in_any_scope_while_the_windows_overlap() {
    let mut dir = IdentityDirectory::new(RoleCatalog::standard());
    dir.bind(binding("erin", ROLE_RELEASE_MANAGER, "bifrost", 0, 100))
        .unwrap();
    // Another subsystem does not make it independent.
    let refused = dir
        .bind(binding("erin", ROLE_SECURITY_OFFICER, "kms", 50, 200))
        .unwrap_err();
    assert_eq!(
        refused,
        IdentityError::RoleConflict {
            held: ROLE_RELEASE_MANAGER.into(),
            requested: ROLE_SECURITY_OFFICER.into(),
            why: "whoever approves break-glass cannot request it",
        }
    );
    // Once the first has lapsed, the other may follow.
    dir.bind(binding("erin", ROLE_SECURITY_OFFICER, "kms", 100, 200))
        .unwrap();
    // Roles that do not conflict are held together; another person is unaffected.
    dir.bind(binding("finn", ROLE_MODEL_STEWARD, "mimir", 0, 100))
        .unwrap();
    dir.bind(binding("finn", ROLE_RELEASE_MANAGER, "bifrost", 0, 100))
        .unwrap();
    dir.bind(binding("gwen", ROLE_AUDITOR, "audit", 0, 100))
        .unwrap();
    assert!(dir
        .bind(binding("finn", ROLE_AUDITOR, "audit", 0, 100))
        .is_err());
}

#[test]
fn the_published_matrix_is_the_catalogues() {
    let doc = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/security/ROLE_CONFLICTS.md"
    ))
    .expect("docs/security/ROLE_CONFLICTS.md");
    for (a, b, why) in RoleCatalog::standard().conflicts() {
        let row = format!("| {a} | {b} | {why} |");
        assert!(doc.contains(&row), "the document lists {row}");
    }
    let rows = doc
        .lines()
        .filter(|l| l.starts_with("| ") && !l.starts_with("| Role"))
        .count();
    assert_eq!(
        rows,
        RoleCatalog::standard().conflicts().len(),
        "and nothing else"
    );
}
