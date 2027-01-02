//! Administrators, and online enrolment under dual control. [FR-AD-5] [RC-29] [RC-30]
//!
//! `admin add` runs offline, with the gateway stopped: it creates an administrator's
//! post-quantum passkey in a sealed keystore **the administrator keeps** — never in the
//! state directory — registers only its public half, and binds a standard role for a
//! bounded time. The `enrol` commands run against a live gateway: each fetches a
//! single-use challenge issued to the administrator it names, for that command's one
//! operation, answers it with the
//! administrator's passkey, and sends the request. A requested enrolment waits until a
//! second administrator approves it, and carries no credentials: the gateway creates them at approval and returns a
//! single-use activation code, which the approver hands to the principal out of band.
//! [VLD-ANB-MIDGARD-0002] [VLD-ANB-MIDGARD-0066]
//!
//! `admin add --officer` creates a Security-Officer in the same step as the second
//! administrator, because the enclosure is sealed once it has two. The officer opens the
//! break-glass windows that the `break-glass` commands ask for, close, review and list;
//! without one, a window is never opened. [RF-AD-2]
//!
//! An administrator proves two factors on every request: the passkey, and a one-time
//! code from the TOTP secret `admin add` enrols in the state directory and prints once
//! (`admin totp-reset` replaces a lost one). The gateway checks the code and accepts
//! it once; the passkey assertion's user-verification flag is signed truthfully, and
//! the gateway relies on it for nothing. [VLD-ANB-MIDGARD-0008]
//!
//! The passkey keystore's root is wrapped under `--passkey-passphrase-file`, which
//! defaults to the keystore passphrase; the administrator should be given one of their
//! own. [VLD-ANB-MIDGARD-0007]

use std::fmt::Write as _;
use std::io::{BufRead, IsTerminal, Write as _};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use admin_identity::{
    AdminChallenge, AdminId, DurableAdminPasskeys, DurableIdentityDirectory, RegisteredPasskey,
    ResourceScope, RoleBinding, RoleCatalog, SoftwareAdminAuthenticator, PASSKEY_SIG_ALG,
    ROLE_SECURITY_OFFICER,
};
use attest::{Keystore, RootWrap};
use http_gateway::admin_totp::DurableAdminTotp;
use http_gateway::json::Json;
use http_gateway::state_dir::{StateDir, StateLock};
use iam::TotpSecret;
use kms::{Kms, KmsSealer};
use pqc_agility::backend::fips::provider as fips_provider;
use pqc_agility::{OsRng, Rng, SecretBytes, SigningKey};

use crate::http_client::post_json;
use crate::{
    list, passphrase, passphrase_or_default, record_admin_event, Failure, Options, TOTP_ISSUER,
    TOTP_SECRET_LEN,
};

/// The option naming the passphrase for an administrator's passkey keystore.
const PASSKEY_PASSPHRASE: &str = "passkey-passphrase-file";
/// The option naming the passphrase for the officer's passkey keystore.
const OFFICER_PASSPHRASE: &str = "officer-passphrase-file";

/// The longest an administrator's role binding may run, in days.
const MAX_BINDING_DAYS: u64 = 3_650;
/// Whether opening the passkey keystore passes a local knowledge gate: what the
/// assertion's user-verification flag reports. The passkey keystore is wrapped under
/// its holder's passphrase (keystore format version 3, `--passkey-passphrase-file`), so
/// a passkey that opens at all was unlocked with that passphrase, and the flag is
/// signed true. The gateway never relies on the flag either way.
/// [VLD-ANB-MIDGARD-0008] [VLD-ANB-MIDGARD-0007]
const PASSKEY_OPENS_UNDER_A_PASSPHRASE: bool = true;
/// Digits in a one-time code.
const TOTP_DIGITS: usize = 6;

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn hex_of(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| s.get(i..i + 2).and_then(|p| u8::from_str_radix(p, 16).ok()))
        .collect()
}

// ---- admin add (offline) ---------------------------------------------------------------

/// How many administrators seal an enclosure: the pair dual control needs. Until it
/// holds them, `mg-admin` bootstraps it offline; from then on, who may do what changes
/// only online, under dual control. [RF-AD-1]
pub(crate) const SEAL_ADMINS: usize = 2;

/// Refuse `what` offline once the enclosure holds [`SEAL_ADMINS`] administrators,
/// saying how it is done instead (`online`). Before then, and with no administrator
/// file at all, it may proceed. Read under the caller's state lock. [RF-AD-1]
pub(crate) fn refuse_when_sealed(
    state: &StateDir,
    wrap: &RootWrap,
    what: &str,
    online: &str,
) -> Result<(), Failure> {
    if !state.admin_passkeys().exists() {
        return Ok(());
    }
    let idp = Keystore::read(&state.idp_keystore(), wrap).map_err(|e| {
        Failure::Run(format!(
            "cannot open the issuer keystore (has `mg-admin init` been run?): {e}"
        ))
    })?;
    let sealer = Box::new(KmsSealer::new(Kms::new(fips_provider(), idp.trust_root())));
    let passkeys = DurableAdminPasskeys::open(state.admin_passkeys(), sealer, fips_provider())
        .map_err(|e| Failure::Run(format!("administrator passkeys do not open: {e}")))?;
    let admins = passkeys.admins().len();
    if admins >= SEAL_ADMINS {
        return Err(Failure::Run(format!(
            "this enclosure has {admins} administrators, so {what} is no longer done offline: \
             {online}"
        )));
    }
    Ok(())
}

pub(crate) fn admin_add(o: &Options) -> Result<String, Failure> {
    let state = StateDir::new(o.require("state-dir")?);
    let admin = o.require("admin")?;
    one_word("admin", admin)?;
    let catalog = RoleCatalog::standard();
    let role = o.require("role")?;
    if catalog.get(role).is_none() {
        let names: Vec<&str> = catalog.roles().iter().map(|r| r.name.as_str()).collect();
        return Err(Failure::Usage(format!(
            "--role must be one of {}, not '{role}'",
            names.join(", ")
        )));
    }
    // One binding per subsystem named: an IAM administrator over several subsystems
    // may delegate roles in each of them online. [RF-IAM-5]
    let scope = o.get("scope").unwrap_or("iam");
    let scopes: Vec<&str> = scope.split(',').map(str::trim).collect();
    if scopes.iter().any(|s| {
        s.is_empty()
            || !s
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    }) {
        return Err(Failure::Usage(format!(
            "--scope must be one or more subsystem names separated by commas, not '{scope}'"
        )));
    }
    let days = match o.get("days") {
        None => 365,
        Some(d) => d
            .parse::<u64>()
            .ok()
            .filter(|d| (1..=MAX_BINDING_DAYS).contains(d))
            .ok_or_else(|| {
                Failure::Usage(format!("--days must be 1 to {MAX_BINDING_DAYS}, not '{d}'"))
            })?,
    };
    let mut adding = vec![NewAdmin {
        name: admin,
        role,
        scopes,
        days,
        keystore: Path::new(o.require("keystore")?),
        passphrase: passphrase_or_default(o, PASSKEY_PASSPHRASE)?,
    }];
    // The Security-Officer who opens break-glass windows. [RF-AD-2]
    match (o.get("officer"), o.get("officer-keystore")) {
        (None, None) => {}
        (Some(officer), Some(keystore)) => {
            one_word("officer", officer)?;
            if officer == admin || Path::new(keystore) == adding[0].keystore {
                return Err(Failure::Usage(
                    "--officer must be a different person from --admin, with a passkey file \
                     of their own"
                        .into(),
                ));
            }
            adding.push(NewAdmin {
                name: officer,
                role: ROLE_SECURITY_OFFICER,
                scopes: vec!["iam"],
                days,
                keystore: Path::new(keystore),
                passphrase: passphrase_or_default(o, OFFICER_PASSPHRASE)?,
            });
        }
        _ => {
            return Err(Failure::Usage(
                "--officer and --officer-keystore go together".into(),
            ))
        }
    }
    for new in &adding {
        if new.keystore.exists() {
            return Err(Failure::Run(format!(
                "{} exists; admin add never overwrites a passkey",
                new.keystore.display()
            )));
        }
    }

    let passphrase = passphrase(o)?;
    let wrap = RootWrap::Passphrase(&passphrase);

    let _lock = StateLock::acquire(&state, "mg-admin admin add").map_err(Failure::Run)?;
    refuse_when_sealed(
        &state,
        &wrap,
        "adding an administrator",
        "the enclosure's administrators are its bootstrap pair",
    )?;
    let idp = Keystore::read(&state.idp_keystore(), &wrap).map_err(|e| {
        Failure::Run(format!(
            "cannot open the issuer keystore (has `mg-admin init` been run?): {e}"
        ))
    })?;
    let sealer = || Box::new(KmsSealer::new(Kms::new(fips_provider(), idp.trust_root())));
    std::fs::create_dir_all(state.admin())
        .map_err(|e| Failure::Run(format!("cannot create {}: {e}", state.admin().display())))?;
    let mut passkeys =
        DurableAdminPasskeys::open(state.admin_passkeys(), sealer(), fips_provider())
            .map_err(|e| Failure::Run(format!("administrator passkeys do not open: {e}")))?;
    for new in &adding {
        if passkeys.is_registered(&AdminId(new.name.to_string())) {
            return Err(Failure::Run(format!(
                "'{}' is already an administrator; a passkey is never replaced here",
                new.name
            )));
        }
    }
    // With an officer beside only the first administrator the enclosure would be sealed
    // with nobody to approve an enrolment.
    if adding.len() > 1 && passkeys.admins().len() + 1 < SEAL_ADMINS {
        return Err(Failure::Run(
            "--officer goes with the second administrator: add the first one without it".into(),
        ));
    }
    let mut roles = DurableIdentityDirectory::open(state.admin_roles(), sealer(), catalog)
        .map_err(|e| Failure::Run(format!("administrator roles do not open: {e}")))?;
    let mut totp = open_totp(&state, sealer())?;

    // The administrator before the officer: stopped between them, the enclosure still
    // has the pair it needs.
    let mut added = Vec::new();
    for new in &adding {
        added.push(enrol_admin(
            new,
            &state,
            &wrap,
            &mut passkeys,
            &mut roles,
            &mut totp,
        )?);
    }
    Ok(added.join("\n"))
}

/// An administrator `admin add` is about to create.
struct NewAdmin<'a> {
    name: &'a str,
    role: &'a str,
    scopes: Vec<&'a str>,
    days: u64,
    keystore: &'a Path,
    /// What their passkey keystore is wrapped under.
    passphrase: SecretBytes,
}

/// Refuse a name with whitespace in it.
fn one_word(option: &str, name: &str) -> Result<(), Failure> {
    if name.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(Failure::Usage(format!(
            "--{option} must not contain whitespace, not '{name}'"
        )));
    }
    Ok(())
}

/// Create one administrator: the audit record, their passkey, their role and their
/// one-time-code secret, in that order. Returns what to tell the operator.
fn enrol_admin(
    new: &NewAdmin,
    state: &StateDir,
    wrap: &RootWrap,
    passkeys: &mut DurableAdminPasskeys,
    roles: &mut DurableIdentityDirectory,
    totp: &mut DurableAdminTotp,
) -> Result<String, Failure> {
    let NewAdmin {
        name: admin,
        role,
        days,
        ..
    } = new;
    let id = AdminId(admin.to_string());
    let scope = new.scopes.join(",");
    let passkey = Keystore::generate(admin, PASSKEY_SIG_ALG, &mut OsRng)
        .map_err(|e| Failure::Run(format!("cannot generate the passkey: {e}")))?;
    let secret = fresh_totp_secret();
    let enrolment_uri = secret.provisioning_uri(TOTP_ISSUER, admin);
    let now = now_secs();

    // Audit first: a grant the ledger cannot record does not happen.
    record_admin_event(
        state,
        wrap,
        "GRANT administrator",
        &format!("admin:{admin}:{role}:{scope}"),
    )?;
    passkey
        .write(
            new.keystore,
            &RootWrap::Passphrase(&new.passphrase),
            &mut OsRng,
        )
        .map_err(|e| Failure::Run(format!("cannot write {}: {e}", new.keystore.display())))?;
    passkeys
        .register(
            id.clone(),
            RegisteredPasskey {
                credential_id: admin.to_string(),
                public_key: passkey.verifying_key.clone(),
            },
        )
        .map_err(|e| Failure::Run(format!("cannot register the passkey: {e}")))?;
    for subsystem in &new.scopes {
        roles
            .bind(RoleBinding {
                admin: id.clone(),
                role: role.to_string(),
                scope: ResourceScope::all(*subsystem),
                not_before: now,
                not_after: now.saturating_add(days * 86_400),
                granted_by: None,
            })
            .map_err(|e| Failure::Run(format!("cannot bind the role: {e}")))?;
    }
    totp.enrol(admin, secret).map_err(|e| {
        Failure::Run(format!(
            "cannot record the one-time-code secret: {e}; run `mg-admin admin totp-reset` \
             for '{admin}'"
        ))
    })?;

    Ok(format!(
        "'{admin}' is an administrator: {role} in scope {scope} for {days} day(s)\n\
         passkey: {} — this file is their credential. Keep it with them, never in the \
         state directory, and never copy it to anyone else.\n{}",
        new.keystore.display(),
        totp_message(&enrolment_uri)
    ))
}

// ---- admin totp-reset (offline) --------------------------------------------------------

/// `admin totp-reset`: give an administrator who lost their authenticator a new TOTP
/// secret, printed once. The old secret stops working; codes already accepted stay
/// spent. [VLD-ANB-MIDGARD-0008]
pub(crate) fn admin_totp_reset(o: &Options) -> Result<String, Failure> {
    let state = StateDir::new(o.require("state-dir")?);
    let admin = o.require("admin")?;

    let passphrase = passphrase(o)?;
    let wrap = RootWrap::Passphrase(&passphrase);

    let _lock = StateLock::acquire(&state, "mg-admin admin totp-reset").map_err(Failure::Run)?;
    refuse_when_sealed(
        &state,
        &wrap,
        "resetting an administrator's second factor",
        "it is not reset once the enclosure is sealed",
    )?;
    let idp = Keystore::read(&state.idp_keystore(), &wrap).map_err(|e| {
        Failure::Run(format!(
            "cannot open the issuer keystore (has `mg-admin init` been run?): {e}"
        ))
    })?;
    let sealer = || Box::new(KmsSealer::new(Kms::new(fips_provider(), idp.trust_root())));
    let passkeys = DurableAdminPasskeys::open(state.admin_passkeys(), sealer(), fips_provider())
        .map_err(|e| Failure::Run(format!("administrator passkeys do not open: {e}")))?;
    if !passkeys.is_registered(&AdminId(admin.to_string())) {
        return Err(Failure::Run(format!(
            "'{admin}' is not an administrator; `mg-admin admin add` makes one"
        )));
    }
    let mut totp = open_totp(&state, sealer())?;
    let secret = fresh_totp_secret();
    let enrolment_uri = secret.provisioning_uri(TOTP_ISSUER, admin);

    // Audit first: a reset the ledger cannot record does not happen.
    record_admin_event(
        &state,
        &wrap,
        "ROTATE administrator totp",
        &format!("admin:{admin}"),
    )?;
    totp.enrol(admin, secret)
        .map_err(|e| Failure::Run(format!("cannot record the one-time-code secret: {e}")))?;
    Ok(format!(
        "'{admin}' has a new one-time-code secret; the old one no longer works\n{}",
        totp_message(&enrolment_uri)
    ))
}

/// The administrators' TOTP journal in `state`, sealed by `sealer`.
fn open_totp(
    state: &StateDir,
    sealer: Box<dyn audit_writer::Sealer>,
) -> Result<DurableAdminTotp, Failure> {
    DurableAdminTotp::open(state.admin_totp(), sealer).map_err(|e| {
        Failure::Run(format!(
            "administrator one-time-code secrets do not open: {e}"
        ))
    })
}

fn fresh_totp_secret() -> TotpSecret {
    let mut secret = vec![0u8; TOTP_SECRET_LEN];
    OsRng.fill(&mut secret);
    TotpSecret::new(secret)
}

/// What an administrator is told about their new TOTP secret: `user add`'s wording.
fn totp_message(uri: &str) -> String {
    format!(
        "TOTP second factor — add this to the administrator's authenticator app, then \
         discard it; it is not shown again. Every enrol command needs a code from it:\n  {uri}"
    )
}

// ---- enrol request | approve | reject | list (online) ----------------------------------

/// An administrator ready to sign: who they are, their passkey, whether opening it
/// verified them locally, and the one-time code they gave.
struct Signer {
    admin: String,
    device: SoftwareAdminAuthenticator,
    user_verified: bool,
    totp: String,
}

/// The administrator named by `--admin`, their passkey from `--keystore` and their
/// one-time code, all gathered before anything is sent to the gateway.
fn device(o: &Options) -> Result<Signer, Failure> {
    let admin = o.require("admin")?.to_string();
    let path = o.require("keystore")?;
    let passkey_passphrase = passphrase_or_default(o, PASSKEY_PASSPHRASE)?;
    let keystore = Keystore::read(Path::new(path), &RootWrap::Passphrase(&passkey_passphrase))
        .map_err(|e| Failure::Run(format!("cannot open the passkey keystore {path}: {e}")))?;
    let credential_id = keystore.key_id.clone();
    let verifying_key = keystore.verifying_key.clone();
    let alg = keystore.alg;
    let root = keystore
        .into_signing_root()
        .map_err(|e| Failure::Run(format!("cannot unseal the passkey: {e}")))?;
    let signing_key = SigningKey::new(
        alg,
        SecretBytes::new(root.expose_signing_key().expose().to_vec()),
    );
    let device = SoftwareAdminAuthenticator::from_key(
        &fips_provider(),
        &credential_id,
        verifying_key,
        signing_key,
    )
    .map_err(|e| Failure::Run(format!("{path} does not hold a usable passkey: {e}")))?;
    let totp = one_time_code(o, &admin)?;
    Ok(Signer {
        admin,
        device,
        user_verified: PASSKEY_OPENS_UNDER_A_PASSPHRASE,
        totp,
    })
}

/// The administrator's one-time code: `--totp`, else a line from standard input (with
/// a prompt when that is a terminal). Six digits, or a usage error before the gateway
/// is contacted. [VLD-ANB-MIDGARD-0008]
fn one_time_code(o: &Options, admin: &str) -> Result<String, Failure> {
    let code = match o.get("totp") {
        Some(code) => code.to_string(),
        None => {
            let stdin = std::io::stdin();
            if stdin.is_terminal() {
                eprint!("one-time code for '{admin}': ");
                let _ = std::io::stderr().flush();
            }
            let mut line = String::new();
            stdin
                .lock()
                .read_line(&mut line)
                .map_err(|e| Failure::Run(format!("cannot read the one-time code: {e}")))?;
            line.trim().to_string()
        }
    };
    // Authenticator apps show the code as `123 456`.
    let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    if code.len() != TOTP_DIGITS || !code.chars().all(|c| c.is_ascii_digit()) {
        return Err(Failure::Usage(format!(
            "a {TOTP_DIGITS}-digit one-time code from the administrator's authenticator app \
             is required: give --totp <code> or type it when asked"
        )));
    }
    Ok(code)
}

/// A fresh challenge from `gateway`, issued to `signer`'s administrator for `purpose`
/// (`request`, `approve`, `reject` or `list`, or `grant`, `grant-approve`,
/// `grant-reject` or `grant-list`, or one of the `break-glass` or `user` ones) and answered by `signer`: the fields every
/// administration request starts with, the one-time code among them. The gateway binds
/// the challenge to the administrator named and to that one operation, and the passkey
/// signs the purpose with the nonce, so the answer serves nothing else.
/// [VLD-ANB-MIDGARD-0020]
fn signed(
    gateway: &str,
    signer: &Signer,
    purpose: &str,
) -> Result<Vec<(&'static str, Json)>, Failure> {
    let request = Json::obj(vec![
        ("admin", Json::s(&signer.admin)),
        ("purpose", Json::s(purpose)),
    ])
    .encode();
    let reply = post_json(gateway, "/api/v1/admin/challenge", &request)?;
    let challenge = reply
        .str_field("challenge")
        .ok_or_else(|| Failure::Run("the gateway sent no challenge".into()))?;
    let nonce: [u8; 32] = unhex(challenge)
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| Failure::Run("the gateway sent a malformed challenge".into()))?;
    // The flag is signed with the nonce, and says only what opening the passkey proved.
    let assertion = signer
        .device
        .authenticate(
            &fips_provider(),
            &AdminChallenge::new(nonce).for_purpose(purpose),
            signer.user_verified,
        )
        .map_err(|e| Failure::Run(format!("the passkey could not sign the challenge: {e}")))?;
    Ok(vec![
        ("admin", Json::s(&signer.admin)),
        ("challenge", Json::s(challenge)),
        (
            "assertion",
            Json::obj(vec![
                ("credentialId", Json::s(&assertion.credential_id)),
                ("userVerified", Json::Bool(assertion.user_verified)),
                (
                    "signature",
                    Json::s(&hex_of(assertion.signature.as_bytes())),
                ),
            ]),
        ),
        ("totp", Json::s(&signer.totp)),
    ])
}

fn strings(values: &[String]) -> Json {
    Json::Arr(values.iter().map(|v| Json::s(v)).collect())
}

pub(crate) fn enrol_request(o: &Options) -> Result<String, Failure> {
    let gateway = o.require("gateway")?;
    let subject = o.require("subject")?;
    let roles = list(o.require("roles")?);
    let purposes = list(o.require("purposes")?);
    if roles.is_empty() || purposes.is_empty() {
        return Err(Failure::Usage(
            "--roles and --purposes each need at least one value".into(),
        ));
    }
    let compartments = o.get("compartments").map(list).unwrap_or_default();
    let clearance = o.require("clearance")?;
    let justification = o.require("justification")?;
    let signer = device(o)?;

    // Who the principal is and what they may do; how they authenticate is set by the
    // gateway at approval and by the principal at activation.
    let principal = vec![
        ("subject", Json::s(subject)),
        ("roles", strings(&roles)),
        ("clearance", Json::s(clearance)),
        ("compartments", strings(&compartments)),
        ("purposes", strings(&purposes)),
    ];

    let mut body = signed(gateway, &signer, "request")?;
    body.push(("justification", Json::s(justification)));
    body.push(("principal", Json::obj(principal)));
    let reply = post_json(
        gateway,
        "/api/v1/admin/enrolments",
        &Json::obj(body).encode(),
    )?;

    let id = reply.str_field("id").unwrap_or_default();
    Ok(format!(
        "enrolment {id} of '{subject}' is waiting for a second administrator to approve it"
    ))
}

pub(crate) fn enrol_approve(o: &Options) -> Result<String, Failure> {
    let gateway = o.require("gateway")?;
    let id = o.require("id")?;
    let subject = o.require("subject")?;
    let signer = device(o)?;
    let mut body = signed(gateway, &signer, "approve")?;
    body.push(("id", Json::s(id)));
    body.push(("subject", Json::s(subject)));
    let reply = post_json(
        gateway,
        "/api/v1/admin/enrolments/approve",
        &Json::obj(body).encode(),
    )?;
    let code = reply
        .str_field("activationCode")
        .ok_or_else(|| Failure::Run("the gateway sent no activation code".into()))?;
    let expires = match reply.get("activationExpiresAt") {
        Some(Json::Int(at)) => format!(" (unix time {at})"),
        _ => String::new(),
    };
    Ok(format!(
        "approved {id}: '{}' is enrolled and must activate before logging in\n\
         activation code — hand it to '{subject}' yourself, out of band, then discard it; \
         it is shown once, works once and expires in 72 hours{expires}:\n  {code}\n\
         '{subject}' activates with POST /api/v1/activate \
         {{\"username\",\"activationCode\",\"password\"}} and receives their TOTP second \
         factor there.",
        reply.str_field("enrolled").unwrap_or_default()
    ))
}

pub(crate) fn enrol_reject(o: &Options) -> Result<String, Failure> {
    let gateway = o.require("gateway")?;
    let id = o.require("id")?;
    let reason = o.require("reason")?;
    let signer = device(o)?;
    let mut body = signed(gateway, &signer, "reject")?;
    body.push(("id", Json::s(id)));
    body.push(("reason", Json::s(reason)));
    let reply = post_json(
        gateway,
        "/api/v1/admin/enrolments/reject",
        &Json::obj(body).encode(),
    )?;
    Ok(format!(
        "rejected {id}: the enrolment of '{}' is discarded",
        reply.str_field("rejected").unwrap_or_default()
    ))
}

pub(crate) fn enrol_list(o: &Options) -> Result<String, Failure> {
    let gateway = o.require("gateway")?;
    let signer = device(o)?;
    let body = signed(gateway, &signer, "list")?;
    let reply = post_json(
        gateway,
        "/api/v1/admin/enrolments/list",
        &Json::obj(body).encode(),
    )?;
    let rows = match reply.get("enrolments") {
        Some(Json::Arr(rows)) => rows.as_slice(),
        _ => &[],
    };
    let mut message = format!("{} enrolment(s) waiting for approval", rows.len());
    for row in rows {
        let field = |key: &str| row.str_field(key).unwrap_or_default().to_string();
        let names = |key: &str| joined(row, key);
        let _ = write!(
            message,
            "\n  {}  subject={}  roles={}  clearance={}  compartments={}  purposes={}  \
             mfa={}  requested-by={}  justification={:?}  state={}",
            field("id"),
            field("subject"),
            names("roles"),
            field("clearance"),
            names("compartments"),
            names("purposes"),
            field("mfa"),
            field("requestedBy"),
            field("justification"),
            field("state"),
        );
    }
    Ok(message)
}

// ---- user remove|reset|list (online) -----------------------------------------------------

/// `user remove`: remove `--subject` at once, saying why. One administrator is enough.
/// [FR-AD-5]
pub(crate) fn user_remove(o: &Options) -> Result<String, Failure> {
    let gateway = o.require("gateway")?;
    let subject = o.require("subject")?;
    let reason = o.require("reason")?;
    let signer = device(o)?;
    let mut body = signed(gateway, &signer, "user-remove")?;
    body.push(("subject", Json::s(subject)));
    body.push(("reason", Json::s(reason)));
    let reply = post_json(
        gateway,
        "/api/v1/admin/users/remove",
        &Json::obj(body).encode(),
    )?;
    let requests = match (reply.get("requestsCancelled"), reply.str_field("warning")) {
        (_, Some(warning)) => format!("warning: {warning}"),
        (Some(Json::Int(n)), _) => format!("{n} waiting approval request(s) of theirs cancelled"),
        _ => String::new(),
    };
    Ok(format!(
        "'{subject}' is removed: they cannot sign in and their sessions have ended\n{requests}\n\
         to enrol '{subject}' again takes two administrators, as for anyone new"
    ))
}

/// `user reset request`: ask that `--subject` be given new credentials. [FR-AD-5]
pub(crate) fn user_reset_request(o: &Options) -> Result<String, Failure> {
    let gateway = o.require("gateway")?;
    let subject = o.require("subject")?;
    let reason = o.require("reason")?;
    let signer = device(o)?;
    let mut body = signed(gateway, &signer, "user-reset")?;
    body.push(("subject", Json::s(subject)));
    body.push(("reason", Json::s(reason)));
    let reply = post_json(
        gateway,
        "/api/v1/admin/users/reset",
        &Json::obj(body).encode(),
    )?;
    Ok(format!(
        "reset {} of '{subject}' is waiting for a second administrator to approve it\n\
         until it is approved or rejected '{subject}' cannot sign in, and their sessions \
         have ended",
        reply.str_field("id").unwrap_or_default()
    ))
}

/// `user reset approve`: a second administrator approves, and is given the new
/// activation code once. [FR-AD-5]
pub(crate) fn user_reset_approve(o: &Options) -> Result<String, Failure> {
    let gateway = o.require("gateway")?;
    let id = o.require("id")?;
    let subject = o.require("subject")?;
    let signer = device(o)?;
    let mut body = signed(gateway, &signer, "user-reset-approve")?;
    body.push(("id", Json::s(id)));
    body.push(("subject", Json::s(subject)));
    let reply = post_json(
        gateway,
        "/api/v1/admin/users/reset/approve",
        &Json::obj(body).encode(),
    )?;
    let code = reply
        .str_field("activationCode")
        .ok_or_else(|| Failure::Run("the gateway sent no activation code".into()))?;
    let microsoft = match reply.get("microsoftRemoved") {
        Some(Json::Bool(true)) => format!(
            "\n '{subject}' no longer signs in with Microsoft: once activated, two \
             administrators may link their account again (microsoft link)"
        ),
        _ => String::new(),
    };
    Ok(format!(
        "approved {id}: the old password and authenticator of '{subject}' no longer work\n\
         activation code — hand it to '{subject}' yourself, out of band, then discard it; \
         it is shown once, works once and expires in 72 hours:\n  {code}\n\
         '{subject}' activates with it as they did the first time, choosing a new password \
         and adding the new code to their authenticator app.{microsoft}"
    ))
}

/// `user reset reject`: refuse a waiting reset, so the old sign-in works again.
/// [FR-AD-5]
pub(crate) fn user_reset_reject(o: &Options) -> Result<String, Failure> {
    let gateway = o.require("gateway")?;
    let id = o.require("id")?;
    let reason = o.require("reason")?;
    let signer = device(o)?;
    let mut body = signed(gateway, &signer, "user-reset-reject")?;
    body.push(("id", Json::s(id)));
    body.push(("reason", Json::s(reason)));
    let reply = post_json(
        gateway,
        "/api/v1/admin/users/reset/reject",
        &Json::obj(body).encode(),
    )?;
    Ok(format!(
        "rejected {id}: '{}' signs in as before, with the password and authenticator they had",
        reply.str_field("rejected").unwrap_or_default()
    ))
}

/// `user list --gateway`: every user of a running enclosure, and the resets waiting.
/// [FR-AD-5]
pub(crate) fn user_list_online(o: &Options) -> Result<String, Failure> {
    let gateway = o.require("gateway")?;
    let signer = device(o)?;
    let body = signed(gateway, &signer, "user-list")?;
    let reply = post_json(
        gateway,
        "/api/v1/admin/users/list",
        &Json::obj(body).encode(),
    )?;
    let rows = match reply.get("users") {
        Some(Json::Arr(rows)) => rows.as_slice(),
        _ => &[],
    };
    let mut message = format!("{} user(s)", rows.len());
    for row in rows {
        let field = |key: &str| row.str_field(key).unwrap_or_default().to_string();
        let _ = write!(
            message,
            "\n  {}  roles={}  clearance={}  compartments={}  purposes={}  state={}",
            field("subject"),
            joined(row, "roles"),
            field("clearance"),
            joined(row, "compartments"),
            joined(row, "purposes"),
            field("state"),
        );
        if let Some(reset) = row.get("reset") {
            let of = |key: &str| reset.str_field(key).unwrap_or_default().to_string();
            let _ = write!(
                message,
                "\n    reset {}  requested-by={}  reason={:?}",
                of("id"),
                of("requestedBy"),
                of("reason"),
            );
        }
    }
    Ok(message)
}

/// The strings listed under `key`, separated by commas.
fn joined(row: &Json, key: &str) -> String {
    match row.get(key) {
        Some(Json::Arr(items)) => items
            .iter()
            .filter_map(|item| match item {
                Json::Str(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(","),
        _ => String::new(),
    }
}

// ---- grant request|approve|reject|list (online, dual control) -------------------------

/// A grant as the gateway returns it: `<subject> <role> over <subsystem>/<selector>`.
fn grant_line(grant: Option<&Json>) -> String {
    let field = |key: &str| {
        grant
            .and_then(|g| g.str_field(key))
            .unwrap_or_default()
            .to_string()
    };
    let until = match grant.and_then(|g| g.get("notAfter")) {
        Some(Json::Int(at)) => format!(" until unix time {at}"),
        _ => String::new(),
    };
    format!(
        "'{}' {} over {}/{}{until}",
        field("subject"),
        field("role"),
        field("subsystem"),
        field("selector")
    )
}

/// `grant request`: ask that administrator `--subject` be granted `--role` over
/// `--scope` (and `--selector`, default all of it) for `--days` days. The gateway
/// refuses anything beyond what the requester may delegate, and parks the rest for a
/// second administrator. [RF-IAM-5]
pub(crate) fn grant_request(o: &Options) -> Result<String, Failure> {
    let gateway = o.require("gateway")?;
    let days: i64 = o
        .require("days")?
        .parse()
        .map_err(|_| Failure::Usage("--days must be a whole number of days".into()))?;
    let mut grant = vec![
        ("subject", Json::s(o.require("subject")?)),
        ("role", Json::s(o.require("role")?)),
        ("subsystem", Json::s(o.require("scope")?)),
        ("days", Json::Int(days)),
    ];
    if let Some(selector) = o.get("selector") {
        grant.push(("selector", Json::s(selector)));
    }
    let justification = o.require("justification")?;
    let signer = device(o)?;
    let mut body = signed(gateway, &signer, "grant")?;
    body.push(("justification", Json::s(justification)));
    body.push(("grant", Json::obj(grant)));
    let reply = post_json(gateway, "/api/v1/admin/grants", &Json::obj(body).encode())?;
    Ok(format!(
        "grant {} of {} is waiting for a second administrator to approve it",
        reply.str_field("id").unwrap_or_default(),
        grant_line(reply.get("grant"))
    ))
}

/// `grant approve`: approve parked grant `--id`, naming its `--subject`.
pub(crate) fn grant_approve(o: &Options) -> Result<String, Failure> {
    let gateway = o.require("gateway")?;
    let id = o.require("id")?;
    let signer = device(o)?;
    let mut body = signed(gateway, &signer, "grant-approve")?;
    body.push(("id", Json::s(id)));
    body.push(("subject", Json::s(o.require("subject")?)));
    let reply = post_json(
        gateway,
        "/api/v1/admin/grants/approve",
        &Json::obj(body).encode(),
    )?;
    Ok(format!(
        "approved {id}: {} is granted, delegated by '{}'",
        grant_line(reply.get("granted")),
        reply.str_field("grantedBy").unwrap_or_default()
    ))
}

/// `grant reject`: reject parked grant `--id` with a `--reason`.
pub(crate) fn grant_reject(o: &Options) -> Result<String, Failure> {
    let gateway = o.require("gateway")?;
    let id = o.require("id")?;
    let signer = device(o)?;
    let mut body = signed(gateway, &signer, "grant-reject")?;
    body.push(("id", Json::s(id)));
    body.push(("reason", Json::s(o.require("reason")?)));
    post_json(
        gateway,
        "/api/v1/admin/grants/reject",
        &Json::obj(body).encode(),
    )?;
    Ok(format!("rejected {id}: the grant is discarded"))
}

/// `grant list`: the grants waiting for a second administrator.
pub(crate) fn grant_list(o: &Options) -> Result<String, Failure> {
    let gateway = o.require("gateway")?;
    let signer = device(o)?;
    let body = signed(gateway, &signer, "grant-list")?;
    let reply = post_json(
        gateway,
        "/api/v1/admin/grants/list",
        &Json::obj(body).encode(),
    )?;
    let rows = match reply.get("grants") {
        Some(Json::Arr(rows)) => rows.as_slice(),
        _ => &[],
    };
    let mut message = format!("{} grant(s) waiting for approval", rows.len());
    for row in rows {
        let field = |key: &str| row.str_field(key).unwrap_or_default().to_string();
        let _ = write!(
            message,
            "\n  {}  {}  requested-by={}  justification={:?}  state={}",
            field("id"),
            grant_line(row.get("grant")),
            field("requestedBy"),
            field("justification"),
            field("state"),
        );
    }
    Ok(message)
}

// ---- microsoft organisation|person|link|approve|reject|remove|list (online) -----------

/// `microsoft organisation`: ask that people from a Microsoft 365 organisation may sign
/// in, or that its settings change. The secret is read from `--secret-file`, never the
/// command line; left out, an organisation already there keeps its own. [RF-IAM-4]
pub(crate) fn microsoft_organisation(o: &Options) -> Result<String, Failure> {
    let mut organisation = vec![
        ("id", Json::s(o.require("id")?)),
        ("name", Json::s(o.require("name")?)),
        ("tenant", Json::s(o.require("tenant")?)),
        ("client", Json::s(o.require("client")?)),
        ("ceiling", Json::s(o.require("ceiling")?)),
        ("requireMfa", Json::Bool(!o.flag("no-mfa"))),
        ("midgardCode", Json::Bool(o.flag("midgard-code"))),
        ("requests", Json::Bool(!o.flag("no-requests"))),
    ];
    if let Some(path) = o.get("secret-file") {
        let secret = std::fs::read_to_string(path)
            .map_err(|e| Failure::Run(format!("cannot read {path}: {e}")))?;
        organisation.push(("secret", Json::s(secret.trim())));
    }
    if let Some(day) = o.get("secret-expires") {
        let at = day_to_unix(day).ok_or_else(|| {
            Failure::Usage("--secret-expires must be a date like 2027-06-30".into())
        })?;
        organisation.push(("secretExpires", Json::Int(at)));
    }
    microsoft_change(o, ("organisation", Json::obj(organisation)))
}

/// `microsoft person`: ask that whoever is asking under `--asking` be enrolled as the new
/// principal `--subject`.
pub(crate) fn microsoft_person(o: &Options) -> Result<String, Failure> {
    let person = Json::obj(vec![
        ("asking", Json::s(o.require("asking")?)),
        (
            "principal",
            Json::obj(vec![
                ("subject", Json::s(o.require("subject")?)),
                ("roles", strings(&list(o.require("roles")?))),
                ("clearance", Json::s(o.require("clearance")?)),
                (
                    "compartments",
                    strings(&o.get("compartments").map(list).unwrap_or_default()),
                ),
                ("purposes", strings(&list(o.require("purposes")?))),
            ]),
        ),
    ]);
    microsoft_change(o, ("person", person))
}

/// `microsoft link`: ask that whoever is asking under `--asking` sign in as `--subject`,
/// who is already enrolled.
pub(crate) fn microsoft_link(o: &Options) -> Result<String, Failure> {
    let link = Json::obj(vec![
        ("asking", Json::s(o.require("asking")?)),
        ("subject", Json::s(o.require("subject")?)),
    ]);
    microsoft_change(o, ("link", link))
}

fn microsoft_change(o: &Options, change: (&'static str, Json)) -> Result<String, Failure> {
    let fields = vec![
        ("justification", Json::s(o.require("justification")?)),
        change,
    ];
    let reply = administer(o, "microsoft", "/api/v1/admin/microsoft", fields)?;
    Ok(format!(
        "{} is waiting for a second administrator to approve it",
        reply.str_field("id").unwrap_or_default()
    ))
}

/// `microsoft approve`: approve the change `--id`, naming its `--subject`.
pub(crate) fn microsoft_approve(o: &Options) -> Result<String, Failure> {
    let id = o.require("id")?;
    let fields = vec![
        ("id", Json::s(id)),
        ("subject", Json::s(o.require("subject")?)),
    ];
    administer(
        o,
        "microsoft-approve",
        "/api/v1/admin/microsoft/approve",
        fields,
    )?;
    Ok(format!("approved {id}: it is in effect now"))
}

/// `microsoft reject`: reject the change `--id` with a `--reason`.
pub(crate) fn microsoft_reject(o: &Options) -> Result<String, Failure> {
    let id = o.require("id")?;
    let fields = vec![
        ("id", Json::s(id)),
        ("reason", Json::s(o.require("reason")?)),
    ];
    administer(
        o,
        "microsoft-reject",
        "/api/v1/admin/microsoft/reject",
        fields,
    )?;
    Ok(format!("rejected {id}: the change is discarded"))
}

/// `microsoft remove`: take access away, at once, from an `--organisation`, a `--person`
/// or someone `--asking`.
pub(crate) fn microsoft_remove(o: &Options) -> Result<String, Failure> {
    let mut fields = vec![("reason", Json::s(o.require("reason")?))];
    for what in ["organisation", "person", "asking"] {
        if let Some(value) = o.get(what) {
            fields.push((what, Json::s(value)));
        }
    }
    if fields.len() != 2 {
        return Err(Failure::Usage(
            "microsoft remove takes one of --organisation, --person or --asking".into(),
        ));
    }
    let reply = administer(
        o,
        "microsoft-remove",
        "/api/v1/admin/microsoft/remove",
        fields,
    )?;
    Ok(format!(
        "removed {}: any session it gave is over",
        reply.str_field("removed").unwrap_or_default()
    ))
}

/// `microsoft list`: organisations, people, who is asking, and what is waiting.
pub(crate) fn microsoft_list(o: &Options) -> Result<String, Failure> {
    let reply = administer(
        o,
        "microsoft-list",
        "/api/v1/admin/microsoft/list",
        Vec::new(),
    )?;
    let mut message = String::from(match reply.get("served") {
        Some(Json::Bool(true)) => "Microsoft sign-in is served by this gateway",
        _ => "Microsoft sign-in is switched off on this server: no one can use it yet",
    });
    let mut section = |key: &str, title: &str, line: &dyn Fn(&Json) -> String| {
        let rows = match reply.get(key) {
            Some(Json::Arr(rows)) => rows.as_slice(),
            _ => &[],
        };
        let _ = write!(message, "\n{title}: {}", rows.len());
        for row in rows {
            let _ = write!(message, "\n  {}", line(row));
        }
    };
    let field = |row: &Json, key: &str| row.str_field(key).unwrap_or_default().to_string();
    let on = |row: &Json, key: &str| row.get(key) == Some(&Json::Bool(true));
    section("organisations", "organisations", &|r| {
        let expires = match r.get("secretExpires") {
            Some(Json::Int(at)) => format!("  secret-expires={}", unix_to_day(*at)),
            _ => String::new(),
        };
        format!(
            "{}  {:?}  tenant={}  client={}  ceiling={}  mfa-required={}  midgard-code={}  \
             requests={}{expires}",
            field(r, "id"),
            field(r, "name"),
            field(r, "tenant"),
            field(r, "client"),
            field(r, "ceiling"),
            on(r, "requireMfa"),
            on(r, "midgardCode"),
            on(r, "requests"),
        )
    });
    let who = |r: &Json| {
        format!(
            "{:?}  account={}  organisation={}",
            field(r, "name"),
            field(r, "account"),
            field(r, "organisation")
        )
    };
    section("people", "people", &|r| {
        format!("{}  {}", field(r, "subject"), who(r))
    });
    section("asking", "asking for access", &|r| {
        format!("{}  {}", field(r, "id"), who(r))
    });
    section("waiting", "waiting for a second administrator", &|r| {
        let change = r.get("change").map(Json::encode).unwrap_or_default();
        format!(
            "{}  subject={}  requested-by={}  justification={:?}  state={}\n    {change}",
            field(r, "id"),
            field(r, "subject"),
            field(r, "requestedBy"),
            field(r, "justification"),
            field(r, "state"),
        )
    });
    Ok(message)
}

/// Midnight UTC at the start of `YYYY-MM-DD`, as Unix time.
fn day_to_unix(day: &str) -> Option<i64> {
    let mut parts = day.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, d) = (parts.next()??, parts.next()??, parts.next()??);
    if parts.next().is_some() || day.len() != 10 {
        return None;
    }
    // Days from the civil calendar, counting years from March.
    let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + d - 1 - 719_468;
    let at = days * 86_400;
    // A day that is not in the calendar does not come back as itself.
    (at > 0 && unix_to_day(at) == day).then_some(at)
}

/// The UTC day of Unix time `at`, as `YYYY-MM-DD`.
fn unix_to_day(at: i64) -> String {
    let z = at.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (
        doy - (153 * mp + 2) / 5 + 1,
        if mp < 10 { mp + 3 } else { mp - 9 },
    );
    format!("{:04}-{m:02}-{d:02}", yoe + era * 400 + i64::from(m <= 2))
}

// ---- break-glass request|approve|close|review|acknowledge|list (online) ---------------

/// Send `fields` to `path` under a fresh proof for `purpose` from `--admin`.
fn administer(
    o: &Options,
    purpose: &str,
    path: &str,
    fields: Vec<(&'static str, Json)>,
) -> Result<Json, Failure> {
    let gateway = o.require("gateway")?;
    let signer = device(o)?;
    let mut body = signed(gateway, &signer, purpose)?;
    body.extend(fields);
    post_json(gateway, path, &Json::obj(body).encode())
}

fn unix(row: &Json, key: &str) -> String {
    match row.get(key) {
        Some(Json::Int(at)) => at.to_string(),
        _ => String::new(),
    }
}

/// `break-glass request`: ask for a window of `--minutes` in which `--admin` may enrol
/// principals. It opens when a Security-Officer approves it. [RF-AD-2]
pub(crate) fn breakglass_request(o: &Options) -> Result<String, Failure> {
    let minutes: i64 = o
        .require("minutes")?
        .parse()
        .map_err(|_| Failure::Usage("--minutes must be a whole number of minutes".into()))?;
    let admin = o.require("admin")?;
    let fields = vec![
        ("justification", Json::s(o.require("justification")?)),
        ("minutes", Json::Int(minutes)),
    ];
    let reply = administer(o, "break-glass", "/api/v1/admin/breakglass", fields)?;
    let id = reply.str_field("id").unwrap_or_default();
    Ok(format!(
        "break-glass window {id} for '{admin}', {minutes} minute(s), is waiting for a \
         Security-Officer: mg-admin break-glass approve --id {id} --holder {admin}. \
         It lapses in 15 minutes, or if the gateway restarts."
    ))
}

/// `break-glass approve`: open window `--id`, naming its `--holder`.
pub(crate) fn breakglass_approve(o: &Options) -> Result<String, Failure> {
    let (id, holder) = (o.require("id")?, o.require("holder")?);
    let fields = vec![("id", Json::s(id)), ("holder", Json::s(holder))];
    let path = "/api/v1/admin/breakglass/approve";
    let reply = administer(o, "break-glass-approve", path, fields)?;
    Ok(format!(
        "opened {id}: until unix time {}, '{holder}' may enrol principals, and you may \
         approve what they request. It must be reviewed when it ends.",
        unix(&reply, "endsAt")
    ))
}

/// `break-glass close`: end window `--id` before its time.
pub(crate) fn breakglass_close(o: &Options) -> Result<String, Failure> {
    let id = o.require("id")?;
    let path = "/api/v1/admin/breakglass/close";
    administer(o, "break-glass-close", path, vec![("id", Json::s(id))])?;
    Ok(format!("closed {id}: it is waiting to be reviewed"))
}

/// `break-glass review`: record what a reviewer concluded about window `--id`.
pub(crate) fn breakglass_review(o: &Options) -> Result<String, Failure> {
    let id = o.require("id")?;
    let fields = vec![("id", Json::s(id)), ("note", Json::s(o.require("note")?))];
    let path = "/api/v1/admin/breakglass/review";
    administer(o, "break-glass-review", path, fields)?;
    Ok(format!("reviewed {id}"))
}

/// `break-glass acknowledge`: record that a person has seen alert `--id`.
pub(crate) fn breakglass_acknowledge(o: &Options) -> Result<String, Failure> {
    let id = o.require("id")?;
    let path = "/api/v1/admin/breakglass/acknowledge";
    let fields = vec![("id", Json::s(id))];
    administer(o, "break-glass-acknowledge", path, fields)?;
    Ok(format!("acknowledged {id}; it stays in the list"))
}

/// `break-glass list`: requests waiting, windows and alerts.
pub(crate) fn breakglass_list(o: &Options) -> Result<String, Failure> {
    let path = "/api/v1/admin/breakglass/list";
    let reply = administer(o, "break-glass-list", path, Vec::new())?;
    let rows = |key: &str| match reply.get(key) {
        Some(Json::Arr(rows)) => rows.clone(),
        _ => Vec::new(),
    };
    let (pending, windows, alerts) = (rows("pending"), rows("windows"), rows("alerts"));
    let in_state = |state: &str| {
        windows
            .iter()
            .filter(|w| w.str_field("state") == Some(state))
            .count()
    };
    let unseen = alerts
        .iter()
        .filter(|a| a.str_field("acknowledgedBy").is_none())
        .count();
    let mut message = format!(
        "{} request(s) waiting, {} window(s) open, {} to review, {unseen} alert(s) not \
         acknowledged",
        pending.len(),
        in_state("open"),
        in_state("review-due"),
    );
    let field = |row: &Json, key: &str| row.str_field(key).unwrap_or("-").to_string();
    for row in &pending {
        let _ = write!(
            message,
            "\n  request  {}  holder={}  minutes={}  justification={:?}",
            field(row, "id"),
            field(row, "holder"),
            unix(row, "minutes"),
            field(row, "justification"),
        );
    }
    for row in &windows {
        let _ = write!(
            message,
            "\n  window  {}  state={}  holder={}  approved-by={}  opened={}  ends={}  \
             justification={:?}  reviewed-by={}",
            field(row, "id"),
            field(row, "state"),
            field(row, "holder"),
            field(row, "approvedBy"),
            unix(row, "openedAt"),
            unix(row, "endsAt"),
            field(row, "justification"),
            field(row, "reviewedBy"),
        );
    }
    for row in &alerts {
        let _ = write!(
            message,
            "\n  alert  {}  {}  window={}  holder={}  at={}  acknowledged-by={}",
            field(row, "id"),
            field(row, "kind"),
            field(row, "window"),
            field(row, "holder"),
            unix(row, "at"),
            field(row, "acknowledgedBy"),
        );
    }
    Ok(message)
}

#[cfg(test)]
mod day_tests {
    use super::{day_to_unix, unix_to_day};

    #[test]
    fn a_day_is_the_day_it_says() {
        assert_eq!(day_to_unix("2027-06-30"), Some(1_814_313_600));
        assert_eq!(day_to_unix("2028-02-29"), Some(1_835_395_200));
        assert_eq!(unix_to_day(1_835_395_200 + 86_399), "2028-02-29");
        for bad in [
            "2027-02-29",
            "2027-13-01",
            "2027-6-30",
            "30-06-2027",
            "",
            "2027-06-30-1",
        ] {
            assert_eq!(day_to_unix(bad), None, "{bad}");
        }
    }
}
