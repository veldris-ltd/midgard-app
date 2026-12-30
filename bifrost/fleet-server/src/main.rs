//! `bifrost-fleet` — the Bifrost fleet manager as a running service. [FR-B-3] [RC-12]
//! [RC-17] [RC-33] [NFR-SEC-1]
//!
//! ```text
//! bifrost-fleet --identity-dir DIR --state-dir DIR
//!               [--service NAME] [--purpose P] [--stale-after SECONDS]
//!               [--bind ADDR] [--health-bind ADDR]
//!               [--max-connections N] [--idle-timeout SECONDS]
//!               [--rate-burst N] [--rate-per-sec N] [--requests-per-conn N]
//!               [--heartbeat-journal-interval SECONDS]
//!               [--resource-marking BAND[:COMPARTMENT,...]]
//!               [--assignment-ttl SECONDS]
//! ```
//!
//! `--identity-dir` holds what `mg-admin mesh issue --service NAME` wrote (NAME defaults
//! to `bifrost-fleet`). `--state-dir` holds `policy.json` — the rules for `OpenChannel`,
//! `CheckIn`, `ReadFleet`, `SetChannel`, `FetchAssignment`, `StartRollout` and
//! `KillSwitch` — and `channels.json`, each channel's desired version, and
//! the service's sealed `fleet.journal` and `fleet.ledger`; it is locked while the
//! service runs. Requests are audited under `--purpose` (default `fleet-management`),
//! the one purpose the channel opens for. A node silent for `--stale-after` seconds
//! (default 300) is reported stale, and a rollout ring with a stale member does not
//! soak; set it above the agents' round interval. PQ-mTLS is served on `--bind` (default
//! `0.0.0.0:7740`); `/healthz`, `/readyz` and `/metrics` on `--health-bind` (default
//! `0.0.0.0:9090`).
//!
//! The mesh listener serves at most `--max-connections` connections at once (default
//! 128), and closes one that sends nothing for `--idle-timeout` seconds (default 30).
//! Each certified peer may make `--rate-burst` requests in a burst (default 10),
//! refilled at `--rate-per-sec` a second (default 0.1, one check-in every 10 s; a
//! burst and a rate of 0 turn the limit off), and a connection is closed after
//! `--requests-per-conn` requests (default 1000; 0 is unlimited). These are the
//! shared mesh limits with the fleet's own defaults: a fleet agent checks in rarely,
//! so one identity cannot grow the journal and ledger faster than that. Raise
//! `--rate-per-sec` for a dense fleet. A value that is not a number is a usage error.
//! [VLD-ANB-MIDGARD-0004] [VLD-ANB-MIDGARD-0042]
//!
//! A check-in that changes nothing is journalled as a heartbeat at most once every
//! `--heartbeat-journal-interval` seconds per installation (default `--stale-after`),
//! so after a restart a node's last-seen time is known to within that interval.
//! [VLD-ANB-MIDGARD-0042]
//!
//! The gateway is one peer reading for every user of the Bifrost console, so what it
//! relays has an allowance of its own: a burst of 30 and one request every 2 s, or the
//! limits above where those are higher. Neither applies when they are off, and a burst
//! with no refill stays the hard quota it is for everything.
//!
//! `--policy-updates NAME[,NAME...]` lets the service add the rules a release brings to
//! `policy.json` itself, once each and audited: see [`service_runtime::policy_updates`].
//!
//! The service's resources are marked `--resource-marking` (a band, optionally with
//! compartments; default `open`): a peer is authorised against it at the clearance its
//! certificate grants. [VLD-ANB-MIDGARD-0063]
//!
//! Assignments are signed with the service's mesh identity key and are valid for
//! `--assignment-ttl` seconds (default 900). [RF-B-2]

use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;

use bifrost_fleet::DurableFleet;
use bifrost_fleet_server::{
    parse_channels, Assigner, FleetService, DEFAULT_ASSIGNMENT_TTL, FLEET_ID, RELAY,
};
use gateway::{Gateway, RateLimiter};
use governance::Governance;
use policy::{DefaultPdp, PolicyDecisionPoint, Purpose, Resource, ResourceId};
use pqc_agility::backend::fips::provider as fips_provider;
use service_runtime::marking::{open_marking, parse_marking};
use service_runtime::policy_file::parse_policy;
use service_runtime::policy_updates::{check_updates, read_updated, UPDATES_FLAG};
use service_runtime::{
    apply_mesh_limits, mesh_limits_from_args_over, serve_mesh_with, spawn_health_port,
    unix_seconds, watch_volume, Args, DirLock, MeshLimits, ServiceIdentity,
};
use telemetry::{HealthRegistry, Logger, MetricsRegistry, StdoutJsonSink, Toggle};

const USAGE: &str = "usage: bifrost-fleet --identity-dir DIR [--keystore-passphrase-file PATH] \
                     --state-dir DIR [--service NAME] \
                     [--purpose P] [--stale-after SECONDS] \
                     [--resource-marking BAND[:COMPARTMENT,...]] [--bind ADDR] [--health-bind ADDR] \
                     [--max-connections N] [--idle-timeout SECONDS] [--rate-burst N] \
                     [--rate-per-sec N] [--requests-per-conn N] \
                     [--heartbeat-journal-interval SECONDS] [--assignment-ttl SECONDS]";

/// The id of the service's audit ledger.
const LEDGER_ID: &str = "bifrost-fleet-audit";
/// The id the fleet journal is sealed under.

/// The fleet's defaults for the shared mesh limits: a burst of 10 and one request
/// every 10 s per identity, and 1,000 requests a connection. [VLD-ANB-MIDGARD-0042]
fn fleet_limits() -> MeshLimits {
    MeshLimits {
        rate_burst: 10.0,
        rate_per_sec: 0.1,
        requests_per_conn: 1_000,
        ..MeshLimits::default()
    }
}

/// How fast one peer may relay users' reads, unless the fleet's own limits are higher.
const RELAY_BURST: f64 = 30.0;
const RELAY_PER_SEC: f64 = 0.5;

fn main() {
    service_runtime::harden_process("bifrost-fleet");
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = match Args::parse(
        &argv,
        &[
            "identity-dir",
            "keystore-passphrase-file",
            "state-dir",
            "service",
            "purpose",
            "resource-marking",
            "stale-after",
            "bind",
            "health-bind",
            "max-connections",
            "idle-timeout",
            "rate-burst",
            "rate-per-sec",
            "requests-per-conn",
            "heartbeat-journal-interval",
            "assignment-ttl",
            UPDATES_FLAG,
        ],
        &[],
    ) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("bifrost-fleet: {e}\n{USAGE}");
            std::process::exit(2);
        }
    };
    let limits = match mesh_limits_from_args_over(&args, fleet_limits()) {
        Ok(limits) => limits,
        Err(e) => {
            eprintln!("bifrost-fleet: {e}\n{USAGE}");
            std::process::exit(2);
        }
    };
    if let Err(e) = run(&args, &limits) {
        eprintln!("bifrost-fleet: {e}");
        std::process::exit(1);
    }
}

fn run(args: &Args, limits: &MeshLimits) -> Result<(), String> {
    let service = args.get("service").unwrap_or("bifrost-fleet");
    let identity_dir = args.require("identity-dir")?;
    let state_dir = Path::new(args.require("state-dir")?);
    let purpose = args.get("purpose").unwrap_or("fleet-management");
    // What the service's resources are marked at: a channel and a request are authorised
    // against it with the peer's certified clearance. Default open. [VLD-ANB-MIDGARD-0063]
    let marking = match args.get("resource-marking") {
        Some(spec) => parse_marking(spec).map_err(|e| format!("--resource-marking: {e}"))?,
        None => open_marking(),
    };
    if let Some(named) = args.get(UPDATES_FLAG) {
        check_updates(named)?;
    }
    let stale_after = match args.get("stale-after") {
        Some(s) => s
            .parse::<u64>()
            .map_err(|_| format!("--stale-after must be a whole number of seconds, not '{s}'"))?,
        None => 300,
    };
    let heartbeat = match args.get("heartbeat-journal-interval") {
        Some(s) => s.parse::<u64>().map_err(|_| {
            format!("--heartbeat-journal-interval must be a whole number of seconds, not '{s}'")
        })?,
        None => stale_after,
    };
    let logger = Logger::new(service, &StdoutJsonSink);

    let state_ready = Arc::new(Toggle::new("fleet-state", false));
    let mesh_ready = Arc::new(Toggle::new("mesh-listener", false));
    let mut health = HealthRegistry::new();
    health.register(Box::new(state_ready.clone()));
    health.register(Box::new(mesh_ready.clone()));
    let metrics = Arc::new(MetricsRegistry::new());
    let assignment_ttl = match args.get("assignment-ttl") {
        None => DEFAULT_ASSIGNMENT_TTL,
        Some(v) => match v.parse::<u64>() {
            Ok(n) if n > 0 => n,
            _ => {
                return Err(format!(
                    "--assignment-ttl {v}: not a positive number of seconds"
                ))
            }
        },
    };
    let health_bind = args.get("health-bind").unwrap_or("0.0.0.0:9090");
    if health_bind.starts_with("0.0.0.0") || health_bind.starts_with("[::]") {
        eprintln!(
            "bifrost-fleet: WARNING health port binds every interface ({health_bind}); restrict \
             it with NetworkPolicy or a pod address. [VLD-ANB-MIDGARD-0027]"
        );
    }
    let health_addr = spawn_health_port(health_bind, Arc::new(health), metrics.clone())
        .map_err(|e| format!("cannot bind the health port: {e}"))?;

    let _lock = DirLock::acquire(state_dir, "fleet.lock", service)?;
    watch_volume(service, state_dir, metrics.clone());
    let identity = ServiceIdentity::load(
        identity_dir,
        service,
        &service_runtime::RootWrap::Passphrase(&service_runtime::load_passphrase(
            args.get(service_runtime::PASSPHRASE_FLAG),
            std::env::var(service_runtime::PASSPHRASE_ENV).ok(),
        )?),
    )?;

    let read = |name: &str| {
        let path = state_dir.join(name);
        std::fs::read_to_string(&path)
            .map(|text| (text, path.display().to_string()))
            .map_err(|e| format!("cannot read {}: {e}", path.display()))
    };
    let mut writer = identity.audit_writer(state_dir.join("fleet.ledger"), LEDGER_ID)?;
    let policy_file = state_dir.join("policy.json");
    let policy_path = policy_file.display().to_string();
    let policy_text = read_updated(
        &policy_file,
        "bifrost-fleet",
        args.get(UPDATES_FLAG),
        &mut writer,
        unix_seconds(),
        &mut |line| eprintln!("bifrost-fleet: {line}"),
    )?;
    let pdp = || -> Result<DefaultPdp, String> {
        parse_policy(&policy_text)
            .map(DefaultPdp::new)
            .map_err(|e| format!("{policy_path}: {e}"))
    };
    let (channels_text, channels_path) = read("channels.json")?;
    let channels = parse_channels(&channels_text).map_err(|e| format!("{channels_path}: {e}"))?;

    let recovered = writer.entries().len();
    let governance = Governance::with_audit(pdp()?, writer);

    let mut fleet = DurableFleet::open(
        state_dir.join("fleet.journal"),
        identity.data_sealer()?,
        FLEET_ID,
    )
    .map_err(|e| format!("the fleet journal does not open: {e}"))?
    .with_heartbeat_interval(heartbeat)
    // A ring member silent for longer than a node is reported stale stops its ring's
    // soak: one healthy check-in followed by silence never promotes a ring. [AC-RF-B-3a]
    .with_fresh_within(stale_after);
    for (name, desired) in channels {
        if fleet.fleet().channel_desired(&name) != Some(&desired) {
            fleet
                .set_channel(name, desired)
                .map_err(|e| format!("cannot record a channel: {e}"))?;
        }
    }
    let installations = fleet.fleet().installations().count();
    state_ready.set(true);

    let resource = |id: &str| Resource {
        id: ResourceId(id.into()),
        marking: marking.clone(),
        allowed_purposes: [Purpose(purpose.to_string())].into_iter().collect(),
    };
    let fleet_service = FleetService::new(
        fleet,
        governance,
        resource("bifrost-fleet"),
        Purpose(purpose.to_string()),
        stale_after,
        Arc::new(unix_seconds),
        metrics.clone(),
        Assigner {
            cert: identity.cert.clone(),
            key: identity.signing_key.clone(),
            fleet_id: FLEET_ID.to_string(),
            ttl: assignment_ttl,
        },
    );
    let channel_pdp: Arc<dyn PolicyDecisionPoint + Send + Sync> = Arc::new(pdp()?);
    let gateway = apply_mesh_limits(
        Gateway::new(
            Arc::new(fips_provider()),
            identity.cert.clone(),
            identity.signing_key.clone(),
            identity.anchor.clone(),
            channel_pdp,
            resource("bifrost-fleet-channel"),
            Arc::new(fleet_service.router()),
        ),
        limits,
    );

    let gateway = if limits.rate_per_sec > 0.0 {
        gateway.with_method_rate_limiter(
            RELAY,
            RateLimiter::new(
                limits.rate_burst.max(RELAY_BURST),
                limits.rate_per_sec.max(RELAY_PER_SEC),
            ),
        )
    } else {
        gateway
    };

    let listener = TcpListener::bind(args.get("bind").unwrap_or("0.0.0.0:7740"))
        .map_err(|e| format!("cannot bind the mesh port: {e}"))?;
    let mesh_addr = listener
        .local_addr()
        .map_err(|e| format!("the mesh port has no address: {e}"))?;
    mesh_ready.set(true);
    logger.info(
        "serving",
        &[
            ("mesh", &mesh_addr.to_string()),
            ("health", &health_addr.to_string()),
            ("roles", &identity.roles().join(",")),
            ("limits", &limits.to_string()),
            ("recovered_audit_entries", &recovered.to_string()),
            ("installations", &installations.to_string()),
        ],
    );
    serve_mesh_with(service, listener, gateway, metrics, limits.listener)
}
