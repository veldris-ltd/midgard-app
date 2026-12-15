//! RF-IAM-5: delegated administration is bounded by scope and time. An administrator
//! who holds `iam.binding.write` over a scope may grant roles within that scope, to
//! someone else, for no longer than their own authority there; nothing beyond it.
//! A delegated grant counts only while its grantor's authority does, so a binding
//! that names a grantor without that authority grants nothing. [RF-IAM-5] [FR-AD-2]

use admin_identity::{
    AdminId, DurableIdentityDirectory, IdentityDirectory, IdentityError, ResourceScope,
    RoleBinding, RoleCatalog, ROLE_AUDITOR, ROLE_IAM_ADMIN, ROLE_RELEASE_MANAGER,
};
use kms::{Kms, KmsSealer, SoftwareTrustRoot};
use pqc_agility::backend::fips::provider as fips_provider;
use pqc_agility::Rng;

fn id(name: &str) -> AdminId {
    AdminId(name.into())
}

fn scope(subsystem: &str, selector: &str) -> ResourceScope {
    ResourceScope {
        subsystem: admin_identity::Subsystem(subsystem.into()),
        selector: selector.into(),
    }
}

fn binding(admin: &str, role: &str, scope: ResourceScope, from: u64, to: u64) -> RoleBinding {
    RoleBinding {
        admin: id(admin),
        role: role.into(),
        scope,
        not_before: from,
        not_after: to,
        granted_by: None,
    }
}

/// alice administers bindings in all of `bifrost` until 1,000, set up at enclosure
/// creation; erin administers only `bifrost/edge` until 1,000.
fn directory() -> IdentityDirectory {
    let mut dir = IdentityDirectory::new(RoleCatalog::standard());
    dir.bind(binding(
        "alice",
        ROLE_IAM_ADMIN,
        ResourceScope::all("bifrost"),
        0,
        1_000,
    ))
    .unwrap();
    dir.bind(binding(
        "erin",
        ROLE_IAM_ADMIN,
        scope("bifrost", "edge"),
        0,
        1_000,
    ))
    .unwrap();
    dir
}

fn refused(r: Result<(), IdentityError>) -> String {
    match r {
        Err(IdentityError::GrantRefused(why)) => why,
        other => panic!("expected a refused grant, got {other:?}"),
    }
}

#[test]
fn a_grant_within_the_grantors_scope_and_time_is_made_and_records_its_grantor() {
    let mut dir = directory();
    let rm = binding(
        "bob",
        ROLE_RELEASE_MANAGER,
        ResourceScope::all("bifrost"),
        100,
        900,
    );
    dir.grant(&id("alice"), rm, 100).unwrap();
    let bifrost = ResourceScope::all("bifrost");
    assert!(dir.has_capability(&id("bob"), "bifrost.release.rollout", &bifrost, 200));
    let made = dir
        .bindings()
        .iter()
        .find(|b| b.admin == id("bob"))
        .unwrap();
    assert_eq!(made.granted_by, Some(id("alice")));
}

#[test]
fn nobody_grants_outside_the_scope_they_administer() {
    let mut dir = directory();
    // Another subsystem.
    let why = refused(dir.grant(
        &id("alice"),
        binding("bob", ROLE_AUDITOR, ResourceScope::all("kms"), 100, 900),
        100,
    ));
    assert!(why.contains("iam.binding.write over kms/*"), "{why}");
    // The whole subsystem, from someone who administers one part of it.
    let why = refused(dir.grant(
        &id("erin"),
        binding(
            "bob",
            ROLE_RELEASE_MANAGER,
            ResourceScope::all("bifrost"),
            100,
            900,
        ),
        100,
    ));
    assert!(why.contains("over bifrost/*"), "{why}");
    // Another part.
    refused(dir.grant(
        &id("erin"),
        binding(
            "bob",
            ROLE_RELEASE_MANAGER,
            scope("bifrost", "core"),
            100,
            900,
        ),
        100,
    ));
    // Their own part is fine.
    dir.grant(
        &id("erin"),
        binding(
            "bob",
            ROLE_RELEASE_MANAGER,
            scope("bifrost", "edge"),
            100,
            900,
        ),
        100,
    )
    .unwrap();
    // A role without iam.binding.write grants nothing, wherever it is held.
    let why = refused(dir.grant(
        &id("bob"),
        binding("carol", ROLE_AUDITOR, scope("bifrost", "edge"), 100, 900),
        100,
    ));
    assert!(why.contains("bob does not hold iam.binding.write"), "{why}");
    assert!(!dir
        .bindings()
        .iter()
        .any(|b| b.admin == id("carol") || b.scope.subsystem.0 == "kms"));
}

#[test]
fn nobody_grants_themselves_a_role() {
    let mut dir = directory();
    let why = refused(dir.grant(
        &id("alice"),
        binding(
            "alice",
            ROLE_RELEASE_MANAGER,
            ResourceScope::all("bifrost"),
            100,
            900,
        ),
        100,
    ));
    assert!(why.contains("may not grant themselves"), "{why}");
}

#[test]
fn a_grant_never_outlives_its_grantors_authority() {
    let mut dir = directory();
    let why = refused(dir.grant(
        &id("alice"),
        binding(
            "bob",
            ROLE_AUDITOR,
            ResourceScope::all("bifrost"),
            100,
            1_001,
        ),
        100,
    ));
    assert!(why.contains("outlive alice's own authority"), "{why}");
    // Nor starts in the past, nor is empty.
    refused(dir.grant(
        &id("alice"),
        binding("bob", ROLE_AUDITOR, ResourceScope::all("bifrost"), 50, 900),
        100,
    ));
    refused(dir.grant(
        &id("alice"),
        binding("bob", ROLE_AUDITOR, ResourceScope::all("bifrost"), 100, 100),
        100,
    ));
    // An expired grantor grants nothing.
    refused(dir.grant(
        &id("alice"),
        binding(
            "bob",
            ROLE_AUDITOR,
            ResourceScope::all("bifrost"),
            1_000,
            1_100,
        ),
        1_000,
    ));
}

#[test]
fn a_delegated_administrator_delegates_only_within_what_they_were_given() {
    let mut dir = directory();
    // alice makes dave an administrator of bifrost/edge until 800 ...
    dir.grant(
        &id("alice"),
        binding("dave", ROLE_IAM_ADMIN, scope("bifrost", "edge"), 100, 800),
        100,
    )
    .unwrap();
    // ... who may grant there, until 800, and nowhere wider.
    dir.grant(
        &id("dave"),
        binding("carol", ROLE_AUDITOR, scope("bifrost", "edge"), 200, 800),
        200,
    )
    .unwrap();
    refused(dir.grant(
        &id("dave"),
        binding("carol", ROLE_AUDITOR, scope("bifrost", "edge"), 200, 801),
        200,
    ));
    refused(dir.grant(
        &id("dave"),
        binding(
            "frank",
            ROLE_AUDITOR,
            ResourceScope::all("bifrost"),
            200,
            700,
        ),
        200,
    ));
}

#[test]
fn a_grant_counts_only_while_its_grantors_authority_does() {
    let mut dir = directory();
    let edge = scope("bifrost", "edge");
    // A binding naming a grantor who holds no authority over it, bound directly as a
    // tampered or mistaken record would be, grants nothing.
    let mut forged = binding("mallory", ROLE_RELEASE_MANAGER, edge.clone(), 0, 1_000);
    forged.granted_by = Some(id("bob"));
    dir.bind(forged).unwrap();
    assert!(!dir.has_capability(&id("mallory"), "bifrost.release.rollout", &edge, 100));
    assert!(dir.active_roles(&id("mallory"), &edge, 100).is_empty());

    // Named for a grantor who does hold it, the same binding counts.
    let mut backed = binding("mallory", ROLE_RELEASE_MANAGER, edge.clone(), 0, 1_000);
    backed.granted_by = Some(id("erin"));
    dir.bind(backed).unwrap();
    assert!(dir.has_capability(&id("mallory"), "bifrost.release.rollout", &edge, 100));

    // A grant chained through a delegate counts only while each link does: a cycle of
    // grantors with no grant made at setup counts for nothing.
    let mut a = binding("x", ROLE_IAM_ADMIN, ResourceScope::all("kms"), 0, 1_000);
    a.granted_by = Some(id("y"));
    let mut b = binding("y", ROLE_IAM_ADMIN, ResourceScope::all("kms"), 0, 1_000);
    b.granted_by = Some(id("x"));
    dir.bind(a).unwrap();
    dir.bind(b).unwrap();
    let kms = ResourceScope::all("kms");
    assert!(!dir.has_capability(&id("x"), "iam.binding.write", &kms, 100));
    assert!(!dir.has_capability(&id("y"), "iam.binding.write", &kms, 100));
}

#[test]
fn a_delegated_grant_still_refuses_conflicting_roles() {
    let mut dir = directory();
    dir.grant(
        &id("alice"),
        binding(
            "bob",
            ROLE_RELEASE_MANAGER,
            ResourceScope::all("bifrost"),
            100,
            900,
        ),
        100,
    )
    .unwrap();
    assert!(matches!(
        dir.grant(
            &id("alice"),
            binding("bob", ROLE_AUDITOR, ResourceScope::all("bifrost"), 100, 900),
            100,
        ),
        Err(IdentityError::RoleConflict { .. })
    ));
}

/// A deterministic random source, so the sealer's root is the same on reopen.
struct SeedRng(u64);
impl Rng for SeedRng {
    fn fill(&mut self, buf: &mut [u8]) {
        for byte in buf.iter_mut() {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            *byte = (self.0 >> 33) as u8;
        }
    }
}

fn sealer() -> Box<KmsSealer<SoftwareTrustRoot>> {
    let p = fips_provider();
    let root = SoftwareTrustRoot::generate(&p, "id-root", &mut SeedRng(9)).unwrap();
    Box::new(KmsSealer::new(Kms::new(p, root)))
}

#[test]
fn a_durable_grant_is_checked_before_it_is_journalled_and_replays_with_its_grantor() {
    let dir = std::env::temp_dir().join(format!("mg-grants-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("roles.journal");
    let bifrost = ResourceScope::all("bifrost");
    {
        let mut store =
            DurableIdentityDirectory::open(&path, sealer(), RoleCatalog::standard()).unwrap();
        store
            .bind(binding("alice", ROLE_IAM_ADMIN, bifrost.clone(), 0, 1_000))
            .unwrap();
        store
            .grant(
                &id("alice"),
                binding("bob", ROLE_RELEASE_MANAGER, bifrost.clone(), 100, 900),
                100,
            )
            .unwrap();
        // Refused, and nothing journalled for it.
        assert!(store
            .grant(
                &id("alice"),
                binding("carol", ROLE_AUDITOR, ResourceScope::all("kms"), 100, 900),
                100,
            )
            .is_err());
    }
    let store = DurableIdentityDirectory::open(&path, sealer(), RoleCatalog::standard()).unwrap();
    let bindings = store.directory().bindings();
    assert_eq!(bindings.len(), 2);
    assert_eq!(bindings[0].granted_by, None, "a grant made at setup");
    assert_eq!(bindings[1].granted_by, Some(id("alice")));
    assert!(store
        .directory()
        .has_capability(&id("bob"), "bifrost.release.rollout", &bifrost, 200));
    let _ = std::fs::remove_dir_all(&dir);
}
