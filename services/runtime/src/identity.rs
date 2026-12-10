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
//! The list also says when the next one is due. A list already past it refuses the
//! start; once the one in force goes stale every handshake is refused until a newer
//! one arrives, and the refusal is logged on every reload. The list's age and the time
//! left until it goes stale are exported as gauges
//! ([`ServiceIdentity::export_crl_metrics`]), and a list within a day of going stale
//! is logged as a warning, so an alert fires before the mesh stops. (AMN-CRY-017)
//!
//! Both keystores are opened under the [`RootWrap`] the caller passes (the binary
//! reads the operator's passphrase file); this crate never reads the environment.
//! The audit keystore is unlocked once, at load, and kept. [VLD-ANB-MIDGARD-0007]
//!
//! The service's own ledger opens through [`audit_writer::open_pinned`]: its signing
//! key must be the audit key pinned in the identity directory
//! (`<service>.audit.pub`, written by `mg-admin mesh issue` and `mesh upgrade`, on
//! the identity volume rather than the service's state volume), the whole ledger and
//! its signed checkpoint are verified under that pin before the first append, and a
//! missing ledger is created only when the identity directory holds the first-start
//! marker (`<service>.ledger.first-start`) `mesh issue` writes. Deleting a started
//! service's ledger and checkpoint therefore refuses its start. (AMN-CRY-009)
//! [MG-SEC-05]
//!
//! State sealed by an earlier build, before records carried an origin tag, is
//! resealed once: when the ledger does not yet record
//! [`audit_writer::SEALED_STATE_AUTHENTICATED`], [`ServiceIdentity::data_sealer`]
//! hands out sealers that also read untagged records for the rest of that start,
//! and the ledger records the upgrade. (AMN-CRY-001)

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use attest::keystore::KeystoreRoot;
use attest::{Keystore, RootWrap};
use audit_writer::{
    adopt_ledger, open_pinned, record_sealed_state_upgrade, Adoption, AdoptionKeys, AuditError,
    AuditWriter, FileLedger, LedgerId, LedgerKeys, PinnedKey, Sealer,
};
use kms::{Kms, KmsSealer};
use pq_mtls::{
    decode_anchor, decode_cert, reload_crl_file, spawn_crl_reloader, verify_cert, IdentityCert,
    TrustAnchor,
};
use pqc_agility::backend::fips::{provider as fips_provider, FipsSig};
use pqc_agility::{SigId, SigningKey, VerifyingKey};
use telemetry::{Logger, MetricsRegistry, StdoutJsonSink};

/// How often a running service re-reads its revocation list. [MG-SEC-03]
pub const CRL_RELOAD_INTERVAL: Duration = Duration::from_secs(30);

/// The revocation list file in a service's identity directory.
pub const CRL_FILE: &str = "mesh.crl";

/// Gauge: seconds since the revocation list in force was signed. (AMN-CRY-017)
pub const CRL_AGE_GAUGE: &str = "mesh_crl_age_seconds";
/// Gauge: seconds until the revocation list in force goes stale (negative once it
/// has, when every handshake is refused). Alert well before it reaches zero.
/// (AMN-CRY-017)
pub const CRL_REMAINING_GAUGE: &str = "mesh_crl_seconds_until_stale";
/// Gauge: the version of the revocation list in force. (AMN-CRY-017)
pub const CRL_VERSION_GAUGE: &str = "mesh_crl_version";
/// How close to going stale a list is logged as a warning. (AMN-CRY-017)
pub const CRL_WARN_WITHIN: Duration = Duration::from_secs(86_400);

/// The pinned audit key of `service`'s ledger, in its identity directory: one
/// `<alg> <key-id> <hex>` line. (AMN-CRY-009)
pub fn audit_pin_file(identity_dir: &Path, service: &str) -> PathBuf {
    identity_dir.join(format!("{service}.audit.pub"))
}

/// The marker that lets `service` create its ledger: written by `mg-admin mesh issue`
/// on the identity volume, removed by `mg-admin audit checkpoint --identity-dir` once
/// the ledger exists. Without it a missing ledger refuses the start. (AMN-CRY-009)
pub fn first_start_marker(identity_dir: &Path, service: &str) -> PathBuf {
    identity_dir.join(format!("{service}.ledger.first-start"))
}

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
    /// The identity directory.
    dir: PathBuf,
    /// This start reseals state an earlier build wrote (AMN-CRY-001).
    upgrading: AtomicBool,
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
                    // Stale: every handshake is being refused. (AMN-CRY-017)
                    Err(e @ pq_mtls::MtlsError::CrlStale { .. }) => logger.error(
                        "revocation list is stale: every peer is refused until a newer \
                         list arrives (mg-admin mesh refresh-crl)",
                        &[("reason", &e.to_string())],
                    ),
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
            dir,
            upgrading: AtomicBool::new(false),
        })
    }

    /// Export the revocation list's age, the time left until it goes stale and its
    /// version to `metrics` as of `now` ([`CRL_AGE_GAUGE`], [`CRL_REMAINING_GAUGE`],
    /// [`CRL_VERSION_GAUGE`]), and return the time left (negative once stale).
    /// (AMN-CRY-017) [MG-SEC-03]
    pub fn export_crl_metrics(&self, metrics: &MetricsRegistry, now: u64) -> Option<i64> {
        export_crl_gauges(&self.anchor, metrics, now)
    }

    /// Keep the revocation-list gauges current: export them now and every
    /// [`CRL_RELOAD_INTERVAL`] for the life of the process, logging a warning while the
    /// list is within [`CRL_WARN_WITHIN`] of going stale and an error once it has.
    /// Every service with a health port calls this. (AMN-CRY-017)
    pub fn watch_crl(&self, metrics: Arc<MetricsRegistry>) {
        let anchor = self.anchor.clone();
        let service = self.service.clone();
        let export = move |metrics: &MetricsRegistry| {
            let remaining = export_crl_gauges(&anchor, metrics, crate::unix_seconds());
            let logger = Logger::new(&service, &StdoutJsonSink);
            match remaining {
                Some(left) if left <= 0 => logger.error(
                    "revocation list is stale: every peer is refused",
                    &[("seconds_until_stale", &left.to_string())],
                ),
                Some(left) if (left as u64) < CRL_WARN_WITHIN.as_secs() => logger.warn(
                    "revocation list goes stale soon: re-sign it (mg-admin mesh refresh-crl)",
                    &[("seconds_until_stale", &left.to_string())],
                ),
                _ => {}
            }
        };
        export(&metrics);
        std::thread::spawn(move || loop {
            std::thread::sleep(CRL_RELOAD_INTERVAL);
            export(&metrics);
        });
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
    /// During the one start that upgrades state an earlier build sealed (see the
    /// module documentation), it also reads records without an origin tag, and the
    /// stores opened through it reseal themselves. Call it after
    /// [`audit_writer`](Self::audit_writer). (AMN-CRY-001) [RC-12]
    pub fn data_sealer(&self) -> Result<Box<dyn Sealer>, String> {
        let kms = self.data_kms()?;
        Ok(if self.upgrading.load(Ordering::SeqCst) {
            Box::new(KmsSealer::upgrading(kms))
        } else {
            Box::new(KmsSealer::new(kms))
        })
    }

    /// The KMS over the same custody root, for stores that seal through a KMS directly
    /// (versioned dataset stores). [RC-11]
    pub fn data_kms(&self) -> Result<Kms<KeystoreRoot>, String> {
        let (keystore, _) = self.audit_keystore()?;
        Ok(Kms::new(fips_provider(), keystore.trust_root()))
    }

    /// The audit key the service's ledger is pinned to, from the identity directory.
    /// (AMN-CRY-009)
    pub fn audit_pin(&self) -> Result<PinnedKey, String> {
        let path = audit_pin_file(&self.dir, &self.service);
        PinnedKey::read(&path).map_err(|e| {
            format!(
                "cannot read the pinned audit key {}: {e} (`mg-admin mesh upgrade` writes it \
                 for an identity issued by an earlier build)",
                path.display()
            )
        })
    }

    /// Open the service's own durable audit ledger at `path` — sealed under, and signed
    /// with, its audit keystore — through [`audit_writer::open_pinned`]: the signing
    /// key must be the pinned one, the whole ledger and its checkpoint verify under the
    /// pin before anything is appended, and a missing ledger is created only on a
    /// first start (the identity directory's marker). (AMN-CRY-009) [MG-SEC-05]
    pub fn audit_writer(
        &self,
        path: impl AsRef<Path>,
        ledger_id: &str,
    ) -> Result<AuditWriter<FileLedger>, String> {
        let (keystore, keystore_path) = self.audit_keystore()?;
        let pin = self.audit_pin()?;
        let (verifying_key, signing_key, alg) = unseal_keystore(keystore, keystore_path)?;
        let sealer = |upgrading: bool| -> Box<dyn Sealer> {
            let kms = Kms::new(fips_provider(), keystore.trust_root());
            if upgrading {
                Box::new(KmsSealer::upgrading(kms))
            } else {
                Box::new(KmsSealer::new(kms))
            }
        };
        let path = path.as_ref();
        let first_start = first_start_marker(&self.dir, &self.service).exists();
        let now = crate::unix_seconds().to_string();
        let opened = open_pinned(
            path,
            LedgerId(ledger_id.into()),
            &sealer,
            LedgerKeys {
                scheme: Box::new(FipsSig::new(alg)),
                signing_key,
                verifying_key,
            },
            &pin,
            &fips_provider(),
            first_start,
            &now,
        )
        .map_err(|e| match e {
            AuditError::LedgerMissing(_) => format!(
                "the audit ledger does not open: {e}; a service that has started before \
                 never starts again without its ledger (restore it from backup)"
            ),
            e => format!("the audit ledger does not open or re-verify: {e}"),
        })?;
        let mut writer = opened.writer;
        // A partial final frame a crash left was cut off when the ledger opened; the
        // repair is recorded before anything else is. [VLD-ANB-MIDGARD-0040]
        if writer
            .record_recovery(&now)
            .map_err(|e| format!("the audit ledger repair cannot be recorded: {e}"))?
            .is_some()
        {
            Logger::new(&self.service, &StdoutJsonSink).warn(
                "audit ledger repaired: a partial final frame left by a crash was cut off",
                &[("ledger", ledger_id)],
            );
        }
        if opened.needs_upgrade {
            // State an earlier build sealed is resealed as this start opens it; the
            // ledger records that it was. (AMN-CRY-001)
            self.upgrading.store(true, Ordering::SeqCst);
            record_sealed_state_upgrade(&mut writer, &now)
                .map_err(|e| format!("the sealed-state upgrade cannot be recorded: {e}"))?;
            Logger::new(&self.service, &StdoutJsonSink).warn(
                "sealed state from an earlier build is resealed with origin tags on this start",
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

/// Set the revocation-list gauges for `anchor` at `now`; the time left until the list
/// goes stale, or `None` if no signed list is installed. (AMN-CRY-017)
fn export_crl_gauges(anchor: &TrustAnchor, metrics: &MetricsRegistry, now: u64) -> Option<i64> {
    let (issued_at, next_update) = anchor.crl_times()?;
    let remaining = i64::try_from(next_update)
        .unwrap_or(i64::MAX)
        .saturating_sub(i64::try_from(now).unwrap_or(i64::MAX));
    metrics.describe(
        CRL_AGE_GAUGE,
        "Seconds since the mesh revocation list in force was signed.",
    );
    metrics.describe(
        CRL_REMAINING_GAUGE,
        "Seconds until the mesh revocation list goes stale; at zero every peer is refused.",
    );
    metrics.describe(
        CRL_VERSION_GAUGE,
        "Version of the mesh revocation list in force.",
    );
    metrics.set_gauge(CRL_AGE_GAUGE, &[], now.saturating_sub(issued_at) as f64);
    metrics.set_gauge(CRL_REMAINING_GAUGE, &[], remaining as f64);
    metrics.set_gauge(CRL_VERSION_GAUGE, &[], anchor.crl_version() as f64);
    Some(remaining)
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
    // A ledger an earlier build wrote has frames without an origin tag; its entries
    // are verified by signature here, so it is read, and resealed, through the
    // upgrading sealer. (AMN-CRY-001)
    let sealer = KmsSealer::upgrading(Kms::new(fips_provider(), keystore.trust_root()));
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
