//! The on-disk layout of an enclosure's state directory — shared by `mg-admin`, which
//! creates it and enrols principals, and the gateway, which serves from it — and the
//! lock that keeps the two from writing the same journals at once. [RC-09] [RC-10]
//! [RC-29]
//!
//! ```text
//! <state-dir>/
//!   keys/idp.keystore      ML-DSA-65 issuer key; its custody root seals the directory
//!   keys/audit.keystore    ML-DSA-65 audit key; its custody root seals ledger and store
//!   keys/actor-hash.key    HMAC key unenrolled usernames are hashed under (0600)
//!   keys/token.keystore    ML-DSA-65 token key, apart from the issuer (CA) key; absent in
//!                          a directory made before it, whose issuer key then signs tokens
//!   keys/token.previous.keystore  the token key rotated out, trusted until its tokens
//!                          expire (optional)
//!   keys/password-pepper.key  Argon2id pepper, 32 to 64 bytes (optional, 0600)
//!   password-denylist.txt  known-compromised passwords, one per line (optional)
//!   login-locks.journal    names locked by failed logins, kept across a restart (sealed)
//!   trust/idp.pub          issuer verifying key, `<alg> <key-id> <hex>`
//!   trust/audit.pub        audit verifying key, same format
//!   policy.json            the discretionary rules the PDP enforces
//!   ontology.json          object types, link types and actions (registered each boot)
//!   retention.json         retention periods per object type, in days (optional,
//!                          approved like policy.json; enforced at boot)
//!   identity.directory     enrolled principals (sealed, append-only, compacted)
//!   identity.directory.keys  each principal's data key, sealed: shredding one erases
//!                          the principal from every copy of the directory
//!   revocations.journal    session tokens signed out before expiry (sealed, append-only)
//!   governance.ledger      the PQ-signed audit ledger (sealed, append-only)
//!   objects.store          the object fabric's objects and links (sealed, append-only,
//!                          compacted)
//!   objects.store.keys     each object's and link's data key, sealed (AMN-SOC-009)
//!   approvals.journal      human-gate approvals and their state changes (sealed)
//!   admin/passkeys.journal administrators' public passkeys (sealed, append-only)
//!   admin/roles.journal    administrators' role bindings (sealed, append-only)
//!   admin/privilege/       the dual-control service's ledger and in-flight approvals
//!   admin/pending.journal  enrolments waiting for a second administrator (sealed)
//!   admin/totp.journal     administrators' TOTP secrets and last accepted steps (sealed)
//!   midgard.lock           present while a gateway or mg-admin holds the directory
//! ```
//!
//! The keystores are the custody devices (see `attest::keystore`). Each keystore's
//! custody root is wrapped under the keystore passphrase (format version 3), so `keys/`
//! alone, or a backup of it, does not unseal anything; `keys/` and the passphrase
//! together sign as the enclosure and read its data, so keep the passphrase apart from
//! this directory. `mg-admin init` creates `keys/` 0700 and each keystore 0600.
//! `trust/` holds only public keys. [VLD-ANB-MIDGARD-0007]

use std::path::{Path, PathBuf};

use service_runtime::DirLock;

/// The lock file's name inside the state directory.
const LOCK_FILE: &str = "midgard.lock";

/// Key id of the IdP issuer key.
pub const IDP_KEY_ID: &str = "midgard-idp";
/// Key id of the governance audit key.
pub const AUDIT_KEY_ID: &str = "midgard-audit";
/// Id of the governance audit ledger.
pub const LEDGER_ID: &str = "midgard-governance";
/// Id of the object fabric's store.
pub const STORE_ID: &str = "midgard-objects";
/// Id of the dual-control service's audit ledger.
pub const PRIVILEGE_LEDGER_ID: &str = "midgard-admin-privilege";

/// Paths inside one enclosure's state directory.
#[derive(Debug, Clone)]
pub struct StateDir {
    root: PathBuf,
}

impl StateDir {
    /// The state directory rooted at `root`. Nothing is created or read.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The directory itself.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where the keystores live.
    pub fn keys(&self) -> PathBuf {
        self.root.join("keys")
    }

    /// The key unenrolled usernames are hashed under before they reach the ledger:
    /// 32 random bytes, created on first boot. Back it up with the keystores, or
    /// `unknown:` actors written before a restore stop matching those written after.
    /// [AC-27.4] [VLD-ANB-MIDGARD-0065]
    pub fn actor_hash_key(&self) -> PathBuf {
        self.keys().join("actor-hash.key")
    }

    /// Where the exported verifying keys live.
    pub fn trust(&self) -> PathBuf {
        self.root.join("trust")
    }

    /// The IdP issuer keystore.
    pub fn idp_keystore(&self) -> PathBuf {
        self.keys().join("idp.keystore")
    }

    /// The token keystore: access tokens are signed with it, not the issuer key.
    /// (AMN-CRY-020) [NFR-SEC-2]
    pub fn token_keystore(&self) -> PathBuf {
        self.keys().join("token.keystore")
    }

    /// The token key rotated out, whose tokens are still accepted until they expire.
    /// (AMN-CRY-020)
    pub fn previous_token_keystore(&self) -> PathBuf {
        self.keys().join("token.previous.keystore")
    }

    /// The Argon2id pepper, if the operator has provisioned one. (AMN-CRY-026)
    pub fn password_pepper(&self) -> PathBuf {
        self.keys().join("password-pepper.key")
    }

    /// Names locked by failed logins, kept across a restart. (AMN-CRY-024)
    pub fn login_locks(&self) -> PathBuf {
        self.root.join("login-locks.journal")
    }

    /// The operator's list of known-compromised passwords, if any. (AMN-CRY-026)
    pub fn password_denylist(&self) -> PathBuf {
        self.root.join("password-denylist.txt")
    }

    /// The governance audit keystore.
    pub fn audit_keystore(&self) -> PathBuf {
        self.keys().join("audit.keystore")
    }

    /// The issuer verifying key, as a trust-anchor line.
    pub fn idp_trust_anchor(&self) -> PathBuf {
        self.trust().join("idp.pub")
    }

    /// The audit verifying key, as a trust-anchor line.
    pub fn audit_trust_anchor(&self) -> PathBuf {
        self.trust().join("audit.pub")
    }

    /// The policy file.
    pub fn policy(&self) -> PathBuf {
        self.root.join("policy.json")
    }

    /// The ontology file.
    pub fn ontology(&self) -> PathBuf {
        self.root.join("ontology.json")
    }

    /// The operator's retention periods, if any: approved like the policy, and
    /// enforced at every boot and by `mg-admin retention sweep`. (AMN-SOC-009)
    pub fn retention(&self) -> PathBuf {
        self.root.join("retention.json")
    }

    /// The durable identity directory.
    pub fn directory(&self) -> PathBuf {
        self.root.join("identity.directory")
    }

    /// Session tokens signed out before their expiry, sealed under the issuer's root.
    /// [VLD-ANB-MIDGARD-0021]
    pub fn revocations(&self) -> PathBuf {
        self.root.join("revocations.journal")
    }

    /// The durable audit ledger.
    pub fn ledger(&self) -> PathBuf {
        self.root.join("governance.ledger")
    }

    /// The durable object store.
    pub fn store(&self) -> PathBuf {
        self.root.join("objects.store")
    }

    /// The human-gate approvals journal. [VLD-ANB-MIDGARD-0039]
    pub fn approvals(&self) -> PathBuf {
        self.root.join("approvals.journal")
    }

    /// Where administration state lives.
    pub fn admin(&self) -> PathBuf {
        self.root.join("admin")
    }

    /// Administrators' public passkeys.
    pub fn admin_passkeys(&self) -> PathBuf {
        self.admin().join("passkeys.journal")
    }

    /// Administrators' role bindings.
    pub fn admin_roles(&self) -> PathBuf {
        self.admin().join("roles.journal")
    }

    /// The dual-control service's ledger and in-flight approvals.
    pub fn admin_privilege(&self) -> PathBuf {
        self.admin().join("privilege")
    }

    /// Enrolments waiting for a second administrator.
    pub fn admin_pending(&self) -> PathBuf {
        self.admin().join("pending.journal")
    }

    /// Administrators' TOTP secrets and last accepted steps: their second factor.
    /// [VLD-ANB-MIDGARD-0008]
    pub fn admin_totp(&self) -> PathBuf {
        self.admin().join("totp.journal")
    }

    /// The lock file.
    pub fn lock(&self) -> PathBuf {
        self.root.join(LOCK_FILE)
    }
}

/// Exclusive use of a state directory, released when dropped — a [`DirLock`] on
/// `midgard.lock`, which takes over a lock whose holder has died.
#[derive(Debug)]
pub struct StateLock {
    _lock: DirLock,
}

impl StateLock {
    /// Take the lock, or explain who holds it.
    pub fn acquire(state: &StateDir, holder: &str) -> Result<Self, String> {
        DirLock::acquire(state.root(), LOCK_FILE, holder).map(|lock| Self { _lock: lock })
    }
}
