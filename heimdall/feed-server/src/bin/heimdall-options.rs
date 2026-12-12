//! `heimdall-options` — an analyst or a commander at `heimdall-feed`, over PQ-mTLS:
//! ask for advisory options, and propose, decide, execute and list human-gated
//! actions. [RF-CA-10] [RF-H-4] [NFR-AI-1]
//!
//! ```text
//! heimdall-options --identity-dir DIR --addr HOST:PORT [--service NAME] [--server NAME]
//!                  [--purpose P]
//!                  ( --ask TEXT
//!                  | --list
//!                  | --propose ACTION_TYPE (--from OPTIONS_ID --rank N
//!                                          | --rationale TEXT --cite TOKEN,...)
//!                  | --authorise ID | --deny ID
//!                  | --execute ID )
//! ```
//!
//! `--identity-dir` holds what `mg-admin mesh issue --service NAME` wrote (NAME
//! defaults to `picture-analyst`). The service at `--addr` must hold the mesh identity
//! `--server` (default `heimdall-feed`). Every call asks for the channel at the full
//! clearance the certificate grants: options are generated only from the entities
//! that clearance dominates, and only workflows it is cleared for are listed.
//!
//! `--ask` prints the service's answer as JSON: `status` is `options` (each with its
//! rank, citations and marking, and the response `id` to propose from),
//! `insufficient-evidence`, `rejected` (the model's response was refused whole) or
//! `unavailable` (Mimir could not answer; the picture is unaffected). `--propose`
//! prints the new workflow's id; whoever proposed it cannot `--authorise` or `--deny`
//! it. Exits 1 when the service refuses.

use heimdall_feed_server::{
    outcome, DECIDE_ACTION, EXECUTE_ACTION, LIST_WORKFLOWS, PROPOSE_ACTION, REQUEST_OPTIONS,
};
use service_runtime::json::Json;
use service_runtime::{client, Args, ServiceIdentity};

const USAGE: &str = "usage: heimdall-options --identity-dir DIR [--keystore-passphrase-file PATH] \
                     --addr HOST:PORT [--service NAME] [--server NAME] [--purpose P] \
                     (--ask TEXT | --list | --propose ACTION_TYPE (--from OPTIONS_ID --rank N \
                     | --rationale TEXT --cite TOKEN,...) | --authorise ID | --deny ID \
                     | --execute ID)";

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
            "ask",
            "propose",
            "from",
            "rank",
            "rationale",
            "cite",
            "authorise",
            "deny",
            "execute",
        ],
        &["list"],
    ) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("heimdall-options: {e}\n{USAGE}");
            std::process::exit(2);
        }
    };
    let request = match request_of(&args) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("heimdall-options: {e}\n{USAGE}");
            std::process::exit(2);
        }
    };
    match run(&args, request) {
        Ok(report) => println!("{report}"),
        Err(e) => {
            eprintln!("heimdall-options: {e}");
            std::process::exit(1);
        }
    }
}

/// The method and payload the arguments ask for: exactly one of the modes.
fn request_of(args: &Args) -> Result<(&'static str, String), String> {
    let modes = ["ask", "propose", "authorise", "deny", "execute"]
        .iter()
        .filter(|m| args.get(m).is_some())
        .count()
        + usize::from(args.flag("list"));
    if modes != 1 {
        return Err(
            "give exactly one of --ask, --list, --propose, --authorise, --deny, --execute".into(),
        );
    }
    if let Some(text) = args.get("ask") {
        return Ok((
            REQUEST_OPTIONS,
            Json::obj(vec![("decisionPoint", Json::s(text))]).encode(),
        ));
    }
    if args.flag("list") {
        return Ok((LIST_WORKFLOWS, String::new()));
    }
    if let Some(action_type) = args.get("propose") {
        let body = match (args.get("from"), args.get("rationale")) {
            (Some(from), None) => {
                let rank = args
                    .require("rank")?
                    .parse::<i64>()
                    .map_err(|_| "--rank must be a whole number".to_string())?;
                Json::obj(vec![
                    ("actionType", Json::s(action_type)),
                    ("options", Json::s(from)),
                    ("rank", Json::Int(rank)),
                ])
            }
            (None, Some(rationale)) => Json::obj(vec![
                ("actionType", Json::s(action_type)),
                ("rationale", Json::s(rationale)),
                (
                    "citations",
                    Json::Arr(
                        args.require("cite")?
                            .split(',')
                            .map(str::trim)
                            .filter(|c| !c.is_empty())
                            .map(Json::s)
                            .collect(),
                    ),
                ),
            ]),
            _ => {
                return Err(
                    "--propose takes either --from and --rank, or --rationale and --cite".into(),
                )
            }
        };
        return Ok((PROPOSE_ACTION, body.encode()));
    }
    let decide = |id: &str, approve: bool| {
        Json::obj(vec![("id", Json::s(id)), ("approve", Json::Bool(approve))]).encode()
    };
    if let Some(id) = args.get("authorise") {
        return Ok((DECIDE_ACTION, decide(id, true)));
    }
    if let Some(id) = args.get("deny") {
        return Ok((DECIDE_ACTION, decide(id, false)));
    }
    let id = args.require("execute")?;
    Ok((
        EXECUTE_ACTION,
        Json::obj(vec![("id", Json::s(id))]).encode(),
    ))
}

fn run(args: &Args, (method, payload): (&str, String)) -> Result<String, String> {
    let service = args.get("service").unwrap_or("picture-analyst");
    let identity = ServiceIdentity::load(
        args.require("identity-dir")?,
        service,
        &service_runtime::RootWrap::Passphrase(&service_runtime::load_passphrase(
            args.get(service_runtime::PASSPHRASE_FLAG),
            std::env::var(service_runtime::PASSPHRASE_ENV).ok(),
        )?),
    )?;
    let response = client::call_cleared(
        &identity,
        args.require("addr")?,
        args.get("server").unwrap_or("heimdall-feed"),
        args.get("purpose").unwrap_or("situational-awareness"),
        method,
        payload.as_bytes(),
    )?;
    let (code, body) = response
        .split_first()
        .ok_or_else(|| "heimdall-feed sent an empty response".to_string())?;
    let message = String::from_utf8_lossy(body).into_owned();
    match *code {
        outcome::ACCEPTED => Ok(message),
        outcome::DENIED => Err(format!("denied: {message}")),
        outcome::MALFORMED => Err(format!("malformed: {message}")),
        outcome::REFUSED => Err(format!("refused: {message}")),
        _ => Err(format!("failed: {message}")),
    }
}
