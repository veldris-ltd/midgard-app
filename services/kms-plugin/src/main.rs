//! `mg-kms-plugin` — a Kubernetes KMS v2 plugin backed by the Midgard KMS.
//! [VLD-ANB-MIDGARD-0018] [NFR-SEC-1]
//!
//! ```text
//! mg-kms-plugin init  --dir DIR [--keystore-passphrase-file PATH]
//! mg-kms-plugin serve --dir DIR --socket PATH [--keystore-passphrase-file PATH]
//! mg-kms-plugin keys       --dir DIR
//! mg-kms-plugin add-key    --dir DIR [--keystore-passphrase-file PATH]
//! mg-kms-plugin use-key    --dir DIR --key-id ID [--keystore-passphrase-file PATH]
//! mg-kms-plugin retire-key --dir DIR --key-id ID
//! ```
//!
//! `init` makes the plugin's keys once: a keystore wrapped under the passphrase and a
//! key-encryption key sealed to it, and prints the key id. `serve` unlocks them and
//! answers the API server's KMS v2 calls on the Unix socket `--socket` (made `0600`;
//! a stale socket file is replaced). The passphrase comes from
//! `--keystore-passphrase-file` or `MIDGARD_KEYSTORE_PASSPHRASE_FILE`, as for every
//! Midgard keystore. Each call is logged on stderr: method, request id and outcome.
//!
//! The last four rotate the key-encryption key, in this order, with every control-plane
//! node's directory brought up to date after each step (docs/ops/KMS_PLUGIN.md):
//! `add-key` makes a key that only decrypts and prints its id; `use-key` encrypts new
//! data under it; then every Secret is written again; then `retire-key` moves the old key
//! to `retired/`. `keys` lists the ids held, the one that encrypts first. A running
//! plugin picks up each change by itself within about a minute.

use std::path::PathBuf;

use attest::keystore::{load_passphrase, PASSPHRASE_ENV};
use attest::RootWrap;
use mg_kms_plugin::Plugin;

const USAGE: &str = "usage: mg-kms-plugin (init | serve --socket PATH | keys | add-key | \
                     use-key --key-id ID | retire-key --key-id ID) --dir DIR \
                     [--keystore-passphrase-file PATH]";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = run(&args) {
        eprintln!("mg-kms-plugin: {e}");
        std::process::exit(1);
    }
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

fn run(args: &[String]) -> Result<(), String> {
    let command = args.first().map(String::as_str).ok_or(USAGE)?;
    let known = [
        "--dir",
        "--socket",
        "--key-id",
        "--keystore-passphrase-file",
    ];
    let mut i = 1;
    while i < args.len() {
        if !known.contains(&args[i].as_str()) || i + 1 >= args.len() {
            return Err(format!("unexpected argument {:?}\n{USAGE}", args[i]));
        }
        i += 2;
    }
    let dir = PathBuf::from(flag(args, "--dir").ok_or(USAGE)?);
    // These two unlock nothing, so they ask for no passphrase.
    match command {
        "keys" => {
            let (primary, all) = Plugin::list_keys(&dir)?;
            println!("{primary} encrypts");
            for id in all.iter().filter(|id| **id != primary) {
                println!("{id} decrypts");
            }
            return Ok(());
        }
        "retire-key" => {
            let id = flag(args, "--key-id").ok_or(USAGE)?;
            let to = Plugin::retire_key(&dir, id)?;
            println!("{id} moved to {}", to.display());
            return Ok(());
        }
        _ => {}
    }
    let passphrase = load_passphrase(
        flag(args, "--keystore-passphrase-file"),
        std::env::var(PASSPHRASE_ENV).ok(),
    )?;
    let wrap = RootWrap::Passphrase(&passphrase);
    match command {
        "init" => {
            let key_id = Plugin::init(&dir, &wrap)?;
            println!("{key_id}");
            Ok(())
        }
        "add-key" => {
            println!("{}", Plugin::add_key(&dir, &wrap)?);
            Ok(())
        }
        "use-key" => {
            let id = flag(args, "--key-id").ok_or(USAGE)?;
            Plugin::use_key(&dir, &wrap, id)?;
            println!("{id} encrypts");
            Ok(())
        }
        "serve" => serve(
            Plugin::open(&dir, &wrap)?,
            flag(args, "--socket").ok_or(USAGE)?,
        ),
        _ => Err(USAGE.to_string()),
    }
}

#[cfg(unix)]
fn serve(plugin: Plugin, socket: &str) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use std::sync::Arc;

    let path = std::path::Path::new(socket);
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_dir() => {
            return Err(format!("{socket} is a directory"));
        }
        Ok(_) => std::fs::remove_file(path).map_err(|e| format!("cannot replace {socket}: {e}"))?,
        Err(_) => {}
    }
    let listener =
        UnixListener::bind(path).map_err(|e| format!("cannot listen on {socket}: {e}"))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("cannot restrict {socket}: {e}"))?;
    if !plugin.healthy() {
        return Err("the KEK round trip fails".into());
    }
    eprintln!("mg-kms-plugin: serving on {socket}: {}", plugin.describe());
    let plugin = Arc::new(plugin);
    for conn in listener.incoming() {
        let conn = match conn {
            Ok(c) => c,
            Err(e) => {
                eprintln!("mg-kms-plugin: accept: {e}");
                continue;
            }
        };
        let plugin = plugin.clone();
        std::thread::spawn(move || {
            if let Err(e) = mg_kms_plugin::h2::serve(conn, plugin.as_ref()) {
                eprintln!("mg-kms-plugin: {e}");
            }
        });
    }
    Ok(())
}

#[cfg(not(unix))]
fn serve(_: Plugin, _: &str) -> Result<(), String> {
    Err("serve needs a Unix socket: run it on the control-plane node".into())
}
