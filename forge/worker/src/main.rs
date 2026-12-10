//! `forge-worker` — Forge jobs as a running service. [FR-F-2] [FR-F-3] [FR-F-4] [RC-11]
//! [RC-33] [NFR-SEC-1]
//!
//! ```text
//! forge-worker --identity-dir DIR --state-dir DIR --jobs FILE --gateway HOST:PORT
//!              [--service NAME] [--gateway-service NAME] [--purpose P] [--secrets-dir DIR]
//!              [--egress-routes FILE] [--allow-plaintext-egress] [--plaintext-secrets]
//!              [--health-bind ADDR] [--once] [--diagnostics]
//! ```
//!
//! `--identity-dir` holds what `mg-admin mesh issue --service NAME` wrote (NAME defaults
//! to `forge-worker`). `--state-dir` holds the worker's sealed dataset store
//! (`datasets/`), its checkpoints (`checkpoints.journal`) and audit ledger
//! (`worker.ledger`), and is locked while it runs. `--jobs` is the jobs file (see the
//! crate docs); the secrets its sources name are files in `--secrets-dir`, each sealed
//! under the worker's custody root as `NAME.sealed` (`mg-admin forge seal-credential`)
//! and unsealed only for the run that uses it; a plaintext file is read only with
//! `--plaintext-secrets`, and never if others can read it. (AMN-CRY-006)
//!
//! The connectors do not speak TLS. With `--egress-routes`, every network source must
//! be one of the egress broker's local ports (the broker originates TLS 1.3 to a pinned
//! CA); without, every network source must be on loopback. Either way a job that
//! breaks the rule stops the worker at start, before anything connects, unless
//! `--allow-plaintext-egress` accepts the exposure: then the worker starts, logs a
//! security warning and records the override in its audit ledger. (AMN-CRY-002) Records are synced to the enclosure's gateway
//! mesh door at `--gateway`, declared for `--purpose` (default `data-integration`). The
//! door must hold the mesh identity `--gateway-service` (default `http-gateway`); any
//! other is refused before records are sent.
//!
//! Every job runs at start and then every `every` seconds, in the order the file
//! declares them; a run that fails is retried after at most ten seconds. A run resumes
//! from the job's checkpoint, and the new checkpoint is recorded once the gateway has
//! accepted the records. Each run is audited and logged as one JSON line. With `--once`,
//! every job runs once and the worker exits, 1 if any failed. `/healthz`, `/readyz` and
//! `/metrics` are served on `--health-bind` when given. A failed run is logged with its
//! class and a redacted reason; `--diagnostics` adds a debug line with the full
//! detail (hosts, secret names, the source's own text), for an operator diagnosing a
//! source, not for routine running. [VLD-ANB-MIDGARD-0071]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use fabric::LedgerStore;
use forge_connector_sdk::{CredentialResolver, NoCredentials};
use forge_dataset_store::DurableDatasetStore;
use forge_worker::egress::check_transport;
use forge_worker::{parse_jobs, record_failed_run, run_job, Checkpoints, Job, SecretsDir};
use governance::Governance;
use kms::TrustRoot;
use policy::{DefaultPdp, PolicySet};
use service_runtime::{client, spawn_health_port, unix_seconds, Args, DirLock, ServiceIdentity};
use telemetry::{HealthRegistry, Level, Logger, MetricsRegistry, StdoutJsonSink, Toggle};

const USAGE: &str = "usage: forge-worker --identity-dir DIR [--keystore-passphrase-file PATH] --state-dir DIR --jobs FILE \
                     --gateway HOST:PORT [--service NAME] [--gateway-service NAME] \
                     [--purpose P] [--secrets-dir DIR] \
                     [--egress-routes FILE] [--allow-plaintext-egress] [--plaintext-secrets] \
                     [--health-bind ADDR] [--once] [--diagnostics]";

/// The id of the worker's audit ledger.
const LEDGER_ID: &str = "forge-worker-audit";
/// The gateway method records are synced with (`http_gateway::mesh_sync::SYNC_RECORDS`).
const SYNC_RECORDS: &str = "SyncRecords";
/// The gateway's outcome byte for an applied sync.
const ACCEPTED: u8 = 0;
/// Seconds before a failed job runs again (or its interval, if that is shorter).
const RETRY_AFTER_FAILURE: u64 = 10;

fn main() {
    service_runtime::harden_process("forge-worker");
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = match Args::parse(
        &argv,
        &[
            "identity-dir",
            "keystore-passphrase-file",
            "state-dir",
            "jobs",
            "gateway",
            "gateway-service",
            "service",
            "purpose",
            "health-bind",
            "secrets-dir",
            "egress-routes",
        ],
        &[
            "once",
            "diagnostics",
            "allow-plaintext-egress",
            "plaintext-secrets",
        ],
    ) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("forge-worker: {e}\n{USAGE}");
            std::process::exit(2);
        }
    };
    if let Err(e) = run(&args) {
        eprintln!("forge-worker: {e}");
        std::process::exit(1);
    }
}

fn run(args: &Args) -> Result<(), String> {
    let service = args.get("service").unwrap_or("forge-worker");
    let state_dir = Path::new(args.require("state-dir")?);
    let jobs_path = Path::new(args.require("jobs")?);
    let gateway = args.require("gateway")?;
    let purpose = args.get("purpose").unwrap_or("data-integration");
    let gateway_service = args.get("gateway-service").unwrap_or("http-gateway");

    let jobs_text = std::fs::read_to_string(jobs_path)
        .map_err(|e| format!("cannot read {}: {e}", jobs_path.display()))?;
    let base = jobs_path.parent().unwrap_or(Path::new("."));
    let jobs = parse_jobs(&jobs_text, base).map_err(|e| format!("{}: {e}", jobs_path.display()))?;
    let routes = match args.get("egress-routes") {
        Some(routes_path) => {
            let routes_text = std::fs::read_to_string(routes_path)
                .map_err(|e| format!("cannot read {routes_path}: {e}"))?;
            Some(
                forge_worker::egress::parse_routes(&routes_text)
                    .map_err(|e| format!("{routes_path}: {e}"))?,
            )
        }
        None => None,
    };
    // Nothing connects before this: a source the connectors would read in clear across
    // the network stops the worker here, unless the operator accepts it, which is a
    // security event. (AMN-CRY-002) [NFR-SEC-1]
    let mut overrides: Vec<(&str, String)> = Vec::new();
    if let Err(e) = check_transport(&jobs, routes.as_deref()) {
        if !args.flag("allow-plaintext-egress") {
            return Err(e);
        }
        overrides.push(("OVERRIDE plaintext egress", e));
    }
    if args.flag("plaintext-secrets") {
        overrides.push((
            "OVERRIDE plaintext secrets",
            "--plaintext-secrets: connector secrets may be read from plaintext files".into(),
        ));
    }
    let security = Logger::new(service, &StdoutJsonSink);
    for (event, detail) in &overrides {
        security.warn(
            "SECURITY: a transport or secret protection is overridden",
            &[("event", event), ("detail", detail)],
        );
    }

    let metrics = Arc::new(MetricsRegistry::new());
    metrics.describe(
        "forge_job_runs_total",
        "Forge job runs, by job and outcome.",
    );
    if let Some(bind) = args.get("health-bind") {
        if bind.starts_with("0.0.0.0") || bind.starts_with("[::]") {
            eprintln!(
                "forge-worker: WARNING health port binds every interface ({bind}); restrict \
                 it with NetworkPolicy or a pod address. [VLD-ANB-MIDGARD-0027]"
            );
        }
        let mut health = HealthRegistry::new();
        health.register(Box::new(Toggle::new("jobs", true)));
        spawn_health_port(bind, Arc::new(health), metrics.clone())
            .map_err(|e| format!("cannot bind the health port: {e}"))?;
    }

    std::fs::create_dir_all(state_dir)
        .map_err(|e| format!("cannot create {}: {e}", state_dir.display()))?;
    let _lock = DirLock::acquire(state_dir, "worker.lock", service)?;
    let identity = ServiceIdentity::load(
        args.require("identity-dir")?,
        service,
        &service_runtime::RootWrap::Passphrase(&service_runtime::load_passphrase(
            args.get(service_runtime::PASSPHRASE_FLAG),
            std::env::var(service_runtime::PASSPHRASE_ENV).ok(),
        )?),
    )?;
    // The revocation list's age and time to staleness on /metrics. (AMN-CRY-017)
    // [MG-SEC-03]
    identity.watch_crl(metrics.clone());
    let writer = identity.audit_writer(state_dir.join("worker.ledger"), LEDGER_ID)?;
    // The worker decides nothing itself — the gateway authorises every sync — so its
    // governance holds no rules and is used only to record runs.
    let no_rules = PolicySet::new(Vec::new()).map_err(|e| format!("{e:?}"))?;
    let mut audit = Governance::with_audit(DefaultPdp::new(no_rules), writer);
    // Versions and branch refs carry the custody root's origin tag. (AMN-CRY-030)
    let mut store = DurableDatasetStore::open(
        state_dir.join("datasets"),
        identity.data_kms()?,
        identity.data_sealer()?,
    )
    .map_err(|e| format!("the dataset store does not open: {e:?}"))?;
    let mut checkpoints = Checkpoints::open(
        state_dir.join("checkpoints.journal"),
        identity.data_sealer()?,
    )?;
    for (event, detail) in &overrides {
        audit
            .record_event(service, event, detail, unix_seconds())
            .map_err(|e| format!("the override cannot be audited, so it is refused: {e:?}"))?;
    }
    let credentials: Box<dyn CredentialResolver> = match args.get("secrets-dir") {
        Some(dir) => {
            let secrets =
                SecretsDir::new(dir, identity.data_kms()?, args.flag("plaintext-secrets"));
            // Every secret a job names must be there, sealed (or plaintext when
            // allowed) and not readable by others, before any job runs. (AMN-CRY-006)
            secrets.check(jobs.iter().flat_map(Job::secret_names))?;
            Box::new(secrets)
        }
        None => Box::new(NoCredentials),
    };

    let worker = Worker {
        identity: &identity,
        gateway,
        gateway_service,
        purpose,
        service,
        metrics: &metrics,
        credentials: credentials.as_ref(),
        diagnostics: args.flag("diagnostics"),
    };
    let mut synced: Vec<Option<String>> = vec![None; jobs.len()];

    if args.flag("once") {
        let mut failed = 0;
        for (job, last) in jobs.iter().zip(synced.iter_mut()) {
            if !worker.run(job, &mut store, &mut audit, last, &mut checkpoints) {
                failed += 1;
            }
        }
        return if failed == 0 {
            Ok(())
        } else {
            Err(format!("{failed} job(s) failed"))
        };
    }

    let mut due = vec![0u64; jobs.len()];
    loop {
        for (i, job) in jobs.iter().enumerate() {
            if unix_seconds() >= due[i] {
                // A panic in one job's connector is a failed run, retried like any other,
                // not the end of the scheduler and every other job with it.
                // [NFR-SEC-1] [VLD-ANB-MIDGARD-0009]
                let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    worker.run(
                        job,
                        &mut store,
                        &mut audit,
                        &mut synced[i],
                        &mut checkpoints,
                    )
                }))
                .unwrap_or_else(|_| {
                    Logger::new(service, &StdoutJsonSink)
                        .error("job run panicked", &[("job", &job.id)]);
                    false
                });
                // A failed run — the gateway not reachable yet, or a link to an object
                // another job has not synced yet — is retried soon, not a whole
                // interval later.
                let wait = if ok {
                    job.every
                } else {
                    job.every.min(RETRY_AFTER_FAILURE)
                };
                due[i] = unix_seconds().saturating_add(wait);
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

struct Worker<'a> {
    identity: &'a ServiceIdentity,
    gateway: &'a str,
    gateway_service: &'a str,
    purpose: &'a str,
    service: &'a str,
    metrics: &'a MetricsRegistry,
    credentials: &'a dyn CredentialResolver,
    /// Whether a failed run's full detail is logged at debug level.
    diagnostics: bool,
}

impl Worker<'_> {
    /// Run one job from its checkpoint and sync its records — unless there are none, or a
    /// source read in full yields a version already synced; then record the new
    /// checkpoint, only once the gateway has accepted the records. Audit, count and log
    /// the outcome. Returns whether the run succeeded.
    fn run<R: TrustRoot, L: LedgerStore>(
        &self,
        job: &Job,
        store: &mut DurableDatasetStore<R>,
        audit: &mut Governance<L>,
        synced: &mut Option<String>,
        checkpoints: &mut Checkpoints,
    ) -> bool {
        let logger = Logger::new(self.service, &StdoutJsonSink);
        let now = unix_seconds();
        let resume = checkpoints.get(&job.id).map(str::to_string);
        let result = run_job(job, store, self.credentials, resume.as_deref()).and_then(|run| {
            if run.objects == 0 && run.links == 0 {
                return Ok((run, "nothing new", "the source had no new rows".to_string()));
            }
            if run.checkpoint.is_none() && synced.as_deref() == Some(run.version.as_str()) {
                return Ok((run, "unchanged", "already synced".to_string()));
            }
            let response = client::call(
                self.identity,
                self.gateway,
                self.gateway_service,
                self.purpose,
                SYNC_RECORDS,
                run.records.as_bytes(),
            )?;
            let (code, body) = response
                .split_first()
                .ok_or_else(|| "the gateway sent an empty response".to_string())?;
            let message = String::from_utf8_lossy(body).into_owned();
            if *code != ACCEPTED {
                return Err(format!("the gateway refused the sync: {message}").into());
            }
            *synced = Some(run.version.clone());
            Ok((run, "synced", message))
        });
        let result = result.and_then(|(run, outcome, message)| {
            if let Some(checkpoint) = &run.checkpoint {
                checkpoints.record(&job.id, checkpoint)?;
            }
            Ok((run, outcome, message))
        });

        match result {
            Ok((run, outcome, message)) => {
                let short = run.version.get(..16).unwrap_or(&run.version);
                let recorded = audit.record_event(
                    self.service,
                    "RUN forge job",
                    &format!("job:{}:{short}:{outcome}", job.id),
                    now,
                );
                self.metrics.inc(
                    "forge_job_runs_total",
                    &[("job", &job.id), ("outcome", outcome)],
                );
                logger.info(
                    "job run",
                    &[
                        ("job", &job.id),
                        ("outcome", outcome),
                        ("version", &run.version),
                        ("changed", &run.changed.to_string()),
                        ("rows", &run.rows.to_string()),
                        ("objects", &run.objects.to_string()),
                        ("links", &run.links.to_string()),
                        ("message", &message),
                    ],
                );
                if let Err(e) = recorded {
                    logger.error(
                        "job run not audited",
                        &[("job", &job.id), ("reason", &format!("{e:?}"))],
                    );
                    return false;
                }
                true
            }
            Err(reason) => {
                let recorded = record_failed_run(audit, self.service, &job.id, reason.class(), now);
                self.metrics.inc(
                    "forge_job_runs_total",
                    &[("job", &job.id), ("outcome", "failed")],
                );
                logger.error(
                    "job run failed",
                    &[
                        ("job", &job.id),
                        ("class", reason.class()),
                        ("reason", &reason.to_string()),
                    ],
                );
                if self.diagnostics {
                    logger.log(
                        Level::Debug,
                        "job run failed",
                        &[("job", &job.id), ("diagnostic", reason.diagnostic())],
                    );
                }
                // As on success: a failure the ledger did not record is said so.
                // [VLD-ANB-MIDGARD-0072]
                if let Err(e) = recorded {
                    logger.error(
                        "job run not audited",
                        &[("job", &job.id), ("reason", &format!("{e:?}"))],
                    );
                }
                false
            }
        }
    }
}
