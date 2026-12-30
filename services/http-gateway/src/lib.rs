//! # http-gateway — the browser-facing HTTP/JSON edge
//!
//! A runnable service that exposes the `GatewayClient` contract (see
//! `@midgard/sdk`) over plain HTTP/JSON so the console UIs can reach real data
//! from a real process. It is std-only — a thread-per-connection `TcpListener`,
//! a hand-rolled HTTP/1.1 parser, and a hand-rolled JSON codec — mirroring the
//! PQ-mTLS `gateway`'s lean-std transport and the repo's no-async/serde posture.
//!
//! In production this edge terminates the browser session and forwards to the
//! enclosure over PQ-mTLS. Its object-fabric and governance reads and writes go
//! through the real `fabric` and `governance` crates (see `enclosure.rs`). The platform
//! reads in `data.rs` are not wired to their subsystems yet: they are empty, except on
//! the development gateway, which answers them with examples. CORS is locked to an
//! origin allowlist. `[DD-6] [NFR-SEC-1]`

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

mod activation;
pub mod admin_api;
pub mod admin_totp;
pub mod agent;
pub mod agent_record;
pub mod approval_journal;
pub mod boot;
pub mod cli;
pub mod data;
pub mod enclosure;
pub mod forge_report;
mod handoff;
pub mod heimdall_relay;
pub mod http;
pub mod login_throttle;
pub mod mesh_sync;
mod microsoft;
mod network;
pub mod relay;
pub mod revocations;
pub mod server_facts;
pub mod state_dir;
pub mod webauthn_client_data;
/// The JSON codec and the policy file, shared with the mesh services.
pub use service_runtime::{json, policy_file, ListenerLimits, CONNECTION_STACK};
// The ontology file and the import format are parsed in `ontology-import`, which the
// client core links too; re-exported at their old paths.
pub use ontology_import::{import_file, ontology_file};
use service_runtime::{strict_json, BoundedListener};

use audit_writer::{AuditContext, Outcome as AuditOutcome, Sealer};
use data::State;
use enclosure::{EdgeError, Enclosure, StepUp};
use fabric::{InMemoryLedger, InMemoryStore, LedgerStore, ObjectStore};
use gateway::RateLimiter;
use governance::{GovContext, Governance};
use http::{read_request_within, refuse_at_once, Incoming, Request, Response};
use iam::{
    verify_token, Activation, AuthError, Credentials, Directory, DurableDirectory, Enrollment, Idp,
    InMemoryDirectory, IssueError, MfaProof, PasswordHasher, PasswordUpgrade, Pbkdf2Hasher,
    TokenClaims, TotpSecret, UpgradingAuthenticator, UserRecord,
};
use json::{parse, Json};
use login_throttle::{Outcome, Refusal};
use policy::{
    Action, ClassificationLevel, Clearance, Compartment, DefaultPdp, Effect, Marking, PolicySet,
    Purpose, Resource, ResourceId, Role, Rule, RuleId, Selector,
};
use pqc_agility::backend::fips::provider as fips_provider;
use pqc_agility::hash::hmac_sha256;
use pqc_agility::{CryptoProvider, OsRng, Rng, VerifyingKey};
use revocations::Revocations;
use service_runtime::sync::{self as lock_sync, lock_resource, RECOVERED_POISONED_LOCK};
use std::time::Instant;
use telemetry::{
    AvailabilitySlo, HealthRegistry, LogSink, Logger, MetricsRegistry, StdoutJsonSink, Toggle,
};

/// The availability objective the gateway is instrumented against (99.9%).
const AVAILABILITY_OBJECTIVE: f64 = 0.999;

/// Issued-token lifetime (seconds) minted by the `/api/v1/login` endpoint. [RC-37]
const TOKEN_TTL: u64 = 3_600;
/// The declared purpose stamped on a login-issued token.
const LOGIN_PURPOSE: &str = "operations";
/// A rejected bearer token is written to the ledger at most once per source address
/// in this many seconds; every rejection is still counted and logged.
/// [VLD-ANB-MIDGARD-0054]
const AUTH_AUDIT_INTERVAL: u64 = 60;
/// Most source addresses the rejected-token bound tracks before it is pruned.
const AUTH_AUDIT_SOURCES: usize = 10_000;

/// The dev gateway's demo operator credentials (dev/offline only — production wires a
/// real IdP directory over the enclosure connection). [RC-37]
///
/// They stay compiled into every build but are reachable only through
/// [`SecuredGateway::dev`], which only `http-gateway --dev` starts, on a loopback
/// address and with no override. A gateway served from a state directory has no
/// built-in login. [MG-SEC-06] [VLD-ANB-MIDGARD-0032]
pub const DEMO_USERNAME: &str = "operator";
pub const DEMO_PASSWORD: &str = "midgard-demo";
/// The dev gateway's demo approver, the second person a human-gated action needs.
pub const DEMO_APPROVER_USERNAME: &str = "approver";
pub const DEMO_APPROVER_PASSWORD: &str = "midgard-approve";

/// Wrong step-up codes a subject may give within [`STEP_UP_WINDOW`] before they can
/// decide no approval until it ends. [NFR-AI-1]
pub const STEP_UP_MAX_FAILURES: u32 = 5;
/// The step-up lockout window, in seconds.
pub const STEP_UP_WINDOW: u64 = 15 * 60;

/// Why a step-up code was not accepted.
enum StepUpRefused {
    /// The decider has no authenticator enrolled.
    NotEnrolled,
    /// Wrong, reused or too long.
    Code,
}

/// The action that admits `GET /api/v1/audit`: reading the ledger is its own
/// permission, not a generic Read. [VLD-ANB-MIDGARD-0031]
pub const ACTION_READ_AUDIT: &str = "ReadAudit";
/// The resource `ReadAudit` is decided on to admit the ledger view.
pub const AUDIT_LEDGER_RESOURCE: &str = "audit-ledger";
/// The resource whose `ReadAudit` grant shows other principals' login rows.
pub const AUDIT_SESSIONS_RESOURCE: &str = "audit-ledger:sessions";
/// The action that admits `GET /api/v1/admin/alerts`: reading break-glass windows and
/// alerts is its own permission, for the security officer and auditor roles.
/// [RF-CA-11]
pub const ACTION_READ_ALERTS: &str = "ReadAlerts";
/// The resource `ReadAlerts` is decided on.
pub const ALERTS_RESOURCE: &str = "breakglass-alerts";
/// The response header that says the ledger view omitted rows the caller may not see.
pub const AUDIT_FILTERED_HEADER: &str = "X-Audit-Filtered";

/// Where logins are looked up: in memory for development, a durable KMS-sealed
/// directory for a deployment. Either way a login authenticates through
/// `iam::Authenticator` — password, then any enrolled second factor. [RC-29] [RC-37]
/// What [`SecuredGateway::with_check_commit_hook`] runs. [NFR-SEC-1]
type CommitHook<S, L> = dyn Fn(&SecuredGateway<S, L>) + Send + Sync;

enum Logins {
    InMemory(InMemoryDirectory),
    Durable(DurableDirectory),
}

impl Directory for Logins {
    fn enrollment(&self, subject: &str) -> Option<&Enrollment> {
        match self {
            Logins::InMemory(directory) => directory.enrollment(subject),
            Logins::Durable(directory) => directory.enrollment(subject),
        }
    }

    fn replace_password_hash(
        &mut self,
        subject: &str,
        current: &str,
        new_hash: String,
    ) -> Result<bool, String> {
        match self {
            Logins::InMemory(directory) => {
                directory.replace_password_hash(subject, current, new_hash)
            }
            Logins::Durable(directory) => {
                directory.replace_password_hash(subject, current, new_hash)
            }
        }
    }
}

impl Logins {
    /// Whether `subject` is enrolled, able to sign in or held for a reset: whether the
    /// name is taken, and whether the ledger names them.
    fn is_enrolled(&self, subject: &str) -> bool {
        match self {
            Logins::InMemory(directory) => directory.enrollment(subject).is_some(),
            Logins::Durable(directory) => directory.get(subject).is_some(),
        }
    }

    /// Why a session issued to `subject` at `issued_at` no longer counts, if it does
    /// not: they are not enrolled, or an administrator ended it by removing them or
    /// asking for their reset. [VLD-ANB-MIDGARD-0021] [FR-AD-5]
    fn session_refusal(&self, subject: &str, issued_at: u64) -> Option<&'static str> {
        if !self.is_enrolled(subject) {
            return Some("subject not enrolled");
        }
        match self {
            Logins::Durable(directory) if !directory.accepts_session(subject, issued_at) => {
                Some("session ended by an administrator")
            }
            _ => None,
        }
    }

    /// The durable directory, which removing and resetting users needs, or the 501 an
    /// enrolment gets without one. [VLD-ANB-MIDGARD-0066]
    fn durable(&mut self) -> Result<&mut DurableDirectory, admin_api::AdminError> {
        match self {
            Logins::Durable(directory) => Ok(directory),
            Logins::InMemory(_) => Err(admin_api::AdminError {
                status: 501,
                message: "this gateway serves no durable identity directory".into(),
            }),
        }
    }

    /// Replace `subject`'s credentials, keeping their attributes: activation sets the
    /// password and spends the code. `Ok(false)` if `subject` is not enrolled.
    /// [VLD-ANB-MIDGARD-0002]
    fn update_credentials(
        &mut self,
        subject: &str,
        credentials: Credentials,
    ) -> Result<bool, String> {
        match self {
            Logins::InMemory(directory) => Ok(directory.update_credentials(subject, credentials)),
            Logins::Durable(directory) => directory
                .update_credentials(subject, credentials)
                .map_err(|e| e.to_string()),
        }
    }

    /// Record the TOTP step `subject` has just logged in with, so the code is not
    /// accepted again. `Ok(false)` if `subject` is not enrolled. [VLD-ANB-MIDGARD-0026]
    fn record_totp_step(&mut self, subject: &str, step: u64) -> Result<bool, String> {
        match self {
            Logins::InMemory(directory) => Ok(directory.record_totp_step(subject, step)),
            Logins::Durable(directory) => directory
                .record_totp_step(subject, step)
                .map_err(|e| e.to_string()),
        }
    }

    /// Record the signature counter `subject`'s passkey has just logged in with, so
    /// that assertion is not accepted again. `Ok(false)` if `subject` or the passkey
    /// is not enrolled. [VLD-ANB-MIDGARD-0084]
    fn record_passkey_count(
        &mut self,
        subject: &str,
        credential_id: &[u8],
        count: u32,
    ) -> Result<bool, String> {
        match self {
            Logins::InMemory(directory) => {
                Ok(directory.record_passkey_count(subject, credential_id, count))
            }
            Logins::Durable(directory) => directory
                .record_passkey_count(subject, credential_id, count)
                .map_err(|e| e.to_string()),
        }
    }
}

/// The **secured** HTTP/JSON edge: it verifies the PQ-signed IdP bearer token on
/// every request, authorises + audits each through the governance spine, and locks
/// CORS to a configured origin allowlist. Public health is the only unauthenticated
/// route. It is also **observable**: `/metrics` (Prometheus), `/api/v1/health`
/// (liveness), and `/api/v1/ready` (readiness), with request metrics and an
/// availability SLO whose breach is visible in a scrape — all in-enclosure. [RC-24]
/// [RC-33] [NFR-SEC-1] [NFR-PRV-1]
///
/// Generic over the enclosure's object store and audit ledger, both in memory by
/// default; a deployment serves durable, KMS-sealed ones. [AC-M-4] [RC-09]
pub struct SecuredGateway<S: ObjectStore = InMemoryStore, L: LedgerStore = InMemoryLedger> {
    state: State,
    provider: CryptoProvider,
    issuer_vk: VerifyingKey,
    /// The real object fabric, which owns the single governance spine: every edge
    /// admission decision and every fabric decision lands in one PQ-signed ledger.
    enclosure: Mutex<Enclosure<S, L>>,
    allowed_origins: Vec<String>,
    /// Object-type → resource classification, for read-up enforcement by the PDP.
    markings: BTreeMap<String, ClassificationLevel>,
    // ---- login / token issuance (RT-37) ----
    /// The IdP that mints login tokens — present only when this gateway is configured
    /// to terminate the browser session (`dev()` / a provisioned gateway). Its key is
    /// the same one `issuer_vk` verifies, so a minted token is accepted downstream.
    idp: Option<Idp>,
    /// Login principals: token attributes, password hash and any second factor. Behind
    /// a lock because an approved enrolment writes to it while logins read it.
    directory: Mutex<Logins>,
    /// Failed logins per username, and the lockouts they earn. [NFR-SEC-1]
    login_throttle: Mutex<login_throttle::LoginThrottle>,
    /// Whether deciding an approval needs a fresh one-time code from the decider's
    /// authenticator. Always, except on the development gateway. [NFR-AI-1]
    step_up_required: bool,
    /// Wrong step-up codes per subject: how many in the current window, and when it
    /// began. Past [`STEP_UP_MAX_FAILURES`] the subject decides nothing until the
    /// window ends, so a stolen session cannot guess its way to a decision.
    step_up_failures: Mutex<BTreeMap<String, (u32, u64)>>,
    /// Login and administration attempts per source address, refused past their
    /// allowance before any credential is checked; `None` when turned off.
    /// [VLD-ANB-MIDGARD-0005]
    login_sources: Option<RateLimiter>,
    /// The proxies whose `X-Forwarded-For` names the client for that allowance; from
    /// any other peer the header is ignored. Empty unless configured.
    /// [VLD-ANB-MIDGARD-0005]
    trusted_proxies: BTreeSet<IpAddr>,
    /// What is known of the server's own connection to outside networks. [NFR-PRV-1]
    network: network::Network,
    /// Sign in with Microsoft 365. [RF-IAM-4]
    microsoft: Option<microsoft::Microsoft>,
    /// Sessions on their way to another app of this server. [AC-RF-IAM-2d]
    handoffs: Mutex<handoff::Handoffs>,
    /// Token ids signed out before their expiry, refused on every request. In memory
    /// unless a state directory journals them. Locks are taken revocations, then
    /// directory, then enclosure. [VLD-ANB-MIDGARD-0021]
    revocations: Mutex<Revocations>,
    /// Administration — dual-controlled enrolment — where a durable directory is served.
    admin: Option<Mutex<admin_api::AdminControl>>,
    /// The ontology records synced over the mesh are checked against, where a state
    /// directory declares one. [FR-F-4]
    ontology: Option<ontology_file::Ontology>,
    /// The highest marking a mesh sync may write: every synced record's marking must be
    /// dominated by it. Configuration, not a certificate attribute. [FR-F-4]
    /// [VLD-ANB-MIDGARD-0001]
    sync_clearance: Clearance,
    /// The way to `heimdall-feed` the Heimdall routes are relayed through; `None`
    /// answers them 503. [RF-CA-10] [RF-H-4]
    heimdall: Option<Arc<dyn relay::Transport>>,
    /// The way to `bifrost-fleet` the Bifrost console's reads are relayed through; `None`
    /// answers them 503. [RC-37]
    bifrost: Option<Arc<dyn relay::Transport>>,
    /// What the Forge worker last said of its jobs. See [`forge_report`].
    forge: Mutex<forge_report::Reports>,
    /// When this gateway was started, and its mesh certificate, if it has one: for
    /// [`server_facts`].
    started: u64,
    certificate: Option<server_facts::MeshCertificate>,
    /// The governed agent loop the agent routes run, if this gateway hosts one.
    /// [RF-MI-4]
    agent: Option<Arc<agent::AgentHost>>,
    /// Password hasher: writes Argon2id, verifies legacy PBKDF2 and re-hashes it on login (RT-29).
    hasher: Pbkdf2Hasher,
    // ---- observability (in-enclosure; nothing egresses) [RC-33] ----
    metrics: Arc<MetricsRegistry>,
    health: HealthRegistry,
    readiness: Arc<Toggle>,
    availability: Mutex<AvailabilitySlo>,
    /// Where the structured request log goes: stdout as JSON lines unless a test
    /// injects a buffer. [VLD-ANB-MIDGARD-0052]
    log_sink: Arc<dyn LogSink>,
    /// When each source address last had a rejected token written to the ledger.
    /// [VLD-ANB-MIDGARD-0054]
    auth_audited: Mutex<BTreeMap<String, u64>>,
    /// The key a username that matches no enrolment is hashed under before it is
    /// written to the ledger: random per process unless a deployment loads its
    /// `keys/actor-hash.key`, so hashes stay comparable across restarts.
    /// [AC-27.4] [VLD-ANB-MIDGARD-0065]
    actor_hash_key: [u8; 32],
    /// Run between a login's or an activation's unlocked check and its commit, with
    /// the directory lock released. For tests only: what another request may do in
    /// that gap. [NFR-SEC-1]
    between_check_and_commit: Option<Box<CommitHook<S, L>>>,
}

/// What the gateway knows about the request it is handling, beyond the request
/// itself: where it came from, the reference its log lines and any server error carry,
/// and, once authenticated, who made it and under which session.
/// [VLD-ANB-MIDGARD-0052]
struct RequestContext {
    source: Option<String>,
    request_id: String,
    subject: Option<String>,
    session: Option<String>,
}

impl RequestContext {
    /// The source and session as a ledger row's context.
    fn audit(&self) -> AuditContext {
        AuditContext {
            source: self.source.clone(),
            session: self.session.clone(),
            ..AuditContext::default()
        }
    }
}

impl<L: LedgerStore> SecuredGateway<InMemoryStore, L> {
    /// Build a secured edge over an in-memory object fabric. `issuer_vk` is the IdP's
    /// verifying key (the offline JWKS); `governance` runs the PDP and audits every
    /// decision.
    pub fn new(
        provider: CryptoProvider,
        issuer_vk: VerifyingKey,
        governance: Governance<L>,
        allowed_origins: Vec<String>,
    ) -> Self {
        Self::with_enclosure(
            provider,
            issuer_vk,
            Enclosure::new(governance),
            allowed_origins,
        )
    }
}

impl<S: ObjectStore, L: LedgerStore> SecuredGateway<S, L> {
    /// Build a secured edge over an explicit enclosure — the seam a deployment uses to
    /// serve a durable, KMS-sealed object store and audit ledger. [AC-M-4] [RC-09]
    pub fn with_enclosure(
        provider: CryptoProvider,
        issuer_vk: VerifyingKey,
        enclosure: Enclosure<S, L>,
        allowed_origins: Vec<String>,
    ) -> Self {
        let readiness = Arc::new(Toggle::new("gateway", true));
        let mut health = HealthRegistry::new();
        health.register(Box::new(readiness.clone()));
        let metrics = Arc::new(MetricsRegistry::new());
        metrics.describe(
            "http_requests_total",
            "HTTP requests by matched route template (path) and status",
        );
        metrics.describe(
            "http_request_latency_ms",
            "HTTP request latency in milliseconds by matched route template (path)",
        );
        metrics.describe(
            telemetry::DROPPED_SERIES,
            "metric series not recorded because their family was at its series cap",
        );
        metrics.describe(
            "breakglass_alerts_total",
            "break-glass alerts raised, by kind: opened, ended-unreviewed or reviewed",
        );
        let mut actor_hash_key = [0u8; 32];
        OsRng.fill(&mut actor_hash_key);
        Self {
            state: State::new(),
            provider,
            issuer_vk,
            enclosure: Mutex::new(enclosure),
            allowed_origins,
            markings: BTreeMap::new(),
            idp: None,
            directory: Mutex::new(Logins::InMemory(InMemoryDirectory::new())),
            login_throttle: Mutex::new(login_throttle::LoginThrottle::new()),
            step_up_required: true,
            step_up_failures: Mutex::new(BTreeMap::new()),
            login_sources: Some(RateLimiter::new(
                login_throttle::LOGIN_SOURCE_BURST,
                login_throttle::LOGIN_SOURCE_PER_SEC,
            )),
            trusted_proxies: BTreeSet::new(),
            network: network::Network::default(),
            microsoft: None,
            handoffs: Mutex::default(),
            revocations: Mutex::new(Revocations::default()),
            admin: None,
            ontology: None,
            // The highest band with no compartments: existing syncs keep working, and a
            // compartmented object needs an explicit grant.
            sync_clearance: Clearance {
                level: ClassificationLevel::TOP_SECRET,
                compartments: BTreeSet::new(),
            },
            heimdall: None,
            bifrost: None,
            forge: Mutex::default(),
            started: now_secs(),
            certificate: None,
            agent: None,
            hasher: Pbkdf2Hasher::production(),
            metrics,
            health,
            readiness,
            availability: Mutex::new(AvailabilitySlo::new(
                "gateway_availability",
                AVAILABILITY_OBJECTIVE,
            )),
            log_sink: Arc::new(StdoutJsonSink),
            auth_audited: Mutex::new(BTreeMap::new()),
            actor_hash_key,
            between_check_and_commit: None,
        }
    }

    /// Hash the usernames of unenrolled principals under `key` instead of a key drawn
    /// for this process alone. A deployment loads it from `keys/actor-hash.key`
    /// ([`boot::actor_hash_key`]) so an `unknown:` actor names the same typed string
    /// before and after a restart. [AC-27.4] [VLD-ANB-MIDGARD-0065]
    pub fn with_actor_hash_key(mut self, key: [u8; 32]) -> Self {
        self.actor_hash_key = key;
        self
    }

    /// Send the structured request log to `sink` instead of stdout (tests read it
    /// back from a `telemetry::BufferSink`). [VLD-ANB-MIDGARD-0052]
    pub fn with_log_sink(mut self, sink: Arc<dyn LogSink>) -> Self {
        self.log_sink = sink;
        self
    }

    /// The gateway's structured logger.
    fn logger(&self) -> Logger<'_> {
        Logger::new("http-gateway", self.log_sink.as_ref())
    }

    /// Enable the `/api/v1/login` endpoint on this gateway: hold the token-minting IdP
    /// (its key must be the one `issuer_vk` verifies) and the password hasher used to
    /// check credentials. Returns self for chaining. [RC-37]
    pub fn with_idp(mut self, idp: Idp, hasher: Pbkdf2Hasher) -> Self {
        self.idp = Some(idp);
        self.hasher = hasher;
        self
    }

    /// Allow each source address `burst` login and administration attempts at once,
    /// refilling at `per_sec` a second, in place of [`login_throttle::LOGIN_SOURCE_BURST`]
    /// and [`login_throttle::LOGIN_SOURCE_PER_SEC`]. A burst of 0 turns the per-source
    /// limit off. [VLD-ANB-MIDGARD-0005]
    pub fn with_login_source_limit(mut self, burst: f64, per_sec: f64) -> Self {
        self.login_sources = (burst > 0.0).then(|| RateLimiter::new(burst, per_sec));
        self
    }

    /// Believe `X-Forwarded-For` from `proxies`, the operator's reverse proxies, when
    /// charging a login or administration attempt to its source: a request whose
    /// socket peer is one of them is charged to the client the header names (see
    /// [`http::forwarded_client`]), so clients behind one proxy no longer share one
    /// allowance. From any other peer the header is ignored. [VLD-ANB-MIDGARD-0005]
    pub fn with_trusted_proxies(mut self, proxies: impl IntoIterator<Item = IpAddr>) -> Self {
        self.trusted_proxies = proxies.into_iter().map(|ip| ip.to_canonical()).collect();
        self
    }

    /// Answer `/api/v1/network` from the check of the server's own routes that its host
    /// keeps in `file`; without one the answer is never "isolated". [NFR-PRV-1]
    pub fn with_network_check(mut self, file: Option<std::path::PathBuf>) -> Self {
        self.network = network::Network::new(file);
        self
    }

    /// The failed-login throttle's size: the names it tracks and the bytes their keys
    /// hold. [VLD-ANB-MIDGARD-0005]
    pub fn login_throttle_stats(&self) -> (usize, usize) {
        let throttle = self.throttle();
        (throttle.tracked(), throttle.key_bytes())
    }

    /// Provision a login principal (username + password + token attributes) with no
    /// second factor. The password is hashed with this gateway's hasher; only a login
    /// that passes the authenticator mints a token. Fails if a durable directory
    /// cannot record the enrollment. [RC-37] [RC-29]
    pub fn provision_login(
        &mut self,
        username: &str,
        password: &str,
        user: UserRecord,
    ) -> Result<(), String> {
        let enrollment = Enrollment {
            user,
            credentials: Credentials {
                password_hash: self.hasher.hash(password.as_bytes()),
                ..Credentials::default()
            },
        };
        match &mut *self.recover(&self.directory, "directory") {
            Logins::InMemory(directory) => {
                directory.enroll(username, enrollment);
                Ok(())
            }
            Logins::Durable(directory) => directory
                .enroll(username, enrollment)
                .map_err(|e| e.to_string()),
        }
    }

    /// Provision a login with a TOTP second factor as well as a password, as
    /// [`Self::provision_login`] does: the code is then needed at login and for every
    /// approval decision. [RC-29] [NFR-AI-1]
    pub fn provision_login_with_totp(
        &mut self,
        username: &str,
        password: &str,
        user: UserRecord,
        totp: TotpSecret,
    ) -> Result<(), String> {
        let enrollment = Enrollment {
            user,
            credentials: Credentials {
                password_hash: self.hasher.hash(password.as_bytes()),
                totp: Some(totp),
                ..Credentials::default()
            },
        };
        match &mut *self.recover(&self.directory, "directory") {
            Logins::InMemory(directory) => {
                directory.enroll(username, enrollment);
                Ok(())
            }
            Logins::Durable(directory) => directory
                .enroll(username, enrollment)
                .map_err(|e| e.to_string()),
        }
    }

    /// Whether deciding an approval needs a fresh one-time code (`true`, the default).
    /// Only the development gateway turns it off. [NFR-AI-1]
    pub fn with_step_up_required(mut self, required: bool) -> Self {
        self.step_up_required = required;
        self
    }

    /// Require two people for every approval: no one decides their own request, even
    /// with a second factor. [NFR-AI-1]
    pub fn with_two_person_approvals(self, on: bool) -> Self {
        self.lock().set_two_person_approvals(on);
        self
    }

    /// Authenticate logins against a durable, KMS-sealed identity directory instead of
    /// the in-memory one, so enrolled principals and their second factors survive a
    /// restart. [RC-29]
    pub fn with_directory(mut self, directory: DurableDirectory) -> Self {
        self.directory = Mutex::new(Logins::Durable(directory));
        self
    }

    /// Keep signed-out token ids in the sealed journal at `path`, so a revocation
    /// survives a restart as the issuer key does. Revocations whose token has already
    /// expired are purged as it opens. Fails if the journal does not open or a record
    /// does not authenticate. [VLD-ANB-MIDGARD-0021]
    pub fn with_revocation_journal(
        mut self,
        path: impl AsRef<Path>,
        sealer: Box<dyn Sealer>,
    ) -> Result<Self, String> {
        let revocations = Revocations::open(path, sealer, now_secs())
            .map_err(|e| format!("the revocation journal does not open: {e}"))?;
        self.revocations = Mutex::new(revocations);
        Ok(self)
    }

    /// Revoked tokens not yet purged: what a request is checked against. For tests.
    #[doc(hidden)]
    pub fn revoked_count(&self) -> usize {
        self.revocations().len()
    }

    /// Records in the revocation journal, purged or not; `None` without one. For tests.
    #[doc(hidden)]
    pub fn revocation_journal_len(&self) -> Option<u64> {
        self.revocations().journal_len()
    }

    /// Replace a login principal's password in an in-memory directory, hashed outside
    /// the directory lock, as a password reset would. For tests: nothing serves a reset
    /// yet. [NFR-SEC-1]
    #[doc(hidden)]
    pub fn reset_login_password(&self, username: &str, password: &str) -> bool {
        let hash = self.hasher.hash(password.as_bytes());
        match &mut *self.recover(&self.directory, "directory") {
            Logins::InMemory(directory) => {
                let Some(entry) = directory.enrollment(username) else {
                    return false;
                };
                let credentials = Credentials {
                    password_hash: hash,
                    ..entry.credentials.clone()
                };
                directory.update_credentials(username, credentials)
            }
            Logins::Durable(_) => false,
        }
    }

    /// Provision a principal approved but not yet activated: no password, and
    /// `code`, hashed with this gateway's hasher, activating them until `expires_at`.
    /// For tests: a deployment parks and approves enrolments through administration.
    /// [VLD-ANB-MIDGARD-0002]
    #[doc(hidden)]
    pub fn provision_activation(
        &mut self,
        username: &str,
        code: &str,
        expires_at: u64,
        user: UserRecord,
    ) -> Result<(), String> {
        let enrollment = Enrollment {
            user,
            credentials: Credentials {
                activation: Some(Activation {
                    code_hash: self.hasher.hash(code.as_bytes()),
                    expires_at,
                    totp_confirmed: false,
                }),
                ..Credentials::default()
            },
        };
        match &mut *self.recover(&self.directory, "directory") {
            Logins::InMemory(directory) => {
                directory.enroll(username, enrollment);
                Ok(())
            }
            Logins::Durable(directory) => directory
                .enroll(username, enrollment)
                .map_err(|e| e.to_string()),
        }
    }

    /// Run `hook` between each login's or activation's check and its commit, with the
    /// directory lock released. For tests: it stands for another request arriving in
    /// that gap. [NFR-SEC-1]
    #[doc(hidden)]
    pub fn with_check_commit_hook(
        mut self,
        hook: impl Fn(&SecuredGateway<S, L>) + Send + Sync + 'static,
    ) -> Self {
        self.between_check_and_commit = Some(Box::new(hook));
        self
    }

    /// The test hook, if one is set. [NFR-SEC-1]
    pub(crate) fn between_check_and_commit(&self) {
        if let Some(hook) = &self.between_check_and_commit {
            hook(self);
        }
    }

    /// Remove a login principal from an in-memory directory, as de-enrolment would.
    /// For tests: a served enclosure removes users with
    /// [`admin_api::AdminControl::remove_user`]. [VLD-ANB-MIDGARD-0021]
    #[doc(hidden)]
    pub fn remove_login(&self, username: &str) -> bool {
        match &mut *self
            .directory
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
        {
            Logins::InMemory(directory) => directory.remove(username).is_some(),
            Logins::Durable(_) => false,
        }
    }

    /// Serve administration — online enrolment of principals under dual control — over
    /// `admin`. Enrolment writes to the durable directory, so it is only meaningful on a
    /// gateway serving one. [FR-AD-5] [RC-29]
    pub fn with_admin(mut self, admin: admin_api::AdminControl) -> Self {
        self.admin = Some(Mutex::new(admin));
        self
    }

    /// The administration this gateway serves, if any, for in-process inspection
    /// (outstanding challenges, the challenge ceiling). [VLD-ANB-MIDGARD-0020]
    pub fn admin_control(&self) -> Option<std::sync::MutexGuard<'_, admin_api::AdminControl>> {
        self.admin.as_ref().map(|admin| {
            admin
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        })
    }

    /// Check records synced over the mesh against `ontology` — the one registered at
    /// boot. Without it, nothing can be synced. [FR-F-4]
    pub fn with_ontology(mut self, ontology: ontology_file::Ontology) -> Self {
        self.ontology = Some(ontology);
        self
    }

    /// Let records synced over the mesh carry markings up to `clearance`, its band and
    /// compartments. By default a sync may write any band but no compartment.
    /// [FR-F-4] [VLD-ANB-MIDGARD-0001]
    pub fn with_sync_clearance(mut self, clearance: Clearance) -> Self {
        self.sync_clearance = clearance;
        self
    }

    /// Host Mimir's governed agent loop over `model` on the agent routes, with the
    /// enclosure's action catalogue as the loop's. `intents` lets a turn name the
    /// action to take, which only the reference agent reads: the development gateway
    /// alone turns it on. See [`agent`]. [RF-MI-4]
    pub fn with_agent(mut self, model: Box<dyn agent_runtime::AgentModel>, intents: bool) -> Self {
        let catalog = self.lock().agent_catalog();
        let governance = Governance::new(
            DefaultPdp::new(PolicySet::new(Vec::new()).expect("an empty policy set")),
            &mut OsRng,
        )
        .expect("the agent loop's own spine keygen");
        let governed =
            agent_runtime::GovernedLoop::new(governance, agent_runtime::default_gate_resource())
                .with_model(model)
                .with_catalog(catalog);
        self.agent = Some(Arc::new(agent::AgentHost::new(governed, intents)));
        self
    }

    /// Ask the model server what it serves with `ask`, for the hosted agent's model page;
    /// `carries` is the clearance this gateway's own certificate gives it there.
    /// Call it after [`Self::with_agent`]; without it the model is the gateway's own
    /// reference agent. See [`agent_record`]. [AC-MI-7]
    pub fn with_model_status(
        mut self,
        ask: agent_record::AskModel,
        carries: policy::Clearance,
    ) -> Self {
        if let Some(host) = self.agent.as_mut().and_then(Arc::get_mut) {
            host.record.ask = Some(ask);
            host.record.carries = Some(carries);
        }
        self
    }

    /// Relay the Heimdall routes (`/api/v1/heimdall/...`) to `heimdall-feed` through
    /// `transport`, for the signed-in user. See [`heimdall_relay`]. [RF-CA-10]
    /// [RF-H-4]
    pub fn with_heimdall(mut self, transport: Arc<dyn relay::Transport>) -> Self {
        self.heimdall = Some(transport);
        self
    }

    /// Relay the Bifrost console's reads (`/api/v1/bifrost/fleet`) to `bifrost-fleet`
    /// through `transport`, for the signed-in user. See [`relay`]. [RC-37]
    pub fn with_bifrost(mut self, transport: Arc<dyn relay::Transport>) -> Self {
        self.bifrost = Some(transport);
        self
    }

    /// Say of `certificate` that it is this gateway's on the mesh.
    pub fn with_mesh_certificate(mut self, certificate: server_facts::MeshCertificate) -> Self {
        self.certificate = Some(certificate);
        self
    }

    /// `GET /api/v1/server` — what this gateway can say of itself. See [`server_facts`].
    fn server_json(&self, now: u64) -> Json {
        let checks = self.health.readiness().checks.into_iter().map(|c| {
            Json::obj(vec![
                ("name", Json::s(&c.name)),
                ("healthy", Json::Bool(c.healthy)),
                ("detail", Json::s(&c.detail)),
            ])
        });
        let (total, ok) = self.availability().counts();
        let mut keys = vec![server_facts::key("sessions", &self.issuer_vk)];
        keys.push(server_facts::key("audit ledger", &self.lock().audit_key()));
        let routes = ROUTES.iter().chain(ROUTES_WITH_ID).copied();
        Json::obj(vec![
            ("now", server_facts::seconds(now)),
            ("started", server_facts::seconds(self.started.min(now))),
            ("checks", Json::Arr(checks.collect())),
            (
                "requests",
                Json::obj(vec![
                    ("total", server_facts::seconds(total)),
                    ("failed", server_facts::seconds(total - ok)),
                    ("objective", Json::s(&AVAILABILITY_OBJECTIVE.to_string())),
                ]),
            ),
            ("storage", server_facts::storage(&self.metrics)),
            ("keys", Json::Arr(keys)),
            (
                "certificate",
                self.certificate
                    .as_ref()
                    .map_or(Json::Null, |c| c.to_json()),
            ),
            (
                "calls",
                server_facts::calls(routes, |path| self.has_behind(path)),
            ),
        ])
    }

    /// Whether this gateway has anything behind `path`: a product's routes need the
    /// product, and the platform reads have only a development gateway's examples.
    fn has_behind(&self, path: &str) -> bool {
        let of = |prefix: &str| path.starts_with(prefix);
        if of("/api/v1/heimdall/") {
            self.heimdall.is_some()
        } else if of("/api/v1/bifrost/") {
            self.bifrost.is_some()
        } else if of("/api/v1/forge/") {
            self.recover(&self.forge, "forge reports").any()
        } else if of("/api/v1/agent/") {
            self.agent.is_some()
        } else if of("/api/v1/auth/microsoft/") || of("/api/v1/admin/microsoft") {
            self.microsoft_is_on()
        } else if of("/api/v1/admin/") {
            self.admin.is_some()
        } else {
            State::new().read(path).is_none()
        }
    }

    /// `GET /api/v1/apps` — the apps this gateway serves, for the console's switcher:
    /// Midgard, and each product it is connected to; Forge once its worker has reported
    /// its jobs. [RC-37]
    fn apps_json(&self) -> Json {
        let apps = [
            ("midgard", true),
            ("heimdall", self.heimdall.is_some()),
            ("forge", self.recover(&self.forge, "forge reports").any()),
            ("mimir", self.agent.is_some()),
            ("bifrost", self.bifrost.is_some()),
        ];
        let served = apps.iter().filter(|(_, on)| *on);
        Json::obj(vec![(
            "apps",
            Json::Arr(served.map(|(id, _)| Json::s(id)).collect()),
        )])
    }

    /// `POST /api/v1/login {username, password}` → a PQ-signed bearer token. Verifies
    /// the password (constant-time) and mints a token via the IdP; a wrong credential
    /// yields a uniform 401 (no user enumeration). The returned `token` is the hex
    /// bearer the console sends on subsequent requests. [RC-37] [RC-29]
    ///
    /// Fields over their limits are refused before anything is kept or recorded, and a
    /// source address past its allowance is refused before any password is checked.
    /// Throttled attempts are coalesced on the ledger. [VLD-ANB-MIDGARD-0005] Each
    /// attempt is reserved in the throttle before its password is checked and released
    /// after, so concurrent attempts cannot outrun the lockout. [VLD-ANB-MIDGARD-0019]
    fn handle_login(&self, req: &Request, peer: Option<SocketAddr>, now: u64) -> Response {
        let idp = match &self.idp {
            Some(i) => i,
            None => {
                return Response::json(
                    501,
                    error_json("login is not configured on this edge").encode(),
                )
            }
        };
        let body = match parse(&req.body) {
            Ok(j) => j,
            Err(_) => return Response::json(400, error_json("malformed login body").encode()),
        };
        let username = body.str_field("username").unwrap_or_default();
        let password = body.str_field("password").unwrap_or_default();
        let totp = body.str_field("totp");

        // Every field is bounded before the throttle, the directory or the ledger sees
        // it, so no login can make the edge keep or record more than these limits.
        // [VLD-ANB-MIDGARD-0005]
        if username.len() > login_throttle::MAX_USERNAME_BYTES
            || username.chars().any(char::is_control)
            || password.len() > login_throttle::MAX_PASSWORD_BYTES
            || totp.is_some_and(|code| code.chars().count() > login_throttle::MAX_TOTP_CHARS)
        {
            return Response::json(400, error_json("login fields exceed their limits").encode());
        }
        // A source past its allowance is refused before any password is checked; the
        // ledger hears of it at most once a minute, with the count since.
        if let Some(source) = self.over_source_allowance(req, peer) {
            self.count_login("source_throttled");
            let refused = source_refused();
            let record = self.throttle().note_source_throttled(&source, now);
            let event = match record {
                None => return refused,
                Some(0) => "LOGIN source throttled".to_string(),
                Some(n) => format!("LOGIN source throttled, {n} attempts suppressed"),
            };
            let resource = format!("source:{source}");
            return self.record_login_at(username, &event, &resource, refused, now);
        }

        let mfa = match totp {
            Some(code) => MfaProof::Totp(code.to_string()),
            None => MfaProof::None,
        };

        let unauthorized = || Response::json(401, error_json("invalid credentials").encode());
        // The attempt is reserved under the throttle's lock before its password is
        // checked, so attempts arriving together cannot all pass a check made before
        // any of them is recorded: no more than the free failures and one more are
        // checked for a name before it locks, and no more than MAX_IN_FLIGHT at once.
        // [VLD-ANB-MIDGARD-0019] A name locked by repeated failures is refused before
        // its password is checked, so guessing gains nothing while the lock holds.
        // [NFR-SEC-1] Only the lock's first such attempt is recorded; the rest, and
        // busy refusals, are counted onto the name's next recorded event.
        // [VLD-ANB-MIDGARD-0005]
        let begun = self.throttle().begin_attempt(username, now);
        match begun {
            Ok(()) => {}
            Err(Refusal::Locked { retry_after: wait }) => {
                self.count_login("throttled");
                let first = self.throttle().note_throttled(username);
                if !first {
                    return name_locked(wait);
                }
                return self.record_login(username, "LOGIN throttled", name_locked(wait), now);
            }
            Err(Refusal::Busy { retry_after: wait }) => {
                self.count_login("busy");
                return name_busy(wait);
            }
        }
        // Released however the check ends, a panic included, so a slot cannot leak.
        let mut attempt = Attempt {
            throttle: &self.login_throttle,
            username,
            now,
            finished: false,
        };

        // Password, then any enrolled second factor, then the PQ-signed token bound to
        // the principal's attributes — one path, every check fail-closed. [RC-29] A
        // legacy or weaker password hash is replaced with Argon2id once every check has
        // passed. [MG-SEC-11]
        //
        // The checks run on a snapshot of the principal's enrollment, taken under the
        // directory lock and checked without it, so a login's Argon2id work never holds
        // up other logins, activations or enrolments. An unknown name is checked
        // against an empty snapshot, with the same work. [NFR-SEC-1] The lock is then
        // taken again to commit: the enrollment must still be exactly the one checked —
        // same password hash, same attributes, no code or counter spent meanwhile — or
        // the login is the uniform 401. Under that lock the TOTP step accepted is
        // recorded, so two logins with one code cannot both succeed; if it cannot be
        // recorded, no token leaves. [VLD-ANB-MIDGARD-0026] A passkey's signature
        // counter is recorded the same way. [VLD-ANB-MIDGARD-0084] A rehash is swapped
        // in only while the stored hash is still the one checked. [MG-SEC-11]
        let checked = self
            .recover(&self.directory, "directory")
            .enrollment(username)
            .cloned();
        let mut snapshot = InMemoryDirectory::new();
        if let Some(entry) = &checked {
            snapshot.enroll(username, entry.clone());
        }
        let outcome = UpgradingAuthenticator::new(idp, &mut snapshot, &self.hasher).authenticate(
            username,
            password.as_bytes(),
            mfa,
            Purpose(LOGIN_PURPOSE.into()),
            now,
            TOKEN_TTL,
        );
        self.between_check_and_commit();
        let (outcome, factor_not_recorded) = {
            let mut directory = self.recover(&self.directory, "directory");
            let outcome = match (outcome, &checked) {
                (Ok(_), Some(checked)) if directory.enrollment(username) != Some(checked) => {
                    Err(AuthError::BadPassword)
                }
                (Ok(mut login), Some(checked)) => {
                    if login.upgrade == PasswordUpgrade::Upgraded {
                        let rehashed = snapshot
                            .enrollment(username)
                            .map(|entry| entry.credentials.password_hash.clone())
                            .unwrap_or_default();
                        login.upgrade = match directory.replace_password_hash(
                            username,
                            &checked.credentials.password_hash,
                            rehashed,
                        ) {
                            Ok(true) => PasswordUpgrade::Upgraded,
                            Ok(false) => PasswordUpgrade::Superseded,
                            Err(e) => PasswordUpgrade::NotRecorded(e),
                        };
                    }
                    Ok(login)
                }
                (outcome, _) => outcome,
            };
            let step = outcome.as_ref().ok().and_then(|login| login.totp_step);
            let gone = || "the principal is no longer enrolled".to_string();
            let mut not_recorded =
                step.and_then(|step| match directory.record_totp_step(username, step) {
                    Ok(true) => None,
                    Ok(false) => Some(format!("the one-time code was not recorded: {}", gone())),
                    Err(e) => Some(format!("the one-time code was not recorded: {e}")),
                });
            if let Some((credential_id, count)) = outcome
                .as_ref()
                .ok()
                .and_then(|login| login.passkey_count.as_ref())
            {
                not_recorded = not_recorded.or_else(|| {
                    match directory.record_passkey_count(username, credential_id, *count) {
                        Ok(true) => None,
                        Ok(false) => {
                            Some(format!("the passkey counter was not recorded: {}", gone()))
                        }
                        Err(e) => Some(format!("the passkey counter was not recorded: {e}")),
                    }
                });
            }
            (outcome, not_recorded)
        };
        let upgrade = match &outcome {
            Ok(login) => match &login.upgrade {
                PasswordUpgrade::Upgraded => Some("PASSWORD rehashed to Argon2id".to_string()),
                PasswordUpgrade::NotRecorded(e) => {
                    Some(format!("PASSWORD rehash not recorded: {e}"))
                }
                PasswordUpgrade::Current | PasswordUpgrade::Superseded => None,
            },
            Err(_) => None,
        };
        // The throttled attempts kept off the ledger while the name was locked are named
        // on this, its next recorded event; taken before a success clears the name.
        // [VLD-ANB-MIDGARD-0005]
        let suppressed = self.throttle().take_suppressed(username);
        let (event, response) = match (outcome.map(|login| login.token), factor_not_recorded) {
            // A one-time code or passkey counter could not be recorded, so no token
            // leaves; not a failure of the credentials: the slot is released, nothing
            // counted.
            (Ok(_), Some(e)) => {
                attempt.finish_attempt(Outcome::Error);
                ("LOGIN failed", Response::internal(e))
            }
            (Ok(token), None) => {
                attempt.finish_attempt(Outcome::Success);
                (
                    "LOGIN succeeded",
                    Response::json(
                        200,
                        Json::obj(vec![
                            ("token", Json::s(&hex_encode(&token))),
                            ("subject", Json::s(username)),
                            (
                                "expiresAt",
                                Json::s(&now.saturating_add(TOKEN_TTL).to_string()),
                            ),
                        ])
                        .encode(),
                    ),
                )
            }
            // Not a failure of the credentials: the slot is released, nothing counted.
            (Err(AuthError::Issue(IssueError::Token(e))), _) => {
                attempt.finish_attempt(Outcome::Error);
                (
                    "LOGIN failed",
                    Response::internal(format!("token issuance failed: {e}")),
                )
            }
            // An unknown principal, a wrong password, a missing or wrong second factor,
            // or a purpose the principal does not hold: one uniform 401, so a caller
            // cannot tell which check refused them. The failure counts towards a lock.
            (Err(_), _) => match attempt.finish_attempt(Outcome::Failure) {
                Some(seconds) => ("LOGIN refused, locked", name_locked(seconds)),
                None => ("LOGIN refused", unauthorized()),
            },
        };
        self.count_login(match event {
            "LOGIN succeeded" => "succeeded",
            "LOGIN refused, locked" => "locked",
            "LOGIN refused" => "refused",
            _ => "failed",
        });
        let event = match suppressed {
            0 => event.to_string(),
            n => format!("{event}, {n} throttled attempts suppressed"),
        };
        let response = match upgrade {
            Some(upgrade) => self.record_login(username, &upgrade, response, now),
            None => response,
        };
        self.record_login(username, &event, response, now)
    }

    /// Count a login attempt by its outcome in `login_attempts_total`.
    /// [VLD-ANB-MIDGARD-0005]
    fn count_login(&self, outcome: &str) {
        self.metrics
            .inc("login_attempts_total", &[("outcome", outcome)]);
    }

    /// Take one login or administration attempt from the source allowance of the
    /// client `req` came from (see [`Self::client_source`]): that address if it is past
    /// it, to be refused with [`source_refused`] and named on the ledger; `None` if it
    /// is within it, or the source is unknown (an in-process caller) or the limit off.
    /// The bucket is the address's alone, never the username's, so a spray across
    /// names still drains it. [VLD-ANB-MIDGARD-0005]
    pub(crate) fn over_source_allowance(
        &self,
        req: &Request,
        peer: Option<SocketAddr>,
    ) -> Option<String> {
        let (Some(sources), Some(peer)) = (&self.login_sources, peer) else {
            return None;
        };
        let source = self.client_source(req, peer).to_string();
        (!sources.allow(&source)).then_some(source)
    }

    /// The address a request from socket peer `peer` is charged to: the client named
    /// in its `X-Forwarded-For` when `peer` is a trusted proxy and the header names
    /// one, and `peer` itself otherwise. [VLD-ANB-MIDGARD-0005]
    fn client_source(&self, req: &Request, peer: SocketAddr) -> IpAddr {
        let ip = peer.ip().to_canonical();
        if !self.trusted_proxies.contains(&ip) {
            return ip;
        }
        http::forwarded_client(req.forwarded_for.as_deref(), &self.trusted_proxies).unwrap_or(ip)
    }

    /// Every attempt is recorded in the same ledger as every access decision, so a
    /// password spray or a stolen credential leaves lineage. A login the ledger cannot
    /// record does not complete: no token leaves. [AC-M-4] [RC-29]
    fn record_login(&self, username: &str, event: &str, response: Response, now: u64) -> Response {
        self.record_login_at(username, event, "session", response, now)
    }

    /// [`Self::record_login`] against `resource`: a sign-out names the token it ended.
    /// A response the ledger cannot record becomes a 500. [AC-M-4]
    fn record_login_at(
        &self,
        username: &str,
        event: &str,
        resource: &str,
        response: Response,
        now: u64,
    ) -> Response {
        let actor = self.audit_actor(username);
        match self
            .lock()
            .governance_mut()
            .record_event(&actor, event, resource, now)
        {
            Ok(_) => response,
            Err(e) => Response::internal(format!("audit failure: {e}")),
        }
    }

    /// `POST /api/v1/logout` with the bearer → 204: the presented token is revoked
    /// until its expiry and refused from then on, here and after a restart of a
    /// gateway that journals revocations. Only the holder of a valid token can revoke
    /// it, so a second sign-out with the same token is a 401 like any other use. A
    /// revocation the journal cannot record is a 500 and the token stays valid; a
    /// sign-out is recorded in the ledger as `LOGOUT`, naming the token id.
    /// [VLD-ANB-MIDGARD-0021] [AC-M-4]
    fn handle_logout(&self, req: &Request, rc: &RequestContext, now: u64) -> Response {
        let claims = match self.authenticate(req, rc, now) {
            Ok(claims) => claims,
            Err(resp) => return resp,
        };
        let revoked = self
            .revocations()
            .revoke(claims.token_id, claims.expires_at);
        if let Err(e) = revoked {
            return Response::json(
                500,
                error_json(&format!("sign-out not recorded: {e}")).encode(),
            );
        }
        self.record_login_at(
            &claims.subject,
            "LOGOUT",
            &format!("token:{}", claims.token_id_hex()),
            Response::json(204, String::new()),
            now,
        )
    }

    /// `POST /api/v1/session/leave {app}` with the bearer → `{code}`: what the page of
    /// that app gives [`Self::handle_arrive`] for this session, once and within seconds.
    /// The token itself is never put in the browser's storage. [RC-37] [AC-RF-IAM-2d]
    fn handle_leave(&self, req: &Request, rc: &RequestContext, now: u64) -> Response {
        let claims = match self.authenticate(req, rc, now) {
            Ok(claims) => claims,
            Err(resp) => return resp,
        };
        let app = parse(&req.body)
            .ok()
            .and_then(|body| body.str_field("app").map(str::to_string))
            .unwrap_or_default();
        let code = self.recover(&self.handoffs, "handoffs").leave(
            &app,
            req.bearer().unwrap_or_default(),
            claims.token_id,
            now,
        );
        match code {
            Some(code) => Response::ok(Json::obj(vec![("code", Json::s(&code))]).encode()),
            None => Response::json(400, error_json("no such app").encode()),
        }
    }

    /// `POST /api/v1/session/arrive {app, code}` → `{token}`: the session left for that
    /// app. Any code that is wrong, spent, late or for another app is one 401. The token
    /// is checked on every use as before, so one signed out meanwhile opens nothing.
    /// [RC-37] [AC-RF-IAM-2d]
    fn handle_arrive(&self, req: &Request, now: u64) -> Response {
        let body = parse(&req.body).ok();
        let field = |key: &str| body.as_ref().and_then(|b| b.str_field(key));
        let token = self.recover(&self.handoffs, "handoffs").take(
            field("app").unwrap_or_default(),
            field("code").unwrap_or_default(),
            now,
        );
        match token {
            Some(token) => Response::ok(Json::obj(vec![("token", Json::s(&token))]).encode()),
            None => Response::json(401, error_json("no session was left here").encode()),
        }
    }

    /// The revocation list, recovering from poisoning like [`Self::lock`].
    fn revocations(&self) -> std::sync::MutexGuard<'_, Revocations> {
        self.revocations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A caller-supplied username as a ledger actor. Its purpose is that a password
    /// mistyped into the username box never lands in the append-only, signed ledger:
    /// a name with an enrolment in the login directory is recorded as given (stripped
    /// of control characters and capped, so a hostile value cannot bloat a row or
    /// imitate another), and any other name as `unknown:<16 hex>`, the start of its
    /// HMAC-SHA256 under the actor-hash key. Repeated attempts with one name still
    /// share one actor, so a spray stays visible. [AC-M-4] [AC-27.4]
    /// [VLD-ANB-MIDGARD-0065]
    fn audit_actor(&self, username: &str) -> String {
        let Some(name) = actor_name(username) else {
            return "(no username)".to_string();
        };
        let enrolled = self
            .directory
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_enrolled(&name);
        if enrolled {
            name
        } else {
            let mac = hmac_sha256(&self.actor_hash_key, name.as_bytes());
            format!("unknown:{}", hex_encode(&mac[..8]))
        }
    }

    /// The administrator an administration request names, as a ledger actor: a
    /// registered administrator by name, anything else as [`Self::audit_actor`] records
    /// it. Takes the administration lock, then the directory's, never both at once.
    fn admin_actor(&self, admin: &str) -> String {
        let registered = actor_name(admin).filter(|name| {
            self.admin.as_ref().is_some_and(|control| {
                control
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .is_administrator(name)
            })
        });
        match registered {
            Some(name) => name,
            None => self.audit_actor(admin),
        }
    }

    /// The failed-login throttle, recovering from poisoning like [`Self::lock`].
    fn throttle(&self) -> MutexGuard<'_, login_throttle::LoginThrottle> {
        self.recover(&self.login_throttle, "login-throttle")
    }

    /// `POST /api/v1/admin/*` — administration, authenticated by an administrator's
    /// passkey assertion and one-time code rather than a bearer token. Every request
    /// and approval, and every refusal, is recorded in the governance ledger beside the
    /// privilege service's own; an enrolment event names the factors verified, as in
    /// `principal:olivia factors=totp+webauthn uv-claimed=false`. Locks are taken
    /// administration → directory → enclosure. [FR-AD-5] [RC-29] [AC-M-4]
    /// [VLD-ANB-MIDGARD-0008]
    ///
    /// Each source address draws on the same allowance as its logins, so a refused
    /// address cannot turn to the administration routes. [VLD-ANB-MIDGARD-0005]
    fn handle_admin(&self, req: &Request, peer: Option<SocketAddr>, now: u64) -> Response {
        if self.over_source_allowance(req, peer).is_some() {
            return source_refused();
        }
        let Some(control) = &self.admin else {
            return Response::json(
                404,
                error_json("administration is not served by this gateway").encode(),
            );
        };
        let body = match parse(&req.body) {
            Ok(body) => body,
            Err(_) => return Response::json(400, error_json("malformed body").encode()),
        };
        if req.path == "/api/v1/admin/challenge" {
            return self.handle_admin_challenge(control, &body, now);
        }

        // A window past its time-box is ended, and its alert raised, before anything is
        // decided. [RF-AD-2]
        self.sweep_breakglass(now);

        // The served policy: what an enrolment may grant, and what its dry-run
        // simulates against. Read before the administration lock is taken, and
        // released at once. [VLD-ANB-MIDGARD-0002] [RF-AD-1]
        let policies = self.lock().fabric().governance().policies().clone();
        let catalogue = matches!(
            req.path.as_str(),
            "/api/v1/admin/enrolments" | "/api/v1/admin/microsoft"
        )
        .then(|| admin_api::RoleCatalogue::from_policy(&policies, LOGIN_PURPOSE));

        let (outcome, window) = {
            let mut admin = self.recover(control, "admin");
            let outcome = match req.path.as_str() {
                "/api/v1/admin/enrolments" => {
                    let directory = self.recover(&self.directory, "directory");
                    if let Logins::InMemory(_) = &*directory {
                        // Nothing is parked that approval could never write.
                        // [VLD-ANB-MIDGARD-0066]
                        Err(admin_api::AdminError {
                            status: 501,
                            message: "this gateway serves no durable identity directory".into(),
                        })
                    } else {
                        // Someone from Microsoft waiting to be that subject counts too.
                        let taken = |subject: &str| {
                            self.microsoft.as_ref().is_some_and(|m| {
                                let store = self.recover(&m.store, "microsoft");
                                let taken = store.parked().values().any(|c| c.subject() == subject);
                                taken
                            })
                        };
                        let enrolled =
                            |subject: &str| directory.is_enrolled(subject) || taken(subject);
                        let catalogue = catalogue.unwrap_or_default();
                        admin
                            .request_enrolment(&body, &catalogue, &policies, &enrolled, now)
                            .map(|(json, actor)| {
                                let subject =
                                    json.str_field("subject").unwrap_or_default().to_string();
                                (
                                    json,
                                    Some((
                                        actor,
                                        "ENROLL requested",
                                        format!("principal:{subject}"),
                                    )),
                                )
                            })
                    }
                }
                "/api/v1/admin/enrolments/approve" => {
                    let mut directory = self.recover(&self.directory, "directory");
                    let mut enrol = |subject: &str, enrollment: Enrollment| match &mut *directory {
                        Logins::Durable(d) => {
                            // Nothing an earlier holder of the name asked for passes to
                            // the new one. [FR-AD-5]
                            if d.get(subject).is_none()
                                && self.cancel_requests_of("(gateway)", subject, now).is_none()
                            {
                                return Err("requests an earlier user of that name made could \
                                            not be cancelled"
                                    .to_string());
                            }
                            d.enroll(subject, enrollment).map_err(|e| e.to_string())
                        }
                        Logins::InMemory(_) => {
                            Err("this gateway serves no durable identity directory".to_string())
                        }
                    };
                    admin
                        .approve_enrolment(&body, &policies, &self.hasher, &mut enrol, now)
                        .map(|(json, actor, subject)| {
                            (
                                json,
                                Some((actor, "ENROLL approved", format!("principal:{subject}"))),
                            )
                        })
                }
                "/api/v1/admin/enrolments/reject" => {
                    admin
                        .reject_enrolment(&body, now)
                        .map(|(json, actor, subject)| {
                            (
                                json,
                                Some((actor, "ENROLL rejected", format!("principal:{subject}"))),
                            )
                        })
                }
                "/api/v1/admin/enrolments/list" => {
                    admin.list_enrolments(&body, now).map(|json| (json, None))
                }
                // Removing and resetting users. [FR-AD-5]
                "/api/v1/admin/users/remove" => {
                    let mut directory = self.recover(&self.directory, "directory");
                    let mut unlink = |subject: &str| self.forget_microsoft(subject, now);
                    let mut cancel =
                        |by: &str, subject: &str| self.cancel_requests_of(by, subject, now);
                    directory.durable().and_then(|directory| {
                        admin
                            .remove_user(&body, &policies, directory, &mut unlink, &mut cancel, now)
                            .map(|done| user_event(done, "USER removed"))
                    })
                }
                "/api/v1/admin/users/reset" => {
                    let mut directory = self.recover(&self.directory, "directory");
                    directory.durable().and_then(|directory| {
                        admin
                            .request_reset(&body, &policies, directory, now)
                            .map(|done| user_event(done, "RESET requested"))
                    })
                }
                "/api/v1/admin/users/reset/approve" => {
                    let mut directory = self.recover(&self.directory, "directory");
                    let mut unlink = |subject: &str| self.forget_microsoft(subject, now);
                    directory.durable().and_then(|directory| {
                        admin
                            .approve_reset(
                                &body,
                                &policies,
                                &self.hasher,
                                directory,
                                &mut unlink,
                                now,
                            )
                            .map(|done| user_event(done, "RESET approved"))
                    })
                }
                "/api/v1/admin/users/reset/reject" => {
                    let mut directory = self.recover(&self.directory, "directory");
                    directory.durable().and_then(|directory| {
                        admin
                            .reject_reset(&body, directory, now)
                            .map(|done| user_event(done, "RESET rejected"))
                    })
                }
                "/api/v1/admin/users/list" => {
                    let mut directory = self.recover(&self.directory, "directory");
                    directory.durable().and_then(|directory| {
                        admin
                            .list_users(&body, directory, now)
                            .map(|json| (json, None))
                    })
                }
                // Delegated grants of administrator roles, dual-controlled. [RF-IAM-5]
                "/api/v1/admin/grants" => {
                    admin
                        .request_grant(&body, &policies, now)
                        .map(|(json, actor, what)| {
                            (
                                json,
                                Some((actor, "GRANT requested", format!("grant:{what}"))),
                            )
                        })
                }
                "/api/v1/admin/grants/approve" => {
                    admin
                        .approve_grant(&body, &policies, now)
                        .map(|(json, actor, what)| {
                            (
                                json,
                                Some((actor, "GRANT approved", format!("grant:{what}"))),
                            )
                        })
                }
                "/api/v1/admin/grants/reject" => {
                    admin.reject_grant(&body, now).map(|(json, actor, what)| {
                        (
                            json,
                            Some((actor, "GRANT rejected", format!("grant:{what}"))),
                        )
                    })
                }
                "/api/v1/admin/grants/list" => {
                    admin.list_grants(&body, now).map(|json| (json, None))
                }
                // Break-glass windows: two people, time-boxed, alerted. [RF-AD-2]
                "/api/v1/admin/breakglass" => admin
                    .request_breakglass(&body, now)
                    .map(|r| breakglass_event(r, "BREAKGLASS requested", "breakglass")),
                "/api/v1/admin/breakglass/approve" => admin
                    .approve_breakglass(&body, now)
                    .map(|r| breakglass_event(r, "BREAKGLASS approved", "breakglass")),
                "/api/v1/admin/breakglass/close" => admin
                    .close_breakglass(&body, now)
                    .map(|r| breakglass_event(r, "BREAKGLASS closed", "breakglass")),
                "/api/v1/admin/breakglass/review" => admin
                    .review_breakglass(&body, now)
                    .map(|r| breakglass_event(r, "BREAKGLASS reviewed", "breakglass")),
                "/api/v1/admin/breakglass/acknowledge" => admin
                    .acknowledge_alert(&body, now)
                    .map(|r| breakglass_event(r, "BREAKGLASS alert acknowledged", "alert")),
                "/api/v1/admin/breakglass/list" => {
                    admin.list_breakglass(&body, now).map(|json| (json, None))
                }
                // Microsoft sign-in: access given by two, taken away by one. [RF-IAM-4]
                path if path.starts_with("/api/v1/admin/microsoft") => self.administer_microsoft(
                    &mut admin,
                    path,
                    &body,
                    &catalogue.unwrap_or_default(),
                    &policies,
                    now,
                ),
                _ => {
                    return Response::json(404, error_json("no such administration route").encode())
                }
            };
            // The window the action was taken in, if any: its record names it. An
            // enrolment id counts only on the enrolment routes. [RF-AD-2]
            let window = match &outcome {
                Ok((_, Some((actor, _, _)))) => {
                    let enrolment = req
                        .path
                        .starts_with("/api/v1/admin/enrolments")
                        .then(|| body.str_field("id"))
                        .flatten();
                    admin.window_of(&actor.admin, enrolment, now)
                }
                _ => None,
            };
            (outcome, window)
        };
        self.announce_alerts();

        let (response, event) = match outcome {
            Ok((json, event)) => (
                Response::ok(json.encode()),
                event.map(|(actor, action, subject): AdminEvent| {
                    let window = window.map_or(String::new(), |id| format!(" breakglass={id}"));
                    let resource =
                        audit_resource(&format!("{subject} {}{window}", actor.evidence()));
                    (actor.admin, action.to_string(), resource)
                }),
            ),
            Err(e) => (
                admin_refusal(e.status, &e.message),
                Some((
                    self.admin_actor(body.str_field("admin").unwrap_or_default()),
                    format!("ADMIN refused ({})", e.status),
                    audit_resource(&req.path),
                )),
            ),
        };
        match event {
            None => response,
            Some((actor, action, resource)) => {
                match self
                    .lock()
                    .governance_mut()
                    .record_event(&actor, &action, &resource, now)
                {
                    Ok(_) => response,
                    Err(e) => Response::internal(format!("audit failure: {e}")),
                }
            }
        }
    }

    /// The administration routes of Microsoft sign-in, over its records and the login
    /// directory. [RF-IAM-4]
    fn administer_microsoft(
        &self,
        admin: &mut admin_api::AdminControl,
        path: &str,
        body: &Json,
        catalogue: &admin_api::RoleCatalogue,
        policies: &PolicySet,
        now: u64,
    ) -> Result<(Json, Option<AdminEvent>), admin_api::AdminError> {
        let none = |status, message: &str| {
            Err(admin_api::AdminError {
                status,
                message: message.into(),
            })
        };
        let Some(m) = &self.microsoft else {
            return none(501, "this gateway serves no Microsoft sign-in");
        };
        let mut directory = self.recover(&self.directory, "directory");
        let mut store = self.recover(&m.store, "microsoft");
        let (done, event) = match path {
            "/api/v1/admin/microsoft" => (
                admin.request_microsoft(body, &mut store, &directory, catalogue, policies, now),
                "MICROSOFT change requested",
            ),
            "/api/v1/admin/microsoft/approve" => (
                admin.approve_microsoft(
                    body,
                    &mut store,
                    &mut directory,
                    policies,
                    &self.hasher,
                    now,
                ),
                "MICROSOFT change approved",
            ),
            "/api/v1/admin/microsoft/reject" => (
                admin.reject_microsoft(body, &mut store, now),
                "MICROSOFT change rejected",
            ),
            "/api/v1/admin/microsoft/remove" => (
                admin.remove_microsoft(body, &mut store, policies, now),
                "MICROSOFT access removed",
            ),
            "/api/v1/admin/microsoft/list" => {
                return admin
                    .list_microsoft(body, &store, m.has_way(), now)
                    .map(|json| (json, None))
            }
            _ => return none(404, "no such administration route"),
        };
        done.map(|(json, actor, what)| (json, Some((actor, event, what))))
    }

    /// Take away the Microsoft sign-in of `subject`, and any change waiting to give them
    /// one: whether they had it. Called with the directory locked, as the Microsoft
    /// routes take the two. [RF-IAM-4] [FR-AD-5]
    fn forget_microsoft(&self, subject: &str, now: u64) -> Result<bool, String> {
        match &self.microsoft {
            Some(m) => self
                .recover(&m.store, "microsoft")
                .forget_subject(subject, now),
            None => Ok(false),
        }
    }

    /// Cancel what `subject` asked for that still waits, because `by` removed them: their
    /// open approvals, and what the agent proposed to them. How many approvals, or
    /// `None`, logged, if they could not all be. Takes the enclosure lock, so call it
    /// with no lock taken after it held. [FR-AD-5] [NFR-AI-1]
    fn cancel_requests_of(&self, by: &str, subject: &str, now: u64) -> Option<usize> {
        if let Some(host) = &self.agent {
            host.forget(subject);
        }
        let cancelled = self.lock().cancel_approvals_of(subject, by, now);
        match cancelled {
            Ok(n) => Some(n),
            Err(e) => {
                self.logger().error(
                    "a removed user's approvals were not all cancelled",
                    &[("user", subject), ("reason", &e.detail.unwrap_or_default())],
                );
                None
            }
        }
    }

    /// End break-glass windows past their time-box, raising each one's alert and
    /// recording its end. Called on a timer, and before any administration request or
    /// alert listing. A failure is logged and tried again next time: the access has
    /// lapsed by the clock either way. [RF-AD-2]
    pub fn sweep_breakglass(&self, now: u64) {
        let Some(control) = &self.admin else { return };
        let swept = self.recover(control, "admin").sweep_breakglass(now);
        match swept {
            Ok(ended) => {
                for (id, holder) in ended {
                    let recorded = self.lock().governance_mut().record_event(
                        &holder,
                        "BREAKGLASS expired",
                        &audit_resource(&format!("breakglass:{id}")),
                        now,
                    );
                    if let Err(e) = recorded {
                        self.logger().error(
                            "break-glass expiry not recorded",
                            &[("window", &id), ("reason", &e.to_string())],
                        );
                        self.recover(control, "admin").expiry_unrecorded(id, holder);
                    }
                }
            }
            Err(e) => self
                .logger()
                .error("break-glass sweep failed", &[("reason", &e)]),
        }
        self.announce_alerts();
    }

    /// Log and count the break-glass alerts raised since the last call, so whatever
    /// watches the log or `/metrics` sees them as they happen. [RF-CA-11]
    fn announce_alerts(&self) {
        let Some(control) = &self.admin else { return };
        let new = self.recover(control, "admin").new_alerts();
        for a in new {
            let kind = admin_api::breakglass::kind_name(a.alert.kind);
            self.metrics
                .inc("breakglass_alerts_total", &[("kind", kind)]);
            self.logger().warn(
                "break-glass alert",
                &[
                    ("alert", &a.id),
                    ("kind", kind),
                    ("window", &a.alert.grant_id),
                    ("holder", &a.alert.principal),
                    ("detail", &a.alert.detail),
                ],
            );
        }
    }

    /// `GET /api/v1/admin/alerts` — break-glass requests, windows and alerts, for a
    /// caller the policy lets `ReadAlerts`. [RF-CA-11]
    fn breakglass_alerts(&self, now: u64) -> Response {
        self.sweep_breakglass(now);
        let view = match &self.admin {
            None => {
                return Response::json(
                    404,
                    error_json("administration is not served by this gateway").encode(),
                )
            }
            Some(control) => self.recover(control, "admin").breakglass_view(now),
        };
        match view {
            Ok(json) => Response::ok(json.encode()),
            Err(e) => admin_refusal(e.status, &e.message),
        }
    }

    /// `POST /api/v1/admin/challenge` — a challenge bound to the administrator `body`
    /// names. The route is unauthenticated, so only a refusal at the global ceiling
    /// reaches the ledger, and that at most once a minute with the count since.
    /// [VLD-ANB-MIDGARD-0020]
    fn handle_admin_challenge(
        &self,
        control: &Mutex<admin_api::AdminControl>,
        body: &Json,
        now: u64,
    ) -> Response {
        let (refusal, record) = {
            let mut admin = control
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match admin.challenge(body, now) {
                Ok(json) => return Response::ok(json.encode()),
                Err(e) if e.status == 429 => {
                    let record = admin.note_challenge_refusal(now);
                    (e, record)
                }
                Err(e) => return Response::json(e.status, error_json(&e.message).encode()),
            }
        };
        let response = Response::json(refusal.status, error_json(&refusal.message).encode());
        let Some(suppressed) = record else {
            return response;
        };
        let event = match suppressed {
            0 => "ADMIN challenge refused".to_string(),
            n => format!("ADMIN challenge refused, {n} refusals suppressed"),
        };
        let actor = self.admin_actor(body.str_field("admin").unwrap_or_default());
        match self.lock().governance_mut().record_event(
            &actor,
            &event,
            "/api/v1/admin/challenge",
            now,
        ) {
            Ok(_) => response,
            Err(e) => Response::json(500, error_json(&format!("audit failure: {e}")).encode()),
        }
    }

    /// Flip the gateway's readiness (a dependency became un/available). Liveness is
    /// unaffected. [RC-33]
    pub fn set_ready(&self, ready: bool) {
        self.readiness.set(ready);
    }

    /// The registry `/metrics` renders, for a listener serving this gateway to count
    /// its connections in. [VLD-ANB-MIDGARD-0004]
    pub fn metrics_registry(&self) -> Arc<MetricsRegistry> {
        Arc::clone(&self.metrics)
    }

    /// The Prometheus-format metrics snapshot (also what `/metrics` serves).
    pub fn metrics_text(&self) -> String {
        // Refresh SLO gauges so the scrape observes the current availability + any
        // breach, then render everything.
        self.availability().export(&self.metrics);
        self.metrics.render()
    }

    /// Classify an object type (its resource marking) for read-up enforcement.
    pub fn with_marking(mut self, object_type: &str, level: ClassificationLevel) -> Self {
        self.markings.insert(object_type.to_string(), level);
        self
    }

    /// Register a minimal object type in this gateway's fabric — an id, a title and an
    /// optional `name` — for callers that only need the type to exist. Panics on a
    /// duplicate id, like any other builder misuse.
    pub fn with_object_type(self, id: &str, title: &str) -> Self {
        self.lock()
            .register_named_type(id, title, now_secs())
            .expect("object type registers");
        self
    }

    /// Lock the enclosure, **recovering from poisoning** rather than panicking: a panic
    /// in one request handler must not take every later connection down with it.
    /// [RT-52] [NFR-SEC-1] The recovery is counted, logged and recorded in the ledger,
    /// through the recovered guard. [VLD-ANB-MIDGARD-0030]
    fn lock(&self) -> MutexGuard<'_, Enclosure<S, L>> {
        let (mut enclosure, poisoned) =
            lock_sync::recover_noting(&self.enclosure, "enclosure", &self.metrics, &logger());
        if poisoned {
            record_recovery(&mut enclosure, "enclosure");
        }
        enclosure
    }

    /// Lock `mutex`, which guards security state, recovering from poisoning like
    /// [`Self::lock`]: counted, logged, and recorded in the ledger under `name`. Locks
    /// are taken administration -> directory -> enclosure, and the enclosure is taken
    /// last here too. [VLD-ANB-MIDGARD-0030]
    /// Decide approval `id` once the decider has stepped up: the body's `totp` is a
    /// one-time code from their own authenticator, checked and spent like a login's
    /// (single use, shared with login), before the enclosure sees the decision. A
    /// missing, wrong or reused code, a decider with no authenticator, and a decider
    /// locked out by repeated wrong codes are each refused and recorded as `REFUSED
    /// Approve (<reason>)`. On the development gateway a decision without a code goes
    /// through, marked as such. [NFR-AI-1] [RF-UID-3]
    fn decide_with_step_up(
        &self,
        ctx: &GovContext,
        id: &str,
        approve: bool,
        body: &str,
        now: u64,
    ) -> Result<Json, EdgeError> {
        match self.check_step_up(ctx, body, now)? {
            Ok(step_up) => self.lock().decide_approval(ctx, id, approve, step_up, now),
            Err((reason, refusal)) => {
                Err(self.lock().refuse_decision(ctx, id, reason, refusal, now))
            }
        }
    }

    /// Check the step-up a decision's `body` carries for `ctx.subject`: its `totp` is a
    /// one-time code from their own authenticator, checked and spent like a login's.
    /// The outer error is a body that does not parse; the inner one a refusal, with its
    /// reason code, for the caller to record against what was being decided.
    /// [NFR-AI-1] [RF-UID-3]
    #[allow(clippy::type_complexity)]
    fn check_step_up(
        &self,
        ctx: &GovContext,
        body: &str,
        now: u64,
    ) -> Result<Result<StepUp, (&'static str, EdgeError)>, EdgeError> {
        let code = if body.trim().is_empty() {
            None
        } else {
            let body = parse(body).map_err(|e| EdgeError::bad_request(&e))?;
            body.str_field("totp").map(str::to_string)
        };
        let refuse = |reason: &'static str, status: u16, message: &str| {
            Ok(Err((reason, EdgeError::new(status, message))))
        };
        match code {
            None if !self.step_up_required => Ok(Ok(StepUp::WaivedDevelopment)),
            None => refuse(
                "step-up-missing",
                403,
                "a decision needs a one-time code from your authenticator",
            ),
            Some(code) => {
                if self.step_up_locked(&ctx.subject, now) {
                    return refuse(
                        "step-up-locked",
                        429,
                        "too many wrong one-time codes; try again in a few minutes",
                    );
                }
                match self.verify_step_up(&ctx.subject, &code, now) {
                    Ok(()) => {
                        self.recover(&self.step_up_failures, "step-up failures")
                            .remove(&ctx.subject);
                        Ok(Ok(StepUp::Totp))
                    }
                    Err(StepUpRefused::NotEnrolled) => refuse(
                        "step-up-not-enrolled",
                        403,
                        "a decision needs an authenticator; ask an administrator to set one up for you",
                    ),
                    Err(StepUpRefused::Code) => {
                        self.note_step_up_failure(&ctx.subject, now);
                        refuse("step-up-refused", 403, "one-time code refused")
                    }
                }
            }
        }
    }

    /// Serve the agent routes for the signed-in user: a turn, their proposals, and
    /// each proposal's execute, withdraw and undo. See [`agent`]. [RF-MI-4]
    fn serve_agent(&self, req: &Request, claims: &TokenClaims, now: u64) -> Response {
        let Some(host) = self.agent.clone() else {
            return edge_response(EdgeError::new(503, "this gateway does not host the agent"));
        };
        let ctx = gov_context(claims);
        let result = match (req.method.as_str(), req.path.as_str()) {
            ("POST", "/api/v1/agent/turn") => self.agent_turn(&host, &ctx, &req.body, now),
            ("GET", "/api/v1/agent/actions") => Ok(Json::Arr(
                host.proposals()
                    .iter()
                    .filter(|p| p.requester == ctx.subject)
                    .map(|p| p.to_json(now))
                    .collect(),
            )),
            ("GET", "/api/v1/agent/turns") => Ok(host.record.turns_json(&ctx, now)),
            ("GET", "/api/v1/agent/checks") => Ok(host.record.checks_json(self.started, now)),
            ("GET", "/api/v1/agent/model") => {
                let (json, failed) = host.record.model_json(&ctx, now);
                if let Some(reason) = failed {
                    self.logger().warn(
                        "the model server did not say what it serves",
                        &[("reason", &reason)],
                    );
                }
                Ok(json)
            }
            ("POST", "/api/v1/agent/guardrail") => parse(&req.body)
                .map_err(|e| EdgeError::bad_request(&e))
                .and_then(|body| agent_text(&body, "text"))
                .map(|text| agent_record::guardrail_json(&text)),
            ("POST", "/api/v1/agent/evals") => Ok(agent_record::evals_json(now)),
            ("POST", path) => match agent::proposal_step(path) {
                Some((id, step)) => self.agent_step(&host, &ctx, id, step, now),
                None => Err(EdgeError::new(404, "no such agent route")),
            },
            _ => Err(EdgeError::new(404, "no such agent route")),
        };
        match result {
            Ok(json) => Response::ok(json.encode()),
            Err(e) => edge_response(e),
        }
    }

    /// One turn of the governed loop for `ctx`: ground with the enclosure held,
    /// think with nothing held, gate with the enclosure held, then keep each
    /// suspended action as a proposal, opening its approval when the action is
    /// human-gated. Nothing the agent proposes runs here. [RF-MI-4] [NFR-AI-1]
    fn agent_turn(
        &self,
        host: &agent::AgentHost,
        ctx: &GovContext,
        body: &str,
        now: u64,
    ) -> Result<Json, EdgeError> {
        let body = parse(body).map_err(|e| EdgeError::bad_request(&e))?;
        let message = agent_text(&body, "message")?;
        let intent = match body.get("intent") {
            None | Some(Json::Null) => None,
            Some(i) if host.intents => {
                let action_type = i.str_field("actionType").unwrap_or("").to_string();
                let target = i.str_field("target").unwrap_or("").to_string();
                Some(agent_runtime::ActionIntent {
                    action_type,
                    params: BTreeMap::from([("target".to_string(), target)]),
                    rationale: i.str_field("rationale").unwrap_or("").to_string(),
                })
            }
            Some(_) => {
                return Err(EdgeError::bad_request(
                    "the agent decides its own actions: a turn does not name one",
                ))
            }
        };

        use agent_record::{since, Noted, Took};
        let governed = &host.governed;
        let mut took = Took::default();
        let began = Instant::now();
        let (task, grounding) = {
            let mut enclosure = self.lock();
            let task = agent_runtime::AgentTask {
                message,
                tools: enclosure.agent_tools(ctx),
                intent,
                budget: agent_runtime::StepBudget::default(),
            };
            let grounding = governed.ground(&task, ctx, enclosure.fabric_mut(), now);
            (task, grounding)
        };
        took.ground = since(began);
        // The model answers with nothing held but its own turn. That wait is not counted
        // as the model's.
        let thought = {
            let _turn = host.thinking.lock().unwrap_or_else(|p| p.into_inner());
            let began = Instant::now();
            let thought = governed.think(&task, ctx, &grounding);
            took.think = since(began);
            thought
        };
        let noted = Noted::from(&thought);
        let mut enclosure = self.lock();
        let began = Instant::now();
        let turn = {
            let held = agent::Held::new(&mut enclosure, None);
            let (mut env, mut sink) = (&held, &held);
            governed.gate(thought, ctx, &mut env, &mut sink, now)
        };

        let mut suspended = Vec::new();
        for pending in turn.pending {
            let target = pending
                .action
                .params
                .get("target")
                .cloned()
                .unwrap_or_default();
            let entry = enclosure.action_entry(&pending.action.action_type)?;
            let (approval_id, state) = if entry.human_gated {
                match enclosure.request_approval(ctx, &entry.id, &target, now) {
                    Ok(a) => (
                        a.str_field("id").map(str::to_string),
                        agent::ProposalState::Pending,
                    ),
                    Err(e) => (
                        None,
                        agent::ProposalState::Failed {
                            reason: e.body.str_field("error").unwrap_or("refused").to_string(),
                        },
                    ),
                }
            } else {
                (None, agent::ProposalState::Pending)
            };
            suspended.push(agent::Proposal {
                id: String::new(),
                requester: ctx.subject.clone(),
                action_id: entry.id,
                action_title: entry.title,
                target,
                approval_id,
                pending,
                state,
            });
        }
        drop(enclosure);
        took.gate = since(began);
        let kept: Vec<agent::Proposal> = suspended.into_iter().map(|p| host.keep(p)).collect();
        let ids: Vec<String> = kept.iter().map(|p| p.id.clone()).collect();
        host.record.keep(
            ctx,
            &task.message,
            grounding.len(),
            noted,
            took,
            &ids,
            &turn.outcome.agent_audit_seqs,
            now,
        );
        let proposals: Vec<Json> = kept.iter().map(|p| p.to_json(now)).collect();

        let out = &turn.outcome.output;
        let strings = |v: &[String]| Json::Arr(v.iter().map(|x| Json::s(x)).collect());
        let halted = turn.outcome.halted.as_ref().map_or(Json::Null, |h| {
            Json::Str(match h {
                agent_runtime::HaltReason::AssemblyRejected => "assembly-rejected".into(),
                agent_runtime::HaltReason::GuardrailBlocked(r) => format!("guardrail: {r}"),
                agent_runtime::HaltReason::EvalFailed(id) => format!("eval-failed: {id}"),
                agent_runtime::HaltReason::StepBudgetExhausted => "step-budget".into(),
                agent_runtime::HaltReason::ActionRejected(r) => format!("action-rejected: {r}"),
            })
        });
        let refusal = out.refusal.as_ref().map_or(Json::Null, |r| {
            Json::obj(vec![
                ("code", Json::s(r.code.as_str())),
                ("detail", Json::s(&r.detail)),
            ])
        });
        Ok(Json::obj(vec![
            ("plan", strings(&out.plan)),
            ("answer", out.answer.as_deref().map_or(Json::Null, Json::s)),
            ("citations", strings(&out.citations)),
            ("inferences", strings(&out.inferences)),
            ("refusal", refusal),
            ("halted", halted),
            ("proposals", Json::Arr(proposals)),
        ]))
    }

    /// Execute, withdraw or undo proposal `id` of `ctx`'s. [RF-MI-4] [NFR-AI-1]
    fn agent_step(
        &self,
        host: &agent::AgentHost,
        ctx: &GovContext,
        id: &str,
        step: &str,
        now: u64,
    ) -> Result<Json, EdgeError> {
        use agent::ProposalState;
        use agent_runtime::HumanDecision;
        // Held for the whole step, so one proposal is never run twice at once.
        let mut proposals = host.proposals();
        let p = proposals
            .iter_mut()
            .find(|p| p.id == id && p.requester == ctx.subject)
            .ok_or_else(|| EdgeError::new(404, &format!("unknown proposal: {id}")))?;
        match (step, &p.state) {
            ("undo", ProposalState::Executed { at, undo }) => {
                let Some(record) = undo
                    .clone()
                    .filter(|_| now < at.saturating_add(agent::UNDO_WINDOW))
                else {
                    return Err(EdgeError::new(
                        409,
                        &format!(
                            "{id} cannot be undone: it created something, or ran too long ago"
                        ),
                    ));
                };
                let mut enclosure = self.lock();
                enclosure.undo_for_agent(ctx, &record, p.approval_id.as_deref(), &p.target, now)?;
                enclosure.agent_record(ctx, &format!("UNDO:{}", p.action_id), now);
                drop(enclosure);
                p.state = ProposalState::Undone;
                return Ok(p.to_json(now));
            }
            (_, ProposalState::Pending) if step != "undo" => {}
            (_, state) => {
                return Err(EdgeError::new(
                    409,
                    &format!("{id} is {}: it cannot be {step}", state_label(state)),
                ))
            }
        }
        let governed = &host.governed;
        let mut enclosure = self.lock();
        // What a person decided: the user's own word on an action that needs no
        // approval, or the approval's decision on one that does.
        let decision = match (step, p.approval_id.as_deref()) {
            ("withdraw", _) => Err("withdrawn by the user"),
            (_, None) => Ok(HumanDecision::Approve),
            (_, Some(approval)) => {
                let status = enclosure
                    .approval_status_of(ctx, approval, now)
                    .unwrap_or("expired");
                match agent::decision_of(status) {
                    None => {
                        return Err(EdgeError::new(
                            409,
                            &format!("{id} is waiting for approval {approval} to be decided"),
                        ))
                    }
                    Some(d) => d,
                }
            }
        };
        let held = agent::Held::new(&mut enclosure, p.approval_id.clone());
        let (mut env, mut sink) = (&held, &held);
        let human = if decision.is_ok() {
            HumanDecision::Approve
        } else {
            HumanDecision::Deny
        };
        let (outcome, _) = governed.resume(&p.pending, human, ctx, &mut env, &mut sink, now);
        let ran = held.ran.borrow_mut().take();
        drop(held);
        p.state = match (decision, ran) {
            (Err(reason), _) => ProposalState::Denied { reason },
            (Ok(_), Some(Ok((_, undo)))) if outcome.executed => {
                ProposalState::Executed { at: now, undo }
            }
            (Ok(_), Some(Err(e))) => ProposalState::Failed {
                reason: e.body.str_field("error").unwrap_or("refused").to_string(),
            },
            (Ok(_), _) => ProposalState::Failed {
                reason: "the action did not run".into(),
            },
        };
        Ok(p.to_json(now))
    }

    /// Serve a Heimdall route by relaying it to `heimdall-feed` for the signed-in
    /// user; a decision steps up first. See [`heimdall_relay`]. [RF-CA-10] [RF-H-4]
    fn serve_heimdall(&self, req: &Request, claims: &TokenClaims, now: u64) -> Response {
        use heimdall_relay::{page_payload, workflow_step};
        let Some(transport) = self.heimdall.as_ref() else {
            return relay::unavailable("this gateway is not connected to Heimdall");
        };
        let user = relayed_user(claims);
        let relay = |method: &str, payload: &str, step_up: Option<&str>| {
            relay::relay("Heimdall", transport, &user, method, payload, step_up)
        };
        let not_found = || {
            Response::json(
                404,
                Json::obj(vec![("error", Json::s("no such Heimdall route"))]).encode(),
            )
        };
        match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/api/v1/heimdall/picture") => {
                let page = page_payload(
                    req.query_param("offset"),
                    req.query_param("limit"),
                    req.query_param("includeHidden"),
                );
                relay("ReadPicture", &page, None)
            }
            ("POST", "/api/v1/heimdall/options") => relay("RequestOptions", &req.body, None),
            ("GET", "/api/v1/heimdall/workflows") => relay("ListWorkflows", "", None),
            ("POST", "/api/v1/heimdall/workflows") => relay("ProposeAction", &req.body, None),
            ("POST", heimdall_relay::HOLD_PATH) => {
                let body = Json::obj(vec![("hold", Json::Bool(true))]).encode();
                relay("HoldOrders", &body, None)
            }
            ("POST", path) => match workflow_step(path) {
                Some((id, "execute")) if !heimdall_relay::carries_code(&req.body) => {
                    let body = Json::obj(vec![("id", Json::s(id))]).encode();
                    relay("ExecuteAction", &body, None)
                }
                Some((id, step)) => {
                    let ctx = gov_context(claims);
                    let step_up = match self.check_step_up(&ctx, &req.body, now) {
                        Err(e) => return edge_response(e),
                        Ok(Err((reason, refusal))) => {
                            let refusal = self
                                .lock()
                                .refuse_heimdall_decision(&ctx, id, reason, refusal, now);
                            return edge_response(refusal);
                        }
                        Ok(Ok(step_up)) => step_up,
                    };
                    let (method, body) = match step {
                        "execute" => ("ExecuteAction", vec![("id", Json::s(id))]),
                        "release" => ("HoldOrders", vec![("hold", Json::Bool(false))]),
                        _ => (
                            "DecideAction",
                            vec![
                                ("id", Json::s(id)),
                                ("approve", Json::Bool(step == "authorise")),
                            ],
                        ),
                    };
                    relay(
                        method,
                        &Json::obj(body).encode(),
                        Some(step_up.relay_name()),
                    )
                }
                None => not_found(),
            },
            _ => not_found(),
        }
    }

    /// Serve a Bifrost route: the fleet, relayed to `bifrost-fleet` for the signed-in user,
    /// whom its own policy must let `ReadFleet`. The console only reads. [RC-37]
    fn serve_bifrost(&self, req: &Request, claims: &TokenClaims) -> Response {
        let Some(transport) = self.bifrost.as_ref() else {
            return relay::unavailable("this gateway is not connected to Bifrost");
        };
        match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/api/v1/bifrost/fleet") => relay::relay(
                "Bifrost",
                transport,
                &relayed_user(claims),
                "FleetStatus",
                "",
                None,
            ),
            _ => Response::json(404, error_json("no such Bifrost route").encode()),
        }
    }

    /// Serve a Forge route: the jobs its worker last reported that the signed-in user is
    /// cleared for. See [`forge_report`]. [RC-37] [NFR-SEC-2]
    fn serve_forge(&self, req: &Request, claims: &TokenClaims, now: u64) -> Response {
        if (req.method.as_str(), req.path.as_str()) != ("GET", "/api/v1/forge/jobs") {
            return Response::json(404, error_json("no such Forge route").encode());
        }
        let reports = self.recover(&self.forge, "forge reports");
        if !reports.any() {
            return relay::unavailable("Forge has not reported to this gateway since it started");
        }
        Response::ok(
            reports
                .to_json(&gov_context(claims).clearance, now)
                .encode(),
        )
    }

    /// Check `code` against `subject`'s enrolled TOTP secret, with one step of skew,
    /// refusing a step already used (at login or for another decision), then record
    /// the step under the directory lock, provided the enrollment is still the one
    /// checked. [VLD-ANB-MIDGARD-0026]
    fn verify_step_up(&self, subject: &str, code: &str, now: u64) -> Result<(), StepUpRefused> {
        if code.chars().count() > login_throttle::MAX_TOTP_CHARS {
            return Err(StepUpRefused::Code);
        }
        let checked = self
            .recover(&self.directory, "directory")
            .enrollment(subject)
            .cloned()
            .ok_or(StepUpRefused::NotEnrolled)?;
        let secret = checked
            .credentials
            .totp
            .as_ref()
            .ok_or(StepUpRefused::NotEnrolled)?;
        let step = secret
            .verify_step(code, now, checked.credentials.totp_last_step)
            .ok_or(StepUpRefused::Code)?;
        let mut directory = self.recover(&self.directory, "directory");
        if directory.enrollment(subject) != Some(&checked) {
            return Err(StepUpRefused::Code);
        }
        match directory.record_totp_step(subject, step) {
            Ok(true) => Ok(()),
            Ok(false) | Err(_) => Err(StepUpRefused::Code),
        }
    }

    /// Whether `subject` has had [`STEP_UP_MAX_FAILURES`] wrong codes within the last
    /// [`STEP_UP_WINDOW`] seconds.
    fn step_up_locked(&self, subject: &str, now: u64) -> bool {
        let failures = self.recover(&self.step_up_failures, "step-up failures");
        failures.get(subject).is_some_and(|&(count, since)| {
            count >= STEP_UP_MAX_FAILURES && now < since.saturating_add(STEP_UP_WINDOW)
        })
    }

    fn note_step_up_failure(&self, subject: &str, now: u64) {
        let mut failures = self.recover(&self.step_up_failures, "step-up failures");
        // Bounded: subjects are signed-in principals, and an expired window is reset.
        if failures.len() >= 4096 {
            failures.retain(|_, (_, since)| now < since.saturating_add(STEP_UP_WINDOW));
        }
        let entry = failures.entry(subject.to_string()).or_insert((0, now));
        if now >= entry.1.saturating_add(STEP_UP_WINDOW) {
            *entry = (0, now);
        }
        entry.0 += 1;
    }

    fn recover<'a, T>(&self, mutex: &'a Mutex<T>, name: &str) -> MutexGuard<'a, T> {
        let (guard, poisoned) = lock_sync::recover_noting(mutex, name, &self.metrics, &logger());
        if poisoned {
            record_recovery(&mut self.lock(), name);
        }
        guard
    }

    /// The availability SLO, recovering from poisoning (counted and logged) rather
    /// than failing every later request after its ledger row is written.
    /// [VLD-ANB-MIDGARD-0030]
    fn availability(&self) -> MutexGuard<'_, AvailabilitySlo> {
        lock_sync::recover(&self.availability, "availability", &self.metrics, &logger())
    }

    /// Poison the availability lock the way a panicking handler would. Tests only.
    #[doc(hidden)]
    pub fn poison_availability_for_tests(&self) {
        poison(&self.availability);
    }

    /// Poison the enclosure lock the way a panicking handler would. Tests only.
    #[doc(hidden)]
    pub fn poison_enclosure_for_tests(&self) {
        poison(&self.enclosure);
    }
}

/// The gateway's structured log, on stdout for the in-enclosure collector.
fn logger() -> Logger<'static> {
    Logger::new("http-gateway", &StdoutJsonSink)
}

/// Record in the ledger that the lock `name` was recovered after a panic poisoned it.
/// A ledger that cannot take the entry is logged; the request carries on, since the
/// recovery is already counted and logged. [VLD-ANB-MIDGARD-0030]
fn record_recovery<S: ObjectStore, L: LedgerStore>(enclosure: &mut Enclosure<S, L>, name: &str) {
    if let Err(e) = enclosure.governance_mut().record_event(
        "system",
        RECOVERED_POISONED_LOCK,
        &lock_resource(name),
        now_secs(),
    ) {
        logger().error(
            "poisoned lock recovery not recorded",
            &[("lock", name), ("reason", &e.to_string())],
        );
    }
}

/// Panic while holding `mutex`, and catch it, leaving the lock poisoned.
fn poison<T>(mutex: &Mutex<T>) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = mutex.lock();
        panic!("simulated handler panic while holding the lock");
    }));
}

impl SecuredGateway {
    /// A fail-closed dev gateway for the runnable binary: a fresh dev IdP, a
    /// deny-by-default PDP, and a real object fabric seeded with a small, illustrative
    /// schema and data set (`Enclosure::seed_dev`). Production injects the real IdP
    /// verifying key and policy over the enclosure connection.
    pub fn dev() -> Self {
        let mut rng = OsRng;
        let idp = iam::Idp::generate("dev-idp", &mut rng).expect("dev IdP keygen");
        // The dev PDP permits the demo operator to Read/Apply at the edge and to run
        // each seeded fabric action, so a logged-in console can act. [RC-37]
        let governance = Governance::new(DefaultPdp::new(dev_login_policy()), &mut rng)
            .expect("dev governance keygen");
        let issuer_vk = idp.verifying_key().clone();
        let mut gw = Self::new(
            fips_provider(),
            issuer_vk,
            governance,
            vec!["http://localhost:5173".to_string()],
        )
        .with_idp(idp, Pbkdf2Hasher::new(4096)) // dev only: deliberately cheap, never production
        // The demo logins have no authenticator: approvals are decided without a
        // second factor here only, and the ledger says so on each. [NFR-AI-1]
        .with_step_up_required(false);
        gw.provision_login(DEMO_USERNAME, DEMO_PASSWORD, demo_operator())
            .expect("the dev login provisions in memory");
        gw.provision_login(
            DEMO_APPROVER_USERNAME,
            DEMO_APPROVER_PASSWORD,
            demo_approver(),
        )
        .expect("the dev approver provisions in memory");
        gw.lock()
            .seed_dev(LOGIN_PURPOSE, now_secs())
            .expect("dev enclosure seeds");
        // The one gateway whose platform reads answer with invented examples. [AC-M-4]
        gw.state = State::with_examples();
        // The deterministic reference agent, which acts only on an intent the turn
        // names: the development gateway's stand-in for Mimir. [RF-MI-4]
        gw.with_agent(Box::new(agent_runtime::ReferenceAgent), true)
    }
}

impl<S: ObjectStore, L: LedgerStore> SecuredGateway<S, L> {
    /// Handle one request: authenticate, authorise + audit, serve — with the CORS
    /// grant attached only for an allowlisted origin. Instrumented: every request is
    /// counted by route+status, its latency observed, and the availability SLO
    /// updated (a 5xx counts against availability; a correct 401/403 does not). The
    /// `path` label is the matched route template ([`route_label`]), never the request
    /// path, so a client cannot add series. [RC-33] [VLD-ANB-MIDGARD-0003]
    pub fn handle(&self, req: &Request, now: u64) -> Response {
        self.handle_from(req, None, now)
    }

    /// [`handle`](Self::handle) a request that arrived from `peer`, the address of
    /// the accepted socket, where it is known, without a change to [`Request`]. The
    /// login and administration routes limit attempts by it; with `None` that limit is
    /// skipped. Every request gets a reference (16 hex characters) and leaves one JSON
    /// log line: method, path, status, latency, source, reference and, once
    /// authenticated, subject. A server error's body is replaced by
    /// `{"error":"internal error","reference":...}` and its detail logged under the
    /// same reference, so no store, journal or crypto text reaches a client.
    /// [VLD-ANB-MIDGARD-0004] [VLD-ANB-MIDGARD-0005] [RC-33] [VLD-ANB-MIDGARD-0052]
    /// [VLD-ANB-MIDGARD-0053]
    pub fn handle_from(&self, req: &Request, peer: Option<SocketAddr>, now: u64) -> Response {
        let start = Instant::now();
        let mut rc = RequestContext {
            source: peer.map(|p| p.ip().to_string()),
            request_id: request_id(),
            subject: None,
            session: None,
        };
        let cors = self.cors_origin(req);
        let resp = self.handle_inner(req, peer, &mut rc, now);
        let mut resp = self.disclose(resp, &rc).with_allow_origin(cors);
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;

        let status = resp.status.to_string();
        let route = route_label(&req.method, &req.path);
        self.metrics.inc(
            "http_requests_total",
            &[("path", route), ("status", &status)],
        );
        self.metrics
            .observe("http_request_latency_ms", &[("path", route)], elapsed_ms);
        // Availability = served without a server error. Auth/authz denials are the
        // correct outcome, not an outage.
        let served_ok = resp.status < 500;
        self.availability().record(served_ok);
        let latency = format!("{elapsed_ms:.3}");
        let mut fields = vec![
            ("method", req.method.as_str()),
            ("path", req.path.as_str()),
            ("status", status.as_str()),
            ("latency_ms", latency.as_str()),
            ("source", rc.source.as_deref().unwrap_or("")),
            ("request_id", rc.request_id.as_str()),
        ];
        if let Some(subject) = &rc.subject {
            fields.push(("subject", subject));
        }
        self.logger().info("request", &fields);
        resp.detail = None;
        resp
    }

    /// What of `resp` the client may read: a server error becomes the fixed body and
    /// the request's reference, and any detail is logged under that reference.
    /// [VLD-ANB-MIDGARD-0053]
    fn disclose(&self, mut resp: Response, rc: &RequestContext) -> Response {
        if resp.status == 500 {
            let detail = resp.detail.take().unwrap_or_else(|| resp.body.clone());
            self.logger().error(
                "internal error",
                &[("request_id", &rc.request_id), ("detail", &detail)],
            );
            resp.body = Json::obj(vec![
                ("error", Json::s("internal error")),
                ("reference", Json::s(&rc.request_id)),
            ])
            .encode();
        } else if let Some(detail) = &resp.detail {
            let status = resp.status.to_string();
            self.logger().warn(
                "request refused",
                &[
                    ("request_id", &rc.request_id),
                    ("status", &status),
                    ("detail", detail),
                ],
            );
        }
        resp
    }

    fn cors_origin(&self, req: &Request) -> Option<String> {
        self.allowed_origin(req.origin.as_deref())
    }

    /// `origin`, if it is on the allowlist.
    fn allowed_origin(&self, origin: Option<&str>) -> Option<String> {
        origin
            .filter(|o| self.allowed_origins.iter().any(|a| a == o))
            .map(str::to_string)
    }

    fn handle_inner(
        &self,
        req: &Request,
        peer: Option<SocketAddr>,
        rc: &mut RequestContext,
        now: u64,
    ) -> Response {
        if let Some(peer) = peer {
            self.network.saw(self.client_source(req, peer), now);
        }
        // CORS preflight.
        if req.method == "OPTIONS" {
            return Response::json(204, String::new());
        }
        // Public liveness — the only unauthenticated data route (a 200 proves the
        // process is live).
        if req.method == "GET" && (req.path == "/" || req.path == "/api/v1/health") {
            return route(req, &self.state);
        }
        // Public observability endpoints (unauthenticated): a scraper and the
        // orchestrator inside the enclosure poll these. Nothing egresses. [RC-33]
        if req.method == "GET" {
            match req.path.as_str() {
                "/api/v1/ready" => {
                    // Readiness: 200 if every dependency is healthy, else 503.
                    let report = self.health.readiness();
                    let code = if report.ready { 200 } else { 503 };
                    return Response::json(code, report.to_json());
                }
                "/metrics" => {
                    return Response::text(200, &self.metrics_text());
                }
                _ => {}
            }
        }
        // Public login: exchange credentials for a PQ-signed token (unauthenticated —
        // it is how a browser session obtains its bearer). [RC-37]
        // Administration: authenticated by passkey assertions, not a bearer token.
        if req.method == "POST" && req.path.starts_with("/api/v1/admin/") {
            return self.handle_admin(req, peer, now);
        }
        if req.method == "POST" && req.path == "/api/v1/login" {
            return self.handle_login(req, peer, now);
        }
        // Sign-out: authenticated by the very token it revokes. [VLD-ANB-MIDGARD-0021]
        if req.method == "POST" && req.path == "/api/v1/logout" {
            return self.handle_logout(req, rc, now);
        }
        // Moving to another app: authenticated by the token it moves, then by the code.
        if req.method == "POST" && req.path == "/api/v1/session/leave" {
            return self.handle_leave(req, rc, now);
        }
        if req.method == "POST" && req.path == "/api/v1/session/arrive" {
            return self.handle_arrive(req, now);
        }
        // Public: the ways to sign in, and Microsoft's. [RF-IAM-4]
        if req.method == "GET" && req.path == "/api/v1/auth/options" {
            return self.sign_in_options();
        }
        if req.path.starts_with("/api/v1/auth/microsoft/") {
            return self.handle_microsoft(req, peer, now);
        }
        // Public activation: an approved principal sets their password with the
        // single-use code their approver handed them. [VLD-ANB-MIDGARD-0002]
        if req.method == "POST" && req.path == "/api/v1/activate" {
            return self.handle_activate(req, peer, now);
        }

        // 1. Authenticate: verify the PQ-signed IdP token or reject.
        let claims = match self.authenticate(req, rc, now) {
            Ok(c) => c,
            Err(resp) => return resp, // 401
        };
        rc.subject = Some(claims.subject.clone());
        // The token carries no id of its own; its subject and issue time name it.
        rc.session = Some(format!("{}:{}", claims.subject, claims.issued_at));

        // 2. Authorise + audit the request against the resource it targets.
        let (id, level, action) = self.resource_action(req);
        match self.authorize(&claims, &id, level, action, rc, now) {
            Ok(audit_seq) => self.serve(req, &claims, audit_seq, now), // permitted → serve
            Err(resp) => resp,                                         // 403, already audited
        }
    }

    /// Serve a request that has passed authentication and edge admission. Fabric and
    /// governance routes are answered by the enclosure, scoped to the caller; anything
    /// else falls through to the platform reads. [AC-M-4]
    fn serve(&self, req: &Request, claims: &TokenClaims, audit_seq: u64, now: u64) -> Response {
        if req.path.starts_with("/api/v1/agent/") {
            return self.serve_agent(req, claims, now);
        }
        if req.path.starts_with("/api/v1/heimdall/") {
            return self.serve_heimdall(req, claims, now);
        }
        if req.path.starts_with("/api/v1/bifrost/") {
            return self.serve_bifrost(req, claims);
        }
        if req.path.starts_with("/api/v1/forge/") {
            return self.serve_forge(req, claims, now);
        }
        let ctx = gov_context(claims);
        let result = match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/api/v1/object-types") => Ok(self.lock().object_types(&ctx, now)),
            ("POST", "/api/v1/query") => parse(&req.body)
                .map_err(|e| EdgeError::bad_request(&e))
                .and_then(|body| search_of(&body))
                .and_then(|search| self.lock().query(&ctx, search, now)),
            ("POST", "/api/v1/actions") => parse(&req.body)
                .map_err(|e| EdgeError::bad_request(&e))
                .and_then(|body| {
                    let action = body.str_field("actionType").unwrap_or("").to_string();
                    let params = body.get("params").map(Json::str_map).unwrap_or_default();
                    let token = body.str_field("humanGateToken").map(str::to_string);
                    self.lock()
                        .apply_action(&ctx, &action, params, token.as_deref(), now)
                }),
            ("GET", "/api/v1/whoami") => Ok(whoami_json(claims)),
            ("GET", "/api/v1/apps") => Ok(self.apps_json()),
            ("GET", server_facts::PATH) => Ok(self.server_json(now)),
            ("GET", "/api/v1/network") => Ok(self.network.to_json(now, self.microsoft_is_on())),
            ("GET", "/api/v1/approvals") => Ok(self.lock().approvals(&ctx, now)),
            ("POST", "/api/v1/approvals") => parse(&req.body)
                .map_err(|e| EdgeError::bad_request(&e))
                .and_then(|body| {
                    let action = body.str_field("actionType").unwrap_or("").to_string();
                    let target = body.str_field("target").unwrap_or("").to_string();
                    self.lock().request_approval(&ctx, &action, &target, now)
                }),
            ("POST", path) if approval_decision(path).is_some() => {
                let (id, approve) = approval_decision(path).expect("matched above");
                self.decide_with_step_up(&ctx, id, approve, &req.body, now)
            }
            ("POST", "/api/v1/search-around") => parse(&req.body)
                .map_err(|e| EdgeError::bad_request(&e))
                .and_then(|body| {
                    let seed = body.str_field("seedId").unwrap_or("").to_string();
                    let hops = body.get("hops").and_then(|v| v.as_i64()).unwrap_or(2);
                    let limit = body.get("limit").and_then(Json::as_i64);
                    self.lock().search_around(&ctx, &seed, hops, limit, now)
                }),
            // The ledger view is scoped to the caller; the header says when rows were
            // omitted, so a partial view is never taken for the whole ledger.
            // [VLD-ANB-MIDGARD-0031]
            ("GET", "/api/v1/audit") => {
                let limit = req
                    .query_param("limit")
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(50);
                let (rows, filtered) = self.lock().audit(&ctx, &self.provider, limit);
                let filtered = if filtered { "true" } else { "false" };
                return Response::ok(rows.encode()).with_header(AUDIT_FILTERED_HEADER, filtered);
            }
            ("GET", "/api/v1/admin/alerts") => return self.breakglass_alerts(now),
            ("GET", "/api/v1/policies") => Ok(self.lock().policies()),
            ("POST", "/api/v1/policy/simulate") => parse(&req.body)
                .map_err(|e| EdgeError::bad_request(&e))
                .and_then(|body| {
                    let purpose = body.str_field("purpose").unwrap_or("").to_string();
                    let marking = body.str_field("marking").unwrap_or("").to_string();
                    self.lock()
                        .simulate_policy(&ctx, &purpose, &marking, audit_seq)
                }),
            _ => return route(req, &self.state),
        };
        match result {
            Ok(json) => Response::ok(json.encode()),
            Err(e) => {
                let mut resp = Response::json(e.status, e.body.encode());
                if let Some(seconds) = e.retry_after {
                    resp = resp.with_retry_after(seconds);
                }
                match e.detail {
                    Some(detail) => resp.with_detail(detail),
                    None => resp,
                }
            }
        }
    }

    /// The verified claims of the request's bearer token, or a 401. A missing or
    /// unverifiable token is answered by [`Self::reject_token`]. Past the signature and
    /// validity window, a token signed out is refused, and so is one whose subject is
    /// no longer enrolled, or whose session an administrator ended, on a gateway that
    /// issues its own tokens and so holds the directory they come from (a verify-only
    /// edge has none to consult). Each lock is
    /// released before the next is taken, and none is held while serving. Neither of
    /// those two refusals writes a ledger row; both are counted in `/metrics`.
    /// [VLD-ANB-MIDGARD-0021] [NFR-SEC-1]
    // The refusal is the response itself, built once per request: with both the route
    // headers (WP-30) and the log detail (WP-26) it passes clippy's size threshold, and
    // boxing it would buy nothing.
    #[allow(clippy::result_large_err)]
    fn authenticate(
        &self,
        req: &Request,
        rc: &RequestContext,
        now: u64,
    ) -> Result<TokenClaims, Response> {
        let token = req
            .bearer()
            .ok_or_else(|| self.reject_token(req, rc, "missing", now))?;
        let bytes = hex_decode(token).map_err(|_| self.reject_token(req, rc, "malformed", now))?;
        let claims = verify_token(&self.provider, &self.issuer_vk, &bytes, now)
            .map_err(|e| self.reject_token(req, rc, token_rejection_class(&e), now))?;
        let revoked = self.revocations().is_revoked(&claims.token_id, now);
        if revoked {
            return Err(self.refuse_session("token revoked"));
        }
        if self.idp.is_some() {
            let refusal = self
                .directory
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .session_refusal(&claims.subject, claims.issued_at);
            if let Some(reason) = refusal {
                return Err(self.refuse_session(reason));
            }
        }
        // An administrator took this person's access away since. [RF-IAM-4]
        let ended = self.microsoft.as_ref().is_some_and(|m| {
            self.recover(&m.store, "microsoft")
                .is_ended(&claims.subject, claims.issued_at)
        });
        if ended {
            return Err(self.refuse_session("access removed"));
        }
        Ok(claims)
    }

    /// A 401 for a token that verifies but no longer opens a session, counted by
    /// reason in `/metrics`. [VLD-ANB-MIDGARD-0021]
    fn refuse_session(&self, reason: &str) -> Response {
        self.metrics
            .inc("http_session_refusals_total", &[("reason", reason)]);
        Response::json(401, error_json(reason).encode())
    }

    /// Answer a missing or rejected bearer token. The body is the same whatever was
    /// wrong, so it says nothing about which check failed; the class is counted in
    /// `http_auth_rejections_total`, logged with the source and reference, and
    /// written to the ledger as `AUTH rejected (<class>)`, at most once per source
    /// address a minute, so a flood of bad tokens cannot be turned into a flood of
    /// signed ledger rows. [NFR-SEC-1] [VLD-ANB-MIDGARD-0053] [VLD-ANB-MIDGARD-0054]
    fn reject_token(&self, req: &Request, rc: &RequestContext, class: &str, now: u64) -> Response {
        self.metrics
            .inc("http_auth_rejections_total", &[("class", class)]);
        let source = rc.source.as_deref().unwrap_or("");
        self.logger().warn(
            "token rejected",
            &[
                ("class", class),
                ("source", source),
                ("request_id", &rc.request_id),
            ],
        );
        if self.first_rejection_this_minute(source, now) {
            let recorded = self.lock().governance_mut().record_event_with(
                "(unauthenticated)",
                &format!("AUTH rejected ({class})"),
                &audit_resource(&req.path),
                now,
                AuditContext {
                    outcome: AuditOutcome::Refused,
                    reason: Some(audit_resource(class)),
                    ..rc.audit()
                },
            );
            if let Err(e) = recorded {
                self.logger().error(
                    "token rejection not audited",
                    &[("request_id", &rc.request_id), ("detail", &e.to_string())],
                );
            }
        }
        Response::json(401, error_json("token rejected").encode())
    }

    /// Whether `source` has had no rejected token written to the ledger in the last
    /// [`AUTH_AUDIT_INTERVAL`] seconds; if so, it now has. The table is pruned of
    /// stale sources once it tracks [`AUTH_AUDIT_SOURCES`].
    fn first_rejection_this_minute(&self, source: &str, now: u64) -> bool {
        let mut audited = self
            .auth_audited
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if audited
            .get(source)
            .is_some_and(|&at| now < at.saturating_add(AUTH_AUDIT_INTERVAL))
        {
            return false;
        }
        if audited.len() >= AUTH_AUDIT_SOURCES {
            audited.retain(|_, at| now < at.saturating_add(AUTH_AUDIT_INTERVAL));
            if audited.len() >= AUTH_AUDIT_SOURCES {
                audited.clear();
            }
        }
        audited.insert(source.to_string(), now);
        true
    }

    /// The (resource id, marking level, action) a request targets. A resource id built
    /// from the caller's body or path passes through [`audit_resource`], as it becomes
    /// the ledger row's resource. [AC-27.3] [VLD-ANB-MIDGARD-0037]
    fn resource_action(&self, req: &Request) -> (String, ClassificationLevel, &'static str) {
        match (req.method.as_str(), req.path.as_str()) {
            // Both name the object type they read under the fabric's resource-id
            // scheme, so a type-scoped rule holds on either: a query names it, and a
            // search-around takes it from its seed (`<type>/*` or `<type>/<key>`).
            // [VLD-ANB-MIDGARD-0023]
            ("POST", "/api/v1/query") => {
                let ot = parse(&req.body)
                    .ok()
                    .and_then(|b| b.str_field("objectType").map(str::to_string))
                    .unwrap_or_default();
                let level = self.marking_for(&ot);
                (
                    audit_resource(&fabric::type_resource_id(&ot).0),
                    level,
                    "Read",
                )
            }
            ("POST", "/api/v1/search-around") => {
                let ot = parse(&req.body)
                    .ok()
                    .and_then(|b| {
                        b.str_field("seedId")
                            .and_then(|seed| seed.split('/').next())
                            .map(str::to_string)
                    })
                    .unwrap_or_default();
                let level = self.marking_for(&ot);
                (
                    audit_resource(&fabric::type_resource_id(&ot).0),
                    level,
                    "Read",
                )
            }
            ("POST", "/api/v1/actions") | ("POST", "/api/v1/approvals") => {
                (req.path.clone(), self.marking_for("__actions__"), "Apply")
            }
            // Deciding someone else's human gate is its own permission, so the policy
            // says who may approve, and the ledger records each decision. [NFR-AI-1]
            ("POST", path) if approval_decision(path).is_some() => (
                audit_resource(path),
                self.marking_for("__actions__"),
                "Approve",
            ),
            // Running, withdrawing or undoing what the agent proposed is applying; a
            // turn only reads (its retrieval is authorised object by object). [RF-MI-4]
            ("POST", path) if agent::proposal_step(path).is_some() => (
                audit_resource(path),
                self.marking_for("__actions__"),
                "Apply",
            ),
            // Deciding a Heimdall action is an approval, and proposing, asking for
            // options or executing is applying; heimdall-feed then authorises each under
            // its own policy, for the user's roles. Whoever authorised an action may
            // execute it too: an execution that carries a one-time code is admitted as
            // an approval, and the code is checked. [RF-H-4]
            ("POST", path)
                if heimdall_relay::workflow_step(path).is_some_and(|(_, s)| {
                    s != "execute" || heimdall_relay::carries_code(&req.body)
                }) =>
            {
                (
                    audit_resource(path),
                    self.marking_for("__actions__"),
                    "Approve",
                )
            }
            // Stopping every order is for whoever heimdall-feed's policy lets, operator or
            // approver, so the edge asks only that they may read. [RF-H-4]
            ("POST", heimdall_relay::HOLD_PATH) => (
                audit_resource(&req.path),
                self.marking_for(&req.path),
                "Read",
            ),
            ("POST", path) if path.starts_with("/api/v1/heimdall/") => (
                audit_resource(path),
                self.marking_for("__actions__"),
                "Apply",
            ),
            // Reading the ledger is its own permission, so a generic Read on `*` does
            // not admit it. [VLD-ANB-MIDGARD-0031]
            ("GET", "/api/v1/audit") => (
                AUDIT_LEDGER_RESOURCE.to_string(),
                self.marking_for("__audit__"),
                ACTION_READ_AUDIT,
            ),
            // Nor does it admit the break-glass alerts. [RF-CA-11]
            ("GET", "/api/v1/admin/alerts") => (
                ALERTS_RESOURCE.to_string(),
                self.marking_for("__audit__"),
                ACTION_READ_ALERTS,
            ),
            (_, path) => (audit_resource(path), self.marking_for(path), "Read"),
        }
    }

    fn marking_for(&self, key: &str) -> ClassificationLevel {
        self.markings
            .get(key)
            .copied()
            .unwrap_or(ClassificationLevel::UNCLASSIFIED)
    }

    // The refusal is the response itself, built once per request: with both the route
    // headers (WP-30) and the log detail (WP-26) it passes clippy's size threshold, and
    // boxing it would buy nothing.
    #[allow(clippy::result_large_err)]
    fn authorize(
        &self,
        claims: &TokenClaims,
        id: &str,
        level: ClassificationLevel,
        action: &str,
        rc: &RequestContext,
        now: u64,
    ) -> Result<u64, Response> {
        let ctx = gov_context(claims);
        let resource = Resource {
            id: ResourceId(id.to_string()),
            marking: Marking {
                level,
                compartments: BTreeSet::new(),
            },
            // Purpose passes if the caller declared an allowed one; denial then
            // comes from role/clearance (Bell-LaPadula read-up).
            allowed_purposes: [claims.purpose.clone()].into_iter().collect(),
        };
        let mut enclosure = self.lock();
        match enclosure
            .governance_mut()
            .authorize_with(&ctx, &resource, action, now, rc.audit())
        {
            Ok(d) if d.permitted => Ok(d.audit_seq),
            Ok(d) => Err(Response::json(
                403,
                Json::obj(vec![
                    ("error", Json::s("denied by policy")),
                    ("auditSeq", Json::s(&d.audit_seq.to_string())),
                ])
                .encode(),
            )),
            Err(e) => Err(Response::internal(format!("audit failure: {e}"))),
        }
    }

    /// The recorded audit entries so far (for verification/inspection).
    pub fn audit_len(&self) -> usize {
        self.lock().audit_len()
    }
}

/// Serve the development gateway — seeded, in memory, the published demo logins — on
/// `addr` until the process is killed. Development mode listens on loopback only: an
/// address that is not loopback, or a name that resolves to one that is not, is
/// refused with [`std::io::ErrorKind::InvalidInput`] before anything is generated or
/// bound. [RC-24] [MG-SEC-06]
pub fn serve(addr: &str) -> std::io::Result<()> {
    let addr = cli::loopback_addr(addr)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    serve_dev(addr)
}

/// [`serve`] on an address already resolved. It is checked again here, so no caller
/// can put the demo logins on another interface. [MG-SEC-06]
pub fn serve_dev(addr: SocketAddr) -> std::io::Result<()> {
    if !addr.ip().is_loopback() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("development mode listens on a loopback address only, not {addr}"),
        ));
    }
    let listener = TcpListener::bind(addr)?;
    serve_listener(listener, Arc::new(SecuredGateway::dev()))
}

/// Whether a state-directory gateway may listen on an address that is not loopback.
/// [RC-24] [VLD-ANB-MIDGARD-0032]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindPolicy {
    /// Loopback only: the edge is reached through an SSH tunnel, or through a TLS
    /// terminator on the same host. The default.
    LoopbackOnly,
    /// Any interface: `--allow-non-loopback`, for a container behind PQ-mTLS or TLS 1.3
    /// termination off the host. Development mode never has it.
    AllowNonLoopback,
}

/// Check `addr` (`HOST:PORT`) against `policy` before anything binds it. Under
/// [`BindPolicy::LoopbackOnly`] the host must be a loopback IP literal (`127.0.0.0/8`,
/// `[::1]`) or the name `localhost`; any other address or host name is refused, with
/// a message that says how to serve another interface safely. [RC-24]
/// [VLD-ANB-MIDGARD-0032]
pub fn check_bind(addr: &str, policy: BindPolicy) -> Result<(), String> {
    if policy == BindPolicy::AllowNonLoopback {
        return Ok(());
    }
    let loopback = match addr.parse::<SocketAddr>() {
        Ok(sock) => sock.ip().is_loopback(),
        Err(_) => addr
            .rsplit_once(':')
            .is_some_and(|(host, port)| host == "localhost" && port.parse::<u16>().is_ok()),
    };
    if loopback {
        Ok(())
    } else {
        Err(format!(
            "refusing to bind {addr}: it is not a loopback address, and the edge speaks \
             plaintext HTTP. Production must front it with PQ-mTLS or TLS 1.3 termination; \
             behind that, pass --allow-non-loopback with --state-dir. Development mode \
             (--dev) has no override. [RC-24]"
        ))
    }
}

/// Bind `addr`, a loopback address ([`BindPolicy::LoopbackOnly`]), and serve `gateway`
/// until the process is killed — a gateway opened over a state directory by
/// [`boot::open_state_dir`]. [RC-24]
pub fn serve_gateway<S, L>(addr: &str, gateway: SecuredGateway<S, L>) -> std::io::Result<()>
where
    S: ObjectStore + Send + 'static,
    L: LedgerStore + Send + 'static,
{
    serve_shared(addr, Arc::new(gateway), BindPolicy::LoopbackOnly)
}

/// [`serve_gateway`] over a gateway another listener — the mesh door — also serves,
/// under `policy`: an address it refuses is an [`std::io::ErrorKind::InvalidInput`]
/// error and nothing is bound. [RC-24] [VLD-ANB-MIDGARD-0032]
pub fn serve_shared<S, L>(
    addr: &str,
    gw: Arc<SecuredGateway<S, L>>,
    policy: BindPolicy,
) -> std::io::Result<()>
where
    S: ObjectStore + Send + 'static,
    L: LedgerStore + Send + 'static,
{
    serve_shared_with(addr, gw, policy, EdgeLimits::default())
}

/// [`serve_shared`] within `limits`. [VLD-ANB-MIDGARD-0004]
pub fn serve_shared_with<S, L>(
    addr: &str,
    gw: Arc<SecuredGateway<S, L>>,
    policy: BindPolicy,
    limits: EdgeLimits,
) -> std::io::Result<()>
where
    S: ObjectStore + Send + 'static,
    L: LedgerStore + Send + 'static,
{
    check_bind(addr, policy)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    serve_listener_with(TcpListener::bind(addr)?, gw, limits)
}

/// Connections one source address may open in a burst before it is answered 429.
/// [VLD-ANB-MIDGARD-0004]
pub const EDGE_SOURCE_BURST: f64 = 200.0;
/// Connections a second one source address's allowance refills at.
/// [VLD-ANB-MIDGARD-0004]
pub const EDGE_SOURCE_PER_SEC: f64 = 50.0;

/// What the edge serves within: its listener's connection cap, timeouts and head
/// deadline, and how fast one source address may open connections. Under compose every
/// client reaches the edge from the proxy's one address, so there the per-source limit
/// is a global one. [VLD-ANB-MIDGARD-0004]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EdgeLimits {
    /// The connection cap, the socket timeouts and the head deadline.
    pub listener: ListenerLimits,
    /// Connections one source address may open in a burst. With `source_per_sec`, both
    /// 0.0 turn the per-source limit off.
    pub source_burst: f64,
    /// Connections a second the allowance refills at; 0.0 with a non-zero burst makes
    /// the burst a hard quota.
    pub source_per_sec: f64,
}

impl Default for EdgeLimits {
    /// [`ListenerLimits::edge`], and [`EDGE_SOURCE_BURST`] connections in a burst,
    /// [`EDGE_SOURCE_PER_SEC`] a second, from one source address.
    fn default() -> Self {
        Self {
            listener: ListenerLimits::edge(),
            source_burst: EDGE_SOURCE_BURST,
            source_per_sec: EDGE_SOURCE_PER_SEC,
        }
    }
}

/// [`serve_listener_with`] the default [`EdgeLimits`].
pub fn serve_listener<S, L>(
    listener: TcpListener,
    gw: Arc<SecuredGateway<S, L>>,
) -> std::io::Result<()>
where
    S: ObjectStore + Send + 'static,
    L: LedgerStore + Send + 'static,
{
    serve_listener_with(listener, gw, EdgeLimits::default())
}

/// Serve `gw` on a bound listener within `limits` until the process is killed, naming
/// the address it actually listens on (a port of 0 binds an ephemeral one).
///
/// The edge serves on the bounded listener every listener in the workspace shares: at
/// most `limits.listener.max_connections` at once, each on its own named thread with
/// [`CONNECTION_STACK`], with read and write timeouts set before the first read and
/// the whole request to arrive within the head deadline. A connection over the cap is
/// answered 503 with `Retry-After: 1` on the accepting thread, and one from a source
/// address opening connections faster than its allowance is answered 429 with
/// `Retry-After: 1`; neither gets a thread. Outcomes are counted as
/// `http_connections_total{outcome}` in `/metrics`. [VLD-ANB-MIDGARD-0004]
/// [VLD-ANB-MIDGARD-0006] [NFR-SEC-1]
pub fn serve_listener_with<S, L>(
    listener: TcpListener,
    gw: Arc<SecuredGateway<S, L>>,
    limits: EdgeLimits,
) -> std::io::Result<()>
where
    S: ObjectStore + Send + 'static,
    L: LedgerStore + Send + 'static,
{
    let local = listener.local_addr()?.to_string();
    // The operator's start-up banner stays on stderr (the README and the safe-default
    // test read it); the structured log carries the same event.
    eprintln!("http-gateway (secured) listening on http://{local}");
    gw.logger()
        .info("http-gateway (secured) listening", &[("addr", &local)]);
    eprintln!(
        "http-gateway: at most {} connections, a {}s read timeout, a {}s head deadline, {} \
         new connections a second from one address",
        limits.listener.max_connections,
        limits.listener.read_timeout.as_secs(),
        limits.listener.head_deadline.as_secs(),
        limits.source_per_sec
    );
    let metrics = gw.metrics_registry();
    let mut bounded = BoundedListener::new("http", limits.listener, metrics.clone());
    if !(limits.source_burst == 0.0 && limits.source_per_sec == 0.0) {
        let sources = RateLimiter::new(limits.source_burst, limits.source_per_sec);
        bounded = bounded.with_screen(Arc::new(move |stream, peer| {
            if sources.allow(&peer.ip().to_string()) {
                return true;
            }
            metrics.inc("http_connections_total", &[("outcome", "rate_limited")]);
            refuse_at_once(
                stream,
                &Response::json(
                    429,
                    r#"{"error":"too many connections from this address"}"#.into(),
                )
                .with_retry_after(1),
            );
            false
        }));
    }
    let head_deadline = limits.listener.head_deadline;
    bounded.serve(
        listener,
        Arc::new(move |stream, _permit| {
            if let Err(e) = handle_connection(stream, &gw, head_deadline) {
                gw.logger()
                    .warn("connection error", &[("detail", &e.to_string())]);
            }
        }),
        Arc::new(|stream| {
            refuse_at_once(
                &stream,
                &Response::json(503, r#"{"error":"the gateway is at capacity"}"#.into())
                    .with_retry_after(1),
            );
        }),
    )
}

/// The wall clock, in Unix seconds.
pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn handle_connection<S: ObjectStore, L: LedgerStore>(
    mut stream: TcpStream,
    gw: &SecuredGateway<S, L>,
    head_deadline: Duration,
) -> std::io::Result<()> {
    match read_request_within(&stream, head_deadline)? {
        Some(Incoming::Request(req)) => {
            // The source is the accepted socket's peer, never a header.
            // [VLD-ANB-MIDGARD-0052]
            let peer = stream.peer_addr().ok();
            gw.handle_from(&req, peer, now_secs()).write(&mut stream)
        }
        // Too large or unframed: refused before the body is read, and not admitted, so
        // it reaches neither authentication nor the ledger. [NFR-SEC-1]
        Some(Incoming::Refused { response, origin }) => {
            let cors = gw.allowed_origin(origin.as_deref());
            response.with_allow_origin(cors).write(&mut stream)?;
            http::linger(&stream);
            Ok(())
        }
        None => Ok(()),
    }
}

/// The 429 for a login or administration attempt from a source past its allowance.
/// [VLD-ANB-MIDGARD-0005]
fn source_refused() -> Response {
    Response::json(
        429,
        error_json("too many login attempts from this address").encode(),
    )
    .with_retry_after(2)
}

/// The 429 for a login on a name locked by repeated failures, for `seconds` more.
/// [NFR-SEC-1]
fn name_locked(seconds: u64) -> Response {
    Response::json(
        429,
        error_json(&format!(
            "too many failed logins: try again in {seconds} seconds"
        ))
        .encode(),
    )
    .with_retry_after(seconds)
}

/// The 429 for a login on a name with as many attempts already being checked as it may
/// have; not a failure. [VLD-ANB-MIDGARD-0019]
fn name_busy(seconds: u64) -> Response {
    let unit = if seconds == 1 { "second" } else { "seconds" };
    Response::json(
        429,
        error_json(&format!(
            "a login for this name is already being checked: try again in {seconds} {unit}"
        ))
        .encode(),
    )
    .with_retry_after(seconds)
}

/// A login attempt reserved by [`login_throttle::LoginThrottle::begin_attempt`]: its
/// slot is released by [`Attempt::finish_attempt`], or, if the check never finishes
/// (a panic), on drop as an [`Outcome::Error`], so no slot is held for ever.
/// [VLD-ANB-MIDGARD-0019]
struct Attempt<'a> {
    throttle: &'a Mutex<login_throttle::LoginThrottle>,
    username: &'a str,
    now: u64,
    finished: bool,
}

impl Attempt<'_> {
    /// Release the slot and record `outcome`; the lockout the name now carries, in
    /// seconds, if this failure locked it.
    fn finish_attempt(&mut self, outcome: Outcome) -> Option<u64> {
        self.finished = true;
        self.throttle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .finish_attempt(self.username, outcome, self.now)
    }
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.finish_attempt(Outcome::Error);
        }
    }
}

/// A caller-supplied username stripped of control characters and capped at 64
/// characters, or `None` if nothing printable is left. [`SecuredGateway::audit_actor`]
/// decides whether it is recorded as given. [AC-M-4]
fn actor_name(username: &str) -> Option<String> {
    let name: String = username
        .chars()
        .filter(|c| !c.is_control())
        .take(64)
        .collect();
    (!name.trim().is_empty()).then_some(name)
}

/// A caller-derived ledger resource (a request path, a body's `objectType`): control
/// characters stripped, so no row can carry a line break or a forged second line,
/// capped at 256 characters, and `(no resource)` if nothing is left. Object ids and
/// types that passed `strict_json::identifier` on import are not re-sanitised.
/// [AC-M-4] [AC-27.3] [VLD-ANB-MIDGARD-0037]
fn audit_resource(s: &str) -> String {
    let resource: String = s.chars().filter(|c| !c.is_control()).take(256).collect();
    if resource.is_empty() {
        "(no resource)".to_string()
    } else {
        resource
    }
}

/// A fresh request reference: 16 lowercase hex characters from the OS RNG. It is
/// returned with a server error and keys the log lines that hold the detail.
/// [VLD-ANB-MIDGARD-0053]
fn request_id() -> String {
    let mut bytes = [0u8; 8];
    OsRng.fill(&mut bytes);
    hex_encode(&bytes)
}

/// The class a rejected token is counted, logged and audited under. Only the class
/// is recorded; the body the client reads is the same for all of them.
/// [VLD-ANB-MIDGARD-0054]
fn token_rejection_class(e: &iam::TokenError) -> &'static str {
    match e {
        iam::TokenError::Malformed => "malformed",
        iam::TokenError::Expired => "expired",
        iam::TokenError::BadSignature => "signature",
        _ => "other",
    }
}

/// An administration refusal as the client reads it: a server error is reported only
/// by reference, a refused privilege as `refused` and a failed sign-in as
/// `unauthorised`, each with its detail kept for the log. A refusal of the caller's
/// own input (a malformed body, an unknown enrolment) says what was wrong, and so does
/// a 501 for a route this gateway does not serve (no durable identity directory): a
/// fact about its configuration, not a fault. [VLD-ANB-MIDGARD-0053]
/// [VLD-ANB-MIDGARD-0066]
fn admin_refusal(status: u16, message: &str) -> Response {
    match status {
        501 => Response::json(501, error_json(message).encode()),
        500.. => Response::internal(message),
        403 => Response::json(403, error_json("refused").encode()).with_detail(message),
        401 => Response::json(401, error_json("unauthorised").encode()).with_detail(message),
        _ => Response::json(status, error_json(message).encode()),
    }
}

/// Lowercase-hex encode (the token is returned hex-encoded to the browser). [RC-37]
fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(char::from_digit((b >> 4) as u32, 16).unwrap());
        s.push(char::from_digit((b & 0x0f) as u32, 16).unwrap());
    }
    s
}

/// A `/query` body as a fabric search:
///
/// ```json
/// {"objectType":"runway",
///  "filter":{"lighted":"true"},
///  "where":[{"property":"length_ft","op":"gt","value":"5000"}],
///  "orderBy":"length_ft","descending":true,"offset":0,"limit":50}
/// ```
///
/// `filter` is exact matches, as before; `where` adds `eq`, `ne`, `lt`, `lte`, `gt`,
/// `gte` and `contains` (text; property `*` for any text property). `limit` defaults
/// to 5 and `maxResults` is still read for it. [DD-1]
fn search_of(body: &Json) -> Result<fabric::Search, EdgeError> {
    let int = |key: &str| body.get(key).and_then(Json::as_i64);
    let count = |n: i64| usize::try_from(n.max(0)).unwrap_or(0);
    let mut conditions: Vec<fabric::Condition> = body
        .get("filter")
        .map(Json::str_map)
        .unwrap_or_default()
        .into_iter()
        .map(|(property, value)| fabric::Condition {
            property,
            op: fabric::CompareOp::Eq,
            value,
        })
        .collect();
    match body.get("where") {
        None | Some(Json::Null) => {}
        Some(Json::Arr(items)) => {
            for item in items {
                let field = |key: &str| item.str_field(key).unwrap_or("").to_string();
                let op = fabric::CompareOp::parse(&field("op")).ok_or_else(|| {
                    EdgeError::bad_request(&format!(
                        "unknown operator {:?}: use eq, ne, lt, lte, gt, gte or contains",
                        field("op")
                    ))
                })?;
                conditions.push(fabric::Condition {
                    property: field("property"),
                    op,
                    value: field("value"),
                });
            }
        }
        Some(_) => return Err(EdgeError::bad_request("\"where\" must be a list")),
    }
    Ok(fabric::Search {
        object_type: body.str_field("objectType").unwrap_or("").to_string(),
        conditions,
        order_by: body
            .str_field("orderBy")
            .filter(|p| !p.is_empty())
            .map(str::to_string),
        descending: matches!(body.get("descending"), Some(Json::Bool(true))),
        offset: count(int("offset").unwrap_or(0)),
        limit: count(int("limit").or_else(|| int("maxResults")).unwrap_or(5)),
    })
}

/// Every (method, path) the edge serves, as the route template its metrics carry.
/// [VLD-ANB-MIDGARD-0003]
const ROUTES: &[(&str, &str)] = &[
    ("GET", "/"),
    ("GET", "/api/v1/health"),
    ("GET", "/api/v1/ready"),
    ("GET", "/metrics"),
    ("POST", "/api/v1/login"),
    ("POST", "/api/v1/logout"),
    ("POST", "/api/v1/activate"),
    ("POST", "/api/v1/session/leave"),
    ("POST", "/api/v1/session/arrive"),
    ("POST", "/api/v1/admin/challenge"),
    ("POST", "/api/v1/admin/enrolments"),
    ("POST", "/api/v1/admin/enrolments/approve"),
    ("POST", "/api/v1/admin/enrolments/reject"),
    ("POST", "/api/v1/admin/enrolments/list"),
    ("POST", "/api/v1/admin/users/remove"),
    ("POST", "/api/v1/admin/users/reset"),
    ("POST", "/api/v1/admin/users/reset/approve"),
    ("POST", "/api/v1/admin/users/reset/reject"),
    ("POST", "/api/v1/admin/users/list"),
    ("POST", "/api/v1/admin/grants"),
    ("POST", "/api/v1/admin/grants/approve"),
    ("POST", "/api/v1/admin/grants/reject"),
    ("POST", "/api/v1/admin/grants/list"),
    ("POST", "/api/v1/admin/breakglass"),
    ("POST", "/api/v1/admin/breakglass/approve"),
    ("POST", "/api/v1/admin/breakglass/close"),
    ("POST", "/api/v1/admin/breakglass/review"),
    ("POST", "/api/v1/admin/breakglass/acknowledge"),
    ("POST", "/api/v1/admin/breakglass/list"),
    ("POST", "/api/v1/admin/microsoft"),
    ("POST", "/api/v1/admin/microsoft/approve"),
    ("POST", "/api/v1/admin/microsoft/reject"),
    ("POST", "/api/v1/admin/microsoft/remove"),
    ("POST", "/api/v1/admin/microsoft/list"),
    ("GET", "/api/v1/auth/options"),
    ("GET", "/api/v1/auth/microsoft/start"),
    ("GET", "/api/v1/auth/microsoft/callback"),
    ("POST", "/api/v1/auth/microsoft/finish"),
    ("GET", "/api/v1/admin/alerts"),
    ("GET", "/api/v1/object-types"),
    ("POST", "/api/v1/query"),
    ("POST", "/api/v1/actions"),
    ("GET", "/api/v1/whoami"),
    ("GET", "/api/v1/apps"),
    ("GET", server_facts::PATH),
    ("GET", "/api/v1/network"),
    ("GET", "/api/v1/approvals"),
    ("POST", "/api/v1/approvals"),
    ("POST", "/api/v1/search-around"),
    ("GET", "/api/v1/audit"),
    ("GET", "/api/v1/policies"),
    ("POST", "/api/v1/policy/simulate"),
    ("GET", "/api/v1/identities"),
    ("GET", "/api/v1/keys"),
    ("GET", "/api/v1/compute"),
    ("GET", "/api/v1/observability"),
    ("GET", "/api/v1/resilience"),
    ("GET", "/api/v1/sdk-surface"),
    ("POST", "/api/v1/agent/turn"),
    ("GET", "/api/v1/agent/actions"),
    ("GET", "/api/v1/agent/turns"),
    ("GET", "/api/v1/agent/checks"),
    ("GET", "/api/v1/agent/model"),
    ("POST", "/api/v1/agent/guardrail"),
    ("POST", "/api/v1/agent/evals"),
    ("GET", "/api/v1/heimdall/picture"),
    ("POST", "/api/v1/heimdall/options"),
    ("GET", "/api/v1/heimdall/workflows"),
    ("POST", "/api/v1/heimdall/workflows"),
    ("POST", "/api/v1/heimdall/orders/hold"),
    ("POST", "/api/v1/heimdall/orders/release"),
    ("GET", "/api/v1/bifrost/fleet"),
    ("GET", "/api/v1/forge/jobs"),
];

/// Those that name one thing in their path, as [`route_label`] says them.
const ROUTES_WITH_ID: &[(&str, &str)] = &[
    ("POST", "/api/v1/approvals/{id}/approve"),
    ("POST", "/api/v1/approvals/{id}/reject"),
    ("POST", "/api/v1/agent/actions/{id}/execute"),
    ("POST", "/api/v1/agent/actions/{id}/withdraw"),
    ("POST", "/api/v1/agent/actions/{id}/undo"),
    ("POST", "/api/v1/heimdall/workflows/{id}/authorise"),
    ("POST", "/api/v1/heimdall/workflows/{id}/deny"),
    ("POST", "/api/v1/heimdall/workflows/{id}/execute"),
];

/// What an administration request puts in the ledger: who, the action, and on what.
type AdminEvent = (admin_api::AdminActor, &'static str, String);

/// A removal's or reset's reply with the ledger event that records it. [FR-AD-5]
fn user_event(
    (json, actor, subject): (Json, admin_api::AdminActor, String),
    action: &'static str,
) -> (Json, Option<AdminEvent>) {
    (json, Some((actor, action, format!("principal:{subject}"))))
}

/// A break-glass outcome as a response and its ledger event, on `<noun>:<id>`.
fn breakglass_event(
    (json, actor, id): (Json, admin_api::AdminActor, String),
    action: &'static str,
    noun: &str,
) -> (Json, Option<AdminEvent>) {
    (json, Some((actor, action, format!("{noun}:{id}"))))
}

/// The text a request for the agent carries as `field`, without the space around it.
fn agent_text(body: &Json, field: &str) -> Result<String, EdgeError> {
    let text = body.str_field(field).unwrap_or("").trim();
    if text.is_empty() || text.chars().count() > agent::MAX_MESSAGE_CHARS {
        return Err(EdgeError::bad_request(&format!(
            "'{field}' is 1 to {} characters",
            agent::MAX_MESSAGE_CHARS
        )));
    }
    Ok(text.to_string())
}

/// A proposal state's name, for a refusal message.
fn state_label(state: &agent::ProposalState) -> &'static str {
    match state {
        agent::ProposalState::Pending => "pending",
        agent::ProposalState::Executed { .. } => "executed",
        agent::ProposalState::Denied { .. } => "denied",
        agent::ProposalState::Undone => "undone",
        agent::ProposalState::Failed { .. } => "failed",
    }
}

/// An edge error as the response the client gets: its status and JSON body, with any
/// retry-after and detail.
fn edge_response(e: EdgeError) -> Response {
    let mut resp = Response::json(e.status, e.body.encode());
    if let Some(seconds) = e.retry_after {
        resp = resp.with_retry_after(seconds);
    }
    match e.detail {
        Some(detail) => resp.with_detail(detail),
        None => resp,
    }
}

/// The metrics label for a request: the template of the route it matched, with an
/// approval id collapsed to `{id}`, `OPTIONS` for a preflight and `other` for anything
/// the edge does not serve. Nothing in it is taken from the request, so the label has
/// a fixed set of values whatever a client sends. [VLD-ANB-MIDGARD-0003]
fn route_label(method: &str, path: &str) -> &'static str {
    if method == "OPTIONS" {
        return "OPTIONS";
    }
    if let Some(&(_, template)) = ROUTES.iter().find(|&&(m, p)| m == method && p == path) {
        return template;
    }
    match (method, approval_decision(path)) {
        ("POST", Some((_, true))) => return "/api/v1/approvals/{id}/approve",
        ("POST", Some((_, false))) => return "/api/v1/approvals/{id}/reject",
        _ => {}
    }
    match (method, agent::proposal_step(path)) {
        ("POST", Some((_, "execute"))) => return "/api/v1/agent/actions/{id}/execute",
        ("POST", Some((_, "withdraw"))) => return "/api/v1/agent/actions/{id}/withdraw",
        ("POST", Some((_, "undo"))) => return "/api/v1/agent/actions/{id}/undo",
        _ => {}
    }
    match (method, heimdall_relay::workflow_step(path)) {
        ("POST", Some((_, "authorise"))) => "/api/v1/heimdall/workflows/{id}/authorise",
        ("POST", Some((_, "deny"))) => "/api/v1/heimdall/workflows/{id}/deny",
        ("POST", Some((_, "execute"))) => "/api/v1/heimdall/workflows/{id}/execute",
        _ => "other",
    }
}

/// The signed-in user, as a product's service is told of them.
fn relayed_user(claims: &TokenClaims) -> relay::RelayedUser<'_> {
    let mut clearance = enclosure::band(claims.level).to_string();
    if !claims.compartments.is_empty() {
        clearance.push(':');
        clearance.push_str(
            &claims
                .compartments
                .iter()
                .map(|c| c.0.as_str())
                .collect::<Vec<_>>()
                .join(","),
        );
    }
    relay::RelayedUser {
        subject: &claims.subject,
        roles: claims.roles.iter().map(|r| r.0.as_str()).collect(),
        clearance,
    }
}

/// `/api/v1/approvals/{id}/approve` or `/reject` → the approval id and whether it
/// approves.
fn approval_decision(path: &str) -> Option<(&str, bool)> {
    let rest = path.strip_prefix("/api/v1/approvals/")?;
    let (id, verb) = rest.split_once('/')?;
    let approve = match verb {
        "approve" => true,
        "reject" => false,
        _ => return None,
    };
    (!id.is_empty() && !id.contains('/')).then_some((id, approve))
}

/// `GET /whoami`: the session's own identity, from its verified token — who it is,
/// what it holds and when it ends — so a console shows and dry-runs as the signed-in
/// user, and knows when to ask them to sign in again. Nothing here is taken from the
/// request. [RC-37] [NFR-SEC-2]
fn whoami_json(claims: &TokenClaims) -> Json {
    let strings = |items: Vec<&str>| Json::Arr(items.into_iter().map(Json::s).collect());
    Json::obj(vec![
        ("subject", Json::s(&claims.subject)),
        (
            "roles",
            strings(claims.roles.iter().map(|r| r.0.as_str()).collect()),
        ),
        ("clearance", Json::s(enclosure::band(claims.level))),
        (
            "compartments",
            strings(claims.compartments.iter().map(|c| c.0.as_str()).collect()),
        ),
        ("purpose", Json::s(&claims.purpose.0)),
        (
            "expiresAt",
            Json::Int(i64::try_from(claims.expires_at).unwrap_or(i64::MAX)),
        ),
    ])
}

/// The caller's governance context, from their verified token claims.
fn gov_context(claims: &TokenClaims) -> GovContext {
    GovContext {
        subject: claims.subject.clone(),
        roles: claims.roles.clone(),
        clearance: Clearance {
            level: claims.level,
            compartments: claims.compartments.clone(),
        },
        purpose: claims.purpose.clone(),
    }
}

/// The dev/login policy: permit the demo operator role to Read + Apply at the edge,
/// and to run each seeded fabric action; permit the demo approver role to Read and to
/// Approve human gates; permit both to read the audit ledger view, and the operator to
/// see other principals' login rows in it. Public so a test can assemble the same
/// governance over a durable ledger. [RC-37] [NFR-AI-1] [VLD-ANB-MIDGARD-0031]
pub fn dev_login_policy() -> PolicySet {
    let rule = |id: String, role: &str, action: &str| Rule {
        id: RuleId(id),
        role: Role(role.into()),
        action: Action(action.into()),
        purpose: None,
        selector: Selector::Any,
        effect: Effect::Permit,
    };
    let mut rules = vec![
        rule("operator-read".into(), "operator", "Read"),
        rule("operator-apply".into(), "operator", "Apply"),
        rule("approver-read".into(), "approver", "Read"),
        rule("approver-approve".into(), "approver", "Approve"),
    ];
    // Both roles may read the ledger view; only the operator also sees other
    // principals' login rows. [VLD-ANB-MIDGARD-0031]
    let audit = |id: &str, role: &str, resource: &str| Rule {
        selector: Selector::Resource(ResourceId(resource.into())),
        ..rule(id.into(), role, ACTION_READ_AUDIT)
    };
    rules.extend([
        audit("operator-audit", "operator", AUDIT_LEDGER_RESOURCE),
        audit(
            "operator-audit-sessions",
            "operator",
            AUDIT_SESSIONS_RESOURCE,
        ),
        audit("approver-audit", "approver", AUDIT_LEDGER_RESOURCE),
    ]);
    // The fabric authorises an action on the action's own api name, not on the edge's
    // generic "Apply" — without one rule per action, every action is denied.
    rules.extend(
        enclosure::DEV_ACTIONS
            .iter()
            .map(|a| rule(format!("operator-{}", a.id), "operator", a.api_name)),
    );
    PolicySet::new(rules).expect("valid dev policy")
}

/// The demo operator's token attributes (dev only). [RC-37]
///
/// Cleared to the highest marking band and holding the OPS-N compartment but not SIG —
/// so the seeded SIG-compartmented sensor feed is filtered out of every read.
/// Mandatory access control, working and visible in the console.
pub fn demo_operator() -> UserRecord {
    UserRecord {
        roles: [Role("operator".into())].into_iter().collect(),
        clearance: Clearance {
            level: enclosure::level_of("confidential").expect("known marking band"),
            compartments: [Compartment("OPS-N".into())].into_iter().collect(),
        },
        purposes: [Purpose(LOGIN_PURPOSE.into())].into_iter().collect(),
    }
}

/// The demo approver's token attributes (dev only): the operator's clearance, so they
/// can see what they are asked to approve, but the approver role alone — they decide
/// human gates and cannot run actions themselves. [NFR-AI-1]
pub fn demo_approver() -> UserRecord {
    UserRecord {
        roles: [Role("approver".into())].into_iter().collect(),
        ..demo_operator()
    }
}

/// Lowercase-hex decode (the bearer token is carried hex-encoded in the header).
fn hex_decode(s: &str) -> Result<Vec<u8>, ()> {
    let s = s.trim();
    if s.len() % 2 != 0 {
        return Err(());
    }
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(s.len() / 2);
    let mut i = 0;
    while i < b.len() {
        let hi = (b[i] as char).to_digit(16).ok_or(())?;
        let lo = (b[i + 1] as char).to_digit(16).ok_or(())?;
        out.push(((hi << 4) | lo) as u8);
        i += 2;
    }
    Ok(out)
}

/// Map a request to a response. All paths are under `/api/v1`.
pub fn route(req: &Request, state: &State) -> Response {
    // CORS preflight.
    if req.method == "OPTIONS" {
        return Response::json(204, String::new());
    }

    let ok = |j: Json| Response::ok(j.encode());
    let m = req.method.as_str();
    match (m, req.path.as_str()) {
        ("GET", "/") | ("GET", "/api/v1/health") => ok(Json::obj(vec![
            ("status", Json::s("ok")),
            ("service", Json::s("http-gateway")),
            ("transport", Json::s("HTTP/JSON edge → enclosure")),
        ])),

        // Object fabric, governance and audit routes are NOT served here: they are
        // caller-scoped (marking-filtered and audited against an authenticated
        // identity), so they exist only behind `SecuredGateway`.
        ("GET", path) => match state.read(path) {
            Some(json) => ok(json),
            None => Response::json(404, error_json("not found").encode()),
        },
        ("POST", _) => Response::json(404, error_json("not found").encode()),
        _ => Response::json(405, error_json("method not allowed").encode()),
    }
}

fn error_json(message: &str) -> Json {
    Json::obj(vec![("error", Json::s(message))])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn request(method: &str, path: &str, body: &str, bearer: Option<&str>) -> Request {
        Request {
            method: method.to_string(),
            path: path.to_string(),
            query: String::new(),
            body: body.to_string(),
            authorization: bearer.map(|t| format!("Bearer {t}")),
            origin: None,
            forwarded_for: None,
            cookie: None,
        }
    }

    #[test]
    fn a_poisoned_enclosure_lock_does_not_take_the_edge_down() {
        // RT-52 / RC-52: poison the enclosure mutex the way a panicking request handler
        // would, then prove later requests still authenticate, authorise, audit and
        // serve instead of propagating the poison as a panic.
        let gw = Arc::new(SecuredGateway::dev());
        let poisoner = Arc::clone(&gw);
        let joined = std::thread::spawn(move || {
            let _guard = poisoner.enclosure.lock();
            panic!("simulated handler panic while holding the enclosure lock");
        })
        .join();
        assert!(joined.is_err(), "the helper thread panicked");
        assert!(
            gw.enclosure.is_poisoned(),
            "the enclosure mutex is poisoned"
        );

        let login = format!(r#"{{"username":"{DEMO_USERNAME}","password":"{DEMO_PASSWORD}"}}"#);
        let resp = gw.handle(&request("POST", "/api/v1/login", &login, None), now_secs());
        assert_eq!(resp.status, 200, "{}", resp.body);
        let token = parse(&resp.body)
            .ok()
            .and_then(|j| j.str_field("token").map(str::to_string))
            .expect("login returns a token");

        let before = gw.audit_len();
        let query = request(
            "POST",
            "/api/v1/query",
            r#"{"objectType":"aircraft"}"#,
            Some(&token),
        );
        assert_eq!(gw.handle(&query, now_secs()).status, 200);
        assert!(
            gw.audit_len() > before,
            "the served request was still audited"
        );
    }

    #[test]
    fn route_label_names_every_served_route_and_nothing_else() {
        // [VLD-ANB-MIDGARD-0003] [AC-33.2] [AC-33.4]
        let table = [
            ("GET", "/", "/"),
            ("GET", "/api/v1/health", "/api/v1/health"),
            ("GET", "/api/v1/ready", "/api/v1/ready"),
            ("GET", "/metrics", "/metrics"),
            ("POST", "/api/v1/login", "/api/v1/login"),
            ("POST", "/api/v1/admin/challenge", "/api/v1/admin/challenge"),
            (
                "POST",
                "/api/v1/admin/enrolments",
                "/api/v1/admin/enrolments",
            ),
            (
                "POST",
                "/api/v1/admin/enrolments/approve",
                "/api/v1/admin/enrolments/approve",
            ),
            (
                "POST",
                "/api/v1/admin/enrolments/reject",
                "/api/v1/admin/enrolments/reject",
            ),
            (
                "POST",
                "/api/v1/admin/enrolments/list",
                "/api/v1/admin/enrolments/list",
            ),
            (
                "POST",
                "/api/v1/admin/users/remove",
                "/api/v1/admin/users/remove",
            ),
            (
                "POST",
                "/api/v1/admin/users/reset",
                "/api/v1/admin/users/reset",
            ),
            (
                "POST",
                "/api/v1/admin/users/reset/approve",
                "/api/v1/admin/users/reset/approve",
            ),
            (
                "POST",
                "/api/v1/admin/users/reset/reject",
                "/api/v1/admin/users/reset/reject",
            ),
            (
                "POST",
                "/api/v1/admin/users/list",
                "/api/v1/admin/users/list",
            ),
            ("GET", "/api/v1/admin/alerts", "/api/v1/admin/alerts"),
            (
                "POST",
                "/api/v1/admin/breakglass",
                "/api/v1/admin/breakglass",
            ),
            (
                "POST",
                "/api/v1/admin/breakglass/approve",
                "/api/v1/admin/breakglass/approve",
            ),
            (
                "POST",
                "/api/v1/admin/breakglass/close",
                "/api/v1/admin/breakglass/close",
            ),
            (
                "POST",
                "/api/v1/admin/breakglass/review",
                "/api/v1/admin/breakglass/review",
            ),
            (
                "POST",
                "/api/v1/admin/breakglass/acknowledge",
                "/api/v1/admin/breakglass/acknowledge",
            ),
            (
                "POST",
                "/api/v1/admin/breakglass/list",
                "/api/v1/admin/breakglass/list",
            ),
            ("POST", "/api/v1/admin/grants", "/api/v1/admin/grants"),
            (
                "POST",
                "/api/v1/admin/grants/approve",
                "/api/v1/admin/grants/approve",
            ),
            (
                "POST",
                "/api/v1/admin/grants/reject",
                "/api/v1/admin/grants/reject",
            ),
            (
                "POST",
                "/api/v1/admin/grants/list",
                "/api/v1/admin/grants/list",
            ),
            ("GET", "/api/v1/object-types", "/api/v1/object-types"),
            ("POST", "/api/v1/query", "/api/v1/query"),
            ("POST", "/api/v1/actions", "/api/v1/actions"),
            ("GET", "/api/v1/whoami", "/api/v1/whoami"),
            ("POST", "/api/v1/admin/microsoft", "/api/v1/admin/microsoft"),
            (
                "POST",
                "/api/v1/admin/microsoft/approve",
                "/api/v1/admin/microsoft/approve",
            ),
            (
                "POST",
                "/api/v1/admin/microsoft/reject",
                "/api/v1/admin/microsoft/reject",
            ),
            (
                "POST",
                "/api/v1/admin/microsoft/remove",
                "/api/v1/admin/microsoft/remove",
            ),
            (
                "POST",
                "/api/v1/admin/microsoft/list",
                "/api/v1/admin/microsoft/list",
            ),
            ("GET", "/api/v1/auth/options", "/api/v1/auth/options"),
            (
                "GET",
                "/api/v1/auth/microsoft/start",
                "/api/v1/auth/microsoft/start",
            ),
            (
                "GET",
                "/api/v1/auth/microsoft/callback",
                "/api/v1/auth/microsoft/callback",
            ),
            (
                "POST",
                "/api/v1/auth/microsoft/finish",
                "/api/v1/auth/microsoft/finish",
            ),
            ("GET", "/api/v1/apps", "/api/v1/apps"),
            ("POST", "/api/v1/session/leave", "/api/v1/session/leave"),
            ("POST", "/api/v1/session/arrive", "/api/v1/session/arrive"),
            ("GET", "/api/v1/network", "/api/v1/network"),
            ("GET", "/api/v1/approvals", "/api/v1/approvals"),
            ("POST", "/api/v1/approvals", "/api/v1/approvals"),
            (
                "POST",
                "/api/v1/approvals/abc-123/approve",
                "/api/v1/approvals/{id}/approve",
            ),
            (
                "POST",
                "/api/v1/approvals/xyz/reject",
                "/api/v1/approvals/{id}/reject",
            ),
            ("POST", "/api/v1/search-around", "/api/v1/search-around"),
            ("GET", "/api/v1/audit", "/api/v1/audit"),
            ("GET", "/api/v1/policies", "/api/v1/policies"),
            ("POST", "/api/v1/policy/simulate", "/api/v1/policy/simulate"),
            ("GET", "/api/v1/identities", "/api/v1/identities"),
            ("GET", "/api/v1/keys", "/api/v1/keys"),
            ("GET", "/api/v1/compute", "/api/v1/compute"),
            ("GET", "/api/v1/observability", "/api/v1/observability"),
            ("GET", "/api/v1/resilience", "/api/v1/resilience"),
            ("GET", "/api/v1/sdk-surface", "/api/v1/sdk-surface"),
            ("OPTIONS", "/api/v1/query", "OPTIONS"),
            ("OPTIONS", "/anything/at/all", "OPTIONS"),
            // Not served: a trailing slash, an empty or nested approval id, an unknown
            // verb, the wrong method, an unknown path or method.
            ("GET", "/api/v1/health/", "other"),
            ("POST", "/api/v1/approvals//approve", "other"),
            ("POST", "/api/v1/approvals/a/b/approve", "other"),
            ("POST", "/api/v1/approvals/abc/delete", "other"),
            ("GET", "/api/v1/approvals/abc/approve", "other"),
            ("GET", "/api/v1/query", "other"),
            ("POST", "/api/v1/health", "other"),
            ("GET", "/probe/1", "other"),
            ("PUT", "/api/v1/query", "other"),
        ];
        for (method, path, expected) in table {
            assert_eq!(route_label(method, path), expected, "{method} {path}");
        }
        // Every entry in the served routes is labelled as its own path.
        for &(method, path) in ROUTES {
            assert_eq!(route_label(method, path), path);
        }
        for &(method, path) in ROUTES_WITH_ID {
            assert_eq!(route_label(method, &path.replace("{id}", "A-1")), path);
        }
    }

    /// Under the default policy only loopback hosts bind; `--allow-non-loopback`
    /// admits any. The refusal names TLS termination and the override.
    /// [RC-24] [NFR-SEC-1] [AC-13.2] [VLD-ANB-MIDGARD-0032]
    #[test]
    fn check_bind_refuses_non_loopback_hosts_unless_allowed() {
        let loopback = ["127.0.0.1:7710", "localhost:7710", "[::1]:7710"];
        let open = [
            "0.0.0.0:7710",
            "10.0.0.1:7710",
            "edge.internal:7710",
            "[::]:7710",
        ];
        for addr in loopback {
            assert_eq!(check_bind(addr, BindPolicy::LoopbackOnly), Ok(()), "{addr}");
            assert_eq!(
                check_bind(addr, BindPolicy::AllowNonLoopback),
                Ok(()),
                "{addr}"
            );
        }
        for addr in open {
            let err = check_bind(addr, BindPolicy::LoopbackOnly).expect_err(addr);
            assert!(err.contains("TLS"), "{addr}: {err}");
            assert!(err.contains("--allow-non-loopback"), "{addr}: {err}");
            assert_eq!(
                check_bind(addr, BindPolicy::AllowNonLoopback),
                Ok(()),
                "{addr}"
            );
        }
        // A look-alike prefix is not loopback, and neither is a name without a port.
        for addr in [
            "127.0.0.1.edge.internal:7710",
            "localhost.edge.internal:7710",
            "localhost",
        ] {
            assert!(
                check_bind(addr, BindPolicy::LoopbackOnly).is_err(),
                "{addr}"
            );
        }
    }

    /// An administration refusal says only `refused` or `unauthorised`, and a server
    /// error only `internal error` and a reference; each detail is logged under the
    /// request's reference. A refusal of the caller's own input still says what was
    /// wrong. [VLD-ANB-MIDGARD-0053] [AC-26.5]
    #[test]
    fn an_admin_refusal_keeps_its_detail_for_the_log() {
        let sink = Arc::new(telemetry::BufferSink::new());
        let gw = SecuredGateway::dev().with_log_sink(sink.clone());
        let rc = |id: &str| RequestContext {
            source: None,
            request_id: id.to_string(),
            subject: None,
            session: None,
        };

        let refused = gw.disclose(admin_refusal(403, "SelfApprovalDenied"), &rc("aaaa"));
        assert_eq!(refused.body, r#"{"error":"refused"}"#);
        let unsigned = gw.disclose(admin_refusal(401, "bad assertion"), &rc("bbbb"));
        assert_eq!(unsigned.body, r#"{"error":"unauthorised"}"#);
        let failed = gw.disclose(
            admin_refusal(500, "enrolled, but not marked settled: journal"),
            &rc("cccc"),
        );
        assert_eq!(
            failed.body,
            r#"{"error":"internal error","reference":"cccc"}"#
        );
        let input = gw.disclose(admin_refusal(404, "no enrolment x is waiting"), &rc("dddd"));
        assert_eq!(input.body, r#"{"error":"no enrolment x is waiting"}"#);

        let logged = |id: &str, detail: &str| {
            sink.records().iter().any(|r| {
                r.fields.contains(&("request_id".into(), id.into()))
                    && r.fields.contains(&("detail".into(), detail.into()))
            })
        };
        assert!(logged("aaaa", "SelfApprovalDenied"));
        assert!(logged("bbbb", "bad assertion"));
        assert!(logged("cccc", "enrolled, but not marked settled: journal"));
    }
}
