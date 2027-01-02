//! Sign in with Microsoft 365 through a real gateway serving a state directory, against
//! a stand-in for Microsoft that signs tokens with a key of its own. An organisation is
//! added by two administrators; someone from it nobody knows is refused and listed as
//! asking; two administrators enrol them, and they sign in with no password. Every
//! token that is not theirs is refused, and access one administrator takes away is gone
//! at once, sessions included. [RF-IAM-4] [AC-RF-IAM-4a] [AC-RF-IAM-4b] [AC-RF-IAM-4e]
#![cfg(feature = "backend-fips")]

use std::cell::Cell;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use admin_identity::{
    AdminChallenge, AdminId, DurableAdminPasskeys, DurableIdentityDirectory, ResourceScope,
    RoleBinding, RoleCatalog, SoftwareAdminAuthenticator, ROLE_IAM_ADMIN, ROLE_MODEL_STEWARD,
};
use attest::keystore::test_support::test_passphrase;
use attest::{Keystore, RootWrap};
use http_gateway::admin_totp::DurableAdminTotp;
use http_gateway::boot::{open_state_dir, DurableGateway};
use http_gateway::http::{Request, Response};
use http_gateway::json::{parse, Json};
use http_gateway::policy_file::render_policy;
use http_gateway::state_dir::{StateDir, AUDIT_KEY_ID, IDP_KEY_ID, PRIVILEGE_LEDGER_ID};
use iam::enc::b64url;
use iam::TotpSecret;
use kms::{Kms, KmsSealer};
use policy::{Action, Effect, PolicySet, Role, Rule, RuleId, Selector};
use pqc_agility::backend::fips::provider as fips_provider;
use pqc_agility::hash::sha256;
use pqc_agility::{OsRng, Rng};

#[path = "../src/microsoft/rs256.rs"]
#[allow(dead_code)]
mod rs256;

pub(crate) fn hex_decode(s: &str) -> Result<Vec<u8>, ()> {
    Ok(unhex(s))
}

const NOW: u64 = 1_800_000_000;
const STEP: u64 = 30;
const ORIGIN: &str = "https://midgard.example.org";
const TENANT: &str = "11111111-2222-3333-4444-555555555555";
const CLIENT: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
const OLIVIA: &str = "99999999-8888-7777-6666-555555555555";
const SECRET: &str = "a~secret+/=only~microsoft~knows";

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
    std::env::temp_dir().join(format!("microsoft-{tag}-{}-{}", std::process::id(), uniq))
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

fn send(
    gw: &DurableGateway,
    method: &str,
    path: &str,
    query: &str,
    body: &str,
    cookie: Option<&str>,
    token: Option<&str>,
) -> Response {
    gw.handle(
        &Request {
            method: method.into(),
            path: path.into(),
            query: query.into(),
            body: body.into(),
            authorization: token.map(|t| format!("Bearer {t}")),
            origin: (method == "POST" && cookie.is_some()).then(|| ORIGIN.to_string()),
            forwarded_for: None,
            cookie: cookie.map(str::to_string),
        },
        now(),
    )
}

fn post(gw: &DurableGateway, path: &str, body: &str, _token: Option<&str>) -> Response {
    send(gw, "POST", path, "", body, None, None)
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

/// alice and bob administer identities; dana is a model steward and may not.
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
        ("alice", ROLE_IAM_ADMIN, ResourceScope::all("iam"), u64::MAX),
        ("bob", ROLE_IAM_ADMIN, ResourceScope::all("iam"), u64::MAX),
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

// ---- the stand-in for Microsoft ---------------------------------------------------------

/// What Microsoft will say of the next code redeemed.
#[derive(Default)]
struct Says {
    challenge: String,
    claims: String,
    calls: Vec<String>,
}

struct Microsoft {
    address: String,
    says: Arc<Mutex<Says>>,
}

fn microsoft() -> Microsoft {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let says = Arc::new(Mutex::new(Says::default()));
    let shared = Arc::clone(&says);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = Vec::new();
            let mut byte = [0u8; 1];
            while !request.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap() == 1 {
                request.push(byte[0]);
            }
            let head = String::from_utf8(request).unwrap();
            assert!(
                head.contains("Host: login.microsoftonline.com\r\n"),
                "{head}"
            );
            let length: usize = head
                .split("Content-Length: ")
                .nth(1)
                .map_or(0, |l| l.split("\r\n").next().unwrap().parse().unwrap());
            let mut form = vec![0u8; length];
            stream.read_exact(&mut form).unwrap();
            let form = String::from_utf8(form).unwrap();
            let mut says = shared.lock().unwrap();
            says.calls
                .push(format!("{}\n{form}", head.lines().next().unwrap()));
            let (status, body) = if head.starts_with(&format!("GET /{TENANT}/discovery/v2.0/keys "))
            {
                let n = b64url(&rs256::testing::modulus());
                (
                    200,
                    format!(
                        r#"{{"keys":[{{"kty":"RSA","use":"sig","kid":"k1","n":"{n}","e":"AQAB"}}]}}"#
                    ),
                )
            } else {
                let verifier = form
                    .split("code_verifier=")
                    .nth(1)
                    .unwrap()
                    .split('&')
                    .next()
                    .unwrap();
                let sent = "client_secret=a~secret%2B%2F%3Donly~microsoft~knows&";
                if b64url(&sha256(verifier.as_bytes())) != says.challenge || !form.contains(sent) {
                    (
                        400,
                        r#"{"error_description":"AADSTS70008: no"}"#.to_string(),
                    )
                } else {
                    let head = b64url(br#"{"alg":"RS256","kid":"k1"}"#);
                    let signed = format!("{head}.{}", b64url(says.claims.as_bytes()));
                    let signature = b64url(&rs256::testing::sign(signed.as_bytes()));
                    (200, format!(r#"{{"id_token":"{signed}.{signature}"}}"#))
                }
            };
            let answer = format!(
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(answer.as_bytes()).unwrap();
        }
    });
    Microsoft { address, says }
}

fn claims(object: &str, name: &str, nonce: &str) -> String {
    let now = now();
    format!(
        r#"{{"iss":"https://login.microsoftonline.com/{TENANT}/v2.0","aud":"{CLIENT}","tid":"{TENANT}","ver":"2.0","nonce":"{nonce}","iat":{now},"nbf":{now},"exp":{},"oid":"{object}","name":"{name}","preferred_username":"{name}@example.org","amr":["pwd","mfa"],"roles":["admin"]}}"#,
        now + 3600
    )
}

// ---- a browser --------------------------------------------------------------------------

/// A header `r` carries.
fn header(r: &Response, name: &str) -> String {
    let found = r.headers.iter().find(|(n, _)| *n == name);
    found
        .unwrap_or_else(|| panic!("no {name}: {}", r.status))
        .1
        .clone()
}

fn part(url: &str, key: &str) -> String {
    let query = url.split_once('?').unwrap().1;
    let pair = query
        .split('&')
        .find_map(|p| p.strip_prefix(&format!("{key}=")));
    pair.unwrap_or_else(|| panic!("no {key} in {url}"))
        .to_string()
}

/// A browser on its way to Microsoft: its cookie, the state and the nonce.
struct Trip {
    cookie: String,
    state: String,
    nonce: String,
}

fn start(gw: &DurableGateway, ms: &Microsoft) -> Trip {
    let r = send(
        gw,
        "GET",
        "/api/v1/auth/microsoft/start",
        "organisation=acme",
        "",
        None,
        None,
    );
    assert_eq!(r.status, 302, "{}", r.body);
    let to = header(&r, "Location");
    assert!(
        to.starts_with(&format!(
            "https://login.microsoftonline.com/{TENANT}/oauth2/v2.0/authorize?client_id={CLIENT}&"
        )),
        "{to}"
    );
    assert_eq!(
        part(&to, "redirect_uri"),
        "https%3A%2F%2Fmidgard.example.org%2Fapi%2Fv1%2Fauth%2Fmicrosoft%2Fcallback"
    );
    ms.says.lock().unwrap().challenge = part(&to, "code_challenge");
    let cookie = header(&r, "Set-Cookie");
    for flag in [
        "__Host-",
        "; HttpOnly",
        "; Secure",
        "; SameSite=Lax",
        "; Path=/",
    ] {
        assert!(cookie.contains(flag), "{cookie}");
    }
    Trip {
        cookie: cookie.split(';').next().unwrap().to_string(),
        state: part(&to, "state"),
        nonce: part(&to, "nonce"),
    }
}

/// Microsoft sends the browser back; the address it lands on carries nothing secret.
fn come_back(gw: &DurableGateway, trip: &Trip) -> String {
    let query = format!("code=0.abc&state={}", trip.state);
    let r = send(
        gw,
        "GET",
        "/api/v1/auth/microsoft/callback",
        &query,
        "",
        Some(&trip.cookie),
        None,
    );
    assert_eq!(r.status, 302, "{}", r.body);
    header(&r, "Location")
}

fn finish(gw: &DurableGateway, trip: &Trip, body: &str) -> Json {
    let r = send(
        gw,
        "POST",
        "/api/v1/auth/microsoft/finish",
        "",
        body,
        Some(&trip.cookie),
        None,
    );
    assert_eq!(r.status, 200, "{}", r.body);
    parse(&r.body).unwrap()
}

/// The whole of it, with `claims` made from the nonce.
fn sign_in(gw: &DurableGateway, ms: &Microsoft, claims: impl Fn(&str) -> String) -> Json {
    let trip = start(gw, ms);
    ms.says.lock().unwrap().claims = claims(&trip.nonce);
    assert_eq!(come_back(gw, &trip), format!("{ORIGIN}/?microsoft"));
    finish(gw, &trip, "{}")
}

fn olivia(nonce: &str) -> String {
    claims(OLIVIA, "olivia", nonce)
}

fn refused(answer: &Json, reason: &str) {
    assert_eq!(
        answer.str_field("state"),
        Some("refused"),
        "{}",
        answer.encode()
    );
    assert_eq!(answer.str_field("reason"), Some(reason));
}

fn whoami(gw: &DurableGateway, answer: &Json) -> Response {
    let token = answer
        .str_field("token")
        .unwrap_or_else(|| panic!("{}", answer.encode()));
    send(gw, "GET", "/api/v1/whoami", "", "", None, Some(token))
}

// ---- administrators ---------------------------------------------------------------------

fn act(gw: &DurableGateway, devices: &Devices, admin: &str, route: &str, fields: &str) -> Response {
    let purpose = match route {
        "" => "microsoft".to_string(),
        route => format!("microsoft-{route}"),
    };
    let (challenge, assertion, totp) = proof(gw, admin, device(devices, admin), &purpose);
    let path = match route {
        "" => "/api/v1/admin/microsoft".to_string(),
        route => format!("/api/v1/admin/microsoft/{route}"),
    };
    let comma = if fields.is_empty() { "" } else { "," };
    post(
        gw,
        &path,
        &format!(
            r#"{{"admin":"{admin}","challenge":"{challenge}","assertion":{assertion}{totp}{comma}{fields}}}"#
        ),
        None,
    )
}

fn ask(gw: &DurableGateway, devices: &Devices, change: &str) -> Response {
    act(
        gw,
        devices,
        "alice",
        "",
        &format!(r#""justification":"needed",{change}"#),
    )
}

/// alice asks and bob approves.
fn both(gw: &DurableGateway, devices: &Devices, change: &str, subject: &str) {
    let r = ask(gw, devices, change);
    assert_eq!(r.status, 200, "{} {:?}", r.body, r.detail);
    assert!(!r.body.contains(SECRET));
    let id = field(&r, "id");
    let r = act(
        gw,
        devices,
        "bob",
        "approve",
        &format!(r#""id":"{id}","subject":"{subject}""#),
    );
    assert_eq!(r.status, 200, "{} {:?}", r.body, r.detail);
    assert!(!r.body.contains(SECRET));
}

fn acme(more: &str) -> String {
    format!(
        r#""organisation":{{"id":"acme","name":"Acme","tenant":"{TENANT}","client":"{CLIENT}","ceiling":"restricted"{more}}}"#
    )
}

fn with_secret() -> String {
    acme(&format!(r#","secret":"{SECRET}""#))
}

fn listing(gw: &DurableGateway, devices: &Devices) -> Json {
    let r = act(gw, devices, "alice", "list", "");
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(!r.body.contains(SECRET));
    parse(&r.body).unwrap()
}

fn rows(listing: &Json, key: &str) -> Vec<Json> {
    match listing.get(key) {
        Some(Json::Arr(rows)) => rows.clone(),
        _ => panic!("no {key}"),
    }
}

fn asking(gw: &DurableGateway, devices: &Devices) -> String {
    rows(&listing(gw, devices), "asking")[0]
        .str_field("id")
        .unwrap()
        .to_string()
}

fn person(asking: &str, clearance: &str) -> String {
    format!(
        r#""person":{{"asking":"{asking}","principal":{{"subject":"olivia","roles":["operator"],"clearance":"{clearance}","purposes":["operations"]}}}}"#
    )
}

struct Enclosure {
    state: StateDir,
    devices: Devices,
    ms: Microsoft,
}

fn enclosure(tag: &str) -> (Enclosure, DurableGateway) {
    let (state, devices) = provision(&scratch(tag));
    let e = Enclosure {
        state,
        devices,
        ms: microsoft(),
    };
    let gw = open(&e);
    (e, gw)
}

fn open(e: &Enclosure) -> DurableGateway {
    let served = boot(&e.state);
    served
        .gateway
        .with_microsoft_way(e.ms.address.clone(), ORIGIN.into())
}

/// An enclosure olivia signs in to.
fn with_olivia(tag: &str) -> (Enclosure, DurableGateway) {
    let (e, gw) = enclosure(tag);
    both(&gw, &e.devices, &with_secret(), "acme");
    assert_eq!(
        sign_in(&gw, &e.ms, olivia).str_field("state"),
        Some("asking")
    );
    let id = asking(&gw, &e.devices);
    both(&gw, &e.devices, &person(&id, "internal"), "olivia");
    (e, gw)
}

#[test]
fn someone_new_asks_and_two_administrators_let_them_in() {
    let (e, gw) = enclosure("whole");
    // Off, and nobody's, until two administrators say otherwise. [AC-RF-IAM-4e]
    let options =
        |gw: &DurableGateway| send(gw, "GET", "/api/v1/auth/options", "", "", None, None).body;
    assert_eq!(
        options(&gw),
        r#"{"password":true,"microsoft":[],"origin":"https://midgard.example.org"}"#
    );
    let r = send(
        &gw,
        "GET",
        "/api/v1/auth/microsoft/start",
        "",
        "",
        None,
        None,
    );
    assert_eq!(header(&r, "Location"), format!("{ORIGIN}/?microsoft=off"));

    // One administrator cannot add an organisation alone. [NFR-SEC-2]
    let r = ask(&gw, &e.devices, &with_secret());
    assert_eq!(r.status, 200, "{}", r.body);
    let id = field(&r, "id");
    let alone = act(
        &gw,
        &e.devices,
        "alice",
        "approve",
        &format!(r#""id":"{id}","subject":"acme""#),
    );
    assert_eq!(alone.status, 403);
    let steward = act(
        &gw,
        &e.devices,
        "dana",
        "approve",
        &format!(r#""id":"{id}","subject":"acme""#),
    );
    assert_eq!(steward.status, 403);
    assert!(options(&gw).contains("[]"));

    // What is waiting survives a restart.
    drop(gw);
    let gw = open(&e);
    let wrong = act(
        &gw,
        &e.devices,
        "bob",
        "approve",
        &format!(r#""id":"{id}","subject":"other""#),
    );
    assert_eq!(wrong.status, 409);
    let r = act(
        &gw,
        &e.devices,
        "bob",
        "approve",
        &format!(r#""id":"{id}","subject":"acme""#),
    );
    assert_eq!(r.status, 200, "{} {:?}", r.body, r.detail);
    assert_eq!(
        options(&gw),
        r#"{"password":true,"microsoft":[{"id":"acme","name":"Acme"}],"origin":"https://midgard.example.org"}"#
    );

    // Vouched for by Microsoft, unknown here: no session, and they are asking.
    let answer = sign_in(&gw, &e.ms, olivia);
    assert_eq!(answer.encode(), r#"{"state":"asking"}"#);
    sign_in(&gw, &e.ms, olivia);
    let list = listing(&gw, &e.devices);
    assert_eq!(rows(&list, "asking").len(), 1);
    assert_eq!(
        rows(&list, "asking")[0].str_field("account"),
        Some("olivia@example.org")
    );
    let id = asking(&gw, &e.devices);

    // Never above the organisation's ceiling.
    let r = ask(&gw, &e.devices, &person(&id, "confidential"));
    assert_eq!(r.status, 409, "{}", r.body);
    both(&gw, &e.devices, &person(&id, "internal"), "olivia");

    let answer = sign_in(&gw, &e.ms, olivia);
    assert_eq!(answer.str_field("subject"), Some("olivia"));
    let me = whoami(&gw, &answer);
    assert_eq!(me.status, 200, "{}", me.body);
    // Midgard's roles, not the "admin" the token claimed. [AC-RF-IAM-4a]
    assert!(
        me.body.contains("operator") && !me.body.contains("admin"),
        "{}",
        me.body
    );

    // There is no password to guess, and nothing to activate.
    for body in [
        r#"{"username":"olivia","password":""}"#,
        r#"{"username":"olivia","password":"x"}"#,
    ] {
        assert_eq!(post(&gw, "/api/v1/login", body, None).status, 401);
    }

    // All of it holds after a restart, and the keys are fetched again.
    drop(gw);
    let gw = open(&e);
    assert_eq!(whoami(&gw, &answer).status, 200);
    assert_eq!(
        sign_in(&gw, &e.ms, olivia).str_field("state"),
        Some("signed-in")
    );
    let network = send(
        &gw,
        "GET",
        "/api/v1/network",
        "",
        "",
        None,
        answer.str_field("token"),
    )
    .body;
    assert!(
        network.contains("open") && network.contains("microsoft-sign-in"),
        "{network}"
    );
}

#[test]
fn a_token_that_is_not_theirs_opens_nothing() {
    // [AC-RF-IAM-4b]
    let (e, gw) = with_olivia("tokens");
    let other = "00000000-2222-3333-4444-555555555555";
    for (from, to) in [
        (
            format!(r#""aud":"{CLIENT}""#),
            format!(r#""aud":"{other}""#),
        ),
        (
            format!(r#""tid":"{TENANT}""#),
            format!(r#""tid":"{other}""#),
        ),
        (format!("{TENANT}/v2.0"), format!("{other}/v2.0")),
        (
            format!(r#""exp":{}"#, now() + 3600),
            format!(r#""exp":{}"#, now() - 600),
        ),
    ] {
        let answer = sign_in(&gw, &e.ms, |n| {
            let bad = olivia(n).replacen(&from, &to, 1);
            assert_ne!(bad, olivia(n));
            bad
        });
        refused(&answer, "failed");
    }
    refused(&sign_in(&gw, &e.ms, |_| olivia("another-nonce")), "failed");
    refused(
        &sign_in(&gw, &e.ms, |n| olivia(n).replace(r#","mfa""#, "")),
        "mfa",
    );
    // The same address on another account is another person.
    let same_name = |n: &str| claims("77777777-8888-7777-6666-555555555555", "olivia", n);
    assert_eq!(
        sign_in(&gw, &e.ms, same_name).str_field("state"),
        Some("asking")
    );
    assert_eq!(
        sign_in(&gw, &e.ms, olivia).str_field("state"),
        Some("signed-in")
    );
}

#[test]
fn only_the_browser_that_started_gets_in_and_once() {
    // [AC-RF-IAM-4b]
    let (e, gw) = with_olivia("browser");
    let expired = format!("{ORIGIN}/?microsoft=expired");
    let trip = start(&gw, &e.ms);
    e.ms.says.lock().unwrap().claims = olivia(&trip.nonce);
    let calls = e.ms.says.lock().unwrap().calls.len();
    let path = "/api/v1/auth/microsoft/callback";
    let good = format!("code=0.abc&state={}", trip.state);
    let elsewhere = start(&gw, &e.ms);
    for (query, cookie) in [
        ("code=0.abc", Some(trip.cookie.as_str())),
        ("code=0.abc&state=", Some(&trip.cookie)),
        ("code=0.abc&state=guess", Some(&trip.cookie)),
        (&good, None),
        (&good, Some("__Host-midgard-microsoft=00")),
        (&good, Some(&elsewhere.cookie)),
    ] {
        let r = send(&gw, "GET", path, query, "", cookie, None);
        assert_eq!(header(&r, "Location"), expired, "{query}");
    }
    assert_eq!(
        e.ms.says.lock().unwrap().calls.len(),
        calls,
        "Microsoft was not asked"
    );

    // The other attempt changed what Microsoft expects; go again, whole.
    let trip = start(&gw, &e.ms);
    e.ms.says.lock().unwrap().claims = olivia(&trip.nonce);
    come_back(&gw, &trip);
    assert_eq!(come_back(&gw, &trip), expired, "a code is redeemed once");
    // Another site's page cannot collect it.
    let r = gw.handle(
        &Request {
            method: "POST".into(),
            path: "/api/v1/auth/microsoft/finish".into(),
            query: String::new(),
            body: "{}".into(),
            authorization: None,
            origin: Some("https://evil.example".into()),
            forwarded_for: None,
            cookie: Some(trip.cookie.clone()),
        },
        now(),
    );
    assert_eq!(r.status, 403);
    assert_eq!(
        finish(&gw, &trip, "{}").str_field("state"),
        Some("signed-in")
    );
    refused(&finish(&gw, &trip, "{}"), "expired");

    // Changing their mind at Microsoft, or taking too long.
    let trip = start(&gw, &e.ms);
    let query = format!("error=access_denied&state={}", trip.state);
    send(&gw, "GET", path, &query, "", Some(&trip.cookie), None);
    refused(&finish(&gw, &trip, "{}"), "cancelled");
    let trip = start(&gw, &e.ms);
    CLOCK.with(|c| c.set(c.get() + 601));
    assert_eq!(come_back(&gw, &trip), expired);
}

#[test]
fn one_administrator_takes_access_away_at_once() {
    // [RF-IAM-4]
    let (e, gw) = with_olivia("away");
    let session = sign_in(&gw, &e.ms, olivia);
    assert_eq!(whoami(&gw, &session).status, 200);
    let r = act(
        &gw,
        &e.devices,
        "dana",
        "remove",
        r#""person":"olivia","reason":"left""#,
    );
    assert_eq!(r.status, 403);
    let r = act(
        &gw,
        &e.devices,
        "bob",
        "remove",
        r#""person":"olivia","reason":"left""#,
    );
    assert_eq!(r.status, 200, "{} {:?}", r.body, r.detail);
    assert_eq!(whoami(&gw, &session).status, 401);
    assert_eq!(
        sign_in(&gw, &e.ms, olivia).str_field("state"),
        Some("asking")
    );
    drop(gw);
    // Still over after a restart, even with Microsoft sign-in switched off.
    let gw = boot(&e.state).gateway;
    assert_eq!(whoami(&gw, &session).status, 401);
    let r = send(
        &gw,
        "GET",
        "/api/v1/auth/microsoft/start",
        "",
        "",
        None,
        None,
    );
    assert_eq!(r.status, 404);
    let r = send(&gw, "GET", "/api/v1/auth/options", "", "", None, None);
    assert_eq!(r.body, r#"{"password":true}"#);
    drop(gw);

    // Back as who they were, by two.
    let gw = open(&e);
    let id = asking(&gw, &e.devices);
    let again = ask(&gw, &e.devices, &person(&id, "internal"));
    assert_eq!(again.status, 409, "{}", again.body);
    both(
        &gw,
        &e.devices,
        &format!(r#""link":{{"asking":"{id}","subject":"olivia"}}"#),
        "olivia",
    );
    next_step();
    let session = sign_in(&gw, &e.ms, olivia);
    assert_eq!(whoami(&gw, &session).status, 200);

    // Never shown Midgard's code, so when it is wanted they are given it, not asked.
    both(&gw, &e.devices, &acme(r#","midgardCode":true"#), "acme");
    let answer = sign_in(&gw, &e.ms, olivia);
    assert_eq!(
        answer.str_field("state"),
        Some("set-code"),
        "{}",
        answer.encode()
    );

    // An organisation goes with everyone in it.
    let r = act(
        &gw,
        &e.devices,
        "alice",
        "remove",
        r#""organisation":"acme","reason":"over""#,
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(whoami(&gw, &session).status, 401);
    assert!(rows(&listing(&gw, &e.devices), "people").is_empty());
}

/// The reasons the sealed administration record keeps, by action.
fn reasons(state: &StateDir) -> Vec<String> {
    let read = || {
        Keystore::read(
            &state.audit_keystore(),
            &RootWrap::Passphrase(&test_passphrase()),
        )
        .unwrap()
    };
    let sealer = || {
        Box::new(KmsSealer::new(Kms::new(
            fips_provider(),
            read().trust_root(),
        )))
    };
    let (verifying_key, alg) = (read().verifying_key, read().alg);
    let root = read().into_signing_root().unwrap();
    let signing_key = pqc_agility::SigningKey::new(
        alg,
        pqc_agility::SecretBytes::new(root.expose_signing_key().expose().to_vec()),
    );
    let privilege = admin_privilege::DurablePrivilege::open(
        state.admin_privilege(),
        sealer(),
        sealer(),
        Box::new(pqc_agility::backend::fips::FipsSig::new(alg)),
        signing_key,
        verifying_key,
        audit_writer::LedgerId(PRIVILEGE_LEDGER_ID.into()),
    )
    .unwrap();
    let records = privilege.service().records().values();
    records.map(|r| r.request.justification.clone()).collect()
}

#[test]
fn a_removal_needs_a_reason_and_keeps_it() {
    // [RF-IAM-4] [FR-AD-5]
    let (e, gw) = with_olivia("reason");
    let remove = |reason: &str| {
        let fields = format!(r#""person":"olivia","reason":"{reason}""#);
        act(&gw, &e.devices, "alice", "remove", &fields)
    };
    let long = "x".repeat(513);
    for reason in ["", "   ", long.as_str()] {
        assert_eq!(remove(reason).status, 400, "{reason:?}");
    }
    let session = sign_in(&gw, &e.ms, olivia);
    assert_eq!(whoami(&gw, &session).status, 200, "nothing was removed");
    assert_eq!(remove(" left for a rival ").status, 200);
    assert_eq!(whoami(&gw, &session).status, 401);
    drop(gw);
    assert!(reasons(&e.state).contains(&"left for a rival".to_string()));
}

#[test]
fn someone_dismissed_is_not_let_in_by_a_change_already_waiting() {
    // [RF-IAM-4]
    let (e, gw) = enclosure("dismissed");
    both(&gw, &e.devices, &with_secret(), "acme");
    sign_in(&gw, &e.ms, olivia);
    let id = asking(&gw, &e.devices);
    let r = ask(&gw, &e.devices, &person(&id, "internal"));
    assert_eq!(r.status, 200, "{}", r.body);
    let waiting = field(&r, "id");
    let r = act(
        &gw,
        &e.devices,
        "alice",
        "remove",
        &format!(r#""asking":"{id}","reason":"nobody knows them""#),
    );
    assert_eq!(r.status, 200, "{} {:?}", r.body, r.detail);
    let now_held = listing(&gw, &e.devices);
    assert!(rows(&now_held, "waiting").is_empty());
    assert!(rows(&now_held, "asking").is_empty());

    let approve = |gw: &DurableGateway| {
        let fields = format!(r#""id":"{waiting}","subject":"olivia""#);
        act(gw, &e.devices, "bob", "approve", &fields)
    };
    assert_eq!(approve(&gw).status, 404);
    // Asking again does not bring it back, nor does a restart.
    let answer = sign_in(&gw, &e.ms, olivia);
    assert_eq!(answer.str_field("state"), Some("asking"));
    assert_eq!(approve(&gw).status, 404);
    drop(gw);
    let gw = open(&e);
    assert_eq!(approve(&gw).status, 404);
    assert!(rows(&listing(&gw, &e.devices), "people").is_empty());
}

#[test]
fn stricter_settings_end_the_sessions_begun_before_them() {
    // [RF-IAM-4]
    let (e, gw) = with_olivia("stricter");
    let begin = || {
        next_step();
        let session = sign_in(&gw, &e.ms, olivia);
        assert_eq!(whoami(&gw, &session).status, 200);
        session
    };
    let settings = |ceiling: &str, more: &str| {
        acme(more).replace(
            r#""ceiling":"restricted""#,
            &format!(r#""ceiling":"{ceiling}""#),
        )
    };
    // The same settings, or looser ones, disturb nobody.
    let session = begin();
    both(&gw, &e.devices, &settings("restricted", ""), "acme");
    both(&gw, &e.devices, &settings("confidential", ""), "acme");
    assert_eq!(whoami(&gw, &session).status, 200);

    // A lower ceiling ends them; signing in again gives no more than it allows.
    both(&gw, &e.devices, &settings("open", ""), "acme");
    assert_eq!(whoami(&gw, &session).status, 401);
    let session = begin();
    let r = whoami(&gw, &session);
    assert!(r.body.contains(r#""clearance":"open""#), "{}", r.body);

    // So does asking for a second factor that was not asked for, Microsoft's...
    let loose = settings("open", r#","requireMfa":false"#);
    both(&gw, &e.devices, &loose, "acme");
    assert_eq!(whoami(&gw, &session).status, 200);
    let without = |nonce: &str| olivia(nonce).replace(r#""amr":["pwd","mfa"]"#, r#""amr":["pwd"]"#);
    next_step();
    let session = sign_in(&gw, &e.ms, without);
    assert_eq!(whoami(&gw, &session).status, 200);
    // Someone between Microsoft's answer and their session is asked for it too.
    let trip = start(&gw, &e.ms);
    e.ms.says.lock().unwrap().claims = without(&trip.nonce);
    come_back(&gw, &trip);
    both(&gw, &e.devices, &settings("open", ""), "acme");
    assert_eq!(whoami(&gw, &session).status, 401);
    refused(&finish(&gw, &trip, ""), "mfa");

    // ...or Midgard's.
    let session = begin();
    let coded = settings("open", r#","midgardCode":true"#);
    both(&gw, &e.devices, &coded, "acme");
    assert_eq!(whoami(&gw, &session).status, 401);
    let ended = session;
    drop(gw);
    assert_eq!(whoami(&open(&e), &ended).status, 401);
}

/// `admin` asks for `path`, outside the Microsoft routes, proving themselves for `purpose`.
fn administer(
    gw: &DurableGateway,
    devices: &Devices,
    admin: &str,
    purpose: &str,
    path: &str,
    fields: &str,
) -> Response {
    let (challenge, assertion, totp) = proof(gw, admin, device(devices, admin), purpose);
    post(
        gw,
        &format!("/api/v1/admin/{path}"),
        &format!(
            r#"{{"admin":"{admin}","challenge":"{challenge}","assertion":{assertion}{totp},{fields}}}"#
        ),
        None,
    )
}

fn remove_user(gw: &DurableGateway, devices: &Devices) -> Response {
    administer(
        gw,
        devices,
        "alice",
        "user-remove",
        "users/remove",
        r#""subject":"olivia","reason":"left""#,
    )
}

/// Another olivia is given the name, by alice and bob.
fn enrol_another_olivia(gw: &DurableGateway, devices: &Devices) {
    let r = administer(
        gw,
        devices,
        "alice",
        "request",
        "enrolments",
        r#""justification":"new","principal":{"subject":"olivia","roles":["operator"],"clearance":"internal","purposes":["operations"]}"#,
    );
    assert_eq!(r.status, 200, "{}", r.body);
    let id = field(&r, "id");
    let r = administer(
        gw,
        devices,
        "bob",
        "approve",
        "enrolments/approve",
        &format!(r#""id":"{id}","subject":"olivia""#),
    );
    assert_eq!(r.status, 200, "{}", r.body);
}

#[test]
fn a_removed_users_microsoft_account_is_never_joined_to_the_next_holder_of_the_name() {
    // [RF-IAM-4] [FR-AD-5]
    let (e, gw) = with_olivia("removed");
    let session = sign_in(&gw, &e.ms, olivia);
    assert_eq!(whoami(&gw, &session).status, 200);
    let r = remove_user(&gw, &e.devices);
    assert_eq!(r.status, 200, "{} {:?}", r.body, r.detail);
    assert_eq!(whoami(&gw, &session).status, 401);
    assert!(rows(&listing(&gw, &e.devices), "people").is_empty());

    enrol_another_olivia(&gw, &e.devices);
    // Whoever had the name is a stranger, who may ask like any other.
    let answer = sign_in(&gw, &e.ms, olivia);
    assert_eq!(
        answer.str_field("state"),
        Some("asking"),
        "{}",
        answer.encode()
    );
    assert_eq!(whoami(&gw, &session).status, 401);
    drop(gw);
    let gw = open(&e);
    assert!(rows(&listing(&gw, &e.devices), "people").is_empty());
    assert_eq!(
        sign_in(&gw, &e.ms, olivia).str_field("state"),
        Some("asking")
    );
}

#[test]
fn a_link_waiting_when_a_user_is_removed_is_dropped_with_them() {
    // [RF-IAM-4] [FR-AD-5]
    let (e, gw) = with_olivia("waiting");
    let r = act(
        &gw,
        &e.devices,
        "bob",
        "remove",
        r#""person":"olivia","reason":"wrong account""#,
    );
    assert_eq!(r.status, 200, "{}", r.body);
    sign_in(&gw, &e.ms, olivia);
    let id = asking(&gw, &e.devices);
    let r = ask(
        &gw,
        &e.devices,
        &format!(r#""link":{{"asking":"{id}","subject":"olivia"}}"#),
    );
    assert_eq!(r.status, 200, "{}", r.body);
    let waiting = field(&r, "id");

    assert_eq!(remove_user(&gw, &e.devices).status, 200);
    assert!(rows(&listing(&gw, &e.devices), "waiting").is_empty());
    enrol_another_olivia(&gw, &e.devices);
    let r = act(
        &gw,
        &e.devices,
        "bob",
        "approve",
        &format!(r#""id":"{waiting}","subject":"olivia""#),
    );
    assert_eq!(r.status, 404, "{}", r.body);
    assert!(rows(&listing(&gw, &e.devices), "people").is_empty());
}

#[test]
fn a_reset_holds_a_microsoft_user_and_its_approval_takes_the_account_away() {
    // [RF-IAM-4] [FR-AD-5]
    let (e, gw) = with_olivia("reset");
    let session = sign_in(&gw, &e.ms, olivia);
    let request = || {
        let r = administer(
            &gw,
            &e.devices,
            "alice",
            "user-reset",
            "users/reset",
            r#""subject":"olivia","reason":"stolen""#,
        );
        assert_eq!(r.status, 200, "{} {:?}", r.body, r.detail);
        field(&r, "id")
    };
    let id = request();
    assert_eq!(whoami(&gw, &session).status, 401);
    refused(&sign_in(&gw, &e.ms, olivia), "unknown");

    // Rejected, she signs in as before.
    let r = administer(
        &gw,
        &e.devices,
        "bob",
        "user-reset-reject",
        "users/reset/reject",
        &format!(r#""id":"{id}","reason":"it was not""#),
    );
    assert_eq!(r.status, 200, "{} {:?}", r.body, r.detail);
    next_step();
    let session = sign_in(&gw, &e.ms, olivia);
    assert_eq!(whoami(&gw, &session).status, 200);

    // Held without a Microsoft account, her name is still taken.
    let r = act(
        &gw,
        &e.devices,
        "bob",
        "remove",
        r#""person":"olivia","reason":"stolen""#,
    );
    assert_eq!(r.status, 200, "{}", r.body);
    sign_in(&gw, &e.ms, olivia);
    let asker = asking(&gw, &e.devices);
    let link = format!(r#""link":{{"asking":"{asker}","subject":"olivia"}}"#);
    both(&gw, &e.devices, &link, "olivia");
    let id = request();
    let mallory = |nonce: &str| claims("12345678-1234-1234-1234-123456789012", "Mallory", nonce);
    assert_eq!(
        sign_in(&gw, &e.ms, mallory).str_field("state"),
        Some("asking")
    );
    let other = asking(&gw, &e.devices);
    assert_eq!(
        ask(&gw, &e.devices, &person(&other, "internal")).status,
        409
    );

    let r = administer(
        &gw,
        &e.devices,
        "bob",
        "user-reset-approve",
        "users/reset/approve",
        &format!(r#""id":"{id}","subject":"olivia""#),
    );
    assert_eq!(r.status, 200, "{} {:?}", r.body, r.detail);
    assert!(r.body.contains(r#""microsoftRemoved":true"#), "{}", r.body);
    assert!(rows(&listing(&gw, &e.devices), "people").is_empty());
    assert_eq!(
        sign_in(&gw, &e.ms, olivia).str_field("state"),
        Some("asking")
    );

    // A reset waiting for someone with no Microsoft account keeps the name too.
    request();
    let r = ask(&gw, &e.devices, &person(&other, "internal"));
    assert_eq!(r.status, 409, "{}", r.body);
    assert!(r.body.contains("reset of olivia is waiting"), "{}", r.body);
}

#[test]
fn settings_change_without_the_secret_and_midgards_code_can_be_asked_for() {
    let (e, gw) = with_olivia("settings");
    // Another application's secret is not carried over.
    let moved = acme("").replace(CLIENT, "bbbbbbbb-bbbb-cccc-dddd-eeeeeeeeeeee");
    assert_eq!(ask(&gw, &e.devices, &moved).status, 400);
    both(
        &gw,
        &e.devices,
        &acme(r#","midgardCode":true,"requests":false"#),
        "acme",
    );

    // The first time, the code is set up; then it is asked for, and counts once.
    let trip = start(&gw, &e.ms);
    e.ms.says.lock().unwrap().claims = olivia(&trip.nonce);
    come_back(&gw, &trip);
    let answer = finish(&gw, &trip, "{}");
    assert_eq!(
        answer.str_field("state"),
        Some("set-code"),
        "{}",
        answer.encode()
    );
    let uri = answer.str_field("totpUri").unwrap();
    let secret = uri
        .split("secret=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap();
    let totp = TotpSecret::new(unbase32(secret));
    let wrong = finish(&gw, &trip, r#"{"code":"000000"}"#);
    assert_eq!(wrong.get("wrong"), Some(&Json::Bool(true)));
    let code = format!(r#"{{"code":"{}"}}"#, totp.code_at(now()));
    assert_eq!(
        finish(&gw, &trip, &code).str_field("state"),
        Some("signed-in")
    );

    let trip = start(&gw, &e.ms);
    e.ms.says.lock().unwrap().claims = olivia(&trip.nonce);
    come_back(&gw, &trip);
    let answer = finish(&gw, &trip, "{}");
    assert_eq!(answer.encode(), r#"{"state":"code","wrong":false}"#);
    assert_eq!(
        finish(&gw, &trip, &code).str_field("state"),
        Some("code"),
        "used before"
    );
    for _ in 0..3 {
        finish(&gw, &trip, r#"{"code":"000000"}"#);
    }
    refused(&finish(&gw, &trip, r#"{"code":"000000"}"#), "codes");

    // Strangers may no longer ask.
    let stranger = |n: &str| claims("77777777-8888-7777-6666-555555555555", "sam", n);
    refused(&sign_in(&gw, &e.ms, stranger), "unknown");
    assert!(rows(&listing(&gw, &e.devices), "asking").is_empty());
}

fn unbase32(text: &str) -> Vec<u8> {
    let (mut out, mut bits, mut held) = (Vec::new(), 0u32, 0);
    for c in text.bytes() {
        let v = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"
            .iter()
            .position(|b| *b == c)
            .unwrap();
        bits = bits << 5 | v as u32;
        held += 5;
        if held >= 8 {
            held -= 8;
            out.push((bits >> held) as u8);
        }
    }
    out
}
