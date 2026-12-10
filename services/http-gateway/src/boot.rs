//! Serving a real enclosure from its state directory: the persisted issuer and audit
//! keys, the durable object store, audit ledger and identity directory, the policy
//! file and the ontology file. Nothing is compiled in and nothing is seeded; a directory
//! `mg-admin init` created boots with no principals until one is enrolled.
//! [RC-09] [RC-10] [RC-29] [AC-M-4]
//!
//! Boot fails closed. A missing or tampered keystore, a journal that does not
//! authenticate, a ledger chain that does not re-verify, an unreadable policy file, or
//! a state directory another process holds all refuse to start rather than serve
//! something partial.
//!
//! The governance ledger is checked under a **pinned** audit key the operator supplies
//! from outside the state directory's keystore: an audit keystore whose key is not the
//! pinned one refuses to boot, and so does a ledger that is missing, has no signed
//! checkpoint, or is shorter than its checkpoint. `mg-admin init` creates the ledger
//! ([`init_audit_ledger`]); the gateway only ever opens it. [MG-SEC-05]
//!
//! With a checkpoint mirror (`--checkpoint-mirror DIR`, a directory on another mount)
//! every ledger checkpoint is also written there, and a ledger behind the mirror (it
//! and its checkpoint rolled back together, or an older backup restored) refuses to
//! boot, as does a mirror that holds nothing for a ledger with entries. `mg-admin
//! audit checkpoint --checkpoint-mirror` verifies the ledger and (re-)seeds the
//! mirror ([`mirror_audit_ledger`]). [MG-SEC-05]
//!
//! Every function here opens the keystores under the [`RootWrap`] it is given; the
//! binary reads the operator's passphrase file, this library never reads the
//! environment. [VLD-ANB-MIDGARD-0007]
//!
//! Every sealed record carries its custody root's origin tag, and every sealed journal
//! an authenticated head (AMN-CRY-001, AMN-CRY-010); with a checkpoint mirror the
//! identity directory's and the revocation journal's heads are kept there as well, so
//! neither can be put back to an earlier copy. A state directory an earlier build
//! wrote is upgraded on its first boot by this build: the governance ledger is read
//! (its frames through the upgrading sealer, its entries verified under the pin), and
//! as long as it does not record [`SEALED_STATE_AUTHENTICATED`] every store is opened
//! through upgrading sealers, which reseal what they read; then the ledger records
//! it, and from then on an untagged record anywhere refuses to boot. `mg-admin init`
//! records it in a new enclosure's first entry. (AMN-CRY-001)
//!
//! The dual-control ledger opens under the same pin and is verified before any append;
//! `mg-admin init` creates it, so a missing one refuses to boot. (AMN-CRY-009)

use std::path::Path;

use admin_identity::{DurableAdminPasskeys, DurableIdentityDirectory, RoleCatalog};
use admin_privilege::DurablePrivilege;
use attest::{Keystore, RootWrap};
pub use audit_writer::Adoption;
use audit_writer::{
    adopt_ledger, checkpoint_path, record_sealed_state_upgrade, sealed_state_authenticated,
    verify_chain, verify_ledger, AdoptionKeys, AuditError, AuditWriter, CheckpointMirror,
    FileCheckpointMirror, FileLedger, LedgerId, LedgerKeys, LedgerStore, PinnedKey, SealedJournal,
    Sealer, LEDGER_REPAIRED_TORN_TAIL, SEALED_STATE_AUTHENTICATED,
};
use fabric::DurableObjectStore;
use governance::Governance;
use iam::DurableDirectory;
use kms::{Kms, KmsSealer};
use policy::DefaultPdp;
use pqc_agility::backend::fips::{provider as fips_provider, FipsSig};
use pqc_agility::{OsRng, Rng, SigningKey, VerifyingKey};

use crate::admin_api::AdminControl;
use crate::admin_totp::DurableAdminTotp;
use crate::approval_journal::APPROVALS_DOMAIN;
use crate::enclosure::Enclosure;
use crate::ontology_file::parse_ontology;
use crate::policy_file::parse_policy;
use crate::revocations::Revocations;
use crate::state_dir::{StateDir, StateLock, IDP_KEY_ID, LEDGER_ID, PRIVILEGE_LEDGER_ID, STORE_ID};
use crate::SecuredGateway;

/// The gateway a state directory serves.
pub type DurableGateway = SecuredGateway<DurableObjectStore, FileLedger>;

/// A gateway opened over a state directory, with the lock that keeps any other
/// gateway or `mg-admin` out of it for as long as this is alive.
pub struct ServedEnclosure {
    /// The gateway, ready to serve.
    pub gateway: DurableGateway,
    /// Principals enrolled in the identity directory at boot.
    pub principals: usize,
    /// Entries recovered from the audit ledger, all re-verified.
    pub audit_entries: usize,
    /// Object types registered from `ontology.json`.
    pub object_types: usize,
    /// Actions registered from `ontology.json`.
    pub actions: usize,
    /// Administrators with a registered passkey, who can enrol principals online.
    pub administrators: usize,
    /// Of those, administrators with a TOTP secret enrolled: a passkey alone does not
    /// administer. [VLD-ANB-MIDGARD-0008]
    pub administrators_with_totp: usize,
    lock: StateLock,
}

impl ServedEnclosure {
    /// The gateway and the lock, to be kept alive together while serving.
    pub fn into_parts(self) -> (DurableGateway, StateLock) {
        (self.gateway, self.lock)
    }
}

/// Open the enclosure in `state` for serving, allowing browser sessions from
/// `allowed_origins`, with the governance ledger checked under `audit_pin` — the audit
/// verifying key, supplied from outside the state directory's keystore. [MG-SEC-05]
pub fn open_state_dir(
    state: &StateDir,
    allowed_origins: Vec<String>,
    audit_pin: &PinnedKey,
    wrap: &RootWrap,
) -> Result<ServedEnclosure, String> {
    open_state_dir_mirrored(state, allowed_origins, audit_pin, None, wrap)
}

/// [`open_state_dir`], with the governance ledger's checkpoints also kept in the
/// checkpoint mirror `checkpoint_mirror`, a directory outside the state directory:
/// a ledger behind the mirror refuses to boot, and every later checkpoint is written
/// there too. `None` is exactly [`open_state_dir`]. [MG-SEC-05]
pub fn open_state_dir_mirrored(
    state: &StateDir,
    allowed_origins: Vec<String>,
    audit_pin: &PinnedKey,
    checkpoint_mirror: Option<&Path>,
    wrap: &RootWrap,
) -> Result<ServedEnclosure, String> {
    let lock = StateLock::acquire(state, "http-gateway")?;

    // The audit key: one ledger across restarts. Its custody root seals the ledger and
    // the object store.
    let audit_keystore = read_keystore(&state.audit_keystore(), "audit", wrap)?;
    let audit_alg = audit_keystore.alg;
    let (audit_vk, audit_sk) = unseal(&audit_keystore, "audit")?;
    // The keystore that signs the ledger does not get to say which key checks it.
    // [MG-SEC-05]
    audit_pin.check(&audit_vk).map_err(|_| {
        format!(
            "the audit keystore {} does not hold the pinned audit key; refusing to serve a \
             ledger signed by an unpinned key",
            state.audit_keystore().display()
        )
    })?;

    // The ledger must already exist (`mg-admin init` makes it) and reach its signed
    // checkpoint: a deleted or shortened ledger is tampering, not a fresh start. With
    // a mirror, it must not be behind the checkpoint kept off the server either. Its
    // frames are read strictly; only a ledger an earlier build sealed, without origin
    // tags, is read through the upgrading sealer, and its entries are then proven by
    // their signatures under the pin. (AMN-CRY-001)
    let open_ledger = |upgrading: bool| -> Result<FileLedger, AuditError> {
        let ledger_id = LedgerId(LEDGER_ID.into());
        let sealer = sealer_mode(&audit_keystore, upgrading);
        match checkpoint_mirror {
            None => FileLedger::open(state.ledger(), sealer, ledger_id),
            Some(dir) => FileLedger::open_mirrored(
                state.ledger(),
                sealer,
                ledger_id,
                mirror_in(state, dir).map_err(AuditError::Mirror)?,
            ),
        }
    };
    let (ledger, legacy_frames) = match open_ledger(false) {
        Ok(ledger) => (ledger, false),
        Err(AuditError::Unauthenticated(_)) => (
            open_ledger(true).map_err(|e| ledger_refused(state, checkpoint_mirror, e))?,
            true,
        ),
        Err(e) => return Err(ledger_refused(state, checkpoint_mirror, e)),
    };
    let mut writer = AuditWriter::new(
        ledger,
        Box::new(FipsSig::new(audit_alg)),
        audit_sk,
        audit_vk,
        LedgerId(LEDGER_ID.into()),
    );
    // Every recovered entry, and the checkpoint vouching for how many there are, must
    // verify under the pinned key before a single request is served on top of them.
    verify_ledger(
        writer.entries(),
        writer.checkpoint(),
        &fips_provider(),
        &LedgerId(LEDGER_ID.into()),
        audit_pin,
    )
    .map_err(|e| format!("the audit ledger does not re-verify: {e}"))?;
    // The one boot that reseals state an earlier build wrote (AMN-CRY-001).
    let upgrade = !sealed_state_authenticated(&writer);
    if legacy_frames && !upgrade {
        return Err(format!(
            "the audit ledger {} holds frames without an origin tag after its state was \
             upgraded: refusing to boot",
            state.ledger().display()
        ));
    }
    let seal = |keystore: &Keystore| sealer_mode(keystore, upgrade);

    // The issuer key: tokens minted before a restart verify after it. Its custody
    // root seals the identity directory, and the revocations that keep a signed-out
    // token refused after a restart too. [VLD-ANB-MIDGARD-0021]
    let idp_keystore = read_keystore(&state.idp_keystore(), "issuer", wrap)?;
    // The token key apart from the issuer (CA) key, where the state directory has
    // one, and the key rotated out before it. (AMN-CRY-020)
    let (idp, previous_token_keys) =
        crate::credentials::idp(state, IDP_KEY_ID, unseal(&idp_keystore, "issuer")?, wrap)?;

    // A partial final frame a crash left was cut off when the ledger opened; the
    // repair is recorded before anything else is. [VLD-ANB-MIDGARD-0040]
    if writer
        .record_recovery(&crate::now_secs().to_string())
        .map_err(|e| format!("the audit ledger repair cannot be recorded: {e}"))?
        .is_some()
    {
        eprintln!(
            "http-gateway: {}: cut a partial final frame left by a crash; recorded as \
             {LEDGER_REPAIRED_TORN_TAIL:?}",
            state.ledger().display()
        );
    }
    let audit_entries = writer.entries().len();

    // The policy and the ontology are what the operator approved, under a MAC only the
    // audit root can make: an edited file refuses to boot until `mg-admin policy
    // approve` vouches for it. The upgrading boot approves the files an earlier build
    // left. (AMN-CRY-021)
    let policy_path = state.policy();
    let policy_text = read_approved(&policy_path, &audit_keystore, upgrade)?;
    let policy =
        parse_policy(&policy_text).map_err(|e| format!("{}: {e}", policy_path.display()))?;
    let mut governance = Governance::with_audit(DefaultPdp::new(policy), writer);

    let mut store = DurableObjectStore::open(state.store(), seal(&audit_keystore), STORE_ID)
        .map_err(|e| format!("the object store does not open: {e}"))?;
    // With a mirror, the directory's and the revocations' heads are kept off the
    // server too, so neither can be put back to an earlier copy; a mirror that has
    // none yet is seeded. (AMN-CRY-010)
    let mut directory = match checkpoint_mirror {
        None => DurableDirectory::open(state.directory(), seal(&idp_keystore)),
        Some(dir) => DurableDirectory::open_mirrored(
            state.directory(),
            seal(&idp_keystore),
            Box::new(mirror_dir_in(state, dir)?),
        ),
    }
    .map_err(|e| {
        format!(
            "the identity directory does not open: {e}{}",
            upgrade_hint(&e)
        )
    })?;
    let revocations = match checkpoint_mirror {
        None => Revocations::open(state.revocations(), seal(&idp_keystore), crate::now_secs()),
        Some(dir) => Revocations::open_mirrored(
            state.revocations(),
            seal(&idp_keystore),
            Box::new(mirror_dir_in(state, dir)?),
            crate::now_secs(),
        ),
    }
    .map_err(|e| {
        format!(
            "the revocation journal does not open: {e}{}",
            upgrade_hint(&e)
        )
    })?;
    let principals = directory.len();

    // Retention: dispose of what the operator's periods have run out for, then compact
    // the object store and the directory, each step in the ledger before it is taken.
    // (AMN-SOC-009) [VLD-ANB-MIDGARD-0070]
    let retention = read_retention(state, &audit_keystore, upgrade)?;
    crate::retention::sweep(
        &retention,
        &mut store,
        Some(&mut directory),
        crate::now_secs(),
        &mut |action, resource| {
            governance
                .record_event("system", action, resource, crate::now_secs())
                .map(|_| ())
                .map_err(|e| format!("the retention sweep cannot be recorded: {e}"))
        },
    )?;

    // Administration: passkeys, administrators' TOTP secrets and role bindings sealed
    // under the issuer's root, the dual-control ledger and parked enrolments under the
    // audit root. The privilege service signs with its own copy of the audit key, into
    // its own ledger.
    std::fs::create_dir_all(state.admin())
        .map_err(|e| format!("cannot create {}: {e}", state.admin().display()))?;
    let passkeys =
        DurableAdminPasskeys::open(state.admin_passkeys(), seal(&idp_keystore), fips_provider())
            .map_err(|e| format!("administrator passkeys do not open: {e}"))?;
    // Created on first use; one that does not authenticate refuses to boot.
    // [VLD-ANB-MIDGARD-0008]
    let totp = DurableAdminTotp::open(state.admin_totp(), seal(&idp_keystore))
        .map_err(|e| format!("administrator one-time-code secrets do not open: {e}"))?;
    let roles = DurableIdentityDirectory::open(
        state.admin_roles(),
        seal(&idp_keystore),
        RoleCatalog::standard(),
    )
    .map_err(|e| format!("administrator roles do not open: {e}"))?;
    // The dual-control ledger, under the same pin, verified before any append. `mg-admin
    // init` creates it; only the upgrading boot of an enclosure an earlier build made
    // may create one that is missing. (AMN-CRY-009)
    let privilege = open_privilege(state, &audit_keystore, audit_pin, upgrade)?;
    let mut admin = AdminControl::open(
        passkeys,
        totp,
        roles,
        privilege,
        state.admin_pending(),
        seal(&audit_keystore),
    )?;
    // Administrators' assertions name this gateway by its issuer key id; one made
    // for another gateway is refused. (AMN-CRY-027)
    admin.set_verifier(&iam::key_id(idp.ca_verifying_key()));
    let administrators = admin.administrators();
    let administrators_with_totp = admin.administrators_with_totp();

    // Human-gate approvals are journalled under the same root as the object store and
    // replayed, so a pending or approved gate survives a restart and a used one stays
    // used. [VLD-ANB-MIDGARD-0039]
    let (approvals, recovered) =
        SealedJournal::open(state.approvals(), seal(&audit_keystore), APPROVALS_DOMAIN)
            .map_err(|e| format!("the approvals journal does not open: {e}"))?;
    let mut enclosure = Enclosure::with_store(store, governance)
        .with_approval_journal(approvals, recovered)
        .map_err(|e| format!("{}: {e}", state.approvals().display()))?;
    // The type registry is not journalled, so the ontology is registered on every boot;
    // the objects already in the store are typed by it. A directory without an
    // ontology file serves no object types.
    let ontology_path = state.ontology();
    let ontology = if ontology_path.exists() {
        let text = read_approved(&ontology_path, &audit_keystore, upgrade)?;
        let ontology =
            parse_ontology(&text).map_err(|e| format!("{}: {e}", ontology_path.display()))?;
        enclosure
            .load_ontology(&ontology, crate::now_secs())
            .map_err(|e| format!("{}: {e}", ontology_path.display()))?;
        Some(ontology)
    } else {
        None
    };
    let (object_types, actions) = ontology
        .as_ref()
        .map_or((0, 0), |o| (o.object_types.len(), o.actions.len()));

    // Every boot records which policy and ontology it accepted. (AMN-CRY-021)
    let accepted = format!(
        "policy.json sha256:{}, ontology.json {}",
        attest::hex::hex(&pqc_agility::sha256(policy_text.as_bytes())),
        ontology_digest(&ontology_path)?
    );
    enclosure
        .governance_mut()
        .record_event("system", STATE_FILES_ACCEPTED, &accepted, crate::now_secs())
        .map_err(|e| format!("the accepted policy cannot be recorded: {e}"))?;

    // Everything an earlier build sealed has now been read and resealed: the ledger
    // records it, and from the next boot on nothing untagged is accepted.
    // (AMN-CRY-001)
    if upgrade {
        enclosure
            .governance_mut()
            .record_event(
                "system",
                SEALED_STATE_AUTHENTICATED,
                &format!("ledger:{LEDGER_ID}"),
                crate::now_secs(),
            )
            .map_err(|e| format!("the sealed-state upgrade cannot be recorded: {e}"))?;
        eprintln!(
            "http-gateway: {}: sealed state written by an earlier build was resealed with \
             origin tags; recorded as {SEALED_STATE_AUTHENTICATED:?}",
            state.root().display()
        );
    }

    let issuer_vk = idp.verifying_key().clone();
    let gateway =
        SecuredGateway::with_enclosure(fips_provider(), issuer_vk, enclosure, allowed_origins)
            // Peppered where the operator provisioned one; the deny list from the
            // state directory. (AMN-CRY-026)
            .with_idp(idp, crate::credentials::password_hasher(state)?)
            .with_previous_token_keys(previous_token_keys)
            .with_password_denylist(crate::credentials::password_denylist(state)?)
            // The keys the state directory really holds. (AMN-CRY-040)
            .with_key_inventory(crate::credentials::key_inventory(state, wrap)?)
            .with_directory(directory)
            .with_admin(admin)
            .with_revocations(revocations)
            // A restart does not clear an active login lock. (AMN-CRY-024)
            .with_login_lock_journal(&state.login_locks(), seal(&idp_keystore))?
            .with_actor_hash_key(actor_hash_key(state)?);
    // Records synced over the mesh are checked against the same ontology.
    let gateway = match ontology {
        Some(ontology) => gateway.with_ontology(ontology),
        None => gateway,
    };

    Ok(ServedEnclosure {
        gateway,
        principals,
        audit_entries,
        object_types,
        actions,
        administrators,
        administrators_with_totp,
        lock,
    })
}

/// The key unenrolled usernames are hashed under in the ledger, from
/// `keys/actor-hash.key`: created on first boot as 32 random bytes, owner-only (0600)
/// like the journals, and read back on every later boot so an `unknown:` actor names
/// the same typed string across restarts. A file that is not exactly 32 bytes refuses
/// to boot rather than being replaced. [AC-27.4] [VLD-ANB-MIDGARD-0065]
pub fn actor_hash_key(state: &StateDir) -> Result<[u8; 32], String> {
    use std::io::Write;

    let path = state.actor_hash_key();
    match std::fs::read(&path) {
        Ok(bytes) => {
            return bytes.try_into().map_err(|bytes: Vec<u8>| {
                format!(
                    "{} holds {} bytes, not a 32-byte key",
                    path.display(),
                    bytes.len()
                )
            })
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    }
    let mut key = [0u8; 32];
    OsRng.fill(&mut key);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(&path)
        .and_then(|mut file| file.write_all(&key).and_then(|()| file.sync_all()))
        .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    Ok(key)
}

/// Create the governance audit ledger in a new state directory and vouch for it with a
/// signed, empty checkpoint, so that from then on a deleted or emptied ledger refuses
/// to boot. Refuses if a ledger is already there. `mg-admin init` calls this once.
/// [MG-SEC-05]
pub fn init_audit_ledger(state: &StateDir, wrap: &RootWrap) -> Result<(), String> {
    init_audit_ledger_mirrored(state, None, wrap)
}

/// [`init_audit_ledger`], with every checkpoint also written to the checkpoint
/// mirror `checkpoint_mirror`, starting with the empty one. Refuses a mirror that
/// already holds a checkpoint for the ledger: a ledger existed, and a new one does
/// not replace it. [MG-SEC-05]
pub fn init_audit_ledger_mirrored(
    state: &StateDir,
    checkpoint_mirror: Option<&Path>,
    wrap: &RootWrap,
) -> Result<(), String> {
    let audit_keystore = read_keystore(&state.audit_keystore(), "audit", wrap)?;
    let ledger_sealer = sealer(&audit_keystore);
    let audit_alg = audit_keystore.alg;
    let (audit_vk, audit_sk) = unseal(&audit_keystore, "audit")?;
    let ledger_id = LedgerId(LEDGER_ID.into());
    let ledger = match checkpoint_mirror {
        None => FileLedger::create(state.ledger(), ledger_sealer, ledger_id),
        Some(dir) => FileLedger::create_mirrored(
            state.ledger(),
            ledger_sealer,
            ledger_id,
            mirror_in(state, dir)?,
        ),
    }
    .map_err(|e| format!("cannot create the audit ledger: {e}"))?;
    let mut writer = AuditWriter::new(
        ledger,
        Box::new(FipsSig::new(audit_alg)),
        audit_sk,
        audit_vk,
        LedgerId(LEDGER_ID.into()),
    );
    // Its first entry, and first checkpoint: everything this enclosure seals carries
    // an origin tag from the start, so there is nothing for a later boot to upgrade.
    // (AMN-CRY-001)
    record_sealed_state_upgrade(&mut writer, &crate::now_secs().to_string())
        .map_err(|e| format!("cannot checkpoint the new audit ledger: {e}"))?;
    // The dual-control ledger is made here too, so that the gateway can refuse one
    // that later goes missing. (AMN-CRY-009)
    let pin = PinnedKey::new(writer.verifying_key().clone());
    drop(writer);
    open_privilege(state, &audit_keystore, &pin, true).map(drop)
}

/// The dual-control service, its ledger opened under `pin` through
/// [`audit_writer::open_pinned`]. `first_start` lets a missing ledger be created;
/// `upgrade` is also the boot that reseals state an earlier build wrote.
/// (AMN-CRY-009) [FR-AD-5]
fn open_privilege(
    state: &StateDir,
    audit_keystore: &Keystore,
    pin: &PinnedKey,
    first_start: bool,
) -> Result<DurablePrivilege, String> {
    let (vk, sk) = unseal(audit_keystore, "audit")?;
    let upgrade = first_start;
    DurablePrivilege::open(
        state.admin_privilege(),
        &|upgrading| sealer_mode(audit_keystore, upgrading),
        sealer_mode(audit_keystore, upgrade),
        LedgerKeys {
            scheme: Box::new(FipsSig::new(audit_keystore.alg)),
            signing_key: sk,
            verifying_key: vk,
        },
        LedgerId(PRIVILEGE_LEDGER_ID.into()),
        pin,
        &fips_provider(),
        first_start,
    )
    .map_err(|e| {
        format!(
            "the dual-control service does not open: {e:?}{}",
            if first_start {
                ""
            } else {
                " (its ledger is created by `mg-admin init`; a missing one is not a first \
                 start)"
            }
        )
    })
}

/// Adopt the state directory's ledgers written before checkpoints existed — the
/// governance ledger and the dual-control (privilege) ledger: verify each whole chain
/// under the pinned key, then record its first signed checkpoint. A ledger that already
/// has a checkpoint, or that does not exist yet, is left alone, so this is safe to run
/// again. Refuses an audit keystore that does not hold the pinned key and a ledger that
/// does not verify. Returns what was done to each, by name. `mg-admin audit checkpoint`
/// calls this, on upgrade. [MG-SEC-05]
pub fn checkpoint_legacy_ledger(
    state: &StateDir,
    audit_pin: &PinnedKey,
    wrap: &RootWrap,
) -> Result<Vec<(&'static str, Adoption)>, String> {
    let ledgers = [
        ("governance ledger", state.ledger(), LEDGER_ID),
        (
            "dual-control ledger",
            state.admin_privilege().join(admin_privilege::LEDGER_FILE),
            PRIVILEGE_LEDGER_ID,
        ),
    ];
    let audit_keystore = read_keystore(&state.audit_keystore(), "audit", wrap)?;
    let mut done = Vec::new();
    for (name, path, ledger_id) in ledgers {
        // A fresh unseal per ledger: an unsealed signing key is consumed by its writer.
        // A ledger an earlier build wrote has frames without an origin tag; every entry
        // is verified under the pin here, so it is read, and resealed, through the
        // upgrading sealer. (AMN-CRY-001)
        let ledger_sealer = sealer_mode(&audit_keystore, true);
        let audit_alg = audit_keystore.alg;
        let (audit_vk, audit_sk) = unseal(&audit_keystore, "audit")?;
        audit_pin
            .check(&audit_vk)
            .map_err(|_| "the audit keystore does not hold the pinned audit key".to_string())?;
        let adoption = adopt_ledger(
            &path,
            ledger_sealer,
            LedgerId(ledger_id.into()),
            &fips_provider(),
            AdoptionKeys {
                scheme: Box::new(FipsSig::new(audit_alg)),
                signing_key: audit_sk,
                verifying_key: audit_vk,
                verify_under: &|alg| audit_pin.resolve(alg),
            },
        )
        .map_err(|e| match e {
            AuditError::SignatureInvalid { .. } => format!(
                "the {name} ({}) does not verify under the pinned key: {e}",
                path.display()
            ),
            e => format!("cannot adopt the {name} ({}): {e}", path.display()),
        })?;
        done.push((name, adoption));
    }
    Ok(done)
}

/// Verify the governance ledger under the pinned key and start mirroring its
/// checkpoints to `checkpoint_mirror`, publishing the current one now. This enables
/// a mirror for an existing ledger, or re-seeds one that was lost; a ledger written
/// before checkpoints is adopted at the same time. Refuses a mirror ahead of the
/// ledger or naming another head: re-seeding never moves a mirror back. Returns the
/// number of entries the mirrored checkpoint vouches for. `mg-admin audit checkpoint
/// --checkpoint-mirror` calls this. [MG-SEC-05]
pub fn mirror_audit_ledger(
    state: &StateDir,
    audit_pin: &PinnedKey,
    checkpoint_mirror: &Path,
    wrap: &RootWrap,
) -> Result<usize, String> {
    let audit_keystore = read_keystore(&state.audit_keystore(), "audit", wrap)?;
    // The entries are verified under the pin below, so frames an earlier build sealed
    // without an origin tag are read (and resealed) through the upgrading sealer.
    // (AMN-CRY-001)
    let ledger_sealer = sealer_mode(&audit_keystore, true);
    let audit_alg = audit_keystore.alg;
    let (audit_vk, audit_sk) = unseal(&audit_keystore, "audit")?;
    audit_pin
        .check(&audit_vk)
        .map_err(|_| "the audit keystore does not hold the pinned audit key".to_string())?;
    let mirror = mirror_in(state, checkpoint_mirror)?;
    // The identity directory's and the revocations' heads go to the same mirror.
    // (AMN-CRY-010)
    seed_journal_mirrors(state, checkpoint_mirror, wrap)?;
    let ledger_id = LedgerId(LEDGER_ID.into());
    let legacy = !checkpoint_path(&state.ledger()).exists();
    let mut ledger = if legacy {
        let ledger =
            FileLedger::open_uncheckpointed(state.ledger(), ledger_sealer, ledger_id.clone())
                .map_err(|e| format!("cannot adopt the audit ledger: {e}"))?;
        verify_chain(ledger.entries(), &fips_provider(), &ledger_id, &|alg| {
            audit_pin.resolve(alg)
        })
        .map_err(|e| format!("the audit ledger does not verify under the pinned key: {e}"))?;
        ledger
    } else {
        let ledger = FileLedger::open(state.ledger(), ledger_sealer, ledger_id.clone())
            .map_err(|e| format!("the audit ledger does not open: {e}"))?;
        verify_ledger(
            ledger.entries(),
            ledger.checkpoint(),
            &fips_provider(),
            &ledger_id,
            audit_pin,
        )
        .map_err(|e| format!("the audit ledger does not verify under the pinned key: {e}"))?;
        ledger
    };
    ledger
        .start_mirroring(mirror)
        .map_err(|e| format!("cannot mirror the audit ledger's checkpoint: {e}"))?;
    if legacy || ledger.recovered().is_some() {
        let mut writer = AuditWriter::new(
            ledger,
            Box::new(FipsSig::new(audit_alg)),
            audit_sk,
            audit_vk,
            ledger_id,
        );
        if legacy {
            // Its first checkpoint, published to the mirror as it is recorded.
            writer
                .seal_checkpoint()
                .map_err(|e| format!("cannot checkpoint the audit ledger: {e}"))?;
        }
        // A partial final frame a crash left was cut off when the ledger opened.
        // [VLD-ANB-MIDGARD-0040]
        writer
            .record_recovery(&crate::now_secs().to_string())
            .map_err(|e| format!("the audit ledger repair cannot be recorded: {e}"))?;
        return Ok(writer.entries().len());
    }
    Ok(ledger.checkpoint().map_or(0, |c| c.count as usize))
}

/// Publish the identity directory's and the revocation journal's heads to the mirror
/// in `checkpoint_mirror`, accepting a mirror that holds none yet. Journals that do not
/// exist yet are left alone. (AMN-CRY-010)
fn seed_journal_mirrors(
    state: &StateDir,
    checkpoint_mirror: &Path,
    wrap: &RootWrap,
) -> Result<(), String> {
    let idp_keystore = read_keystore(&state.idp_keystore(), "issuer", wrap)?;
    if state.directory().exists() {
        DurableDirectory::open_mirrored(
            state.directory(),
            sealer(&idp_keystore),
            Box::new(mirror_dir_in(state, checkpoint_mirror)?),
        )
        .map_err(|e| {
            format!(
                "cannot mirror the identity directory's head: {e}{}",
                upgrade_hint(&e)
            )
        })?;
    }
    if state.revocations().exists() {
        Revocations::open_mirrored(
            state.revocations(),
            sealer(&idp_keystore),
            Box::new(mirror_dir_in(state, checkpoint_mirror)?),
            crate::now_secs(),
        )
        .map_err(|e| {
            format!(
                "cannot mirror the revocation journal's head: {e}{}",
                upgrade_hint(&e)
            )
        })?;
    }
    Ok(())
}

/// Open the enclosure once and close it: on a state directory an earlier build wrote,
/// this is the boot that reseals every sealed record with its origin tag and records
/// that it did (see the module documentation). Returns whether anything was upgraded.
/// `mg-admin state upgrade` calls this; the gateway's first boot does the same.
/// (AMN-CRY-001)
pub fn upgrade_state_dir(
    state: &StateDir,
    audit_pin: &PinnedKey,
    checkpoint_mirror: Option<&Path>,
    wrap: &RootWrap,
) -> Result<bool, String> {
    let before = {
        let audit_keystore = read_keystore(&state.audit_keystore(), "audit", wrap)?;
        let open = |upgrading| {
            FileLedger::open(
                state.ledger(),
                sealer_mode(&audit_keystore, upgrading),
                LedgerId(LEDGER_ID.into()),
            )
        };
        let ledger = match open(false) {
            Err(AuditError::Unauthenticated(_)) => open(true),
            other => other,
        }
        .map_err(|e| ledger_refused(state, checkpoint_mirror, e))?;
        ledger
            .entries()
            .iter()
            .any(|e| e.record.action.0 == SEALED_STATE_AUTHENTICATED)
    };
    if before {
        return Ok(false);
    }
    drop(open_state_dir_mirrored(
        state,
        Vec::new(),
        audit_pin,
        checkpoint_mirror,
        wrap,
    )?);
    Ok(true)
}

/// The audit action every boot records the accepted policy and ontology digests
/// under. (AMN-CRY-021)
pub const STATE_FILES_ACCEPTED: &str = "BOOT policy and ontology accepted";
/// The audit action `mg-admin policy approve` records. (AMN-CRY-021)
pub const STATE_FILES_APPROVED: &str = "APPROVE policy and ontology";
/// The MAC label of an approved state file.
const STATE_FILE_LABEL: &[u8] = b"midgard-state-file/approved/v1";
/// The first word of a `.mac` file.
const STATE_FILE_MAC_ALG: &str = "hmac-sha256-origin";

/// Where the approval of `file` is kept: `<file>.mac`.
pub fn approval_path(file: &Path) -> std::path::PathBuf {
    let mut name = file.as_os_str().to_os_string();
    name.push(".mac");
    std::path::PathBuf::from(name)
}

/// What a state file's MAC covers: its name, then its bytes.
fn state_file_message(name: &str, bytes: &[u8]) -> Vec<u8> {
    let mut msg = (name.len() as u32).to_le_bytes().to_vec();
    msg.extend_from_slice(name.as_bytes());
    msg.extend_from_slice(bytes);
    msg
}

/// The MAC of `bytes` as the file called `name`, under the audit root's origin key.
fn state_file_tag(keystore: &Keystore, name: &str, bytes: &[u8]) -> Result<[u8; 32], String> {
    sealer(keystore)
        .authenticate(STATE_FILE_LABEL, &state_file_message(name, bytes))
        .map_err(|e| format!("cannot authenticate {name}: {e}"))
}

/// Whether `tag` is the MAC of `bytes` as the file called `name`: under the audit
/// root's origin key, or a retired root's from before the root was rotated.
/// (AMN-CRY-013) (AMN-CRY-021)
fn state_file_tag_verifies(
    keystore: &Keystore,
    name: &str,
    bytes: &[u8],
    tag: &[u8; 32],
) -> Result<bool, String> {
    sealer(keystore)
        .verify_authenticated(STATE_FILE_LABEL, &state_file_message(name, bytes), tag)
        .map_err(|e| format!("cannot authenticate {name}: {e}"))
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Approve `file` as it now stands: write `<file>.mac`, the MAC of its bytes under the
/// audit keystore's origin key, which the gateway checks at every boot. Returns the
/// file's SHA-256, hex. (AMN-CRY-021)
pub fn approve_state_file(file: &Path, audit_keystore: &Keystore) -> Result<String, String> {
    let bytes = std::fs::read(file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    let tag = state_file_tag(audit_keystore, &file_name(file), &bytes)?;
    let mac = approval_path(file);
    let tmp = mac.with_extension("mac.tmp");
    std::fs::write(
        &tmp,
        format!("{STATE_FILE_MAC_ALG} {}\n", attest::hex::hex(&tag)),
    )
    .and_then(|()| std::fs::rename(&tmp, &mac))
    .map_err(|e| format!("cannot write {}: {e}", mac.display()))?;
    Ok(attest::hex::hex(&pqc_agility::sha256(&bytes)))
}

/// Approve the state directory's policy and ontology (the ontology only if there is
/// one) under its audit keystore, unlocked with `wrap`. Returns what to record.
/// (AMN-CRY-021)
pub fn approve_state_files(state: &StateDir, wrap: &RootWrap) -> Result<String, String> {
    let audit_keystore = read_keystore(&state.audit_keystore(), "audit", wrap)?;
    let policy = approve_state_file(&state.policy(), &audit_keystore)?;
    let ontology = if state.ontology().exists() {
        format!(
            "sha256:{}",
            approve_state_file(&state.ontology(), &audit_keystore)?
        )
    } else {
        "absent".to_string()
    };
    // The retention periods, where the operator has set any. (AMN-SOC-009)
    let retention = if state.retention().exists() {
        format!(
            ", retention.json sha256:{}",
            approve_state_file(&state.retention(), &audit_keystore)?
        )
    } else {
        String::new()
    };
    Ok(format!(
        "policy.json sha256:{policy}, ontology.json {ontology}{retention}"
    ))
}

/// Read `file`, refusing it unless `<file>.mac` vouches for exactly its bytes under the
/// audit keystore's origin key. With `approve`, the upgrading boot of a state directory
/// an earlier build wrote, a file without a `.mac` is approved as it stands.
/// (AMN-CRY-021)
fn read_approved(file: &Path, audit_keystore: &Keystore, approve: bool) -> Result<String, String> {
    let mac = approval_path(file);
    if approve && !mac.exists() {
        approve_state_file(file, audit_keystore)?;
    }
    let bytes = std::fs::read(file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    let refused = |why: &str| {
        format!(
            "{} is not the approved file ({why}); review it and run `mg-admin policy approve \
             --state-dir <dir>` to approve it",
            file.display()
        )
    };
    let text = std::fs::read_to_string(&mac).map_err(|_| refused("it has no .mac"))?;
    let tag: Option<[u8; 32]> = match text.trim().split_once(' ') {
        Some((STATE_FILE_MAC_ALG, got)) => {
            attest::hex::unhex(got.trim()).and_then(|t| <[u8; 32]>::try_from(t.as_slice()).ok())
        }
        _ => None,
    };
    match tag {
        Some(tag) if state_file_tag_verifies(audit_keystore, &file_name(file), &bytes, &tag)? => {}
        _ => return Err(refused("its .mac does not match it")),
    }
    String::from_utf8(bytes).map_err(|_| format!("{} is not UTF-8", file.display()))
}

/// The operator's retention periods from `retention.json`, approved like the policy;
/// none if there is no such file. (AMN-SOC-009)
pub fn read_retention(
    state: &StateDir,
    audit_keystore: &Keystore,
    approve: bool,
) -> Result<crate::retention::RetentionPolicy, String> {
    let path = state.retention();
    if !path.exists() {
        return Ok(Default::default());
    }
    let text = read_approved(&path, audit_keystore, approve)?;
    crate::retention::parse_retention(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// The ontology's digest as a boot records it.
fn ontology_digest(path: &Path) -> Result<String, String> {
    if !path.exists() {
        return Ok("absent".into());
    }
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Ok(format!(
        "sha256:{}",
        attest::hex::hex(&pqc_agility::sha256(&bytes))
    ))
}

/// The hint for a store an earlier build sealed.
fn upgrade_hint(e: &AuditError) -> &'static str {
    match e {
        AuditError::Unauthenticated(_) => {
            "; if the state directory was written by an earlier build, run `mg-admin state \
             upgrade` (or boot the gateway) once"
        }
        _ => "",
    }
}

/// The checkpoint mirror in `dir`. It must be an existing directory outside the state
/// directory: a mirror inside it rolls back with it. [MG-SEC-05]
pub(crate) fn mirror_in(state: &StateDir, dir: &Path) -> Result<Box<dyn CheckpointMirror>, String> {
    Ok(Box::new(mirror_dir_in(state, dir)?))
}

/// [`mirror_in`], as the directory mirror itself, which also keeps journal heads.
/// (AMN-CRY-010)
fn mirror_dir_in(state: &StateDir, dir: &Path) -> Result<FileCheckpointMirror, String> {
    let mirror = FileCheckpointMirror::new(dir).map_err(|e| e.to_string())?;
    let inside = match (
        std::fs::canonicalize(dir),
        std::fs::canonicalize(state.root()),
    ) {
        (Ok(mirror), Ok(root)) => mirror.starts_with(root),
        _ => false,
    };
    if inside {
        return Err(format!(
            "the checkpoint mirror {} is inside the state directory; put it on another \
             mount, where whoever can roll the state directory back cannot",
            dir.display()
        ));
    }
    Ok(mirror)
}

/// Why the governance ledger did not open, with the way forward for the mirror cases.
fn ledger_refused(state: &StateDir, mirror: Option<&Path>, e: AuditError) -> String {
    let hint = match (&e, mirror) {
        (AuditError::MirrorMissing(_), Some(dir)) => format!(
            "; if the mirror was lost, or is new for this ledger, verify the ledger and \
             re-seed the mirror with `mg-admin audit checkpoint --state-dir {} --audit-pin \
             <file> --checkpoint-mirror {}`",
            state.root().display(),
            dir.display()
        ),
        (AuditError::RolledBack { .. } | AuditError::MirrorMismatch { .. }, Some(_)) => {
            "; restore a ledger at least as recent as the mirror (docs/ops/BACKUP_RESTORE.md)"
                .to_string()
        }
        _ => String::new(),
    };
    format!("the audit ledger does not open: {e}{hint}")
}

/// Read the pinned audit key: one `<alg> <key-id> <hex>` line, as `mg-admin init`
/// writes to `trust/audit.pub`. Keep the copy the gateway is given somewhere the
/// state directory's writer cannot reach. [MG-SEC-05]
pub fn read_audit_pin(path: &Path) -> Result<PinnedKey, String> {
    PinnedKey::read(path).map_err(|e| e.to_string())
}

pub(crate) fn read_keystore(path: &Path, what: &str, wrap: &RootWrap) -> Result<Keystore, String> {
    Keystore::read(path, wrap)
        .map_err(|e| format!("cannot open the {what} keystore {}: {e}", path.display()))
}

/// A sealer under a keystore's custody root.
fn sealer(keystore: &Keystore) -> Box<dyn Sealer> {
    sealer_mode(keystore, false)
}

/// A sealer under a keystore's custody root; `upgrading` also reads records an
/// earlier build sealed without an origin tag, for the one boot that reseals them.
/// (AMN-CRY-001)
pub(crate) fn sealer_mode(keystore: &Keystore, upgrading: bool) -> Box<dyn Sealer> {
    let kms = Kms::new(fips_provider(), keystore.trust_root());
    if upgrading {
        Box::new(KmsSealer::upgrading(kms))
    } else {
        Box::new(KmsSealer::new(kms))
    }
}

/// A keystore's verifying key and its unsealed signing key. The key is moved out of
/// the custodian once, into the one component that signs with it (`kms` feature
/// `key-export`; AMN-CRY-011). [NFR-PQ-3]
pub(crate) fn unseal(
    keystore: &Keystore,
    what: &str,
) -> Result<(VerifyingKey, SigningKey), String> {
    let verifying_key = keystore.verifying_key.clone();
    let root = keystore
        .signing_root()
        .map_err(|e| format!("cannot unseal the {what} key: {e}"))?;
    let signing_key = root.into_signing_key();
    Ok((verifying_key, signing_key))
}
