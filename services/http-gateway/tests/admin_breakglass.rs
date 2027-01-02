//! Break-glass through a real gateway serving a state directory. An administrator asks
//! for a window, a Security-Officer opens it, and while it is open its holder may enrol
//! principals and the officer may approve what the holder requests: nothing else, and
//! nobody else. A restart keeps the window to its original end. Every action inside it
//! names it in the ledger; its alerts are read by policy, and wait for a person; and it
//! must be reviewed before its holder opens another. [RF-AD-2] [RF-CA-11] [FR-AD-8]
//! [AC-AD-8] [MG-SEC-07]
#![cfg(feature = "backend-fips")]

use std::cell::Cell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use admin_identity::{
    AdminChallenge, AdminId, DurableAdminPasskeys, DurableIdentityDirectory, ResourceScope,
    RoleBinding, RoleCatalog, SoftwareAdminAuthenticator, ROLE_AUDITOR, ROLE_IAM_ADMIN,
    ROLE_MODEL_STEWARD, ROLE_SECURITY_OFFICER,
};
use attest::keystore::test_support::test_passphrase;
use attest::{Keystore, RootWrap};
use http_gateway::admin_totp::DurableAdminTotp;
use http_gateway::boot::{open_state_dir, DurableGateway};
use http_gateway::http::{Request, Response};
use http_gateway::json::{parse, Json};
use http_gateway::policy_file::render_policy;
use http_gateway::state_dir::{StateDir, AUDIT_KEY_ID, IDP_KEY_ID};
use iam::{Credentials, DurableDirectory, Enrollment, Idp, TotpSecret, UserRecord};
use kms::{Kms, KmsSealer};
use policy::{
    Action, ClassificationLevel, Clearance, Effect, PolicySet, Purpose, Role, Rule, RuleId,
    Selector,
};
use pqc_agility::backend::fips::provider as fips_provider;
use pqc_agility::{OsRng, Rng, SecretBytes, SigningKey};

const NOW: u64 = 1_800_000_000;
const STEP: u64 = 30;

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
        "admin-breakglass-{tag}-{}-{}",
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

fn send(gw: &DurableGateway, method: &str, path: &str, body: &str, token: &str) -> Response {
    gw.handle(
        &Request {
            method: method.into(),
            path: path.into(),
            query: if path == "/api/v1/audit" {
                "limit=200".into()
            } else {
                String::new()
            },
            body: body.into(),
            authorization: (!token.is_empty()).then(|| format!("Bearer {token}")),
            origin: None,
            forwarded_for: None,
            cookie: None,
        },
        now(),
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

/// A user holding `role` and nothing else.
fn user(role: &str) -> UserRecord {
    UserRecord {
        roles: [Role(role.into())].into_iter().collect(),
        clearance: Clearance {
            level: ClassificationLevel::UNCLASSIFIED,
            compartments: BTreeSet::new(),
        },
        purposes: [Purpose("operations".into())].into_iter().collect(),
    }
}

/// An enclosure administered by `admins`, each with their role over `iam`, a passkey
/// and a TOTP secret the test holds. Its policy lets `operator` read, and `auditor`
/// read the ledger and the break-glass alerts.
fn provision(dir: &Path, admins: &[(&'static str, &str)]) -> (StateDir, Devices) {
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
    let rule = |role: &str, action: &str, resource: Selector| Rule {
        id: RuleId(format!("{role}-{action}")),
        role: Role(role.into()),
        action: Action(action.into()),
        purpose: None,
        selector: resource,
        effect: Effect::Permit,
    };
    let policy = PolicySet::new(vec![
        rule("operator", "Read", Selector::Any),
        rule("auditor", "ReadAudit", Selector::Any),
        rule("auditor", "ReadAlerts", Selector::Any),
    ]);
    std::fs::write(state.policy(), render_policy(&policy.unwrap()).unwrap()).unwrap();

    let sealer = || Box::new(KmsSealer::new(Kms::new(fips_provider(), idp.trust_root())));
    let mut users = DurableDirectory::open(state.directory(), sealer()).unwrap();
    for role in ["operator", "auditor"] {
        let credentials = Credentials {
            password_hash: String::new(),
            totp: None,
            passkeys: Vec::new(),
            activation: None,
            totp_last_step: None,
        };
        let user = user(role);
        users
            .enroll(role, Enrollment { user, credentials })
            .unwrap();
    }
    let mut passkeys =
        DurableAdminPasskeys::open(state.admin_passkeys(), sealer(), fips_provider()).unwrap();
    let mut roles =
        DurableIdentityDirectory::open(state.admin_roles(), sealer(), RoleCatalog::standard())
            .unwrap();
    let mut totp = DurableAdminTotp::open(state.admin_totp(), sealer()).unwrap();
    let mut devices = Vec::new();
    for (admin, role) in admins {
        let device = SoftwareAdminAuthenticator::enrol(
            &fips_provider(),
            &format!("{admin}-key"),
            &mut OsRng,
        )
        .unwrap();
        passkeys
            .register(AdminId((*admin).into()), device.credential().clone())
            .unwrap();
        roles
            .bind(RoleBinding {
                admin: AdminId((*admin).into()),
                role: (*role).into(),
                scope: ResourceScope::all("iam"),
                not_before: 0,
                not_after: u64::MAX,
                granted_by: None,
            })
            .unwrap();
        let mut secret = vec![0u8; 20];
        OsRng.fill(&mut secret);
        totp.enrol(admin, TotpSecret::new(secret.clone())).unwrap();
        devices.push((
            *admin,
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

/// `admin` calls `path` with a proof for `purpose` and `fields` (`,"id":"..."`).
fn call(
    gw: &DurableGateway,
    devices: &Devices,
    admin: &str,
    path: &str,
    purpose: &str,
    fields: &str,
) -> Response {
    next_step();
    let r = send(
        gw,
        "POST",
        "/api/v1/admin/challenge",
        &format!(r#"{{"admin":"{admin}","purpose":"{purpose}"}}"#),
        "",
    );
    assert_eq!(r.status, 200, "{}", r.body);
    let p = answer(
        device(devices, admin),
        field(&r, "challenge"),
        true,
        purpose,
    );
    send(
        gw,
        "POST",
        &format!("/api/v1/admin/{path}"),
        &format!(
            r#"{{"admin":"{admin}","challenge":"{}","assertion":{}{}{fields}}}"#,
            p.0, p.1, p.2
        ),
        "",
    )
}

/// `admin` asks for a window of `minutes`.
fn ask(gw: &DurableGateway, devices: &Devices, admin: &str, minutes: u64) -> Response {
    call(
        gw,
        devices,
        admin,
        "breakglass",
        "break-glass",
        &format!(r#","justification":"bob is unreachable","minutes":{minutes}"#),
    )
}

/// `officer` opens the window `holder` asked for as `id`.
fn open(gw: &DurableGateway, devices: &Devices, officer: &str, id: &str, holder: &str) -> Response {
    call(
        gw,
        devices,
        officer,
        "breakglass/approve",
        "break-glass-approve",
        &format!(r#","id":"{id}","holder":"{holder}""#),
    )
}

/// `admin` runs `break-glass-<verb>` on `id`, with `more` fields.
fn act(
    gw: &DurableGateway,
    devices: &Devices,
    admin: &str,
    verb: &str,
    id: &str,
    more: &str,
) -> Response {
    call(
        gw,
        devices,
        admin,
        &format!("breakglass/{verb}"),
        &format!("break-glass-{verb}"),
        &format!(r#","id":"{id}"{more}"#),
    )
}

fn enrol(gw: &DurableGateway, devices: &Devices, admin: &str, subject: &str) -> Response {
    call(
        gw,
        devices,
        admin,
        "enrolments",
        "request",
        &format!(
            r#","justification":"on call","principal":{{"subject":"{subject}","roles":["operator"],"clearance":"internal","purposes":["operations"]}}"#
        ),
    )
}

fn approve(
    gw: &DurableGateway,
    devices: &Devices,
    admin: &str,
    id: &str,
    subject: &str,
) -> Response {
    call(
        gw,
        devices,
        admin,
        "enrolments/approve",
        "approve",
        &format!(r#","id":"{id}","subject":"{subject}""#),
    )
}

/// A window opened for `holder` by sam: its id.
fn window(gw: &DurableGateway, devices: &Devices, holder: &str, minutes: u64) -> String {
    let r = ask(gw, devices, holder, minutes);
    assert_eq!(r.status, 200, "{}", r.body);
    let id = field(&r, "id");
    let r = open(gw, devices, "sam", &id, holder);
    assert_eq!(r.status, 200, "{}", r.body);
    id
}

/// A login token for a user holding `role`, signed with the enclosure's issuer key.
fn token(state: &StateDir, role: &str) -> String {
    let idp = Keystore::read(
        &state.idp_keystore(),
        &RootWrap::Passphrase(&test_passphrase()),
    )
    .unwrap();
    let secret = idp
        .signing_root()
        .unwrap()
        .expose_signing_key()
        .expose()
        .to_vec();
    let key = SigningKey::new(idp.alg, SecretBytes::new(secret));
    let idp = Idp::from_key(IDP_KEY_ID, idp.verifying_key.clone(), key).unwrap();
    let token = idp.mint_token(
        role,
        &user(role),
        Purpose("operations".into()),
        now(),
        3_600,
    );
    hex(&token.unwrap())
}

/// The governance ledger's rows, as `actor action resource`, newest first.
fn ledger(gw: &DurableGateway, state: &StateDir) -> Vec<String> {
    let r = send(gw, "GET", "/api/v1/audit", "", &token(state, "auditor"));
    assert_eq!(r.status, 200, "{}", r.body);
    let Json::Arr(rows) = parse(&r.body).unwrap() else {
        panic!("{}", r.body)
    };
    rows.iter()
        .map(|row| {
            ["actor", "action", "resource"]
                .map(|k| row.str_field(k).unwrap_or_default())
                .join(" ")
        })
        .collect()
}

/// The rows of `key` in the alerts view, read with an auditor's token.
fn view(gw: &DurableGateway, state: &StateDir, key: &str) -> Vec<Json> {
    let token = token(state, "auditor");
    let r = send(gw, "GET", "/api/v1/admin/alerts", "", &token);
    assert_eq!(r.status, 200, "{}", r.body);
    match parse(&r.body).unwrap().get(key) {
        Some(Json::Arr(rows)) => rows.clone(),
        other => panic!("no {key}: {other:?}"),
    }
}

const PEOPLE: &[(&str, &str)] = &[
    ("alice", ROLE_IAM_ADMIN),
    ("bob", ROLE_IAM_ADMIN),
    ("sam", ROLE_SECURITY_OFFICER),
    ("dana", ROLE_MODEL_STEWARD),
    ("alan", ROLE_AUDITOR),
];

/// While alice's window is open the officer who approved it stands in as the second
/// administrator for what alice requests, and for nothing else.
#[test]
fn the_officer_stands_in_for_the_holder_only_while_the_window_is_open() {
    let dir = scratch("stand-in");
    let (state, devices) = provision(&dir, PEOPLE);
    let served = boot(&state);
    let gw = &served.gateway;
    let olivia = field(&enrol(gw, &devices, "alice", "olivia"), "id");
    let oscar = field(&enrol(gw, &devices, "bob", "oscar"), "id");
    assert_eq!(approve(gw, &devices, "sam", &olivia, "olivia").status, 403);

    let asked = ask(gw, &devices, "alice", 60);
    assert_eq!(asked.status, 200, "{}", asked.body);
    let id = field(&asked, "id");
    // Asking opens nothing, and only an officer, naming the holder, can.
    assert_eq!(approve(gw, &devices, "sam", &olivia, "olivia").status, 403);
    assert_eq!(open(gw, &devices, "alice", &id, "alice").status, 403);
    assert_eq!(open(gw, &devices, "bob", &id, "alice").status, 403);
    assert_eq!(open(gw, &devices, "sam", &id, "bob").status, 409);
    let r = open(gw, &devices, "sam", &id, "alice");
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(field(&r, "approvedBy"), "sam");
    // An approval is spent.
    assert_eq!(open(gw, &devices, "sam", &id, "alice").status, 404);

    // sam decides what alice requested, not what bob did, and requests nothing.
    assert_eq!(approve(gw, &devices, "sam", &oscar, "oscar").status, 403);
    assert_eq!(enrol(gw, &devices, "sam", "sue").status, 403);
    assert_eq!(
        approve(gw, &devices, "alice", &olivia, "olivia").status,
        403
    );
    let r = approve(gw, &devices, "sam", &olivia, "olivia");
    assert_eq!(r.status, 200, "{}", r.body);
    let zoe = field(&enrol(gw, &devices, "alice", "zoe"), "id");

    // Closing ends it at once, for both of them.
    assert_eq!(act(gw, &devices, "bob", "close", &id, "").status, 403);
    let r = act(gw, &devices, "alice", "close", &id, "");
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(approve(gw, &devices, "sam", &zoe, "zoe").status, 403);
    // bob needs no window to do it, and his approval names none.
    assert_eq!(approve(gw, &devices, "bob", &zoe, "zoe").status, 200);

    let rows = ledger(gw, &state);
    let row = |start: &str| {
        rows.iter()
            .find(|r| r.starts_with(start))
            .unwrap_or_else(|| panic!("no {start:?} in {rows:#?}"))
    };
    let mark = format!(" breakglass={id}");
    assert!(row("sam ENROLL approved principal:olivia").ends_with(&mark));
    assert!(row("alice ENROLL requested principal:zoe").ends_with(&mark));
    for unmarked in [
        "alice ENROLL requested principal:olivia",
        "bob ENROLL requested principal:oscar",
        "bob ENROLL approved principal:zoe",
    ] {
        assert!(!row(unmarked).contains("breakglass="), "{unmarked}");
    }
    for event in [
        format!("alice BREAKGLASS requested breakglass:{id}"),
        format!("sam BREAKGLASS approved breakglass:{id}"),
        format!("alice BREAKGLASS closed breakglass:{id}"),
    ] {
        row(&event);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A window gives a model steward the power to enrol, over nothing else; it survives a
/// restart and ends when it was due to; and it owes a review by someone else.
#[test]
fn a_window_is_scoped_survives_a_restart_to_its_original_end_and_owes_a_review() {
    let dir = scratch("scope");
    let (state, devices) = provision(&dir, PEOPLE);
    let opened;
    let id = {
        let served = boot(&state);
        let gw = &served.gateway;
        assert_eq!(enrol(gw, &devices, "dana", "olivia").status, 403);
        let id = window(gw, &devices, "dana", 60);
        opened = now();
        let r = enrol(gw, &devices, "dana", "olivia");
        assert_eq!(r.status, 200, "{}", r.body);
        // Not a role grant: that authority is never lent.
        let grant = r#","justification":"x","grant":{"subject":"alan","role":"Auditor","subsystem":"iam","days":1}"#;
        let r = call(gw, &devices, "dana", "grants", "grant", grant);
        assert_eq!(r.status, 403, "{}", r.body);
        assert!(ledger(gw, &state)
            .iter()
            .any(|r| r.contains("ADMIN refused (403)") && r.contains("/admin/grants")));
        // One window at a time.
        assert_eq!(ask(gw, &devices, "dana", 5).status, 409);
        id
    };

    let served = boot(&state);
    let gw = &served.gateway;
    assert_eq!(enrol(gw, &devices, "dana", "oscar").status, 200);
    let end = opened + 3_600;
    let windows = view(gw, &state, "windows");
    assert_eq!(windows[0].str_field("state"), Some("open"));
    assert_eq!(windows[0].str_field("holder"), Some("dana"));
    assert_eq!(windows[0].get("endsAt"), Some(&Json::Int(end as i64)));
    CLOCK.with(|c| c.set(end - STEP));
    let r = enrol(gw, &devices, "dana", "late");
    assert_eq!(r.status, 403, "it ends on the second: {}", r.body);

    // The end was announced and recorded, once, and the review is due.
    let kinds: Vec<String> = view(gw, &state, "alerts")
        .iter()
        .map(|a| a.str_field("kind").unwrap().to_string())
        .collect();
    assert_eq!(kinds, ["ended-unreviewed", "opened"]);
    let expired = format!("dana BREAKGLASS expired breakglass:{id}");
    let rows = ledger(gw, &state);
    assert_eq!(rows.iter().filter(|r| **r == expired).count(), 1);
    assert!(gw
        .metrics_text()
        .contains(r#"breakglass_alerts_total{kind="ended-unreviewed"} 1"#));

    let r = ask(gw, &devices, "dana", 5);
    assert_eq!(r.status, 409, "{}", r.body);
    assert!(r.body.contains("must be reviewed"), "{}", r.body);
    let note = r#","note":"justified; two starters enrolled""#;
    for (who, status) in [("dana", 403), ("alice", 403), ("alan", 200), ("sam", 409)] {
        let r = act(gw, &devices, who, "review", &id, note);
        assert_eq!(r.status, status, "{who}: {}", r.body);
    }
    assert_eq!(ask(gw, &devices, "dana", 5).status, 200);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Reading the alerts is the policy's to give, a refusal is recorded, and an alert
/// waits across a restart until an officer or auditor acknowledges it.
#[test]
fn alerts_are_read_by_policy_and_wait_for_a_person() {
    let dir = scratch("alerts");
    let (state, devices) = provision(&dir, PEOPLE);
    {
        let served = boot(&state);
        window(&served.gateway, &devices, "alice", 30);
    }
    let served = boot(&state);
    let gw = &served.gateway;
    let path = "/api/v1/admin/alerts";
    assert_eq!(send(gw, "GET", path, "", "").status, 401);
    // `operator` may Read anything, which is not enough.
    let r = send(gw, "GET", path, "", &token(&state, "operator"));
    assert_eq!(r.status, 403, "{}", r.body);
    assert!(ledger(gw, &state)
        .iter()
        .any(|r| r.starts_with("operator DENY ReadAlerts breakglass-alerts")));

    let alerts = view(gw, &state, "alerts");
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].str_field("holder"), Some("alice"));
    assert!(alerts[0].get("at").is_some() && alerts[0].get("window").is_some());
    assert!(alerts[0].get("acknowledgedBy").is_none());

    for (who, status) in [("alice", 403), ("sam", 200), ("alan", 409)] {
        let r = act(gw, &devices, who, "acknowledge", "alert-1", "");
        assert_eq!(r.status, status, "{who}: {}", r.body);
    }
    let alerts = view(gw, &state, "alerts");
    assert_eq!(alerts.len(), 1, "acknowledging removes nothing");
    assert_eq!(alerts[0].str_field("acknowledgedBy"), Some("sam"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// With nobody to approve it a request is refused and says why; one that waits lapses
/// after 15 minutes, and at a restart; and a window runs four hours at most.
#[test]
fn a_request_is_refused_without_an_officer_and_does_not_wait_for_ever() {
    let dir = scratch("no-officer");
    let (state, devices) = provision(&dir, &PEOPLE[..2]);
    let served = boot(&state);
    let r = ask(&served.gateway, &devices, "alice", 60);
    assert_eq!(r.status, 409, "{}", r.body);
    assert!(r.body.contains("Security-Officer"), "{}", r.body);
    drop(served);
    let _ = std::fs::remove_dir_all(&dir);

    let dir = scratch("lapse");
    let (state, devices) = provision(&dir, PEOPLE);
    let served = boot(&state);
    let gw = &served.gateway;
    for minutes in [0, 241] {
        assert_eq!(ask(gw, &devices, "alice", minutes).status, 400);
    }
    assert_eq!(ask(gw, &devices, "sam", 60).status, 403);
    let id = field(&ask(gw, &devices, "alice", 240), "id");
    assert_eq!(view(gw, &state, "pending").len(), 1);
    CLOCK.with(|c| c.set(c.get() + 15 * 60));
    assert_eq!(open(gw, &devices, "sam", &id, "alice").status, 404);
    let id = field(&ask(gw, &devices, "alice", 240), "id");
    drop(served);
    let served = boot(&state);
    let gw = &served.gateway;
    assert_eq!(open(gw, &devices, "sam", &id, "alice").status, 404);
    assert!(view(gw, &state, "windows").is_empty());
    assert!(view(gw, &state, "alerts").is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
