//! http-gateway binary — the browser-facing HTTP/JSON edge for the console UIs.
//!
//! Usage:
//!   http-gateway --state-dir DIR [--keystore-passphrase-file FILE] [--audit-pin FILE]
//!                [--checkpoint-mirror DIR] [--bind ADDR] [--allow-non-loopback]
//!                [--allow-origin URL]... [--mesh-bind ADDR --mesh-identity-dir DIR
//!                 [--mesh-service NAME] [--mesh-purpose P]
//!                 [--mesh-sync-clearance BAND[:COMPARTMENT,...]]
//!                 [--heimdall-addr HOST:PORT [--heimdall-server NAME]
//!                  [--heimdall-purpose P]]
//!                 [--bifrost-addr HOST:PORT [--bifrost-server NAME]
//!                  [--bifrost-purpose P]]
//!                 [--policy-updates NAME[,NAME...]|none]
//!                 [--mimir-addr HOST:PORT [--mimir-server NAME] [--agent-purpose P]
//!                  [--agent-max-tokens N]]]
//!       Serve the enclosure in DIR, created by `mg-admin init`: persisted keys, the
//!       durable store, ledger and identity directory, and DIR/policy.json. Nothing
//!       is seeded and there is no built-in login. Each --allow-origin adds a browser
//!       origin to the CORS allowlist, which is otherwise empty.
//!
//!       ADDR (default 127.0.0.1:7710) must be loopback unless --allow-non-loopback is
//!       given: the edge speaks plaintext HTTP, so another interface is only for a
//!       gateway behind PQ-mTLS or TLS 1.3 termination, as in a container. Any other
//!       address is a usage error. [RC-24] [VLD-ANB-MIDGARD-0032]
//!
//!       --keystore-passphrase-file names the file holding the passphrase the
//!       keystores' custody roots are wrapped under (the state directory's and the
//!       mesh identity's); without it the gateway reads the file named by
//!       MIDGARD_KEYSTORE_PASSPHRASE_FILE, and with neither it refuses to start. Keep
//!       the file off the state directory's volume and out of its backups.
//!       [VLD-ANB-MIDGARD-0007]
//!
//!       --audit-pin names the audit verifying key the ledger is checked under — a
//!       copy of `trust/audit.pub` kept outside DIR (a read-only mount, a config
//!       map). Without it the gateway pins DIR/trust/audit.pub and says so: that
//!       still refuses a swapped audit keystore, but not one swapped together with
//!       the trust file beside it. [MG-SEC-05]
//!
//!       --checkpoint-mirror names a directory on another mount (NFS, an object-store
//!       FUSE mount, a separate volume) that every audit ledger checkpoint is also
//!       written to. The gateway refuses to boot a ledger that is behind it — rolled
//!       back together with its local checkpoint, or restored from an older backup —
//!       and an append whose checkpoint the mirror does not take fails. [MG-SEC-05]
//!
//!       With --mesh-bind, the gateway also serves `SyncRecords` over PQ-mTLS, so a
//!       certified workload — the Forge worker — can sync objects and links into the
//!       fabric. It presents the identity `mg-admin mesh issue --service NAME` wrote to
//!       --mesh-identity-dir (NAME defaults to `http-gateway`); policy.json decides
//!       who may open the channel and `SyncRecords`, under --mesh-purpose (default
//!       `data-integration`).
//!
//!       With --heimdall-addr, the Heimdall routes (`/api/v1/heimdall/...`: the
//!       picture, options and the workflow) are relayed for the signed-in user to
//!       heimdall-feed there over PQ-mTLS, as the mesh identity; heimdall-feed must hold
//!       --heimdall-server (default `heimdall-feed`) and its policy must let that
//!       identity's roles `Relay`. Calls declare --heimdall-purpose (default
//!       `situational-awareness`). A decision needs the user's one-time code first, as
//!       an approval does. Without it the routes answer 503. [RF-CA-10] [RF-H-4]
//!
//!       With --policy-updates, the rules a release brings are added to
//!       DIR/policy.json first, once each and audited:
//!       see [`service_runtime::policy_updates`]. [NFR-SEC-2]
//!
//!       With --bifrost-addr, the Bifrost console's read of the fleet
//!       (`/api/v1/bifrost/fleet`) is relayed the same way to bifrost-fleet there:
//!       --bifrost-server (default `bifrost-fleet`), --bifrost-purpose (default
//!       `fleet-management`), and a policy that lets the gateway's roles `Relay` and the
//!       user's `ReadFleet`. Forge needs no option: its worker reports its jobs through
//!       the mesh door. [RC-37]
//!
//!       With --mimir-addr, the gateway hosts Mimir's governed agent loop on
//!       `/api/v1/agent/...`: a turn grounds the user's question in the fabric, asks
//!       the model mimir-server serves there (as the mesh identity, which must be
//!       permitted to `Infer`; --mimir-server, default `mimir-server`), and suspends
//!       every action the model proposes until a person decides: a human-gated one
//!       opens an approval, any other waits for the user to confirm it. Calls declare
//!       --agent-purpose (default `investigation`) and allow --agent-max-tokens
//!       (default 1024). Without it the agent routes answer 503. [RF-MI-4]
//!
//!       --max-connections (edge default 256, mesh door 128) and --idle-timeout
//!       (seconds, default 30) bound both listeners. --edge-rate-per-sec (default 50; 0
//!       is off) is how fast one source address may open connections to the edge.
//!       --rate-burst (default 100), --rate-per-sec (default 20) and
//!       --requests-per-conn (default 10000) limit each certified peer of the mesh
//!       door. A value that is not a number is a usage error. [VLD-ANB-MIDGARD-0004]
//!
//!       --login-burst (default 20; 0 is off) and --login-per-sec (default 0.5) limit
//!       login and administration attempts from one source address; past them the edge
//!       answers 429 before checking any password. Behind a reverse proxy every
//!       client shares the proxy's address, so this is one allowance for the whole
//!       site unless --trusted-proxy IP (repeatable) names the proxy: a request from
//!       it is charged to the client its X-Forwarded-For names. From any other peer
//!       the header is ignored. [VLD-ANB-MIDGARD-0005]
//!
//!       --mesh-sync-clearance is the highest marking a sync may write: a band (`open`,
//!       `internal`, `restricted`, `confidential`) and, after a colon, the compartments
//!       it may carry, comma-separated. The default is the highest band with no
//!       compartments, so syncing a compartmented object needs an explicit grant. A sync
//!       may also never lower an object's marking, widen its purposes or touch an
//!       object under a human gate. [VLD-ANB-MIDGARD-0001]
//!   http-gateway --dev [ADDR]
//!       Development mode (default 127.0.0.1:7710): an illustrative data set seeded
//!       into an in-memory fabric, the published demo logins, an ephemeral issuer key.
//!       It listens on a loopback ADDR only; any other address is refused.
//!
//! Started with no arguments, or with only an address, the gateway refuses to start:
//! development mode is never the default. [MG-SEC-06]
//!
//! Point a console at it with `VITE_GATEWAY=http` (see products/*/ui). [RC-24] [RC-29]
//! [FR-F-4] [NFR-SEC-1]

use std::net::SocketAddr;
use std::process::exit;
use std::sync::Arc;

use http_gateway::boot::{open_state_dir_mirrored, read_audit_pin, DurableGateway};
use http_gateway::cli::{self, Command, ServeArgs, USAGE};
use http_gateway::mesh_sync::spawn_mesh_listener;
use http_gateway::policy_file::parse_policy;
use http_gateway::state_dir::StateDir;
use policy::DefaultPdp;
use service_runtime::{MeshLimits, RootWrap, ServiceIdentity};

/// How often break-glass windows past their time-box are ended and announced. Their
/// power lapses by the clock at once; this bounds how late the alert is. [RF-AD-2]
const BREAKGLASS_SWEEP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(15);

fn main() {
    service_runtime::harden_process("http-gateway");
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = match cli::parse(&argv) {
        Ok(Command::Help) => {
            println!("{USAGE}");
            return;
        }
        Ok(Command::Dev(addr)) => {
            eprintln!(
                "http-gateway: DEVELOPMENT MODE — seeded data and the published demo logins, \
                 on loopback only. Never use it for real data. [MG-SEC-06]"
            );
            if let Err(e) = http_gateway::serve_dev(addr) {
                eprintln!("http-gateway: failed to bind {addr}: {e}");
                exit(1);
            }
            return;
        }
        Ok(Command::Serve(args)) => *args,
        Err(message) => fail_usage(&message),
    };
    let ServeArgs {
        state_dir,
        keystore_passphrase_file,
        audit_pin,
        checkpoint_mirror,
        bind,
        bind_policy,
        origins,
        mesh_bind,
        mesh_identity_dir,
        mesh_service,
        mesh_purpose,
        edge,
        mesh,
        login_burst,
        login_per_sec,
        trusted_proxies,
        network_file,
        microsoft,
        mesh_sync_clearance,
        two_person_approvals,
        heimdall_addr,
        heimdall_server,
        heimdall_purpose,
        bifrost_addr,
        bifrost_server,
        bifrost_purpose,
        policy_updates,
        mimir_addr,
        mimir_server,
        agent_purpose,
        agent_max_tokens,
    } = args;

    // Fail closed before touching anything: no passphrase, no keystore. [VLD-ANB-MIDGARD-0007]
    let passphrase = match service_runtime::load_passphrase(
        keystore_passphrase_file.as_deref(),
        std::env::var(service_runtime::PASSPHRASE_ENV).ok(),
    ) {
        Ok(passphrase) => passphrase,
        Err(e) => {
            eprintln!("http-gateway: cannot serve {state_dir}: {e}");
            exit(2);
        }
    };
    let wrap = RootWrap::Passphrase(&passphrase);

    let state = StateDir::new(&state_dir);
    let pin_path = match audit_pin {
        Some(path) => std::path::PathBuf::from(path),
        None => {
            let path = state.audit_trust_anchor();
            eprintln!(
                "http-gateway: no --audit-pin given; pinning the audit key in {}, inside the \
                 state directory. Pass --audit-pin with a copy kept outside it.",
                path.display()
            );
            path
        }
    };
    let pin = match read_audit_pin(&pin_path) {
        Ok(pin) => pin,
        Err(e) => {
            eprintln!(
                "http-gateway: cannot serve {state_dir}: cannot read the pinned audit key {}: {e}",
                pin_path.display()
            );
            exit(1);
        }
    };
    let mirror = checkpoint_mirror.as_deref().map(std::path::Path::new);
    let served = match open_state_dir_mirrored(
        &state,
        origins,
        &pin,
        mirror,
        &wrap,
        policy_updates.as_deref(),
    ) {
        Ok(served) => served,
        Err(e) => {
            eprintln!("http-gateway: cannot serve {state_dir}: {e}");
            exit(1);
        }
    };
    eprintln!(
        "http-gateway: serving the enclosure in {state_dir} — {} principal(s) enrolled, {} \
         administrator(s) ({} with a one-time-code secret), {} object type(s) and {} \
         action(s) registered, {} audit entries recovered and re-verified",
        served.principals,
        served.administrators,
        served.administrators_with_totp,
        served.object_types,
        served.actions,
        served.audit_entries
    );
    service_runtime::watch_volume(
        "http-gateway",
        std::path::Path::new(&state_dir),
        served.gateway.metrics_registry(),
    );
    if served.administrators_with_totp < served.administrators {
        eprintln!(
            "http-gateway: {} administrator(s) have no one-time-code secret and cannot \
             administer; stop the gateway and run `mg-admin admin totp-reset --state-dir \
             {state_dir} --admin <name>` for each",
            served
                .administrators
                .saturating_sub(served.administrators_with_totp)
        );
    }
    if served.principals == 0 {
        eprintln!(
            "http-gateway: no principals are enrolled, so nobody can log in; stop the gateway \
             and run `mg-admin user add --state-dir {state_dir} ...`"
        );
    }
    // The lock lives as long as the process serves: no second gateway or mg-admin can
    // write this directory meanwhile.
    let (mut gateway, _lock) = served.into_parts();
    if let Some(clearance) = mesh_sync_clearance {
        gateway = gateway.with_sync_clearance(clearance);
    }
    // The agent loop's model is Mimir's, called as the gateway's mesh identity, loaded
    // again so the client owns its key. [RF-MI-4]
    if let (Some(addr), Some(identity_dir)) = (&mimir_addr, &mesh_identity_dir) {
        let client = |seconds| {
            mimir_client(
                identity_dir,
                &mesh_service,
                &wrap,
                addr,
                &mimir_server,
                &agent_purpose,
                std::time::Duration::from_secs(seconds),
            )
        };
        // One client waits for an answer, the other only for the server's status.
        match client(60).and_then(|(model, _)| Ok((model, client(5)?))) {
            Ok((model, (status, carries))) => {
                eprintln!(
                    "http-gateway: hosting the agent loop, its model {mimir_server} at {addr}"
                );
                let model = agent_runtime::MimirAgentModel::new(
                    model,
                    agent_purpose.clone(),
                    agent_max_tokens,
                );
                gateway = gateway
                    .with_agent(Box::new(model), false)
                    .with_model_status(std::sync::Arc::new(move || status.status()), carries);
            }
            Err(e) => {
                eprintln!("http-gateway: cannot host the agent loop: {e}");
                exit(1);
            }
        }
    }
    // The Heimdall routes are relayed as the gateway's mesh identity, loaded again for
    // the relay so it owns its key. [RF-H-4]
    if let (Some(addr), Some(identity_dir)) = (&heimdall_addr, &mesh_identity_dir) {
        match ServiceIdentity::load(identity_dir, &mesh_service, &wrap) {
            Ok(identity) => {
                eprintln!(
                    "http-gateway: relaying Heimdall to {heimdall_server} at {addr} as {mesh_service}"
                );
                gateway = gateway.with_heimdall(Arc::new(http_gateway::relay::MeshRelay::new(
                    identity,
                    addr.clone(),
                    heimdall_server.clone(),
                    heimdall_purpose.clone(),
                )));
            }
            Err(e) => {
                eprintln!("http-gateway: cannot relay Heimdall: {e}");
                exit(1);
            }
        }
    }
    // And Bifrost's, by an identity of its own in the same way. [RC-37]
    if let (Some(addr), Some(identity_dir)) = (&bifrost_addr, &mesh_identity_dir) {
        match ServiceIdentity::load(identity_dir, &mesh_service, &wrap) {
            Ok(identity) => {
                eprintln!(
                    "http-gateway: relaying Bifrost to {bifrost_server} at {addr} as {mesh_service}"
                );
                gateway = gateway.with_bifrost(Arc::new(http_gateway::relay::MeshRelay::new(
                    identity,
                    addr.clone(),
                    bifrost_server.clone(),
                    bifrost_purpose.clone(),
                )));
            }
            Err(e) => {
                eprintln!("http-gateway: cannot relay Bifrost: {e}");
                exit(1);
            }
        }
    }
    // The console says when the gateway's own certificate ends. [AC-M-4]
    if let Some(identity_dir) = &mesh_identity_dir {
        match mesh_certificate(identity_dir, &mesh_service) {
            Ok(certificate) => gateway = gateway.with_mesh_certificate(certificate),
            Err(e) => {
                eprintln!("http-gateway: {e}");
                exit(1);
            }
        }
    }
    let gateway = match microsoft {
        Some((via, origin)) => gateway.with_microsoft_way(via, origin),
        None => gateway,
    };
    let gateway = Arc::new(
        gateway
            .with_login_source_limit(login_burst, login_per_sec)
            .with_trusted_proxies(trusted_proxies)
            .with_network_check(network_file.map(Into::into))
            .with_two_person_approvals(two_person_approvals),
    );

    if let (Some(mesh_bind), Some(identity_dir)) = (mesh_bind, mesh_identity_dir) {
        match start_mesh(
            &gateway,
            &state_dir,
            &identity_dir,
            &mesh_service,
            &mesh_purpose,
            &mesh_bind,
            mesh,
            &wrap,
        ) {
            Ok(addr) => eprintln!(
                "http-gateway: serving SyncRecords over PQ-mTLS on {addr} as {mesh_service}"
            ),
            Err(e) => {
                eprintln!("http-gateway: cannot serve the mesh: {e}");
                exit(1);
            }
        }
    }

    // Break-glass windows end, and say so, whether or not anyone is administering.
    // [RF-AD-2]
    let sweeper = Arc::clone(&gateway);
    std::thread::spawn(move || loop {
        std::thread::sleep(BREAKGLASS_SWEEP_INTERVAL);
        sweeper.sweep_breakglass(http_gateway::now_secs());
    });

    if let Err(e) = http_gateway::serve_shared_with(&bind, gateway, bind_policy, edge) {
        eprintln!("http-gateway: failed to bind {bind}: {e}");
        exit(1);
    }
}

// The mesh door needs everything the serve options name for it, the limits (WP-11)
// and the keystore passphrase (WP-50) among them.
#[allow(clippy::too_many_arguments)]
fn start_mesh(
    gateway: &Arc<DurableGateway>,
    state_dir: &str,
    identity_dir: &str,
    service: &str,
    purpose: &str,
    bind: &str,
    limits: MeshLimits,
    wrap: &RootWrap,
) -> Result<SocketAddr, String> {
    let identity = ServiceIdentity::load(identity_dir, service, wrap)?;
    let policy_path = StateDir::new(state_dir).policy();
    let text = std::fs::read_to_string(&policy_path)
        .map_err(|e| format!("cannot read {}: {e}", policy_path.display()))?;
    let policy = parse_policy(&text).map_err(|e| format!("{}: {e}", policy_path.display()))?;
    spawn_mesh_listener(
        gateway.clone(),
        &identity,
        DefaultPdp::new(policy),
        bind,
        purpose,
        limits,
    )
    .map_err(|e| format!("cannot bind {bind}: {e}"))
}

/// The terms of `service`'s certificate in `identity_dir`. Only read here: whatever uses
/// the identity verifies it as it loads.
fn mesh_certificate(
    identity_dir: &str,
    service: &str,
) -> Result<http_gateway::server_facts::MeshCertificate, String> {
    let path = std::path::Path::new(identity_dir).join(format!("{service}.cert"));
    let bytes = std::fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let cert = pq_mtls::decode_cert(&bytes)
        .map_err(|e| format!("{} is not a certificate: {e:?}", path.display()))?;
    Ok((&cert).into())
}

/// A client of Mimir at `addr`, giving up on a call after `timeout`, over PQ-mTLS as the mesh identity in
/// `identity_dir`, at the clearance its certificate grants. [RF-MI-4]
fn mimir_client(
    identity_dir: &str,
    service: &str,
    wrap: &RootWrap,
    addr: &str,
    server: &str,
    purpose: &str,
    timeout: std::time::Duration,
) -> Result<(mimir_bridge::PqMtlsClient, policy::Clearance), String> {
    let identity = ServiceIdentity::load(identity_dir, service, wrap)?;
    let signing_key = std::sync::Arc::try_unwrap(identity.signing_key)
        .map_err(|_| "the identity key is shared".to_string())?;
    let posture = identity.cert.terms.clearance.clone();
    let carries = policy::Clearance {
        level: posture.level,
        compartments: posture.compartments.clone(),
    };
    let client = mimir_bridge::PqMtlsClient::new(mimir_bridge::MimirEndpoint {
        addr: addr.to_string(),
        server: pq_mtls::ServiceId(server.to_string()),
        anchor: identity.anchor,
        cert: identity.cert,
        signing_key,
        purpose: purpose.to_string(),
        posture,
    })
    .with_timeout(timeout);
    Ok((client, carries))
}

fn fail_usage(message: &str) -> ! {
    eprintln!("http-gateway: {message}\n{USAGE}");
    exit(2);
}
