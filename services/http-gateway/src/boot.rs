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

use std::path::Path;

use admin_identity::{DurableAdminPasskeys, DurableIdentityDirectory, RoleCatalog};
use admin_privilege::DurablePrivilege;
use attest::{Keystore, RootWrap};
pub use audit_writer::Adoption;
use audit_writer::{
    adopt_ledger, checkpoint_path, verify_chain, verify_ledger, AdoptionKeys, AuditError,
    AuditWriter, CheckpointMirror, FileCheckpointMirror, FileLedger, LedgerId, LedgerStore,
    PinnedKey, SealedJournal, Sealer, LEDGER_REPAIRED_TORN_TAIL,
};
use fabric::DurableObjectStore;
use governance::Governance;
use iam::{DurableDirectory, Idp, Pbkdf2Hasher};
use kms::{Kms, KmsSealer};
use policy::DefaultPdp;
use pqc_agility::backend::fips::{provider as fips_provider, FipsSig};
use pqc_agility::{OsRng, Rng, SecretBytes, SigningKey, VerifyingKey};

use crate::admin_api::AdminControl;
use crate::admin_totp::DurableAdminTotp;
use crate::approval_journal::APPROVALS_DOMAIN;
use crate::enclosure::Enclosure;
use crate::ontology_file::parse_ontology;
use crate::policy_file::parse_policy;
use crate::state_dir::{
    StateDir, StateLock, BREAKGLASS_LEDGER_ID, IDP_KEY_ID, LEDGER_ID, PRIVILEGE_LEDGER_ID, STORE_ID,
};
use crate::SecuredGateway;
use service_runtime::policy_updates::read_updated;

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
    open_state_dir_mirrored(state, allowed_origins, audit_pin, None, wrap, None)
}

/// [`open_state_dir`], with the governance ledger's checkpoints also kept in the
/// checkpoint mirror `checkpoint_mirror`, a directory outside the state directory:
/// a ledger behind the mirror refuses to boot, and every later checkpoint is written
/// there too. `None` is exactly [`open_state_dir`]. [MG-SEC-05]
///
/// `policy_updates` names the updates made to the policy file first: see
/// [`service_runtime::policy_updates`].
pub fn open_state_dir_mirrored(
    state: &StateDir,
    allowed_origins: Vec<String>,
    audit_pin: &PinnedKey,
    checkpoint_mirror: Option<&Path>,
    wrap: &RootWrap,
    policy_updates: Option<&str>,
) -> Result<ServedEnclosure, String> {
    let lock = StateLock::acquire(state, "http-gateway")?;

    // The issuer key: tokens minted before a restart verify after it. Its custody
    // root seals the identity directory, and the revocations that keep a signed-out
    // token refused after a restart too. [VLD-ANB-MIDGARD-0021]
    let idp_keystore = read_keystore(&state.idp_keystore(), "issuer", wrap)?;
    let directory_sealer = sealer(&idp_keystore);
    let revocations_sealer = sealer(&idp_keystore);
    let microsoft_sealer = sealer(&idp_keystore);
    let passkeys_sealer = sealer(&idp_keystore);
    let totp_sealer = sealer(&idp_keystore);
    let roles_sealer = sealer(&idp_keystore);
    let (idp_vk, idp_sk) = unseal(&idp_keystore, "issuer")?;
    let idp = Idp::from_key(IDP_KEY_ID, idp_vk, idp_sk)
        .map_err(|e| format!("the issuer keystore does not hold a usable IdP key: {e}"))?;

    // The audit key: one ledger across restarts. Its custody root seals the ledger and
    // the object store.
    let audit_keystore = read_keystore(&state.audit_keystore(), "audit", wrap)?;
    let ledger_sealer = sealer(&audit_keystore);
    let store_sealer = sealer(&audit_keystore);
    let privilege_ledger_sealer = sealer(&audit_keystore);
    let privilege_state_sealer = sealer(&audit_keystore);
    let pending_sealer = sealer(&audit_keystore);
    let grants_sealer = sealer(&audit_keystore);
    let windows_sealer = sealer(&audit_keystore);
    let alerts_sealer = sealer(&audit_keystore);
    let breakglass_ledger_sealer = sealer(&audit_keystore);
    let approvals_sealer = sealer(&audit_keystore);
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
    // a mirror, it must not be behind the checkpoint kept off the server either.
    let ledger_id = LedgerId(LEDGER_ID.into());
    let ledger = match checkpoint_mirror {
        None => FileLedger::open(state.ledger(), ledger_sealer, ledger_id),
        Some(dir) => FileLedger::open_mirrored(
            state.ledger(),
            ledger_sealer,
            ledger_id,
            mirror_in(state, dir)?,
        ),
    }
    .map_err(|e| ledger_refused(state, checkpoint_mirror, e))?;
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
    let policy_path = state.policy();
    let policy_text = read_updated(
        &policy_path,
        "http-gateway",
        policy_updates,
        &mut writer,
        crate::now_secs(),
        &mut |line| eprintln!("http-gateway: {line}"),
    )?;
    let audit_entries = writer.entries().len();
    let policy =
        parse_policy(&policy_text).map_err(|e| format!("{}: {e}", policy_path.display()))?;
    let governance = Governance::with_audit(DefaultPdp::new(policy), writer);

    let store = DurableObjectStore::open(state.store(), store_sealer, STORE_ID)
        .map_err(|e| format!("the object store does not open: {e}"))?;
    let directory = DurableDirectory::open(state.directory(), directory_sealer)
        .map_err(|e| format!("the identity directory does not open: {e}"))?;
    let principals = directory.len();
    // Who may sign in with Microsoft, kept with who may sign in at all. [RF-IAM-4]
    let microsoft = crate::microsoft::store::Store::open(state.microsoft(), microsoft_sealer)?;

    // Administration: passkeys, administrators' TOTP secrets and role bindings sealed
    // under the issuer's root, the dual-control ledger and parked enrolments under the
    // audit root. The privilege service signs with its own copy of the audit key, into
    // its own ledger.
    std::fs::create_dir_all(state.admin())
        .map_err(|e| format!("cannot create {}: {e}", state.admin().display()))?;
    let passkeys =
        DurableAdminPasskeys::open(state.admin_passkeys(), passkeys_sealer, fips_provider())
            .map_err(|e| format!("administrator passkeys do not open: {e}"))?;
    // Created on first use; one that does not authenticate refuses to boot.
    // [VLD-ANB-MIDGARD-0008]
    let totp = DurableAdminTotp::open(state.admin_totp(), totp_sealer)
        .map_err(|e| format!("administrator one-time-code secrets do not open: {e}"))?;
    let roles =
        DurableIdentityDirectory::open(state.admin_roles(), roles_sealer, RoleCatalog::standard())
            .map_err(|e| format!("administrator roles do not open: {e}"))?;
    let (privilege_vk, privilege_sk) = unseal(&audit_keystore, "audit")?;
    let privilege = DurablePrivilege::open(
        state.admin_privilege(),
        privilege_ledger_sealer,
        privilege_state_sealer,
        Box::new(FipsSig::new(audit_alg)),
        privilege_sk,
        privilege_vk,
        LedgerId(PRIVILEGE_LEDGER_ID.into()),
    )
    .map_err(|e| format!("the dual-control service does not open: {e:?}"))?;
    let mut admin = AdminControl::open(
        passkeys,
        totp,
        roles,
        privilege,
        state.admin_pending(),
        pending_sealer,
    )?;
    // Delegated role grants parked for a second administrator, under the audit root
    // like parked enrolments. [RF-IAM-5]
    admin.open_grants(state.admin_pending_grants(), grants_sealer)?;
    // Break-glass windows, their alerts and their ledger, under the audit root too: a
    // window still within its time-box is open again until its original end. [RF-AD-2]
    let breakglass_ledger = FileLedger::open_or_create(
        state.admin_breakglass_ledger(),
        breakglass_ledger_sealer,
        LedgerId(BREAKGLASS_LEDGER_ID.into()),
    )
    .map_err(|e| format!("the break-glass ledger does not open: {e}"))?;
    let (breakglass_vk, breakglass_sk) = unseal(&audit_keystore, "audit")?;
    let mut breakglass_audit = AuditWriter::new(
        breakglass_ledger,
        Box::new(FipsSig::new(audit_alg)),
        breakglass_sk,
        breakglass_vk,
        LedgerId(BREAKGLASS_LEDGER_ID.into()),
    );
    breakglass_audit
        .record_recovery(&crate::now_secs().to_string())
        .map_err(|e| format!("the break-glass ledger repair cannot be recorded: {e}"))?;
    admin.open_breakglass(
        state.admin_breakglass(),
        windows_sealer,
        state.admin_alerts(),
        alerts_sealer,
        breakglass_audit,
    )?;
    let administrators = admin.administrators();
    let administrators_with_totp = admin.administrators_with_totp();

    // Human-gate approvals are journalled under the same root as the object store and
    // replayed, so a pending or approved gate survives a restart and a used one stays
    // used. [VLD-ANB-MIDGARD-0039]
    let (approvals, recovered) =
        SealedJournal::open(state.approvals(), approvals_sealer, APPROVALS_DOMAIN)
            .map_err(|e| format!("the approvals journal does not open: {e}"))?;
    let mut enclosure = Enclosure::with_store(store, governance)
        .with_approval_journal(approvals, recovered)
        .map_err(|e| format!("{}: {e}", state.approvals().display()))?;
    // The type registry is not journalled, so the ontology is registered on every boot;
    // the objects already in the store are typed by it. A directory without an
    // ontology file serves no object types.
    let ontology_path = state.ontology();
    let ontology = if ontology_path.exists() {
        let text = std::fs::read_to_string(&ontology_path)
            .map_err(|e| format!("cannot read {}: {e}", ontology_path.display()))?;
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

    // A removal stopped between the directory and the approvals is finished here, before
    // the name can be enrolled again. [FR-AD-5]
    enclosure
        .cancel_orphaned_approvals(
            &|subject| directory.get(subject).is_some(),
            crate::now_secs(),
        )
        .map_err(|e| {
            format!(
                "cannot cancel the approvals of removed users: {}",
                e.detail.unwrap_or_default()
            )
        })?;

    let issuer_vk = idp.verifying_key().clone();
    let gateway =
        SecuredGateway::with_enclosure(fips_provider(), issuer_vk, enclosure, allowed_origins)
            .with_idp(idp, Pbkdf2Hasher::production())
            .with_directory(directory)
            .with_admin(admin)
            .with_microsoft(microsoft)
            .with_revocation_journal(state.revocations(), revocations_sealer)?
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
    AuditWriter::new(
        ledger,
        Box::new(FipsSig::new(audit_alg)),
        audit_sk,
        audit_vk,
        LedgerId(LEDGER_ID.into()),
    )
    .seal_checkpoint()
    .map_err(|e| format!("cannot checkpoint the new audit ledger: {e}"))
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
        let ledger_sealer = sealer(&audit_keystore);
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
    let ledger_sealer = sealer(&audit_keystore);
    let audit_alg = audit_keystore.alg;
    let (audit_vk, audit_sk) = unseal(&audit_keystore, "audit")?;
    audit_pin
        .check(&audit_vk)
        .map_err(|_| "the audit keystore does not hold the pinned audit key".to_string())?;
    let mirror = mirror_in(state, checkpoint_mirror)?;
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

/// The checkpoint mirror in `dir`. It must be an existing directory outside the state
/// directory: a mirror inside it rolls back with it. [MG-SEC-05]
fn mirror_in(state: &StateDir, dir: &Path) -> Result<Box<dyn CheckpointMirror>, String> {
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
    Ok(Box::new(mirror))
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

fn read_keystore(path: &Path, what: &str, wrap: &RootWrap) -> Result<Keystore, String> {
    Keystore::read(path, wrap)
        .map_err(|e| format!("cannot open the {what} keystore {}: {e}", path.display()))
}

/// A sealer under a keystore's custody root.
fn sealer(keystore: &Keystore) -> Box<dyn Sealer> {
    Box::new(KmsSealer::new(Kms::new(
        fips_provider(),
        keystore.trust_root(),
    )))
}

/// A keystore's verifying key and its unsealed signing key. The key is copied out of
/// the custodian once, into the one component that signs with it.
fn unseal(keystore: &Keystore, what: &str) -> Result<(VerifyingKey, SigningKey), String> {
    let verifying_key = keystore.verifying_key.clone();
    let alg = keystore.alg;
    let root = keystore
        .signing_root()
        .map_err(|e| format!("cannot unseal the {what} key: {e}"))?;
    let signing_key = SigningKey::new(
        alg,
        SecretBytes::new(root.expose_signing_key().expose().to_vec()),
    );
    Ok((verifying_key, signing_key))
}
