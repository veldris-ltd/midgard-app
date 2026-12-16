//! `bifrost-agent` — the on-host fleet agent: checks an installation in with the fleet
//! manager over PQ-mTLS, fetches and carries out its signed assignment, or, as an
//! operator, reads the fleet, moves an installation, starts a rollout or works the
//! kill switch. [FR-B-3] [RC-17] [NFR-SEC-1] [RF-B-2] [RF-B-3]
//!
//! ```text
//! bifrost-agent --identity-dir DIR --addr HOST:PORT --channel C --version V
//!               [--service NAME] [--server NAME] [--install-id ID] [--unhealthy]
//!               [--purpose P]
//! bifrost-agent --identity-dir DIR --addr HOST:PORT --apply --channel C
//!               --root DIR --artefact-source DIR --trust-anchor FILE
//!               [--trust-bundle FILE] [--health-cmd PATH] [--version V]
//!               [--service NAME] [--server NAME] [--purpose P]
//! bifrost-agent --identity-dir DIR --addr HOST:PORT --status [--service NAME]
//!               [--server NAME] [--purpose P]
//! bifrost-agent --identity-dir DIR --addr HOST:PORT --set-channel ID --channel C
//!               [--service NAME] [--server NAME] [--purpose P]
//! bifrost-agent --identity-dir DIR --addr HOST:PORT --start-rollout CHANNEL
//!               --version V --artefact NAME --sha256 HEX [--rings N,N,...]
//!               [--soak SECONDS] [--max-in-flight N]
//!               [--service NAME] [--server NAME] [--purpose P]
//! bifrost-agent --identity-dir DIR --addr HOST:PORT --kill-switch engage|clear
//!               [--reason TEXT] [--service NAME] [--server NAME] [--purpose P]
//! ```
//!
//! `--identity-dir` holds what `mg-admin mesh issue --service NAME` wrote (NAME defaults
//! to `fleet-agent`). The manager at `--addr` must hold the mesh identity `--server`
//! (default `bifrost-fleet`); any other is refused before anything is sent. An
//! installation checks in under its own name: `--install-id` defaults to NAME, and the
//! manager refuses a check-in for any other. `--status` prints the fleet as JSON.
//! `--set-channel ID`, as an operator, moves installation ID to the configured channel
//! `--channel`: an installation checks in only on the channel it registered on until
//! an operator moves it. [VLD-ANB-MIDGARD-0042]
//!
//! `--apply` is one round of the agent's work, run by a timer:
//!
//! 1. It finishes an assignment a crash interrupted ([`Installer::resume`]): a host
//!    found on the new release is health-checked again and switched back if it fails.
//!    Then it checks in with the release `--root` runs (or `--version`, before the
//!    first install) and the outcome of its last assignment, reporting itself
//!    unhealthy if that release has drifted from the digest recorded at install or
//!    `--health-cmd` fails on it. The health command runs on every round, so a release
//!    that degrades after it was installed holds or rolls back its rollout.
//! 2. It fetches its assignment. Nothing to do ends the round.
//! 3. It accepts the assignment only if it is signed by `--server`'s mesh identity
//!    under this host's own mesh anchor, names this installation and fleet, is in its
//!    validity window, and has a sequence number above the last one acted on. A
//!    refused assignment is reported on stderr as a security event and exits 1.
//! 4. The installer ([`bifrost_fleet::install`]) stages the artefact and its sidecars
//!    from `--artefact-source`, refuses them unless their bytes match the assigned
//!    SHA-256 and the release signature verifies here, under `--trust-anchor` and
//!    the newest trust bundle it has been given (`--trust-bundle`, kept in `--root` as
//!    `release-trust.held`; the host verifies for itself, whatever the manager says), and
//!    switches to the release with one rename. `--health-cmd` is then run with the
//!    release directory as its one argument, without a shell; if it fails, the
//!    installer switches back. No contact with the manager is needed for any of that.
//! 5. It checks in again with what it now runs and the outcome.
//!
//! `--start-rollout CHANNEL`, as an operator, rolls CHANNEL out to `--version` (the
//! version `channels.json` declares for it) from the artefact `--artefact` with SHA-256
//! `--sha256`, in rings of the `--rings` sizes (canary first) and then the rest. Each
//! ring must stay healthy on the new version for `--soak` seconds (default 0) before
//! the next is reached, and at most `--max-in-flight` installations (default 0, no
//! limit) hold an unanswered install assignment at once. [AC-RF-B-3a] [AC-RF-B-3c]
//! `--kill-switch engage|clear` asks for, or approves, that kill-switch action with
//! `--reason`: a second operator, with their own identity, runs the same command to
//! approve. [AC-RF-B-3d]
//!
//! Exits 1 when the manager refuses, an assignment is refused, or an install fails.

use std::path::{Path, PathBuf};
use std::process::Command;

use attest::trust_bundle::TrustBundle;
use attest::trust_pin::{settle, Authenticated, HeldBundle};
use attest::{TrustAnchors, ATT_SUFFIX, SIG_SUFFIX};
use bifrost_fleet::assignment;
use bifrost_fleet::install::{Installer, ReleaseCheck};
use bifrost_fleet::{AgentReport, ChannelAssignment, InstallResult, RolloutSpec, SwitchAction};
use bifrost_fleet_server::{
    outcome, KillSwitchRequest, CHECK_IN, FETCH_ASSIGNMENT, FLEET_ID, FLEET_STATUS, KILL_SWITCH,
    SET_CHANNEL, START_ROLLOUT,
};
use bifrost_rollout::VersionId;
use pqc_agility::backend::fips::provider as fips_provider;
use service_runtime::{client, unix_seconds, Args, ServiceIdentity};

/// Where this host keeps the newest trust bundle it has applied, under `--root`.
const HELD_BUNDLE: &str = "release-trust.held";

const USAGE: &str = "usage: bifrost-agent --identity-dir DIR [--keystore-passphrase-file PATH] \
                     --addr HOST:PORT \
                     (--channel C --version V [--install-id ID] [--unhealthy] | --status \
                     | --set-channel ID --channel C \
                     | --apply --channel C --root DIR --artefact-source DIR \
                     --trust-anchor FILE [--trust-bundle FILE] [--health-cmd PATH] [--version V] \
                     | --start-rollout CHANNEL --version V --artefact NAME --sha256 HEX \
                     [--rings N,N] [--soak SECONDS] [--max-in-flight N] \
                     | --kill-switch engage|clear [--reason TEXT]) \
                     [--service NAME] [--server NAME] [--purpose P]";

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = match Args::parse(
        &argv,
        &[
            "identity-dir",
            "keystore-passphrase-file",
            "addr",
            "server",
            "service",
            "purpose",
            "channel",
            "version",
            "install-id",
            "set-channel",
            "root",
            "artefact-source",
            "trust-anchor",
            "trust-bundle",
            "health-cmd",
            "start-rollout",
            "artefact",
            "sha256",
            "rings",
            "soak",
            "max-in-flight",
            "kill-switch",
            "reason",
        ],
        &["unhealthy", "status", "apply"],
    ) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("bifrost-agent: {e}\n{USAGE}");
            std::process::exit(2);
        }
    };
    match run(&args) {
        Ok(report) => println!("{report}"),
        Err(e) => {
            eprintln!("bifrost-agent: {e}");
            std::process::exit(1);
        }
    }
}

/// One connection's worth of context: who we are and whom we call.
struct Link<'a> {
    identity: ServiceIdentity,
    addr: &'a str,
    server: &'a str,
    purpose: &'a str,
}

impl Link<'_> {
    fn call(&self, method: &str, payload: &[u8]) -> Result<Vec<u8>, String> {
        client::call(
            &self.identity,
            self.addr,
            self.server,
            self.purpose,
            method,
            payload,
        )
    }
}

fn run(args: &Args) -> Result<String, String> {
    let service = args.get("service").unwrap_or("fleet-agent");
    let identity = ServiceIdentity::load(
        args.require("identity-dir")?,
        service,
        &service_runtime::RootWrap::Passphrase(&service_runtime::load_passphrase(
            args.get(service_runtime::PASSPHRASE_FLAG),
            std::env::var(service_runtime::PASSPHRASE_ENV).ok(),
        )?),
    )?;
    let link = Link {
        identity,
        addr: args.require("addr")?,
        server: args.get("server").unwrap_or("bifrost-fleet"),
        purpose: args.get("purpose").unwrap_or("fleet-management"),
    };

    if args.flag("status") {
        return answer(&link.call(FLEET_STATUS, &[])?);
    }
    if let Some(install_id) = args.get("set-channel") {
        let assignment = ChannelAssignment::new(install_id, args.require("channel")?);
        return answer(&link.call(SET_CHANNEL, &assignment.encode())?);
    }
    if let Some(channel) = args.get("start-rollout") {
        return start_rollout(&link, channel, args);
    }
    if let Some(action) = args.get("kill-switch") {
        let action = match action {
            "engage" => SwitchAction::Engage,
            "clear" => SwitchAction::Clear,
            other => return Err(format!("--kill-switch {other}: engage or clear")),
        };
        let request = KillSwitchRequest {
            action,
            reason: args.get("reason").unwrap_or("").to_string(),
        };
        return answer(&link.call(KILL_SWITCH, &request.encode())?);
    }
    if args.flag("apply") {
        return apply(&link, service, args);
    }

    let install_id = args.get("install-id").unwrap_or(service);
    let channel = args.require("channel")?;
    let version = args.require("version")?;
    let report = AgentReport::new(
        install_id,
        channel,
        VersionId::new(version),
        !args.flag("unhealthy"),
    );
    let message = answer(&link.call(CHECK_IN, &report.encode())?)?;
    Ok(format!(
        "checked in {install_id} on {channel} at {version}: {message}"
    ))
}

fn start_rollout(link: &Link<'_>, channel: &str, args: &Args) -> Result<String, String> {
    let sha = args.require("sha256")?;
    let sha256 = unhex32(sha).ok_or_else(|| format!("--sha256 {sha}: 64 hex digits"))?;
    let rings = match args.get("rings") {
        None => Vec::new(),
        Some(list) => list
            .split(',')
            .map(|n| {
                n.trim()
                    .parse::<u32>()
                    .ok()
                    .filter(|&n| n > 0)
                    .ok_or_else(|| format!("--rings {list}: sizes of at least 1"))
            })
            .collect::<Result<_, _>>()?,
    };
    let number = |flag: &str| -> Result<u64, String> {
        args.get(flag).map_or(Ok(0), |v| {
            v.parse::<u64>()
                .map_err(|_| format!("--{flag} {v}: not a whole number"))
        })
    };
    let spec = RolloutSpec {
        channel: channel.to_string(),
        version: VersionId::new(args.require("version")?),
        artefact: args.require("artefact")?.to_string(),
        sha256,
        rings,
        soak: number("soak")?,
        max_in_flight: u32::try_from(number("max-in-flight")?)
            .map_err(|_| "--max-in-flight: too large".to_string())?,
    };
    // Refuse locally what the manager would refuse, with the same message.
    RolloutSpec::decode(&spec.encode())?;
    answer(&link.call(START_ROLLOUT, &spec.encode())?)
}

/// What the agent checks for the installer: the release signature, under this host's
/// anchors and trust bundle, and the operator's health command.
struct HostCheck {
    anchors: TrustAnchors,
    bundle: Option<TrustBundle>,
    health_cmd: Option<PathBuf>,
}

impl ReleaseCheck for HostCheck {
    fn admit(&self, artefact: &Path) -> Result<(), String> {
        attest::verify_artefact_under(artefact, &self.anchors, self.bundle.as_ref())
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn healthy(&self, release_dir: &Path, version: &VersionId) -> Result<(), String> {
        let Some(cmd) = &self.health_cmd else {
            return Ok(());
        };
        let status = Command::new(cmd)
            .arg(release_dir)
            .env("MIDGARD_RELEASE_VERSION", &version.0)
            .status()
            .map_err(|e| format!("cannot run {}: {e}", cmd.display()))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("{} exited with {status}", cmd.display()))
        }
    }
}

fn apply(link: &Link<'_>, install_id: &str, args: &Args) -> Result<String, String> {
    let channel = args.require("channel")?;
    let root = args.require("root")?;
    let source = PathBuf::from(args.require("artefact-source")?);
    let anchors = load_anchors(Path::new(args.require("trust-anchor")?))?;
    let installer = Installer::open(
        root,
        install_id,
        &[attest::sbom::SBOM_SUFFIX, ATT_SUFFIX, SIG_SUFFIX],
    )
    .map_err(|e| e.to_string())?;
    // The newest bundle this host has applied is kept with its releases, so an older one
    // handed to it later, or none, never brings a revoked key back. [AC-RF-SC-8b]
    let given = match args.get("trust-bundle") {
        None => Vec::new(),
        Some(path) => vec![Authenticated::read(Path::new(path), &anchors)
            .map_err(|e| format!("trust bundle refused: {e}"))?],
    };
    let held = HeldBundle::at(Path::new(root).join(HELD_BUNDLE));
    let bundle =
        settle(given, Some(&held), &anchors).map_err(|e| format!("trust bundle refused: {e}"))?;
    let check = HostCheck {
        anchors,
        bundle,
        health_cmd: args.get("health-cmd").map(PathBuf::from),
    };

    // 1. Finish an assignment a crash interrupted, then report what this host runs,
    //    whether it is healthy now, and the outcome of its last assignment.
    if let Some(resumed) = installer.resume(&check).map_err(|e| e.to_string())? {
        eprintln!(
            "bifrost-agent: finished interrupted assignment {}: {}{}",
            resumed.outcome.seq,
            resumed.outcome.result.name(),
            resumed.reason.map(|r| format!(": {r}")).unwrap_or_default()
        );
    }
    let report = |installer: &Installer| -> Result<String, String> {
        let state = installer.state().map_err(|e| e.to_string())?;
        let version = match (&state.current, args.get("version")) {
            (Some(v), _) => v.clone(),
            (None, Some(v)) => VersionId::new(v),
            (None, None) => {
                return Err(
                    "nothing is installed yet: give --version for the first check-in".to_string(),
                )
            }
        };
        let problem = installer.health(&check).map_err(|e| e.to_string())?;
        match &problem {
            Some(p) if p.starts_with("drift: ") => eprintln!("bifrost-agent: SECURITY {p}"),
            Some(p) => eprintln!("bifrost-agent: {p}"),
            None => {}
        }
        let mut report = AgentReport::new(
            install_id,
            channel,
            version.clone(),
            problem.is_none() && !args.flag("unhealthy"),
        );
        if let Some(o) = state.outcome {
            report = report.with_outcome(o);
        }
        answer(&link.call(CHECK_IN, &report.encode())?)?;
        Ok(version.0)
    };
    let running = report(&installer)?;

    // 2. Fetch the work.
    let response = link.call(FETCH_ASSIGNMENT, &[])?;
    let (code, signed) = response
        .split_first()
        .ok_or_else(|| "the fleet manager sent an empty response".to_string())?;
    if *code != outcome::ACCEPTED {
        return answer(&response);
    }
    if signed.is_empty() {
        return Ok(format!("{install_id} runs {running}: no assignment"));
    }

    // 3. Accept it only on this host's own terms.
    let assignment = assignment::verify(
        signed,
        &link.identity.anchor,
        link.server,
        FLEET_ID,
        install_id,
        &fips_provider(),
        unix_seconds(),
    )
    .map_err(|e| format!("SECURITY assignment refused: {e}"))?;

    // 4. Carry it out.
    let applied = installer
        .apply(&assignment, &source, &check)
        .map_err(|e| format!("SECURITY assignment refused: {e}"))?;

    // 5. Report.
    let now_running = report(&installer)?;
    let result = applied.outcome.result;
    let summary = format!(
        "{install_id} assignment {}: {} ({} -> {now_running}){}",
        assignment.seq,
        result.name(),
        running,
        applied.reason.map(|r| format!(": {r}")).unwrap_or_default()
    );
    if result == InstallResult::Installed {
        Ok(summary)
    } else {
        Err(summary)
    }
}

fn load_anchors(path: &Path) -> Result<TrustAnchors, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read trust anchors {}: {e}", path.display()))?;
    let anchors = TrustAnchors::parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    if anchors.is_empty() {
        return Err(format!("{} holds no anchors", path.display()));
    }
    Ok(anchors)
}

fn unhex32(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 {
        return None;
    }
    let mut o = [0u8; 32];
    for (i, chunk) in s.as_bytes().chunks(2).enumerate() {
        o[i] = u8::from_str_radix(std::str::from_utf8(chunk).ok()?, 16).ok()?;
    }
    Some(o)
}

/// The manager's message on success; its refusal as an error.
fn answer(response: &[u8]) -> Result<String, String> {
    let (code, body) = response
        .split_first()
        .ok_or_else(|| "the fleet manager sent an empty response".to_string())?;
    let message = String::from_utf8_lossy(body).into_owned();
    match *code {
        outcome::ACCEPTED => Ok(message),
        outcome::DENIED => Err(format!("denied: {message}")),
        outcome::MALFORMED => Err(format!("malformed: {message}")),
        _ => Err(format!("failed: {message}")),
    }
}
