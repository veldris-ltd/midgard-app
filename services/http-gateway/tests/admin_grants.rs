//! Delegated grants of administrator roles, through a real gateway serving a state
//! directory. An administrator who holds `iam.binding.write` over a scope asks that
//! another administrator be granted a role within it; the request is refused outside
//! the requester's scope, to themselves, or beyond their own authority, and otherwise
//! parked. Nobody approves their own request; a second administrator qualified over
//! the scope approves it, after a restart, and the
//! binding is written naming its grantor. A parked grant can be rejected, and is
//! listed until it is settled. [RF-IAM-5] [FR-AD-5] [AC-AD-3] [AC-AD-4]
#![cfg(feature = "backend-fips")]

use std::cell::Cell;
use std::path::{Path, PathBuf};

use admin_identity::{
    AdminChallenge, AdminId, DurableAdminPasskeys, DurableIdentityDirectory, ResourceScope,
    RoleBinding, RoleCatalog, SoftwareAdminAuthenticator, Subsystem, ROLE_IAM_ADMIN,
    ROLE_MODEL_STEWARD, ROLE_RELEASE_MANAGER,
};
use attest::keystore::test_support::test_passphrase;
use attest::{Keystore, RootWrap};
use http_gateway::admin_totp::DurableAdminTotp;
use http_gateway::boot::{open_state_dir, DurableGateway};
use http_gateway::http::{Request, Response};
use http_gateway::json::parse;
use http_gateway::policy_file::render_policy;
use http_gateway::state_dir::{StateDir, AUDIT_KEY_ID, IDP_KEY_ID};
use iam::TotpSecret;
use kms::{Kms, KmsSealer};
use policy::{Action, Effect, PolicySet, Role, Rule, RuleId, Selector};
use pqc_agility::backend::fips::provider as fips_provider;
use pqc_agility::{OsRng, Rng};

const NOW: u64 = 1_800_000_000;
const STEP: u64 = 30;
const DAY: u64 = 86_400;

thread_local! {
    static CLOCK: Cell<u64> = const { Cell::new(NOW) };
}

struct Admin {
    device: SoftwareAdminAuthenticator,
    totp: TotpSecret,
}

type Proof = (String, String, String);
type Devices = Vec<(&'static str, Admin)>;

/// The time on this test's clock.
fn now() -> u64 {
    CLOCK.with(Cell::get)
}

/// Move this test's clock on one TOTP step, so the next administrator proof carries a
/// code for a step nobody has used.
fn next_step() -> u64 {
    CLOCK.with(|c| c.set(c.get() + STEP));
    now()
}

fn scratch(tag: &str) -> PathBuf {
    let uniq = Box::into_raw(Box::new(0u8)) as usize;
    std::env::temp_dir().join(format!(
        "admin-grants-{tag}-{}-{}",
        std::process::id(),
        uniq
    ))
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex"))
        .collect()
}

fn post(gw: &DurableGateway, path: &str, body: &str, token: Option<&str>) -> Response {
    post_at(gw, path, body, token, now())
}

fn post_at(gw: &DurableGateway, path: &str, body: &str, token: Option<&str>, now: u64) -> Response {
    gw.handle(
        &Request {
            method: if token.is_some() && path == "/api/v1/audit" {
                "GET".into()
            } else {
                "POST".into()
            },
            path: path.into(),
            query: if path == "/api/v1/audit" {
                "limit=200".into()
            } else {
                String::new()
            },
            body: body.into(),
            authorization: token.map(|t| format!("Bearer {t}")),
            origin: None,
            forwarded_for: None,
            cookie: None,
        },
        now,
    )
}

/// The `challenge`, `assertion` and `totp` fields for `admin`, answering `challenge`,
/// issued for `purpose`, with their passkey (claiming user verification as
/// `user_verified` says) and the code for the current step.
fn answer(admin: &Admin, challenge: String, user_verified: bool, purpose: &str) -> Proof {
    let nonce: [u8; 32] = unhex(&challenge).try_into().unwrap();
    let assertion = admin
        .device
        .authenticate(
            &fips_provider(),
            &AdminChallenge::new(nonce).for_purpose(purpose),
            user_verified,
        )
        .unwrap();
    (
        challenge,
        format!(
            r#"{{"credentialId":"{}","userVerified":{user_verified},"signature":"{}"}}"#,
            assertion.credential_id,
            hex(assertion.signature.as_bytes())
        ),
        format!(r#","totp":"{}""#, admin.totp.code_at(now())),
    )
}

/// A fresh challenge issued to `name` for `purpose`, answered by `admin` at the
/// current step.
fn proof_now(
    gw: &DurableGateway,
    name: &str,
    admin: &Admin,
    user_verified: bool,
    purpose: &str,
) -> Proof {
    answer(
        admin,
        fetch_challenge(gw, name, purpose),
        user_verified,
        purpose,
    )
}

/// Fetch a challenge for `admin` to answer for `purpose` (`request`, `approve`,
/// `reject` or `list`): the nonce, as hex. The gateway binds it to the administrator
/// named and the operation. [VLD-ANB-MIDGARD-0020]
fn fetch_challenge(gw: &DurableGateway, admin: &str, purpose: &str) -> String {
    let r = post(
        gw,
        "/api/v1/admin/challenge",
        &format!(r#"{{"admin":"{admin}","purpose":"{purpose}"}}"#),
        None,
    );
    assert_eq!(r.status, 200, "{}", r.body);
    parse(&r.body)
        .unwrap()
        .str_field("challenge")
        .unwrap()
        .to_string()
}

/// Move to the next step, fetch a challenge for `purpose` and answer it with `admin`'s
/// passkey and one-time code: the fields an administration request carries.
fn proof(gw: &DurableGateway, name: &str, admin: &Admin, purpose: &str) -> Proof {
    next_step();
    proof_now(gw, name, admin, true, purpose)
}

fn field(r: &Response, key: &str) -> String {
    parse(&r.body)
        .unwrap()
        .str_field(key)
        .unwrap_or_else(|| panic!("no {key} in {}", r.body))
        .to_string()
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

fn scope(subsystem: &str, selector: &str) -> ResourceScope {
    ResourceScope {
        subsystem: Subsystem(subsystem.into()),
        selector: selector.into(),
    }
}

/// The administrators, each with a passkey and a TOTP secret the test holds:
/// alice and bob administer all of `bifrost`, erin only `bifrost/edge`, fay all of
/// `bifrost` for two days, and dana is a model steward with no say over grants.
fn provision(dir: &Path) -> (StateDir, Devices) {
    let state = StateDir::new(dir);
    std::fs::create_dir_all(state.keys()).unwrap();
    std::fs::create_dir_all(state.trust()).unwrap();
    std::fs::create_dir_all(state.admin()).unwrap();
    let idp = Keystore::generate(IDP_KEY_ID, iam::IDP_SIG_ALG, &mut OsRng).unwrap();
    let audit = Keystore::generate(AUDIT_KEY_ID, governance::GOV_SIG_ALG, &mut OsRng).unwrap();
    let passphrase = test_passphrase();
    let wrap = RootWrap::Passphrase(&passphrase);
    idp.write(&state.idp_keystore(), &wrap, &mut OsRng).unwrap();
    audit
        .write(&state.audit_keystore(), &wrap, &mut OsRng)
        .unwrap();
    http_gateway::boot::init_audit_ledger(&state, &wrap).unwrap();
    let read = Rule {
        id: RuleId("operator-read".into()),
        role: Role("operator".into()),
        action: Action("Read".into()),
        purpose: None,
        selector: Selector::Any,
        effect: Effect::Permit,
    };
    std::fs::write(
        state.policy(),
        render_policy(&PolicySet::new(vec![read]).unwrap()).unwrap(),
    )
    .unwrap();

    let sealer = || Box::new(KmsSealer::new(Kms::new(fips_provider(), idp.trust_root())));
    let mut passkeys =
        DurableAdminPasskeys::open(state.admin_passkeys(), sealer(), fips_provider()).unwrap();
    let mut roles =
        DurableIdentityDirectory::open(state.admin_roles(), sealer(), RoleCatalog::standard())
            .unwrap();
    let mut totp = DurableAdminTotp::open(state.admin_totp(), sealer()).unwrap();
    let mut devices = Vec::new();
    for (admin, role, scope, until) in [
        (
            "alice",
            ROLE_IAM_ADMIN,
            ResourceScope::all("bifrost"),
            u64::MAX,
        ),
        (
            "bob",
            ROLE_IAM_ADMIN,
            ResourceScope::all("bifrost"),
            u64::MAX,
        ),
        ("erin", ROLE_IAM_ADMIN, scope("bifrost", "edge"), u64::MAX),
        (
            "fay",
            ROLE_IAM_ADMIN,
            ResourceScope::all("bifrost"),
            NOW + 2 * DAY,
        ),
        (
            "dana",
            ROLE_MODEL_STEWARD,
            ResourceScope::all("mimir"),
            u64::MAX,
        ),
    ] {
        let device = SoftwareAdminAuthenticator::enrol(
            &fips_provider(),
            &format!("{admin}-key"),
            &mut OsRng,
        )
        .unwrap();
        passkeys
            .register(AdminId(admin.into()), device.credential().clone())
            .unwrap();
        roles
            .bind(RoleBinding {
                admin: AdminId(admin.into()),
                role: role.into(),
                scope,
                not_before: 0,
                not_after: until,
                granted_by: None,
            })
            .unwrap();
        let mut secret = vec![0u8; 20];
        OsRng.fill(&mut secret);
        totp.enrol(admin, TotpSecret::new(secret.clone())).unwrap();
        devices.push((
            admin,
            Admin {
                device,
                totp: TotpSecret::new(secret),
            },
        ));
    }
    (state, devices)
}

fn boot(state: &StateDir) -> http_gateway::boot::ServedEnclosure {
    open_state_dir(
        state,
        Vec::new(),
        &pin(state),
        &RootWrap::Passphrase(&test_passphrase()),
    )
    .expect("boots")
}

fn device<'a>(devices: &'a Devices, name: &str) -> &'a Admin {
    &devices.iter().find(|(n, _)| *n == name).unwrap().1
}

fn grant_json(subject: &str, role: &str, subsystem: &str, selector: &str, days: i64) -> String {
    format!(
        r#"{{"subject":"{subject}","role":"{role}","subsystem":"{subsystem}","selector":"{selector}","days":{days}}}"#
    )
}

/// `admin` asks for `grant`: the response.
fn request(gw: &DurableGateway, devices: &Devices, admin: &str, grant: &str) -> Response {
    let p = proof(gw, admin, device(devices, admin), "grant");
    post(
        gw,
        "/api/v1/admin/grants",
        &format!(
            r#"{{"admin":"{admin}","challenge":"{}","assertion":{}{},"justification":"on call","grant":{grant}}}"#,
            p.0, p.1, p.2
        ),
        None,
    )
}

/// `admin` approves grant `id` to `subject`: the response.
fn approve(
    gw: &DurableGateway,
    devices: &Devices,
    admin: &str,
    id: &str,
    subject: &str,
) -> Response {
    let p = proof(gw, admin, device(devices, admin), "grant-approve");
    post(
        gw,
        "/api/v1/admin/grants/approve",
        &format!(
            r#"{{"admin":"{admin}","challenge":"{}","assertion":{}{},"id":"{id}","subject":"{subject}"}}"#,
            p.0, p.1, p.2
        ),
        None,
    )
}

fn list(gw: &DurableGateway, devices: &Devices, admin: &str) -> Response {
    let p = proof(gw, admin, device(devices, admin), "grant-list");
    post(
        gw,
        "/api/v1/admin/grants/list",
        &format!(
            r#"{{"admin":"{admin}","challenge":"{}","assertion":{}{}}}"#,
            p.0, p.1, p.2
        ),
        None,
    )
}

/// The role bindings as the state directory holds them, read once the gateway is gone.
fn bindings(state: &StateDir) -> Vec<RoleBinding> {
    let idp = Keystore::read(
        &state.idp_keystore(),
        &RootWrap::Passphrase(&test_passphrase()),
    )
    .unwrap();
    let sealer = Box::new(KmsSealer::new(Kms::new(fips_provider(), idp.trust_root())));
    DurableIdentityDirectory::open(state.admin_roles(), sealer, RoleCatalog::standard())
        .unwrap()
        .directory()
        .bindings()
        .to_vec()
}

#[test]
fn a_grant_needs_a_second_qualified_administrator_and_records_its_grantor() {
    let dir = scratch("dual");
    let (state, devices) = provision(&dir);
    let rm = grant_json("dana", ROLE_RELEASE_MANAGER, "bifrost", "*", 30);
    let id = {
        let served = boot(&state);
        let gw = &served.gateway;
        let r = request(gw, &devices, "alice", &rm);
        assert_eq!(r.status, 200, "{}", r.body);
        assert_eq!(field(&r, "state"), "waiting for a second administrator");
        let id = field(&r, "id");

        // The same grant cannot be parked twice.
        let r = request(gw, &devices, "bob", &rm);
        assert_eq!(r.status, 409, "{}", r.body);

        // Not by the requester; not by someone with no say over grants.
        let r = approve(gw, &devices, "alice", &id, "dana");
        assert_eq!(r.status, 403, "{}", r.body);
        let r = approve(gw, &devices, "dana", &id, "dana");
        assert_eq!(r.status, 403, "{}", r.body);
        // Not by someone qualified elsewhere only: erin administers bifrost/edge.
        let r = approve(gw, &devices, "erin", &id, "dana");
        assert_eq!(r.status, 403, "{}", r.body);
        // Naming the wrong grantee is refused.
        let r = approve(gw, &devices, "bob", &id, "erin");
        assert_eq!(r.status, 409, "{}", r.body);

        let r = list(gw, &devices, "dana");
        assert_eq!(r.status, 200, "{}", r.body);
        assert!(
            r.body.contains(&id) && r.body.contains("\"requestedBy\":\"alice\""),
            "{}",
            r.body
        );
        id
    };

    // It survives a restart, and bob approves it.
    {
        let served = boot(&state);
        let gw = &served.gateway;
        let r = approve(gw, &devices, "bob", &id, "dana");
        assert_eq!(r.status, 200, "{}", r.body);
        assert_eq!(field(&r, "grantedBy"), "alice");
        assert_eq!(field(&r, "approvedBy"), "bob");
        // Settled: no longer listed, and not approved twice.
        let r = list(gw, &devices, "bob");
        assert!(!r.body.contains(&id), "{}", r.body);
        let r = approve(gw, &devices, "bob", &id, "dana");
        assert_eq!(r.status, 404, "{}", r.body);
    }

    let made = bindings(&state);
    let dana = made
        .iter()
        .find(|b| b.admin.0 == "dana" && b.role == ROLE_RELEASE_MANAGER)
        .expect("the grant is written");
    assert_eq!(dana.granted_by, Some(AdminId("alice".into())));
    assert_eq!(dana.scope, ResourceScope::all("bifrost"));
    assert!(dana.not_after - dana.not_before <= 30 * DAY);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_grant_beyond_the_requesters_scope_or_authority_is_refused_and_nothing_is_parked() {
    let dir = scratch("scope");
    let (state, devices) = provision(&dir);
    let served = boot(&state);
    let gw = &served.gateway;
    let refused = |admin: &str, grant: &str, status: u16, says: &str| {
        let r = request(gw, &devices, admin, grant);
        assert_eq!(r.status, status, "{admin} {grant}: {}", r.body);
        // A 403's reason stays in the gateway's log. [VLD-ANB-MIDGARD-0053]
        if status != 403 {
            assert!(r.body.contains(says), "{admin} {grant}: {}", r.body);
        }
    };
    let rm = |selector: &str, days: i64| {
        grant_json("dana", ROLE_RELEASE_MANAGER, "bifrost", selector, days)
    };

    // erin administers bifrost/edge: not the whole of bifrost, not another part, not kms.
    refused(
        "erin",
        &rm("*", 30),
        403,
        "iam.binding.write over bifrost/*",
    );
    refused("erin", &rm("core", 30), 403, "over bifrost/core");
    refused(
        "erin",
        &grant_json("dana", ROLE_RELEASE_MANAGER, "kms", "*", 30),
        403,
        "over kms/*",
    );
    // dana has no say over grants at all.
    refused(
        "dana",
        &grant_json("erin", ROLE_RELEASE_MANAGER, "bifrost", "edge", 30),
        403,
        "does not hold",
    );
    // Nobody grants themselves a role.
    refused(
        "alice",
        &grant_json("alice", ROLE_RELEASE_MANAGER, "bifrost", "*", 30),
        403,
        "themselves",
    );
    // fay's authority ends in two days: no grant of hers outlives it.
    refused("fay", &rm("*", 3), 403, "outlive fay's own authority");
    // A grantee who is not an administrator, and a malformed length.
    refused(
        "alice",
        &grant_json("nobody", ROLE_RELEASE_MANAGER, "bifrost", "*", 30),
        404,
        "not an administrator",
    );
    refused("alice", &rm("*", 0), 400, "days");
    refused("alice", &rm("*", 400), 400, "days");
    refused(
        "alice",
        &grant_json("dana", "Overlord", "bifrost", "*", 30),
        403,
        "not a role",
    );

    let r = list(gw, &devices, "alice");
    assert_eq!(r.body, r#"{"grants":[]}"#);

    // Within her part, erin's request is parked.
    let r = request(gw, &devices, "erin", &rm("edge", 30));
    assert_eq!(r.status, 200, "{}", r.body);
    drop(served);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn two_people_grant_a_role_and_a_lapsed_requester_grants_nothing() {
    let dir = scratch("self");
    let (state, devices) = provision(&dir);
    let served = boot(&state);
    let gw = &served.gateway;

    // Two people grant a role: alice asks that erin also manage releases at the edge,
    // and erin, qualified over that scope and not the requester, may approve it, as an
    // enclosure's two administrators would.
    let r = request(
        gw,
        &devices,
        "alice",
        &grant_json("erin", ROLE_RELEASE_MANAGER, "bifrost", "edge", 10),
    );
    assert_eq!(r.status, 200, "{}", r.body);
    let id = field(&r, "id");
    let r = approve(gw, &devices, "erin", &id, "erin");
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(field(&r, "grantedBy"), "alice");

    // A grant still waiting, to show a rejection leaves the others alone.
    let r = request(
        gw,
        &devices,
        "alice",
        &grant_json("dana", ROLE_RELEASE_MANAGER, "bifrost", "edge", 10),
    );
    assert_eq!(r.status, 200, "{}", r.body);
    let id = field(&r, "id");

    // fay asks for a one-day grant; it is not approved until after her own authority
    // has ended, and a grant runs from its approval, so it is refused then.
    let r = request(
        gw,
        &devices,
        "fay",
        &grant_json("dana", ROLE_RELEASE_MANAGER, "bifrost", "*", 1),
    );
    assert_eq!(r.status, 200, "{}", r.body);
    let late = field(&r, "id");
    CLOCK.with(|c| c.set(NOW + 2 * DAY));
    let r = approve(gw, &devices, "bob", &late, "dana");
    assert_eq!(r.status, 403, "{}", r.body);

    // A parked grant can be rejected, which purges it.
    let p = proof(gw, "bob", device(&devices, "bob"), "grant-reject");
    let r = post(
        gw,
        "/api/v1/admin/grants/reject",
        &format!(
            r#"{{"admin":"bob","challenge":"{}","assertion":{}{},"id":"{late}","reason":"fay has left"}}"#,
            p.0, p.1, p.2
        ),
        None,
    );
    assert_eq!(r.status, 200, "{}", r.body);
    let r = list(gw, &devices, "bob");
    assert!(!r.body.contains(&late), "{}", r.body);
    assert!(r.body.contains(&id), "{}", r.body);
    drop(served);
    let _ = std::fs::remove_dir_all(&dir);
}
