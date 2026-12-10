//! A service's mesh identity, loaded from the directory `mg-admin mesh issue` wrote:
//! its certificate, the mesh trust anchor, the CA-signed revocation list, its identity
//! key, and its own durable, PQ-signed audit ledger. Loading fails closed.
//! [NFR-SEC-1] [RC-35] [AC-M-4]
//!
//! The revocation list (`mesh.crl`) is required, and is re-read every
//! [`CRL_RELOAD_INTERVAL`] for as long as the process runs: a newer list the operator
//! drops in (`mg-admin mesh revoke`) takes effect on the next handshake, with no
//! restart. A list that does not verify, or is older than the one in force, is refused
//! and logged, and the one in force stays. [MG-SEC-03]
//!
//! Both keystores are opened under the [`RootWrap`] the caller passes (the binary
//! reads the operator's passphrase file); this crate never reads the environment.
//! The audit keystore is unlocked once, at load, and kept. [VLD-ANB-MIDGARD-0007]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use attest::keystore::KeystoreRoot;
use attest::{Keystore, RootWrap};
use audit_writer::{
    adopt_ledger, verify_chain, Adoption, AdoptionKeys, AuditWriter, FileLedger, LedgerId,
    PinnedKey, Sealer,
};
use kms::{Kms, KmsSealer};
use pq_mtls::{
    decode_anchor, decode_cert, reload_crl_file, spawn_crl_reloader, verify_cert, IdentityCert,
    TrustAnchor,
};
use pqc_agility::backend::fips::{provider as fips_provider, FipsSig};
use pqc_agility::{SigId, SigningKey, VerifyingKey};
use telemetry::{Logger, StdoutJsonSink};

/// How often a running service re-reads its revocation list. [MG-SEC-03]
pub const CRL_RELOAD_INTERVAL: Duration = Duration::from_secs(30);

/// The revocation list file in a service's identity directory.
pub const CRL_FILE: &str = "mesh.crl";

/// Everything a service presents and verifies on the mesh.
pub struct ServiceIdentity {
    /// The service's name, as its certificate states it.
    pub service: String,
    /// Its certificate.
    pub cert: IdentityCert,
    /// The key the certificate binds.
    pub signing_key: Arc<SigningKey>,
    /// The mesh trust anchor peers are verified against.
    pub anchor: TrustAnchor,
    /// The audit keystore, unlocked at load, if the directory has one.
    audit: Option<(Keystore, PathBuf)>,
}

impl ServiceIdentity {
    /// Load `service`'s identity from `dir`. Refuses a certificate that names another
    /// service, does not verify against the anchor, is outside its validity window or
    /// is revoked; a missing or unsigned revocation list; and an identity keystore that
    /// does not hold the certified key. Both keystores are unlocked under `wrap`.
    /// Starts the revocation list reloader.
    pub fn load(dir: impl AsRef<Path>, service: &str, wrap: &RootWrap) -> Result<Self, String> {
        let dir = dir.as_ref().to_path_buf();
        let cert_path = dir.join(format!("{service}.cert"));
        let cert = decode_cert(&read(&cert_path)?)
            .map_err(|e| format!("{} is not a certificate: {e:?}", cert_path.display()))?;
        let anchor_path = dir.join("mesh.anchor");
        let anchor = decode_anchor(&read(&anchor_path)?)
            .map_err(|e| format!("{} is not a trust anchor: {e:?}", anchor_path.display()))?;

        if cert.identity.id.0 != service {
            return Err(format!(
                "{} is issued to '{}', not '{service}'",
                cert_path.display(),
                cert.identity.id.0
            ));
        }
        let crl_path = dir.join(CRL_FILE);
        reload_crl_file(&anchor, &crl_path, &fips_provider()).map_err(|e| {
            format!(
                "{} is not a revocation list signed by {}: {e}",
                crl_path.display(),
                anchor_path.display()
            )
        })?;
        verify_cert(&cert, &anchor, &fips_provider(), crate::unix_seconds()).map_err(|e| {
            format!(
                "{} does not verify against {}: {e:?}",
                cert_path.display(),
                anchor_path.display()
            )
        })?;

        let keystore_path = dir.join(format!("{service}.keystore"));
        let (verifying_key, signing_key, _) = unseal(&keystore_path, wrap)?;
        if verifying_key != cert.identity.verifying_key {
            return Err(format!(
                "{} does not hold the key {} certifies",
                keystore_path.display(),
                cert_path.display()
            ));
        }

        let audit_path = dir.join(format!("{service}.audit.keystore"));
        let audit = if audit_path.exists() {
            Some((
                open_keystore(&audit_path, "audit keystore", wrap)?,
                audit_path,
            ))
        } else {
            None
        };

        let log_service = service.to_string();
        spawn_crl_reloader(
            anchor.clone(),
            crl_path,
            CRL_RELOAD_INTERVAL,
            fips_provider(),
            move |outcome| {
                let logger = Logger::new(&log_service, &StdoutJsonSink);
                match outcome {
                    Ok(_) => logger.info("revocation list updated", &[]),
                    Err(e) => logger.warn("revocation list refused", &[("reason", &e.to_string())]),
                }
            },
        );

        Ok(Self {
            service: service.to_string(),
            cert,
            signing_key: Arc::new(signing_key),
            anchor,
            audit,
        })
    }

    /// When the service's certificate expires (Unix seconds). [MG-SEC-02]
    pub fn not_after(&self) -> u64 {
        self.cert.terms.not_after
    }

    /// The service's roles, as its certificate states them.
    pub fn roles(&self) -> Vec<&str> {
        self.cert
            .identity
            .roles
            .iter()
            .map(|r| r.0.as_str())
            .collect()
    }

    /// A sealer for the service's own durable state — its journals and stores — under
    /// the custody root of its audit keystore, the root its ledger is sealed under.
    /// [RC-12]
    pub fn data_sealer(&self) -> Result<Box<dyn Sealer>, String> {
        Ok(Box::new(KmsSealer::new(self.data_kms()?)))
    }

    /// The KMS over the same custody root, for stores that seal through a KMS directly
    /// (versioned dataset stores). [RC-11]
    pub fn data_kms(&self) -> Result<Kms<KeystoreRoot>, String> {
        let (keystore, _) = self.audit_keystore()?;
        Ok(Kms::new(fips_provider(), keystore.trust_root()))
    }

    /// Open the service's own durable audit ledger at `path` — sealed under, and signed
    /// with, its audit keystore — and re-verify every recovered entry before returning
    /// it, so nothing is appended to a chain that does not verify.
    pub fn audit_writer(
        &self,
        path: impl AsRef<Path>,
        ledger_id: &str,
    ) -> Result<AuditWriter<FileLedger>, String> {
        let (keystore, keystore_path) = self.audit_keystore()?;
        let sealer = KmsSealer::new(Kms::new(fips_provider(), keystore.trust_root()));
        let (verifying_key, signing_key, alg) = unseal_keystore(keystore, keystore_path)?;

        let ledger =
            FileLedger::open_or_create(path.as_ref(), Box::new(sealer), LedgerId(ledger_id.into()))
                .map_err(|e| format!("the audit ledger does not open: {e}"))?;
        let mut writer = AuditWriter::new(
            ledger,
            Box::new(FipsSig::new(alg)),
            signing_key,
            verifying_key.clone(),
            LedgerId(ledger_id.into()),
        );
        let resolver =
            move |a: SigId| -> Option<VerifyingKey> { (a == alg).then(|| verifying_key.clone()) };
        verify_chain(
            writer.entries(),
            &fips_provider(),
            &LedgerId(ledger_id.into()),
            &resolver,
        )
        .map_err(|e| format!("the audit ledger does not re-verify: {e:?}"))?;
        // A partial final frame a crash left was cut off when the ledger opened; the
        // repair is recorded before anything else is. [VLD-ANB-MIDGARD-0040]
        if writer
            .record_recovery(&crate::unix_seconds().to_string())
            .map_err(|e| format!("the audit ledger repair cannot be recorded: {e}"))?
            .is_some()
        {
            Logger::new(&self.service, &StdoutJsonSink).warn(
                "audit ledger repaired: a partial final frame left by a crash was cut off",
                &[("ledger", ledger_id)],
            );
        }
        Ok(writer)
    }

    fn audit_keystore(&self) -> Result<(&Keystore, &Path), String> {
        self.audit
            .as_ref()
            .map(|(keystore, path)| (keystore, path.as_path()))
            .ok_or_else(|| {
                format!(
                    "the identity directory has no {}.audit.keystore",
                    self.service
                )
            })
    }
}

/// Adopt a service's own audit ledger written before ledgers had checkpoints, the
/// ledger [`ServiceIdentity::audit_writer`] opens: read it under the service's audit
/// keystore in `identity_dir`, verify every entry, and record its first signed
/// checkpoint, so the service starts again after an upgrade. The entries are verified
/// under `pin` when one is given (a copy of the audit key kept apart from the
/// keystore), else under the keystore's own key, which is what the service itself
/// checked them under before. A ledger already checkpointed, or absent, is left alone.
/// `mg-admin audit checkpoint --identity-dir` calls this; the audit keystore is
/// unlocked under `wrap`. [MG-SEC-05] [VLD-ANB-MIDGARD-0007]
pub fn checkpoint_service_ledger(
    identity_dir: &Path,
    service: &str,
    ledger: &Path,
    ledger_id: &str,
    pin: Option<&PinnedKey>,
    wrap: &RootWrap,
) -> Result<Adoption, String> {
    // A service that has not run yet has no ledger, and may have no keystore either.
    if !ledger.exists() && !audit_writer::checkpoint_path(ledger).exists() {
        return Ok(Adoption::Absent);
    }
    let path = identity_dir.join(format!("{service}.audit.keystore"));
    let keystore = open_keystore(&path, "audit keystore", wrap)?;
    let sealer = KmsSealer::new(Kms::new(fips_provider(), keystore.trust_root()));
    let (verifying_key, signing_key, alg) = unseal_keystore(&keystore, &path)?;
    if let Some(pin) = pin {
        pin.check(&verifying_key)
            .map_err(|_| format!("{} does not hold the pinned audit key", path.display()))?;
    }
    let own = verifying_key.clone();
    let verify_under = move |a: SigId| -> Option<VerifyingKey> {
        match pin {
            Some(pin) => pin.resolve(a),
            None => (a == alg).then(|| own.clone()),
        }
    };
    adopt_ledger(
        ledger,
        Box::new(sealer),
        LedgerId(ledger_id.into()),
        &fips_provider(),
        AdoptionKeys {
            scheme: Box::new(FipsSig::new(alg)),
            signing_key,
            verifying_key,
            verify_under: &verify_under,
        },
    )
    .map_err(|e| format!("cannot adopt the audit ledger {}: {e}", ledger.display()))
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

fn open_keystore(path: &Path, what: &str, wrap: &RootWrap) -> Result<Keystore, String> {
    Keystore::read(path, wrap)
        .map_err(|e| format!("cannot open the {what} {}: {e}", path.display()))
}

fn unseal(path: &Path, wrap: &RootWrap) -> Result<(VerifyingKey, SigningKey, SigId), String> {
    unseal_keystore(&open_keystore(path, "keystore", wrap)?, path)
}

/// A keystore's verifying key, its unsealed signing key, and their algorithm.
fn unseal_keystore(
    keystore: &Keystore,
    path: &Path,
) -> Result<(VerifyingKey, SigningKey, SigId), String> {
    let verifying_key = keystore.verifying_key.clone();
    let alg = keystore.alg;
    // Moved out of the custodian into the identity that signs with it (`kms` feature
    // `key-export`; AMN-CRY-011). [NFR-PQ-3]
    let root = keystore
        .signing_root()
        .map_err(|e| format!("cannot unseal {}: {e}", path.display()))?;
    let signing_key = root.into_signing_key();
    Ok((verifying_key, signing_key, alg))
}
