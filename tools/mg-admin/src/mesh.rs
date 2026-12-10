//! Workload identities for the service mesh. [NFR-SEC-1] [RC-35]
//!
//! `mesh issue` gives a service what it needs to join the mesh: its own identity key and
//! a separate audit-signing key, each in a sealed keystore, and a certificate for its
//! roles signed by the enclosure's issuer — plus the mesh trust anchor every service
//! verifies its peers against, and the current signed revocation list. The keys never
//! leave the output directory, which belongs to that service alone.
//!
//! Certificates expire: the validity window (`--days`, default 30) and the clearance the
//! service may be authorised at (`--clearance`, default open) are signed into the
//! certificate. `--purposes` binds the purposes the service may open channels for, so a
//! channel it declares for any other is refused (a version 3 certificate); without it
//! the certificate binds none and is written as version 2, as before.
//! [VLD-ANB-MIDGARD-0063] `mesh renew` reissues a service with a fresh key before expiry and is
//! meant to run on a timer; `--within` makes it a no-op until the certificate is that
//! close to expiring. [MG-SEC-02] [MG-SEC-04]
//!
//! `mesh revoke` adds a certificate to the enclosure's revocation list, signs the next
//! version of it, and writes it as `mesh.crl` into each service directory given. A
//! running service picks a newer list up within seconds, without a restart. The list's
//! master copy lives in the state directory's `trust/` and only ever moves forward.
//! [MG-SEC-03]
//!
//! Every list is current for [`pq_mtls::DEFAULT_CRL_LIFETIME_SECS`] (seven days) and a
//! service refuses every peer once its list is past that time, so a withheld list stops
//! the mesh instead of keeping a revoked certificate alive. `mesh refresh-crl` re-signs
//! the list as its next version and writes it into each service directory; it runs
//! daily from a timer, and every other `mesh` command re-signs a list more than a day
//! old (and one in the first format, which has no next-update time). (AMN-CRY-017)
//!
//! `mesh upgrade` brings a service issued before certificates carried terms up to date
//! in place: it certifies the identity key the service already holds, and rewrites the
//! trust anchor and revocation list in their current formats. It never touches the
//! keystores — the audit keystore signs the service's ledger and seals its state, so a
//! new one would lock the service out of both. A service that is already current is
//! left alone, apart from a missing revocation list, which is written. [MG-SEC-02]
//! A certificate is current only if it also grants what the upgrade asks for, so
//! `--roles`, `--clearance` or `--purposes` that differ from it reissue it. A flag left
//! out asks for what the service's certificate already grants: an upgrade never drops
//! a purpose binding or lowers a clearance unless told to (`--no-purposes`,
//! `--clearance`). [VLD-ANB-MIDGARD-0063]
//!
//! The issuer keystore opens under the keystore passphrase; the service's own
//! keystores are written (and, for `upgrade`, read) under `--identity-passphrase-file`,
//! which defaults to it. The service directory is created owner-only (0700).
//! [VLD-ANB-MIDGARD-0007]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use attest::keystore::create_private_dir;
use attest::{Keystore, RootWrap};
use http_gateway::enclosure::level_of;
use http_gateway::state_dir::{StateDir, StateLock, IDP_KEY_ID};
use iam::{Idp, IDP_SIG_ALG};
use policy::{Compartment, Purpose, Role};
use pq_mtls::{
    cert_fingerprint, decode_anchor, decode_cert, decode_crl, encode_anchor, encode_cert,
    encode_crl, CertTerms, Posture, RevocationList, ServiceId, WorkloadIdentity,
    DEFAULT_CRL_LIFETIME_SECS,
};
use pqc_agility::{OsRng, Rng};

use crate::{list, passphrase, passphrase_or_default, record_admin_event, Failure, Options};
use service_runtime::{audit_pin_file, first_start_marker};

/// The option naming the passphrase for a service's own keystores.
const IDENTITY_PASSPHRASE: &str = "identity-passphrase-file";

/// Default certificate lifetime in days. [MG-SEC-02]
pub(crate) const DEFAULT_DAYS: u64 = 30;
/// Longest certificate lifetime `--days` accepts.
const MAX_DAYS: u64 = 365;
const DAY: u64 = 86_400;

/// The revocation list file name, in the state directory's `trust/` and in each
/// service's identity directory.
const CRL_FILE: &str = "mesh.crl";

/// A master list older than this is re-signed by the next `mesh` command that reads it.
/// (AMN-CRY-017)
const CRL_REFRESH_AFTER: u64 = DAY;

/// The file a service's identity keystore is written to.
pub(crate) fn identity_keystore(out: &Path, service: &str) -> std::path::PathBuf {
    out.join(format!("{service}.keystore"))
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The passphrase a new service identity is wrapped under: `--identity-passphrase-file`,
/// required and a strong passphrase; the state directory's own is warned about, since
/// it would put the service's keys and the issuer's under one secret. (AMN-CRY-035)
/// (AMN-CRY-036)
fn identity_passphrase_for_issue(
    o: &Options,
    state_passphrase: &pqc_agility::SecretBytes,
) -> Result<pqc_agility::SecretBytes, Failure> {
    let path = o.get(IDENTITY_PASSPHRASE).ok_or_else(|| {
        Failure::Usage(format!(
            "mesh issue needs --{IDENTITY_PASSPHRASE}: a service's keystores are wrapped under \
             a passphrase of their own, not the state directory's"
        ))
    })?;
    let identity = attest::rewrap::new_passphrase_from_file(Path::new(path))
        .map_err(|e| Failure::Run(e.to_string()))?;
    if pqc_agility::ct_eq(identity.expose(), state_passphrase.expose()) {
        eprintln!(
            "mg-admin: WARNING — --{IDENTITY_PASSPHRASE} holds the state directory's passphrase; \
             whoever holds the service's passphrase can then open the issuer's keystore too. \
             Give each service a passphrase of its own."
        );
    }
    Ok(identity)
}

/// The enclosure issuer, unsealed from the state directory.
fn issuer(state: &StateDir, wrap: &RootWrap) -> Result<Idp, Failure> {
    let issuer = Keystore::read(&state.idp_keystore(), wrap).map_err(|e| {
        Failure::Run(format!(
            "cannot open the issuer keystore (has `mg-admin init` been run?): {e}"
        ))
    })?;
    let issuer_vk = issuer.verifying_key.clone();
    let root = issuer
        .into_signing_root()
        .map_err(|e| Failure::Run(format!("cannot unseal the issuer key: {e}")))?;
    let issuer_sk = root.into_signing_key();
    Idp::from_key(IDP_KEY_ID, issuer_vk, issuer_sk)
        .map_err(|e| Failure::Run(format!("the issuer keystore is not usable: {e}")))
}

fn check_service_name(service: &str) -> Result<(), Failure> {
    if service
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        Ok(())
    } else {
        Err(Failure::Usage(format!(
            "--service may contain only letters, digits, _ and -, not '{service}'"
        )))
    }
}

/// `--days`, defaulting to [`DEFAULT_DAYS`].
fn lifetime_days(o: &Options) -> Result<u64, Failure> {
    let days = match o.get("days") {
        None => DEFAULT_DAYS,
        Some(d) => d
            .parse::<u64>()
            .map_err(|_| Failure::Usage(format!("--days must be a whole number, not '{d}'")))?,
    };
    if days == 0 || days > MAX_DAYS {
        return Err(Failure::Usage(format!(
            "--days must be between 1 and {MAX_DAYS}"
        )));
    }
    Ok(days)
}

/// `--clearance` (a band, default open) and `--compartments`: what the certificate
/// grants. [MG-SEC-04]
fn granted_clearance(o: &Options) -> Result<Posture, Failure> {
    let band = o.get("clearance").unwrap_or("open");
    let level = level_of(band).ok_or_else(|| {
        Failure::Usage(format!(
            "--clearance must be open, internal, restricted or confidential, not '{band}'"
        ))
    })?;
    let compartments: BTreeSet<Compartment> = o
        .get("compartments")
        .map(list)
        .unwrap_or_default()
        .into_iter()
        .map(Compartment)
        .collect();
    Ok(Posture {
        level,
        compartments,
    })
}

/// `--purposes`: the purposes the certificate binds, or `None` if not given (the
/// certificate binds none). [VLD-ANB-MIDGARD-0063]
fn bound_purposes(o: &Options) -> Result<Option<BTreeSet<Purpose>>, Failure> {
    let Some(given) = o.get("purposes") else {
        return Ok(None);
    };
    let purposes: BTreeSet<Purpose> = list(given).into_iter().map(Purpose).collect();
    if purposes.is_empty() {
        return Err(Failure::Usage(
            "--purposes needs at least one purpose".into(),
        ));
    }
    Ok(Some(purposes))
}

/// How a summary names what a certificate grants: its clearance and purposes.
fn describe_grant(clearance: &Posture, purposes: &Option<BTreeSet<Purpose>>) -> String {
    let band = http_gateway::enclosure::band(clearance.level);
    let compartments: Vec<&str> = clearance
        .compartments
        .iter()
        .map(|c| c.0.as_str())
        .collect();
    let clearance = if compartments.is_empty() {
        band.to_string()
    } else {
        format!("{band}:{}", compartments.join(","))
    };
    let purposes = match purposes {
        None => "any (none bound)".to_string(),
        Some(p) => p.iter().map(|p| p.0.as_str()).collect::<Vec<_>>().join(","),
    };
    format!("clearance {clearance}, purposes {purposes}")
}

fn random_serial() -> u64 {
    let mut b = [0u8; 8];
    OsRng.fill(&mut b);
    u64::from_le_bytes(b) >> 1
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), Failure> {
    std::fs::write(path, bytes)
        .map_err(|e| Failure::Run(format!("cannot write {}: {e}", path.display())))
}

/// Write `bytes` to `path` by way of a temporary file and a rename, so a reader never
/// sees half a file.
fn replace(path: &Path, bytes: &[u8]) -> Result<(), Failure> {
    let tmp = path.with_extension("tmp");
    write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
        .map_err(|e| Failure::Run(format!("cannot replace {}: {e}", path.display())))
}

fn master_crl_path(state: &StateDir) -> PathBuf {
    state.trust().join(CRL_FILE)
}

/// Sign `revoked` as list `version`, current for [`DEFAULT_CRL_LIFETIME_SECS`] from
/// now. (AMN-CRY-017)
fn sign_crl_now(
    idp: &Idp,
    version: u64,
    revoked: BTreeSet<[u8; 32]>,
) -> Result<RevocationList, Failure> {
    let now = now_secs();
    idp.sign_crl(version, now, now + DEFAULT_CRL_LIFETIME_SECS, revoked)
        .map_err(|e| Failure::Run(format!("cannot sign the revocation list: {e}")))
}

/// The enclosure's current signed revocation list: the master copy, verified against
/// the issuer, or a signed, empty version 1 if none has been issued yet. A master copy
/// more than [`CRL_REFRESH_AFTER`] old, stale, or in the first format is re-signed as
/// its next version first (and so is any copy when `force`), so whatever a command
/// writes out is current for days. (AMN-CRY-017)
fn current_crl(state: &StateDir, idp: &Idp) -> Result<RevocationList, Failure> {
    current_crl_refreshed(state, idp, false)
}

fn current_crl_refreshed(
    state: &StateDir,
    idp: &Idp,
    force: bool,
) -> Result<RevocationList, Failure> {
    let path = master_crl_path(state);
    if !path.exists() {
        let first = sign_crl_now(idp, 1, BTreeSet::new())?;
        std::fs::create_dir_all(state.trust())
            .map_err(|e| Failure::Run(format!("cannot create {}: {e}", state.trust().display())))?;
        replace(&path, &encode_crl(&first))?;
        return Ok(first);
    }
    let bytes = std::fs::read(&path)
        .map_err(|e| Failure::Run(format!("cannot read {}: {e}", path.display())))?;
    let crl = decode_crl(&bytes)
        .map_err(|e| Failure::Run(format!("{} is not a revocation list: {e}", path.display())))?;
    crl.verify(&idp.trust_anchor(), idp.provider())
        .map_err(|e| {
            Failure::Run(format!(
                "{} is not signed by this enclosure's issuer: {e}",
                path.display()
            ))
        })?;
    let now = now_secs();
    if force || crl.is_stale_at(now) || crl.age_at(now) >= CRL_REFRESH_AFTER {
        let next = sign_crl_now(idp, crl.version + 1, crl.revoked)?;
        replace(&path, &encode_crl(&next))?;
        return Ok(next);
    }
    Ok(crl)
}

/// Certify a fresh identity key for `service`.
fn certify_service(
    idp: &Idp,
    service: &str,
    roles: &BTreeSet<Role>,
    identity_key: &Keystore,
    days: u64,
    clearance: Posture,
    purposes: Option<BTreeSet<Purpose>>,
) -> Result<pq_mtls::IdentityCert, Failure> {
    let now = now_secs();
    // A minute of slack for clocks that run slightly behind this one.
    let mut terms = CertTerms::new(random_serial(), now - 60, now + days * DAY, clearance);
    if let Some(purposes) = purposes {
        terms = terms.with_purposes(purposes);
    }
    idp.certify(
        &WorkloadIdentity {
            id: ServiceId(service.to_string()),
            roles: roles.clone(),
            sig_alg: IDP_SIG_ALG,
            verifying_key: identity_key.verifying_key.clone(),
        },
        terms,
    )
    .map_err(|e| Failure::Run(format!("cannot certify the service: {e:?}")))
}

pub(crate) fn mesh_issue(o: &Options) -> Result<String, Failure> {
    let state = StateDir::new(o.require("state-dir")?);
    let service = o.require("service")?;
    check_service_name(service)?;
    let roles: BTreeSet<Role> = list(o.require("roles")?).into_iter().map(Role).collect();
    if roles.is_empty() {
        return Err(Failure::Usage("--roles needs at least one role".into()));
    }
    let days = lifetime_days(o)?;
    let clearance = granted_clearance(o)?;
    let purposes = bound_purposes(o)?;
    let out = Path::new(o.require("out")?);
    let key_path = identity_keystore(out, service);
    let audit_path = out.join(format!("{service}.audit.keystore"));
    let cert_path = out.join(format!("{service}.cert"));
    let anchor_path = out.join("mesh.anchor");
    let crl_path = out.join(CRL_FILE);
    for path in [&key_path, &audit_path, &cert_path] {
        if path.exists() {
            return Err(Failure::Run(format!(
                "{} exists; mesh issue never overwrites a service's identity",
                path.display()
            )));
        }
    }

    let passphrase = passphrase(o)?;
    let wrap = RootWrap::Passphrase(&passphrase);
    // A service's keystores are another trust domain than the enclosure's: issuing one
    // needs a passphrase named explicitly, and strong. (AMN-CRY-035)
    let identity_passphrase = identity_passphrase_for_issue(o, &passphrase)?;
    let identity_wrap = RootWrap::Passphrase(&identity_passphrase);

    let _lock = StateLock::acquire(&state, "mg-admin mesh issue").map_err(Failure::Run)?;
    let idp = issuer(&state, &wrap)?;
    let crl = current_crl(&state, &idp)?;

    let identity_key = Keystore::generate(service, IDP_SIG_ALG, &mut OsRng)
        .map_err(|e| Failure::Run(format!("cannot generate the identity key: {e}")))?;
    let audit_key = Keystore::generate(&format!("{service}-audit"), IDP_SIG_ALG, &mut OsRng)
        .map_err(|e| Failure::Run(format!("cannot generate the audit key: {e}")))?;
    let grant = describe_grant(&clearance, &purposes);
    let cert = certify_service(
        &idp,
        service,
        &roles,
        &identity_key,
        days,
        clearance,
        purposes,
    )?;
    let role_names: Vec<&str> = roles.iter().map(|r| r.0.as_str()).collect();
    let role_names = role_names.join(",");

    // Audit first: an identity the ledger cannot record is not issued.
    record_admin_event(
        &state,
        &wrap,
        "ISSUE workload certificate",
        &format!("service:{service}:{role_names}"),
    )?;
    create_private_dir(out).map_err(|e| Failure::Run(e.to_string()))?;
    identity_key
        .write(&key_path, &identity_wrap, &mut OsRng)
        .map_err(|e| Failure::Run(format!("cannot write {}: {e}", key_path.display())))?;
    audit_key
        .write(&audit_path, &identity_wrap, &mut OsRng)
        .map_err(|e| Failure::Run(format!("cannot write {}: {e}", audit_path.display())))?;
    // The service's ledger is pinned to this key, and it may create that ledger once:
    // both beside the keystores, on the identity volume, not the service's state
    // volume. (AMN-CRY-009) [MG-SEC-05]
    write(
        &audit_pin_file(out, service),
        audit_key.export_verifying_key().as_bytes(),
    )?;
    write(&first_start_marker(out, service), b"")?;
    write(&cert_path, &encode_cert(&cert))?;
    write(&anchor_path, &encode_anchor(&idp.trust_anchor()))?;
    replace(&crl_path, &encode_crl(&crl))?;

    Ok(format!(
        "issued a mesh identity for '{service}' (roles {role_names}), valid for {days} days\n\
         \x20 it grants {grant}\n\
         \x20 {}  its identity key — a secret\n\
         \x20 {}  its audit-signing key — a secret\n\
         \x20 {}  its certificate\n\
         \x20 {}  the mesh trust anchor every service verifies peers against\n\
         \x20 {}  the signed revocation list (version {})\n\
         Renew it before it expires: `mg-admin mesh renew` on a timer does this.",
        key_path.display(),
        audit_path.display(),
        cert_path.display(),
        anchor_path.display(),
        crl_path.display(),
        crl.version,
    ))
}

/// Upgrade a service whose certificate, trust anchor or revocation list predates the
/// current formats, keeping both of its keystores. The certificate is reissued for the
/// identity key already in `--out`, with `--roles` (an old certificate cannot be read
/// for them) and the usual `--days`, `--clearance` and `--purposes`. A certificate that is already
/// current, issued to this service for this key by this enclosure with the roles,
/// clearance and purposes asked for, is kept; then only a trust anchor or revocation
/// list that is missing or out of date is rewritten. [MG-SEC-02] [MG-SEC-03]
///
/// Without `--clearance` or `--compartments`, the clearance asked for is the one the
/// service's existing certificate grants, and without `--purposes` its purposes:
/// `--no-purposes` drops them. Only a certificate this enclosure signed, for this
/// service and key, is read for them, expired or not; otherwise the defaults of
/// `mesh issue` apply. [VLD-ANB-MIDGARD-0063]
pub(crate) fn mesh_upgrade(o: &Options) -> Result<String, Failure> {
    let state = StateDir::new(o.require("state-dir")?);
    let service = o.require("service")?;
    check_service_name(service)?;
    let roles: BTreeSet<Role> = list(o.require("roles")?).into_iter().map(Role).collect();
    if roles.is_empty() {
        return Err(Failure::Usage("--roles needs at least one role".into()));
    }
    let days = lifetime_days(o)?;
    if o.flag("no-purposes") && o.get("purposes").is_some() {
        return Err(Failure::Usage(
            "--purposes and --no-purposes cannot be given together".into(),
        ));
    }
    let out = Path::new(o.require("out")?);
    let key_path = identity_keystore(out, service);
    let audit_path = out.join(format!("{service}.audit.keystore"));
    let cert_path = out.join(format!("{service}.cert"));
    let anchor_path = out.join("mesh.anchor");
    let crl_path = out.join(CRL_FILE);
    for path in [&key_path, &audit_path] {
        if !path.exists() {
            return Err(Failure::Run(format!(
                "{} is missing; mesh upgrade keeps a service's keys and cannot make them \
                 (use mesh issue for a new service)",
                path.display()
            )));
        }
    }
    let passphrase = passphrase(o)?;
    let wrap = RootWrap::Passphrase(&passphrase);
    let identity_passphrase = passphrase_or_default(o, IDENTITY_PASSPHRASE)?;
    // A version 1 keystore is refused here with the `keystore migrate` hint: migrate
    // first, then upgrade. [VLD-ANB-MIDGARD-0007]
    let identity_key = Keystore::read(&key_path, &RootWrap::Passphrase(&identity_passphrase))
        .map_err(|e| Failure::Run(format!("cannot read {}: {e}", key_path.display())))?;

    let _lock = StateLock::acquire(&state, "mg-admin mesh upgrade").map_err(Failure::Run)?;
    let idp = issuer(&state, &wrap)?;
    let anchor = idp.trust_anchor();
    let crl = current_crl(&state, &idp)?;

    // The service's own certificate, from this enclosure, for this key: what a flag left
    // out carries over from. It is checked at its own start, so an expired one still
    // counts; one in an earlier format does not decode, and the defaults apply.
    let existing = std::fs::read(&cert_path)
        .ok()
        .and_then(|bytes| decode_cert(&bytes).ok())
        .filter(|cert| {
            cert.identity.id.0 == service
                && cert.identity.verifying_key == identity_key.verifying_key
                && pq_mtls::verify_cert(cert, &anchor, idp.provider(), cert.terms.not_before)
                    .is_ok()
        });
    let clearance = match &existing {
        Some(cert) if o.get("clearance").is_none() && o.get("compartments").is_none() => {
            cert.terms.clearance.clone()
        }
        _ => granted_clearance(o)?,
    };
    let purposes = match bound_purposes(o)? {
        Some(purposes) => Some(purposes),
        None if o.flag("no-purposes") => None,
        None => existing
            .as_ref()
            .and_then(|cert| cert.terms.purposes.clone()),
    };
    let current = existing.filter(|cert| {
        cert.identity.roles == roles
            && cert.terms.clearance == clearance
            && cert.terms.purposes == purposes
            && pq_mtls::verify_cert(cert, &anchor, idp.provider(), now_secs()).is_ok()
    });
    let mut done = Vec::new();
    if current.is_none() {
        let grant = describe_grant(&clearance, &purposes);
        let cert = certify_service(
            &idp,
            service,
            &roles,
            &identity_key,
            days,
            clearance,
            purposes,
        )?;
        let role_names: Vec<&str> = roles.iter().map(|r| r.0.as_str()).collect();
        record_admin_event(
            &state,
            &wrap,
            "UPGRADE workload certificate",
            &format!("service:{service}:{}", role_names.join(",")),
        )?;
        replace(&cert_path, &encode_cert(&cert))?;
        done.push(format!(
            "reissued {} for its existing key, valid for {days} days ({grant})",
            cert_path.display()
        ));
    }
    // An identity an earlier build issued has no pinned audit key beside it: pin the
    // key its audit keystore holds, and let the service create its ledger if it never
    // has (`audit checkpoint --identity-dir` removes the marker once the ledger
    // exists). (AMN-CRY-009)
    let pin_path = audit_pin_file(out, service);
    if !pin_path.exists() {
        let audit_key = Keystore::read(&audit_path, &RootWrap::Passphrase(&identity_passphrase))
            .map_err(|e| Failure::Run(format!("cannot read {}: {e}", audit_path.display())))?;
        write(&pin_path, audit_key.export_verifying_key().as_bytes())?;
        write(&first_start_marker(out, service), b"")?;
        done.push(format!("pinned its audit key in {}", pin_path.display()));
    }
    let anchor_current = std::fs::read(&anchor_path)
        .ok()
        .and_then(|bytes| decode_anchor(&bytes).ok())
        .is_some_and(|a| a.ca_key == anchor.ca_key && a.ca_alg == anchor.ca_alg);
    if !anchor_current {
        replace(&anchor_path, &encode_anchor(&anchor))?;
        done.push(format!("rewrote {}", anchor_path.display()));
    }
    // A list in the first format, or a stale one, is rewritten too. (AMN-CRY-017)
    let crl_current = std::fs::read(&crl_path)
        .ok()
        .and_then(|bytes| decode_crl(&bytes).ok())
        .is_some_and(|c| c.version >= crl.version && !c.is_stale_at(now_secs()));
    if !crl_current {
        replace(&crl_path, &encode_crl(&crl))?;
        done.push(format!(
            "wrote {} (revocation list version {})",
            crl_path.display(),
            crl.version
        ));
    }
    if done.is_empty() {
        return Ok(format!("'{service}' is already current; nothing changed"));
    }
    Ok(format!(
        "upgraded '{service}', keeping its keystores:\n  {}\nRestart the service to present it.",
        done.join("\n  ")
    ))
}

/// Reissue a service's certificate with a fresh identity key, replacing its keystore
/// and certificate in `--out`. With `--within <days>` nothing happens until the current
/// certificate expires within that many days, so it can run on a timer. The service
/// keeps its roles; `--days` and `--clearance` apply to the new certificate. The old
/// certificate is not revoked — it simply expires. [MG-SEC-02]
pub(crate) fn mesh_renew(o: &Options) -> Result<String, Failure> {
    let state = StateDir::new(o.require("state-dir")?);
    let service = o.require("service")?;
    check_service_name(service)?;
    let days = lifetime_days(o)?;
    let clearance = granted_clearance(o)?;
    let purposes = bound_purposes(o)?;
    let out = Path::new(o.require("out")?);
    let key_path = identity_keystore(out, service);
    let cert_path = out.join(format!("{service}.cert"));

    let old = decode_cert(
        &std::fs::read(&cert_path)
            .map_err(|e| Failure::Run(format!("cannot read {}: {e}", cert_path.display())))?,
    )
    .map_err(|e| Failure::Run(format!("{} is not a certificate: {e}", cert_path.display())))?;
    if old.identity.id.0 != service {
        return Err(Failure::Run(format!(
            "{} is issued to '{}', not '{service}'",
            cert_path.display(),
            old.identity.id.0
        )));
    }
    let now = now_secs();
    if let Some(within) = o.get("within") {
        let within: u64 = within.parse().map_err(|_| {
            Failure::Usage(format!("--within must be a whole number, not '{within}'"))
        })?;
        if old.terms.not_after > now + within * DAY {
            return Ok(format!(
                "'{service}' does not need renewing: its certificate is valid for {} more days",
                (old.terms.not_after - now) / DAY
            ));
        }
    }

    let passphrase = passphrase(o)?;
    let wrap = RootWrap::Passphrase(&passphrase);
    let identity_passphrase = passphrase_or_default(o, IDENTITY_PASSPHRASE)?;

    let _lock = StateLock::acquire(&state, "mg-admin mesh renew").map_err(Failure::Run)?;
    let idp = issuer(&state, &wrap)?;
    let identity_key = Keystore::generate(service, IDP_SIG_ALG, &mut OsRng)
        .map_err(|e| Failure::Run(format!("cannot generate the identity key: {e}")))?;
    // A renewal keeps the purposes the old certificate bound unless told otherwise, so
    // a timer never widens what a service may declare. [VLD-ANB-MIDGARD-0063]
    let purposes = purposes.or(old.terms.purposes.clone());
    let grant = describe_grant(&clearance, &purposes);
    let cert = certify_service(
        &idp,
        service,
        &old.identity.roles,
        &identity_key,
        days,
        clearance,
        purposes,
    )?;
    record_admin_event(
        &state,
        &wrap,
        "RENEW workload certificate",
        &format!("service:{service}"),
    )?;
    let tmp_key = key_path.with_extension("keystore.tmp");
    identity_key
        .write(
            &tmp_key,
            &RootWrap::Passphrase(&identity_passphrase),
            &mut OsRng,
        )
        .map_err(|e| Failure::Run(format!("cannot write {}: {e}", tmp_key.display())))?;
    replace(&cert_path, &encode_cert(&cert))?;
    std::fs::rename(&tmp_key, &key_path)
        .map_err(|e| Failure::Run(format!("cannot replace {}: {e}", key_path.display())))?;
    Ok(format!(
        "renewed '{service}': a new key and a certificate valid for {days} days \
         ({grant}). \
         Restart the service to present it."
    ))
}

/// Revoke a certificate: add it to the enclosure's revocation list, sign the next
/// version, keep it as the master copy and write it into every `--out` directory.
/// [MG-SEC-03]
pub(crate) fn mesh_revoke(o: &Options) -> Result<String, Failure> {
    let state = StateDir::new(o.require("state-dir")?);
    let cert_path = Path::new(o.require("cert")?);
    let outs: Vec<PathBuf> = list(o.require("out")?)
        .into_iter()
        .map(PathBuf::from)
        .collect();
    if outs.is_empty() {
        return Err(Failure::Usage(
            "--out needs at least one service directory".into(),
        ));
    }
    let cert = decode_cert(
        &std::fs::read(cert_path)
            .map_err(|e| Failure::Run(format!("cannot read {}: {e}", cert_path.display())))?,
    )
    .map_err(|e| Failure::Run(format!("{} is not a certificate: {e}", cert_path.display())))?;
    let fingerprint = cert_fingerprint(&cert);

    let passphrase = passphrase(o)?;
    let wrap = RootWrap::Passphrase(&passphrase);
    let _lock = StateLock::acquire(&state, "mg-admin mesh revoke").map_err(Failure::Run)?;
    let idp = issuer(&state, &wrap)?;
    let current = current_crl(&state, &idp)?;
    let crl = if current.revoked.contains(&fingerprint) {
        current
    } else {
        let mut revoked = current.revoked.clone();
        revoked.insert(fingerprint);
        // Audit first: a revocation the ledger cannot record is not made.
        record_admin_event(
            &state,
            &wrap,
            "REVOKE workload certificate",
            &format!(
                "service:{}:serial:{}",
                cert.identity.id.0, cert.terms.serial
            ),
        )?;
        let next = sign_crl_now(&idp, current.version + 1, revoked)?;
        replace(&master_crl_path(&state), &encode_crl(&next))?;
        next
    };
    let bytes = encode_crl(&crl);
    for dir in &outs {
        replace(&dir.join(CRL_FILE), &bytes)?;
    }
    Ok(format!(
        "revoked '{}' (serial {}); revocation list version {} written to {} \
         director{}. Running services pick it up within a minute.",
        cert.identity.id.0,
        cert.terms.serial,
        crl.version,
        outs.len(),
        if outs.len() == 1 { "y" } else { "ies" }
    ))
}

/// Re-sign the enclosure's revocation list as its next version, current for
/// [`DEFAULT_CRL_LIFETIME_SECS`], keep it as the master copy and write it into every
/// `--out` directory. Services refuse every peer once their list is stale, so this
/// runs daily from a timer. (AMN-CRY-017) [MG-SEC-03]
pub(crate) fn mesh_refresh_crl(o: &Options) -> Result<String, Failure> {
    let state = StateDir::new(o.require("state-dir")?);
    let outs: Vec<PathBuf> = list(o.require("out")?)
        .into_iter()
        .map(PathBuf::from)
        .collect();
    if outs.is_empty() {
        return Err(Failure::Usage(
            "--out needs at least one service directory".into(),
        ));
    }
    let passphrase = passphrase(o)?;
    let wrap = RootWrap::Passphrase(&passphrase);
    let _lock = StateLock::acquire(&state, "mg-admin mesh refresh-crl").map_err(Failure::Run)?;
    let idp = issuer(&state, &wrap)?;
    let crl = current_crl_refreshed(&state, &idp, true)?;
    let bytes = encode_crl(&crl);
    for dir in &outs {
        replace(&dir.join(CRL_FILE), &bytes)?;
    }
    Ok(format!(
        "re-signed the revocation list as version {}, current until {} (Unix seconds); \
         written to {} director{}. Run this again within {} days.",
        crl.version,
        crl.next_update.unwrap_or_default(),
        outs.len(),
        if outs.len() == 1 { "y" } else { "ies" },
        DEFAULT_CRL_LIFETIME_SECS / DAY,
    ))
}
