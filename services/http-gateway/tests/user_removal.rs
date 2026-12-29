//! Removing a user, and resetting one who lost their password or authenticator, through
//! a real gateway serving a state directory. [FR-AD-5] [AC-AD-3] [AC-AD-4]
//! [VLD-ANB-MIDGARD-0021]
//!
//! One administrator removes a user at once: they cannot sign in, a session they hold is
//! refused from the next request, and the approvals they had asked for are cancelled. The
//! name can be enrolled again by two administrators, and no session from before counts.
//! A reset takes two administrators: the user is held from the request on, an approval
//! replaces every credential, and a rejection gives the old ones back. A gateway stopped
//! part of the way through either finishes it, or can be made to, after a restart.
#![cfg(feature = "backend-fips")]

use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use admin_identity::{
    AdminChallenge, AdminId, DurableAdminPasskeys, DurableIdentityDirectory, ResourceScope,
    RoleBinding, RoleCatalog, SoftwareAdminAuthenticator, ROLE_AUDITOR, ROLE_IAM_ADMIN,
};
use attest::keystore::test_support::test_passphrase;
use attest::{Keystore, RootWrap};
use audit_writer::{PinnedKey, Sealer};
use fabric::{DurableObjectStore, ObjectInstance, Value};
use http_gateway::admin_totp::DurableAdminTotp;
use http_gateway::boot::{open_state_dir, ServedEnclosure};
use http_gateway::enclosure::level_of;
use http_gateway::http::{Request, Response};
use http_gateway::json::{parse, Json};
use http_gateway::policy_file::render_policy;
use http_gateway::state_dir::{StateDir, AUDIT_KEY_ID, IDP_KEY_ID, STORE_ID};
use iam::{
    Credentials, DurableDirectory, Enrollment, PasswordHasher, Pbkdf2Hasher, TotpSecret, UserRecord,
};
use kms::{Kms, KmsSealer};
use policy::{
    Action, Clearance, Effect, Marking, PolicySet, Purpose, Role, Rule, RuleId, Selector,
};
use pqc_agility::backend::fips::provider as fips_provider;
use pqc_agility::{OsRng, Rng};

const NOW: u64 = 1_800_000_000;
const PASSWORD: &str = "correct horse battery staple";
const NEW_PASSWORD: &str = "a different long password";
const STEP: u64 = 30;
const ONTOLOGY: &str = r#"{
  "version": 1,
  "objectTypes": [
    { "id": "aircraft", "title": "Aircraft",
      "properties": [ { "name": "status", "type": "text" } ] }
  ],
  "actions": [
    { "id": "ground_aircraft", "name": "groundAircraft", "title": "Ground aircraft",
      "objectType": "aircraft", "marking": "internal", "purposes": ["operations"],
      "effect": { "kind": "set-property", "property": "status", "value": "grounded" } }
  ]
}"#;

thread_local! {
    /// This test's clock: it starts at [`NOW`] and only moves forward.
    static CLOCK: Cell<u64> = const { Cell::new(NOW) };
}

fn now() -> u64 {
    CLOCK.with(Cell::get)
}

/// One TOTP step on, so the next code is one nobody has used.
fn next_step() {
    CLOCK.with(|c| c.set(c.get() + STEP));
}

struct Admin {
    device: SoftwareAdminAuthenticator,
    totp: TotpSecret,
}

/// An enclosure on disk, with the administrators and users the test holds.
struct Enclosure {
    dir: PathBuf,
    state: StateDir,
    admins: BTreeMap<&'static str, Admin>,
}

impl Drop for Enclosure {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn sealer(keystore: &Path) -> Box<dyn Sealer> {
    let keystore = Keystore::read(keystore, &RootWrap::Passphrase(&test_passphrase())).unwrap();
    Box::new(KmsSealer::new(Kms::new(
        fips_provider(),
        keystore.trust_root(),
    )))
}

fn user_totp(name: &str) -> TotpSecret {
    TotpSecret::new(format!("user-removal-test-{name}").into_bytes())
}

/// IAM administrators alice, bob and carol and auditor audra; operators olivia and oscar
/// and approver victor, each with a password and an authenticator; one aircraft, and an
/// action on it that needs a named human's approval.
fn provision(tag: &str) -> Enclosure {
    let uniq = Box::into_raw(Box::new(0u8)) as usize;
    let dir =
        std::env::temp_dir().join(format!("user-removal-{tag}-{}-{uniq}", std::process::id()));
    let state = StateDir::new(&dir);
    for d in [state.keys(), state.trust(), state.admin()] {
        std::fs::create_dir_all(d).unwrap();
    }
    let passphrase = test_passphrase();
    let wrap = RootWrap::Passphrase(&passphrase);
    for (id, alg, path) in [
        (IDP_KEY_ID, iam::IDP_SIG_ALG, state.idp_keystore()),
        (
            AUDIT_KEY_ID,
            governance::GOV_SIG_ALG,
            state.audit_keystore(),
        ),
    ] {
        Keystore::generate(id, alg, &mut OsRng)
            .unwrap()
            .write(&path, &wrap, &mut OsRng)
            .unwrap();
    }
    http_gateway::boot::init_audit_ledger(&state, &wrap).unwrap();

    let rule = |role: &str, action: &str| Rule {
        id: RuleId(format!("{role}-{action}")),
        role: Role(role.into()),
        action: Action(action.into()),
        purpose: None,
        selector: Selector::Any,
        effect: Effect::Permit,
    };
    let policy = PolicySet::new(vec![
        rule("operator", "Read"),
        rule("operator", "Apply"),
        rule("operator", "groundAircraft"),
        rule("approver", "Read"),
        rule("approver", "Approve"),
        rule("approver", "ReadAudit"),
    ])
    .unwrap();
    std::fs::write(state.policy(), render_policy(&policy).unwrap()).unwrap();
    std::fs::write(state.ontology(), ONTOLOGY).unwrap();

    let internal = level_of("internal").unwrap();
    let mut directory =
        DurableDirectory::open(state.directory(), sealer(&state.idp_keystore())).unwrap();
    for (name, role) in [
        ("olivia", "operator"),
        ("oscar", "operator"),
        ("victor", "approver"),
    ] {
        let enrollment = Enrollment {
            user: UserRecord {
                roles: [Role(role.into())].into(),
                clearance: Clearance {
                    level: internal,
                    compartments: Default::default(),
                },
                purposes: [Purpose("operations".into())].into(),
            },
            credentials: Credentials {
                password_hash: Pbkdf2Hasher::production().hash(PASSWORD.as_bytes()),
                totp: Some(user_totp(name)),
                ..Credentials::default()
            },
        };
        directory.enroll(name, enrollment).unwrap();
    }
    DurableObjectStore::open(state.store(), sealer(&state.audit_keystore()), STORE_ID)
        .unwrap()
        .put_object_durable(ObjectInstance {
            id: "aircraft/AC-1".into(),
            type_id: "aircraft".into(),
            properties: BTreeMap::from([("status".to_string(), Value::Text("active".into()))]),
            marking: Marking {
                level: internal,
                compartments: Default::default(),
            },
            allowed_purposes: [Purpose("operations".into())].into(),
        })
        .unwrap();

    let idp = || sealer(&state.idp_keystore());
    let mut passkeys =
        DurableAdminPasskeys::open(state.admin_passkeys(), idp(), fips_provider()).unwrap();
    let mut roles =
        DurableIdentityDirectory::open(state.admin_roles(), idp(), RoleCatalog::standard())
            .unwrap();
    let mut codes = DurableAdminTotp::open(state.admin_totp(), idp()).unwrap();
    let mut admins = BTreeMap::new();
    for (name, role) in [
        ("alice", ROLE_IAM_ADMIN),
        ("bob", ROLE_IAM_ADMIN),
        ("carol", ROLE_IAM_ADMIN),
        ("audra", ROLE_AUDITOR),
    ] {
        let device =
            SoftwareAdminAuthenticator::enrol(&fips_provider(), &format!("{name}-key"), &mut OsRng)
                .unwrap();
        passkeys
            .register(AdminId(name.into()), device.credential().clone())
            .unwrap();
        roles
            .bind(RoleBinding {
                admin: AdminId(name.into()),
                role: role.into(),
                scope: ResourceScope::all("iam"),
                not_before: 0,
                not_after: u64::MAX,
                granted_by: None,
            })
            .unwrap();
        let mut secret = vec![0u8; 20];
        OsRng.fill(&mut secret);
        codes.enrol(name, TotpSecret::new(secret.clone())).unwrap();
        admins.insert(
            name,
            Admin {
                device,
                totp: TotpSecret::new(secret),
            },
        );
    }
    drop((passkeys, roles, codes, directory));
    Enclosure { dir, state, admins }
}

impl Enclosure {
    /// Serve it: dropped and served again, a restart.
    fn serve(&self) -> ServedEnclosure {
        let passphrase = test_passphrase();
        let wrap = RootWrap::Passphrase(&passphrase);
        let audit = Keystore::read(&self.state.audit_keystore(), &wrap).unwrap();
        let pin = PinnedKey::new(audit.verifying_key);
        open_state_dir(&self.state, Vec::new(), &pin, &wrap).expect("boots")
    }

    /// The identity directory, opened as the gateway opens it. Only while not served.
    fn directory(&self) -> DurableDirectory {
        DurableDirectory::open(self.state.directory(), sealer(&self.state.idp_keystore())).unwrap()
    }

    /// `admin` asks for `path` with a fresh challenge for `purpose` and a fresh code.
    fn ask(
        &self,
        served: &ServedEnclosure,
        admin: &str,
        purpose: &str,
        path: &str,
        fields: &[(&'static str, &str)],
    ) -> Response {
        next_step();
        let code = self.admins[admin].totp.code_at(now());
        self.ask_with(served, admin, purpose, path, fields, &code)
    }

    fn ask_with(
        &self,
        served: &ServedEnclosure,
        admin: &str,
        purpose: &str,
        path: &str,
        fields: &[(&'static str, &str)],
        code: &str,
    ) -> Response {
        let challenge = call(
            served,
            "POST",
            "/api/v1/admin/challenge",
            &format!(r#"{{"admin":"{admin}","purpose":"{purpose}"}}"#),
            "",
        );
        assert_eq!(challenge.status, 200, "{}", challenge.body);
        let challenge = field(&challenge, "challenge");
        let nonce: [u8; 32] = unhex(&challenge).try_into().unwrap();
        let signed = self.admins[admin]
            .device
            .authenticate(
                &fips_provider(),
                &AdminChallenge::new(nonce).for_purpose(purpose),
                true,
            )
            .unwrap();
        let mut body = vec![
            ("admin", Json::s(admin)),
            ("challenge", Json::s(&challenge)),
            (
                "assertion",
                Json::obj(vec![
                    ("credentialId", Json::s(&signed.credential_id)),
                    ("userVerified", Json::Bool(true)),
                    ("signature", Json::s(&hex(signed.signature.as_bytes()))),
                ]),
            ),
            ("totp", Json::s(code)),
        ];
        body.extend(fields.iter().map(|(k, v)| (*k, Json::s(v))));
        call(served, "POST", path, &Json::obj(body).encode(), "")
    }

    fn remove(&self, served: &ServedEnclosure, admin: &str, subject: &str) -> Response {
        self.ask(
            served,
            admin,
            "user-remove",
            "/api/v1/admin/users/remove",
            &[("subject", subject), ("reason", "left the team")],
        )
    }

    fn reset(&self, served: &ServedEnclosure, admin: &str, subject: &str) -> Response {
        self.ask(
            served,
            admin,
            "user-reset",
            "/api/v1/admin/users/reset",
            &[("subject", subject), ("reason", "lost their phone")],
        )
    }

    fn approve(&self, served: &ServedEnclosure, admin: &str, id: &str, subject: &str) -> Response {
        self.ask(
            served,
            admin,
            "user-reset-approve",
            "/api/v1/admin/users/reset/approve",
            &[("id", id), ("subject", subject)],
        )
    }

    fn reject(&self, served: &ServedEnclosure, admin: &str, id: &str) -> Response {
        self.ask(
            served,
            admin,
            "user-reset-reject",
            "/api/v1/admin/users/reset/reject",
            &[("id", id), ("reason", "nobody asked for it")],
        )
    }

    /// Enrol `subject` as an operator: alice asks, bob approves. The activation code.
    fn enrol(&self, served: &ServedEnclosure, subject: &str) -> String {
        let requested = self.request_enrolment(served, subject);
        assert_eq!(requested.status, 200, "{}", requested.body);
        let approved = self.ask(
            served,
            "bob",
            "approve",
            "/api/v1/admin/enrolments/approve",
            &[("id", &field(&requested, "id")), ("subject", subject)],
        );
        assert_eq!(approved.status, 200, "{}", approved.body);
        field(&approved, "activationCode")
    }

    fn request_enrolment(&self, served: &ServedEnclosure, subject: &str) -> Response {
        next_step();
        let admin = &self.admins["alice"];
        let challenge = field(
            &call(
                served,
                "POST",
                "/api/v1/admin/challenge",
                r#"{"admin":"alice","purpose":"request"}"#,
                "",
            ),
            "challenge",
        );
        let nonce: [u8; 32] = unhex(&challenge).try_into().unwrap();
        let signed = admin
            .device
            .authenticate(
                &fips_provider(),
                &AdminChallenge::new(nonce).for_purpose("request"),
                true,
            )
            .unwrap();
        let body = format!(
            r#"{{"admin":"alice","challenge":"{challenge}","assertion":{{"credentialId":"{}","userVerified":true,"signature":"{}"}},"totp":"{}","justification":"new operator","principal":{{"subject":"{subject}","roles":["operator"],"clearance":"internal","purposes":["operations"]}}}}"#,
            signed.credential_id,
            hex(signed.signature.as_bytes()),
            admin.totp.code_at(now()),
        );
        call(served, "POST", "/api/v1/admin/enrolments", &body, "")
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex"))
        .collect()
}

fn call(served: &ServedEnclosure, method: &str, path: &str, body: &str, token: &str) -> Response {
    served.gateway.handle(
        &Request {
            method: method.into(),
            path: path.into(),
            query: if path == "/api/v1/audit" {
                "limit=500".into()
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

fn field(r: &Response, key: &str) -> String {
    parse(&r.body)
        .unwrap()
        .str_field(key)
        .unwrap_or_else(|| panic!("no {key} in {}", r.body))
        .to_string()
}

fn sign_in(served: &ServedEnclosure, user: &str, password: &str, code: &str) -> Response {
    let body = format!(r#"{{"username":"{user}","password":"{password}","totp":"{code}"}}"#);
    call(served, "POST", "/api/v1/login", &body, "")
}

/// A session for `user` with the credentials [`provision`] gave them.
fn session(served: &ServedEnclosure, user: &str) -> String {
    next_step();
    let r = sign_in(served, user, PASSWORD, &user_totp(user).code_at(now()));
    assert_eq!(r.status, 200, "{user}: {}", r.body);
    field(&r, "token")
}

fn whoami(served: &ServedEnclosure, token: &str) -> u16 {
    call(served, "GET", "/api/v1/whoami", "", token).status
}

fn ask_to_ground(served: &ServedEnclosure, token: &str) -> String {
    let r = call(
        served,
        "POST",
        "/api/v1/approvals",
        r#"{"actionType":"Ground aircraft","target":"aircraft/AC-1"}"#,
        token,
    );
    assert_eq!(r.status, 200, "{}", r.body);
    field(&r, "id")
}

/// Victor approves `id` with a fresh code of his.
fn grant(served: &ServedEnclosure, victor: &str, id: &str) -> Response {
    next_step();
    call(
        served,
        "POST",
        &format!("/api/v1/approvals/{id}/approve"),
        &format!(r#"{{"totp":"{}"}}"#, user_totp("victor").code_at(now())),
        victor,
    )
}

fn ledger(served: &ServedEnclosure, victor: &str) -> String {
    let r = call(served, "GET", "/api/v1/audit", "", victor);
    assert_eq!(r.status, 200, "{}", r.body);
    r.body
}

/// Activate `user` with `code` and [`NEW_PASSWORD`]: their new authenticator secret.
fn activate(served: &ServedEnclosure, user: &str, code: &str) -> TotpSecret {
    let r = activation(served, user, code);
    assert_eq!(r.status, 200, "{}", r.body);
    totp_of(&field(&r, "otpauth"))
}

fn activation(served: &ServedEnclosure, user: &str, code: &str) -> Response {
    let body =
        format!(r#"{{"username":"{user}","activationCode":"{code}","password":"{NEW_PASSWORD}"}}"#);
    call(served, "POST", "/api/v1/activate", &body, "")
}

/// The TOTP secret in an `otpauth://` URI (RFC 4648 base32, unpadded).
fn totp_of(uri: &str) -> TotpSecret {
    let encoded = uri
        .split(['?', '&'])
        .find_map(|part| part.strip_prefix("secret="))
        .expect("a secret parameter");
    let (mut bits, mut acc, mut out) = (0u32, 0u32, Vec::new());
    for c in encoded.chars() {
        acc = (acc << 5)
            | "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"
                .find(c.to_ascii_uppercase())
                .expect("base32") as u32;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    TotpSecret::new(out)
}

/// A removal by one administrator is immediate, cancels what waited, and is final for
/// the sessions it ended, also when the name is enrolled again and after a restart.
#[test]
fn one_administrator_removes_a_user_at_once() {
    let enclosure = provision("remove");
    let served = enclosure.serve();
    let olivia = session(&served, "olivia");
    let oscar = session(&served, "oscar");
    let victor = session(&served, "victor");
    let waiting = ask_to_ground(&served, &olivia);
    let approved = ask_to_ground(&served, &olivia);
    assert_eq!(grant(&served, &victor, &approved).status, 200);
    let kept = ask_to_ground(&served, &oscar);
    assert_eq!(whoami(&served, &olivia), 200);

    let removed = enclosure.remove(&served, "alice", "olivia");
    assert_eq!(removed.status, 200, "{}", removed.body);
    assert!(
        removed.body.contains(r#""requestsCancelled":2"#),
        "the waiting and the approved, unused request: {}",
        removed.body
    );

    // Out, at once: the session, the sign-in, and what waited in her name.
    assert_eq!(whoami(&served, &olivia), 401);
    next_step();
    let code = user_totp("olivia").code_at(now());
    assert_eq!(sign_in(&served, "olivia", PASSWORD, &code).status, 401);
    assert_eq!(grant(&served, &victor, &waiting).status, 404);
    let queue = call(&served, "GET", "/api/v1/approvals", "", &victor).body;
    assert!(
        !queue.contains(&waiting) && !queue.contains(&approved) && queue.contains(&kept),
        "only oscar's request is left: {queue}"
    );
    assert_eq!(whoami(&served, &oscar), 200, "nobody else is touched");

    // Every step is in the ledger, under the administrator's name.
    let rows = ledger(&served, &victor);
    for row in [
        "USER removed",
        "principal:olivia factors=totp+webauthn",
        "APPROVAL cancelled (requester removed)",
    ] {
        assert!(rows.contains(row), "no {row:?} in {rows}");
    }
    assert_eq!(enclosure.remove(&served, "bob", "olivia").status, 404);

    // The name again: two administrators, new credentials, and nothing of hers.
    let code = enclosure.enrol(&served, "olivia");
    assert_eq!(
        whoami(&served, &olivia),
        401,
        "not while waiting to activate"
    );
    let totp = activate(&served, "olivia", &code);
    next_step();
    let r = sign_in(&served, "olivia", NEW_PASSWORD, &totp.code_at(now()));
    assert_eq!(r.status, 200, "{}", r.body);
    let again = field(&r, "token");
    assert_eq!(whoami(&served, &again), 200);
    assert_eq!(whoami(&served, &olivia), 401, "the old session stays ended");

    drop(served);
    let served = enclosure.serve();
    assert_eq!(whoami(&served, &olivia), 401, "after a restart too");
    assert_eq!(whoami(&served, &again), 200);
    let queue = call(&served, "GET", "/api/v1/approvals", "", &victor).body;
    assert!(
        !queue.contains(&waiting) && queue.contains(&kept),
        "{queue}"
    );
}

/// Stopped after the directory recorded a removal and before the approvals were
/// cancelled, the gateway cancels them when it starts, before the name can be reused.
#[test]
fn a_removal_cut_short_is_finished_at_the_next_start() {
    let enclosure = provision("cut-short");
    let (olivia, waiting, kept) = {
        let served = enclosure.serve();
        let olivia = session(&served, "olivia");
        let waiting = ask_to_ground(&served, &olivia);
        let oscar = session(&served, "oscar");
        (olivia, waiting, ask_to_ground(&served, &oscar))
    };
    assert!(enclosure.directory().remove("olivia", now()).unwrap());

    let served = enclosure.serve();
    assert_eq!(whoami(&served, &olivia), 401);
    let victor = session(&served, "victor");
    let queue = call(&served, "GET", "/api/v1/approvals", "", &victor).body;
    assert!(
        !queue.contains(&waiting) && queue.contains(&kept),
        "{queue}"
    );
    assert!(ledger(&served, &victor).contains("APPROVAL cancelled (requester removed)"));
}

/// Who may not remove or reset, and what is refused, changes nothing.
#[test]
fn removals_and_resets_are_refused_without_the_right_proof() {
    let enclosure = provision("refused");
    let served = enclosure.serve();
    let olivia = session(&served, "olivia");

    // An auditor may not, and is not told who exists.
    for subject in ["olivia", "nobody"] {
        for r in [
            enclosure.remove(&served, "audra", subject),
            enclosure.reset(&served, "audra", subject),
        ] {
            assert_eq!((r.status, r.body.as_str()), (403, r#"{"error":"refused"}"#));
        }
    }
    assert_eq!(enclosure.remove(&served, "alice", "nobody").status, 404);
    assert_eq!(enclosure.reset(&served, "alice", "nobody").status, 404);

    // A reason is needed, a proof for one operation serves no other, and neither does a
    // wrong code or a field nobody asked for.
    let remove = "/api/v1/admin/users/remove";
    let subject = ("subject", "olivia");
    let why = ("reason", "left");
    for (purpose, fields, status) in [
        ("user-remove", vec![subject], 400),
        ("user-remove", vec![subject, ("reason", "  ")], 400),
        ("user-remove", vec![subject, why, ("force", "yes")], 400),
        ("user-list", vec![subject, why], 401),
        ("user-reset", vec![subject, why], 401),
    ] {
        let r = enclosure.ask(&served, "alice", purpose, remove, &fields);
        assert_eq!(r.status, status, "{purpose} {fields:?}: {}", r.body);
    }
    next_step();
    let code = enclosure.admins["alice"].totp.code_at(now() + 3_600);
    let r = enclosure.ask_with(
        &served,
        "alice",
        "user-remove",
        remove,
        &[subject, why],
        &code,
    );
    assert_eq!(r.status, 401, "{}", r.body);
    assert_eq!(whoami(&served, &olivia), 200, "olivia is untouched");
    let victor = session(&served, "victor");
    assert!(ledger(&served, &victor).contains("ADMIN refused (403)"));
}

/// A reset holds the user from the request on, survives a restart, needs a second
/// administrator, and replaces the password, the authenticator and every session.
#[test]
fn a_reset_needs_two_administrators_and_replaces_every_credential() {
    let enclosure = provision("reset");
    let (olivia, victor, kept, id) = {
        let served = enclosure.serve();
        let olivia = session(&served, "olivia");
        let victor = session(&served, "victor");
        let kept = ask_to_ground(&served, &olivia);
        let requested = enclosure.reset(&served, "alice", "olivia");
        assert_eq!(requested.status, 200, "{}", requested.body);
        assert!(!requested.body.contains("activationCode"));
        (olivia, victor, kept, field(&requested, "id"))
    }; // restart while it waits

    let served = enclosure.serve();
    let old_code = || user_totp("olivia").code_at(now());
    assert_eq!(whoami(&served, &olivia), 401);
    next_step();
    let r = sign_in(&served, "olivia", PASSWORD, &old_code());
    assert_eq!(
        (r.status, r.body.as_str()),
        (401, r#"{"error":"invalid credentials"}"#),
        "refused like any wrong sign-in"
    );

    // Still enrolled: the name is not free, and a second reset is not needed.
    assert_eq!(enclosure.request_enrolment(&served, "olivia").status, 409);
    assert_eq!(enclosure.reset(&served, "bob", "olivia").status, 409);
    let listed = enclosure.ask(
        &served,
        "audra",
        "user-list",
        "/api/v1/admin/users/list",
        &[],
    );
    assert_eq!(listed.status, 200, "{}", listed.body);
    for part in [
        &id,
        r#""requestedBy":"alice""#,
        "lost their phone",
        "cannot sign in: a reset is waiting",
        r#""subject":"oscar""#,
    ] {
        assert!(listed.body.contains(part), "no {part} in {}", listed.body);
    }

    // Not by who asked, nor an auditor, nor for another name or reset.
    assert_eq!(
        enclosure.approve(&served, "alice", &id, "olivia").status,
        403
    );
    assert_eq!(
        enclosure.approve(&served, "audra", &id, "olivia").status,
        403
    );
    assert_eq!(enclosure.approve(&served, "bob", &id, "oscar").status, 409);
    let r = enclosure.approve(&served, "bob", "reset-olivia-1", "olivia");
    assert_eq!(r.status, 404);
    assert_eq!(whoami(&served, &olivia), 401);

    let approved = enclosure.approve(&served, "bob", &id, "olivia");
    assert_eq!(approved.status, 200, "{}", approved.body);
    assert!(!approved.body.contains("otpauth"), "bob never sees it");
    next_step();
    let r = sign_in(&served, "olivia", PASSWORD, &old_code());
    assert_eq!(r.status, 401, "the old credentials are gone");
    let totp = activate(&served, "olivia", &field(&approved, "activationCode"));
    next_step();
    let r = sign_in(&served, "olivia", PASSWORD, &totp.code_at(now()));
    assert_eq!(r.status, 401, "the old password with the new authenticator");
    let r = sign_in(&served, "olivia", NEW_PASSWORD, &old_code());
    assert_eq!(r.status, 401, "the new password with the old authenticator");
    let r = sign_in(&served, "olivia", NEW_PASSWORD, &totp.code_at(now()));
    assert_eq!(r.status, 200, "{}", r.body);
    let token = field(&r, "token");

    // The same person with the same access: their request still waits for a decision.
    let queue = call(&served, "GET", "/api/v1/approvals", "", &token);
    assert!(queue.body.contains(&kept), "{}", queue.body);
    assert_eq!(whoami(&served, &olivia), 401, "the old session stays ended");
    assert_eq!(enclosure.approve(&served, "bob", &id, "olivia").status, 404);
    let rows = ledger(&served, &victor);
    assert!(rows.contains("RESET requested") && rows.contains("RESET approved"));
    let mut sealed = served.gateway.admin_control().unwrap().ledger_of(&id);
    sealed.dedup();
    assert!(
        sealed.contains(&"alice commit:reset:olivia".to_string()),
        "{sealed:?}"
    );
}

/// A rejected reset gives the old sign-in back, but not the sessions it ended.
#[test]
fn a_rejected_reset_lets_the_old_credentials_work_again() {
    let enclosure = provision("reject");
    let served = enclosure.serve();
    let olivia = session(&served, "olivia");
    let id = field(&enclosure.reset(&served, "alice", "olivia"), "id");
    assert_eq!(enclosure.reject(&served, "audra", &id).status, 403);
    assert_eq!(whoami(&served, &olivia), 401);

    let rejected = enclosure.reject(&served, "bob", &id);
    assert_eq!(rejected.status, 200, "{}", rejected.body);
    assert_eq!(whoami(&served, &olivia), 401);
    let again = session(&served, "olivia");
    assert_eq!(whoami(&served, &again), 200);
    assert_eq!(enclosure.reject(&served, "bob", &id).status, 404);
    assert_eq!(enclosure.approve(&served, "bob", &id, "olivia").status, 404);

    drop(served);
    let served = enclosure.serve();
    assert_eq!(whoami(&served, &again), 200, "and after a restart");
    assert_eq!(whoami(&served, &olivia), 401);
    let victor = session(&served, "victor");
    assert!(ledger(&served, &victor).contains("RESET rejected"));
}

/// Stopped after the new credentials were written and before the hold ended, so that
/// nobody has the code: only the administrator who approved approves again, and gets a
/// code that works. The lost one does not.
#[test]
fn an_approval_cut_short_is_completed_by_the_same_approver() {
    let enclosure = provision("reapprove");
    let (id, lost) = {
        let served = enclosure.serve();
        let id = field(&enclosure.reset(&served, "alice", "olivia"), "id");
        let approved = enclosure.approve(&served, "bob", &id, "olivia");
        assert_eq!(approved.status, 200, "{}", approved.body);
        (id, field(&approved, "activationCode"))
    };
    // As the directory stands without its last record.
    assert!(enclosure.directory().hold("olivia", &id, now()).unwrap());

    let served = enclosure.serve();
    assert_eq!(activation(&served, "olivia", &lost).status, 401, "held");
    assert_eq!(
        enclosure.approve(&served, "carol", &id, "olivia").status,
        403
    );
    let approved = enclosure.approve(&served, "bob", &id, "olivia");
    assert_eq!(approved.status, 200, "{}", approved.body);
    assert_eq!(activation(&served, "olivia", &lost).status, 401);
    let totp = activate(&served, "olivia", &field(&approved, "activationCode"));
    next_step();
    let r = sign_in(&served, "olivia", NEW_PASSWORD, &totp.code_at(now()));
    assert_eq!(r.status, 200, "{}", r.body);
}

/// A user held for a reset can be removed, and the reset goes with them. A user who never
/// activated, or let the code expire, can be reset for a new one.
#[test]
fn a_held_user_can_be_removed_and_an_expired_activation_reset() {
    let enclosure = provision("held");
    let served = enclosure.serve();
    let id = field(&enclosure.reset(&served, "alice", "olivia"), "id");
    assert_eq!(enclosure.remove(&served, "alice", "olivia").status, 200);
    assert_eq!(enclosure.approve(&served, "bob", &id, "olivia").status, 404);

    let expired = enclosure.enrol(&served, "omar");
    CLOCK.with(|c| c.set(c.get() + 73 * 3_600));
    assert_eq!(activation(&served, "omar", &expired).status, 401);
    let id = field(&enclosure.reset(&served, "alice", "omar"), "id");
    let approved = enclosure.approve(&served, "bob", &id, "omar");
    assert_eq!(approved.status, 200, "{}", approved.body);
    activate(&served, "omar", &field(&approved, "activationCode"));
}

/// Authenticator apps show a code as `123 456`, and it is accepted typed that way: at
/// sign-in, for an approval and from an administrator. It is still accepted only once.
/// [VLD-ANB-MIDGARD-0026]
#[test]
fn a_code_typed_with_the_space_the_app_shows_is_accepted() {
    let spaced = |code: String| format!("{} {}", &code[..3], &code[3..]);
    let enclosure = provision("spaces");
    let served = enclosure.serve();
    next_step();
    let code = user_totp("victor").code_at(now());
    let r = sign_in(&served, "victor", PASSWORD, &spaced(code.clone()));
    assert_eq!(r.status, 200, "{}", r.body);
    let victor = field(&r, "token");
    assert_eq!(sign_in(&served, "victor", PASSWORD, &code).status, 401);

    let olivia = session(&served, "olivia");
    let id = ask_to_ground(&served, &olivia);
    next_step();
    let r = call(
        &served,
        "POST",
        &format!("/api/v1/approvals/{id}/approve"),
        &format!(
            r#"{{"totp":"{}"}}"#,
            spaced(user_totp("victor").code_at(now()))
        ),
        &victor,
    );
    assert_eq!(r.status, 200, "{}", r.body);

    let r = enclosure.ask_with(
        &served,
        "alice",
        "user-list",
        "/api/v1/admin/users/list",
        &[],
        &spaced(enclosure.admins["alice"].totp.code_at(now())),
    );
    assert_eq!(r.status, 200, "{}", r.body);
}
