//! `heimdall-receiver` — takes authorised orders from Heimdall and hands them over, or
//! drives equipment through a site's own command. [RF-H-4] [FR-H-5] [NFR-SEC-1]
//!
//! ```text
//! heimdall-receiver --identity-dir DIR --state-dir DIR --service NAME
//!                   [--inbox DIR] [--driver COMMAND [--driver-timeout SECONDS]]
//!                   [--stop-file PATH] [--purpose P]
//!                   [--resource-marking BAND[:COMPARTMENT,...]]
//!                   [--bind ADDR] [--health-bind ADDR] [mesh limits]
//! ```
//!
//! `--identity-dir` holds what `mg-admin mesh issue --service NAME` wrote; NAME is the
//! `server` that `heimdall-feed`'s `connectors.json` names. `--state-dir` holds
//! `policy.json` (the rules for `OpenChannel` and `SubmitOrder`), `receiver.json` (the
//! Heimdall it answers to, and the action types it accepts with its own limits), and
//! the service's sealed `orders.journal` and `receiver.ledger`.
//!
//! A hand-off is written to `--inbox` as `<ticket>.json` beside the signed original,
//! `<ticket>.order`. Direct control runs `--driver` once per order, with the order as
//! JSON on standard input and an empty environment: exit status 0 means it was carried
//! out, and the first line of output is the detail the receipt carries. It may run for
//! `--driver-timeout` seconds (default 15); keep that below the connector's `timeout`.
//! An order is over when everything the command started has ended, and one that overruns
//! has all of it killed; a process that detaches itself (`setsid`, a daemon) cannot be
//! stopped this way. Orders are carried out one at a time. Linux only.
//!
//! While `--stop-file` exists every order is declined. It is checked as each order is
//! about to run; it does not stop a command already running.

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gateway::Gateway;
use governance::Governance;
use heimdall_connector::driver::CommandDriver;
use heimdall_connector::receiver::{Accepts, Driver, Inbox, Receiver, Setup};
use policy::{DefaultPdp, PolicyDecisionPoint, Purpose, Resource, ResourceId};
use pqc_agility::backend::fips::provider as fips_provider;
use service_runtime::marking::{open_marking, parse_marking};
use service_runtime::policy_file::parse_policy;
use service_runtime::{
    apply_mesh_limits, mesh_limits_from_args, serve_mesh_with, spawn_health_port, unix_seconds,
    Args, DirLock, MeshLimits, ServiceIdentity,
};
use telemetry::{HealthRegistry, Logger, MetricsRegistry, StdoutJsonSink, Toggle};

const USAGE: &str = "usage: heimdall-receiver --identity-dir DIR \
                     [--keystore-passphrase-file PATH] --state-dir DIR --service NAME \
                     [--inbox DIR] [--driver COMMAND [--driver-timeout SECONDS]] \
                     [--stop-file PATH] [--purpose P] \
                     [--resource-marking BAND[:COMPARTMENT,...]] [--bind ADDR] \
                     [--health-bind ADDR] [--max-connections N] [--idle-timeout SECONDS] \
                     [--rate-burst N] [--rate-per-sec N] [--requests-per-conn N]";

/// The id of the service's audit ledger.
const LEDGER_ID: &str = "heimdall-receiver-audit";

fn main() {
    service_runtime::harden_process("heimdall-receiver");
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let parsed = Args::parse(
        &argv,
        &[
            "identity-dir",
            "keystore-passphrase-file",
            "state-dir",
            "service",
            "inbox",
            "driver",
            "driver-timeout",
            "stop-file",
            "purpose",
            "resource-marking",
            "bind",
            "health-bind",
            "max-connections",
            "idle-timeout",
            "rate-burst",
            "rate-per-sec",
            "requests-per-conn",
        ],
        &[],
    )
    .and_then(|args| mesh_limits_from_args(&args).map(|limits| (args, limits)));
    let (args, limits) = match parsed {
        Ok(v) => v,
        Err(e) => {
            eprintln!("heimdall-receiver: {e}\n{USAGE}");
            std::process::exit(2);
        }
    };
    if let Err(e) = run(&args, &limits) {
        eprintln!("heimdall-receiver: {e}");
        std::process::exit(1);
    }
}

fn run(args: &Args, limits: &MeshLimits) -> Result<(), String> {
    let service = args.require("service")?;
    let state_dir = Path::new(args.require("state-dir")?);
    let purpose = args.get("purpose").unwrap_or("situational-awareness");
    let marking = match args.get("resource-marking") {
        Some(spec) => parse_marking(spec).map_err(|e| format!("--resource-marking: {e}"))?,
        None => open_marking(),
    };
    let driver_timeout = match args.get("driver-timeout") {
        None => 15,
        Some(v) => v
            .parse::<u64>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| format!("--driver-timeout {v}: not a positive number of seconds"))?,
    };

    let state_ready = Arc::new(Toggle::new("orders", false));
    let mesh_ready = Arc::new(Toggle::new("mesh-listener", false));
    let mut health = HealthRegistry::new();
    health.register(Box::new(state_ready.clone()));
    health.register(Box::new(mesh_ready.clone()));
    let metrics = Arc::new(MetricsRegistry::new());
    let health_addr = spawn_health_port(
        args.get("health-bind").unwrap_or("127.0.0.1:9090"),
        Arc::new(health),
        metrics.clone(),
    )
    .map_err(|e| format!("cannot bind the health port: {e}"))?;

    let _lock = DirLock::acquire(state_dir, "receiver.lock", service)?;
    let identity = ServiceIdentity::load(
        args.require("identity-dir")?,
        service,
        &service_runtime::RootWrap::Passphrase(&service_runtime::load_passphrase(
            args.get(service_runtime::PASSPHRASE_FLAG),
            std::env::var(service_runtime::PASSPHRASE_ENV).ok(),
        )?),
    )?;
    let read = |name: &str| {
        let path = state_dir.join(name);
        std::fs::read_to_string(&path)
            .map(|t| (t, path.display().to_string()))
            .map_err(|e| format!("cannot read {}: {e}", path.display()))
    };
    let (policy_text, policy_path) = read("policy.json")?;
    let pdp = || -> Result<DefaultPdp, String> {
        parse_policy(&policy_text)
            .map(DefaultPdp::new)
            .map_err(|e| format!("{policy_path}: {e}"))
    };
    let (accepts, accepts_path) = read("receiver.json")?;
    let accepts = Accepts::parse(&accepts).map_err(|e| format!("{accepts_path}: {e}"))?;
    let from = accepts.from().to_string();

    let inbox = match args.get("inbox") {
        None => None,
        Some(dir) if Path::new(dir).is_dir() => {
            Some(Box::new(Inbox(PathBuf::from(dir))) as Box<dyn Driver>)
        }
        Some(dir) => return Err(format!("--inbox {dir}: not a directory")),
    };
    let driver = match args.get("driver") {
        None => None,
        Some(_) if !cfg!(target_os = "linux") => {
            return Err("--driver needs Linux: it stops a command with all it started".into())
        }
        Some(command) if Path::new(command).is_file() => Some(Box::new(CommandDriver::new(
            PathBuf::from(command),
            Duration::from_secs(driver_timeout),
        )) as Box<dyn Driver>),
        Some(command) => return Err(format!("--driver {command}: no such file")),
    };
    let governance = Governance::with_audit(
        pdp()?,
        identity.audit_writer(state_dir.join("receiver.ledger"), LEDGER_ID)?,
    );
    let resource = |id: &str| Resource {
        id: ResourceId(id.into()),
        marking: marking.clone(),
        allowed_purposes: [Purpose(purpose.to_string())].into_iter().collect(),
    };
    let receiver = Receiver::open(
        Setup {
            cert: identity.cert.clone(),
            key: identity.signing_key.clone(),
            anchor: identity.anchor.clone(),
            accepts,
            handoff: inbox,
            direct: driver,
            stop_file: args.get("stop-file").map(PathBuf::from),
            resource: resource("heimdall-receiver"),
            purpose: Purpose(purpose.to_string()),
            clock: Arc::new(unix_seconds),
            metrics: metrics.clone(),
        },
        governance,
        state_dir.join("orders.journal"),
        identity.data_sealer()?,
    )?;
    state_ready.set(true);

    let channel_pdp: Arc<dyn PolicyDecisionPoint + Send + Sync> = Arc::new(pdp()?);
    let gateway = apply_mesh_limits(
        Gateway::new(
            Arc::new(fips_provider()),
            identity.cert.clone(),
            identity.signing_key.clone(),
            identity.anchor.clone(),
            channel_pdp,
            resource("heimdall-receiver-channel"),
            Arc::new(receiver.router()),
        ),
        limits,
    );
    let listener = TcpListener::bind(args.get("bind").unwrap_or("0.0.0.0:7750"))
        .map_err(|e| format!("cannot bind the mesh port: {e}"))?;
    let mesh_addr = listener
        .local_addr()
        .map_err(|e| format!("the mesh port has no address: {e}"))?;
    mesh_ready.set(true);
    Logger::new(service, &StdoutJsonSink).info(
        "serving",
        &[
            ("mesh", &mesh_addr.to_string()),
            ("health", &health_addr.to_string()),
            ("from", &from),
            ("limits", &limits.to_string()),
        ],
    );
    serve_mesh_with(service, listener, gateway, metrics, limits.listener)
}
