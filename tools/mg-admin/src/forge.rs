//! Forge connector credentials, sealed for one worker. (AMN-CRY-006) [NFR-SEC-1]
//! [NFR-PQ-2]
//!
//! `forge seal-credential` reads a credential's value from standard input (a pipe or a
//! file, never an echoing terminal) and writes `<out>/<name>.sealed`: the value sealed
//! under the custody root of the worker's audit keystore in `--identity-dir` (what
//! `mesh issue --service forge-worker` wrote), bound to `<name>`. The worker, given the
//! directory as `--secrets-dir`, unseals it only for the run that uses it; nothing in
//! the directory is readable in clear, and a blob sealed for one name does not unseal
//! as another. The keystore opens under `--identity-passphrase-file`, which defaults to
//! the keystore passphrase.

use std::io::{IsTerminal, Read};
use std::path::Path;

use attest::{Keystore, RootWrap};
use forge_connector_sdk::{seal_credential, CredentialRef};
use kms::Kms;
use pqc_agility::backend::fips::provider as fips_provider;
use pqc_agility::{OsRng, Zeroizing};

use crate::{passphrase_or_default, Failure, Options};

/// The largest credential value accepted, in bytes.
const MAX_VALUE: u64 = 64 * 1024;

/// `forge seal-credential --identity-dir <dir> [--service <name>] --name <secret>
/// --out <dir>`, the value on standard input.
pub(crate) fn seal_credential_command(o: &Options) -> Result<String, Failure> {
    let identity_dir = Path::new(o.require("identity-dir")?);
    let service = o.get("service").unwrap_or("forge-worker");
    let name = o.require("name")?;
    let out = Path::new(o.require("out")?);
    if !valid_name(name) {
        return Err(Failure::Usage(format!(
            "--name names a secret, which may contain only letters, digits, _, - and ., \
             not \"{name}\""
        )));
    }
    let value = read_value()?;

    let keystore_path = identity_dir.join(format!("{service}.audit.keystore"));
    let identity_passphrase = passphrase_or_default(o, "identity-passphrase-file")?;
    let keystore = Keystore::read(&keystore_path, &RootWrap::Passphrase(&identity_passphrase))
        .map_err(|e| Failure::Run(format!("cannot open {}: {e}", keystore_path.display())))?;
    let kms = Kms::new(fips_provider(), keystore.trust_root());
    let sealed = seal_credential(&kms, &CredentialRef::new(name), &value, &mut OsRng)
        .map_err(|e| Failure::Run(format!("cannot seal the credential: {e:?}")))?;

    let path = out.join(format!("{name}.sealed"));
    write_sealed(&path, &sealed.encode())?;
    Ok(format!(
        "sealed {name} for {service} under custody root {} into {}",
        kms.root_key_id(),
        path.display()
    ))
}

/// The value from standard input, one trailing line break dropped.
fn read_value() -> Result<Zeroizing<Vec<u8>>, Failure> {
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        return Err(Failure::Usage(
            "the credential is read from standard input, which here is a terminal that would \
             echo it; pipe it in instead"
                .into(),
        ));
    }
    let mut value = Zeroizing::new(Vec::new());
    stdin
        .lock()
        .take(MAX_VALUE + 1)
        .read_to_end(&mut value)
        .map_err(|e| Failure::Run(format!("cannot read the credential: {e}")))?;
    if value.len() as u64 > MAX_VALUE {
        return Err(Failure::Usage(format!(
            "the credential is longer than {MAX_VALUE} bytes"
        )));
    }
    if value.last() == Some(&b'\n') {
        value.pop();
        if value.last() == Some(&b'\r') {
            value.pop();
        }
    }
    if value.is_empty() {
        return Err(Failure::Usage(
            "the credential on standard input is empty".into(),
        ));
    }
    Ok(value)
}

/// What the worker accepts as a secret's name.
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// Write the sealed blob, owner- and group-readable only (0440), refusing to replace a
/// file already there.
fn write_sealed(path: &Path, bytes: &[u8]) -> Result<(), Failure> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o440);
    }
    let mut file = options
        .open(path)
        .map_err(|e| Failure::Run(format!("cannot create {}: {e}", path.display())))?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| Failure::Run(format!("cannot write {}: {e}", path.display())))
}
