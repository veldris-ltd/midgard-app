//! Key replacement an operator runs with the gateway stopped (AMN-CRY-013):
//!
//! - `audit roll-key`: a new audit signing key, the old one signing a key-roll record
//!   naming it in each ledger, so every earlier entry still verifies under the new pin
//!   set (`http_gateway::audit_roll`).
//! - `keystore rotate-data-root`: a new custody root for a keystore whose root seals
//!   data, the old root kept as a retired root beside it so what it sealed stays
//!   readable while everything new is sealed under the new root
//!   (`attest::keystore::retired_dir`).

use std::path::{Path, PathBuf};

use attest::keystore::{create_private_dir, retired_dir, write_restricted};
use attest::{Keystore, RootWrap};
use http_gateway::audit_roll::roll_audit_key;
use http_gateway::boot::read_audit_pin;
use http_gateway::state_dir::{StateDir, StateLock};
use pqc_agility::OsRng;

use crate::{passphrase, replace_keystore, AdminEvent, Failure, Options};

/// `audit roll-key --state-dir DIR --audit-pin FILE --new-pin-out FILE
/// [--checkpoint-mirror DIR]`: replace the state directory's audit signing key. The
/// new pin set goes to `--new-pin-out` (somewhere the state directory's writer cannot
/// reach, as `--audit-pin` is) and to `trust/audit.pub`. (AMN-CRY-013)
pub(crate) fn audit_roll_key(o: &Options) -> Result<String, Failure> {
    let state = StateDir::new(o.require("state-dir")?);
    let pin = read_audit_pin(Path::new(o.require("audit-pin")?)).map_err(Failure::Run)?;
    let pin_out = PathBuf::from(o.require("new-pin-out")?);
    let passphrase = passphrase(o)?;
    let wrap = RootWrap::Passphrase(&passphrase);
    let _lock = StateLock::acquire(&state, "mg-admin audit roll-key").map_err(Failure::Run)?;
    let ts = crate::now_secs().to_string();
    let rolled = roll_audit_key(
        &state,
        &pin,
        o.get("checkpoint-mirror").map(Path::new),
        &wrap,
        &ts,
    )
    .map_err(Failure::Run)?;
    std::fs::write(&pin_out, rolled.pin.to_text())
        .map_err(|e| Failure::Run(format!("cannot write {}: {e}", pin_out.display())))?;
    let ledgers = rolled
        .ledgers
        .iter()
        .map(|(name, seq)| match seq {
            Some(seq) => format!("  {name}: rolled at entry {seq}"),
            None => format!("  {name}: already rolled, or absent; left alone"),
        })
        .collect::<Vec<_>>()
        .join("\n");
    Ok(format!(
        "rolled the audit signing key of {}; the custody root is unchanged, so sealed data \
         still opens.\n{ledgers}\nthe new pin set is in {} and trust/audit.pub: put it where \
         the gateway's --audit-pin reads, then start the gateway. The old keystore is kept \
         as {}: destroy it, and every copy of it, once the gateway has started",
        state.root().display(),
        pin_out.display(),
        rolled.old_keystore.display()
    ))
}

/// `keystore rotate-data-root --keystore FILE [--state-dir DIR]`: give a keystore
/// whose root seals data a new custody root, keeping the old root readable. The
/// current file is first copied, owner-only, into `FILE.retired/<old root id>.keystore`;
/// then the keystore with the new root is staged, read back and checked to unseal the
/// same signing key, recorded with `--state-dir`, and renamed over `FILE`. Every reader
/// of `FILE` loads the retired roots, so data sealed under the old root still opens,
/// and everything sealed from now on is under the new one. (AMN-CRY-013)
pub(crate) fn keystore_rotate_data_root(o: &Options) -> Result<String, Failure> {
    let path = PathBuf::from(o.require("keystore")?);
    let passphrase = passphrase(o)?;
    let wrap = RootWrap::Passphrase(&passphrase);
    let keystore = Keystore::read(&path, &wrap).map_err(|e| Failure::Run(e.to_string()))?;
    // With --state-dir, the state lock is taken to record the rotation, as for
    // `keystore rotate-root`; the gateway must be stopped throughout.
    let state = o.get("state-dir").map(StateDir::new);
    let expected = keystore
        .signing_root()
        .map_err(|e| Failure::Run(format!("{}: {e}", path.display())))?;
    let old_root = keystore.root_key_id().to_string();
    let rotated = keystore
        .rotate_root(&mut OsRng)
        .and_then(|k| k.encode(&wrap, &mut OsRng))
        .map_err(|e| Failure::Run(format!("cannot rotate {}: {e}", path.display())))?;

    // The old root first, so no step below can lose it.
    let dir = retired_dir(&path);
    create_private_dir(&dir).map_err(|e| Failure::Run(e.to_string()))?;
    let retired = dir.join(format!("{old_root}.keystore"));
    let current =
        std::fs::read(&path).map_err(|e| Failure::Run(format!("{}: {e}", path.display())))?;
    write_restricted(&retired, &current).map_err(|e| Failure::Run(e.to_string()))?;

    let replaced = replace_keystore(
        &path,
        "rotated",
        &rotated,
        &wrap,
        &expected,
        |k| k.root_key_id() != old_root,
        state.map(|state| AdminEvent {
            state,
            command: "mg-admin keystore rotate-data-root",
            action: "ROTATE keystore data root",
            resource: format!("keystore:{}:root:{old_root}", keystore.key_id),
        }),
    );
    let after = match replaced {
        Ok(_) => Keystore::read(&path, &wrap).map_err(|e| Failure::Run(e.to_string()))?,
        Err(e) => {
            // `path` is unchanged and still holds the old root as its current one.
            let _ = std::fs::remove_file(&retired);
            return Err(e);
        }
    };
    if !after.retired_root_ids().contains(&old_root.as_str()) {
        return Err(Failure::Run(format!(
            "{} does not read back with {old_root} retired",
            path.display()
        )));
    }
    Ok(format!(
        "rotated the data-sealing root of {} ({}) from {old_root} to {}; data sealed under \
         {old_root} still opens through {}, and new data is sealed under the new root. Its \
         signing key and verifying key are unchanged. Keep {} with the keystore (backups, \
         volumes, Secrets) until nothing is sealed under the old root",
        path.display(),
        after.key_id,
        after.root_key_id(),
        retired.display(),
        dir.display()
    ))
}
