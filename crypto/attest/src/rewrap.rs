//! Re-wrapping a keystore's custody root: a new passphrase, or the current PBKDF2 cost,
//! for the same keys. (AMN-CRY-013) (AMN-CRY-036) [NFR-PQ-2] [VLD-ANB-MIDGARD-0007]
//!
//! A keystore's root is wrapped under a passphrase ([`crate::keystore`]). Changing that
//! passphrase — because it was exposed, or on a schedule — or raising the PBKDF2 count of
//! a file written at an older one, re-wraps the **same root**: the signing key, the
//! verifying key (so every trust anchor) and everything the root seals stay as they were.
//! Only the wrap changes, so this is safe for every keystore, including those whose root
//! seals an enclosure's data (which `keystore rotate-root` must refuse).
//!
//! [`rewrap_file`] never overwrites a keystore in place. It keeps the original, byte for
//! byte, as `<file>.pre-rewrap` (owner-only, never overwritten: an earlier backup the
//! operator has not yet removed stops it), stages the new file as `<file>.rewrap`, reads
//! that back from disk under the new passphrase and checks it unseals a signing key that
//! signs under the same verifying key from the same root, and only then renames it over
//! `<file>` — an atomic replace. The operator removes the backup once the new passphrase
//! is in its place; the backup still opens under the old passphrase, so it must be
//! destroyed with the old passphrase's other copies.
//!
//! A passphrase chosen for a new keystore or a re-wrap must also pass
//! [`check_new_passphrase`]: long enough, and not a low-variety string, so that a
//! generated passphrase (as `docs/ops/KEY_CEREMONY.md` makes one) passes and a guessable
//! one does not. Reading an existing keystore checks only the length, as it always did,
//! so no keystore already written is locked out by the stronger rule.

use std::path::{Path, PathBuf};

use kms::SigningRoot as _;
use pqc_agility::{Rng, SecretBytes};

use crate::error::SignError;
use crate::keystore::{write_restricted, Keystore, RootWrap, KDF_ITERATIONS};

/// The suffix the original keystore is kept under by [`rewrap_file`].
pub const BACKUP_SUFFIX: &str = ".pre-rewrap";
/// The suffix the new keystore is staged under by [`rewrap_file`].
pub const STAGED_SUFFIX: &str = ".rewrap";

/// The least estimated strength, in bits, of a new passphrase.
pub const MIN_NEW_PASSPHRASE_BITS: f64 = 100.0;
/// The fewest distinct bytes a new passphrase may hold.
pub const MIN_NEW_PASSPHRASE_DISTINCT: usize = 10;

/// Whether `passphrase` is strong enough for a new keystore or a re-wrap: at least
/// [`crate::keystore::MIN_PASSPHRASE_LEN`] bytes, [`MIN_NEW_PASSPHRASE_DISTINCT`]
/// distinct bytes, and an estimated [`MIN_NEW_PASSPHRASE_BITS`] bits, estimated as its
/// length times log2 of the alphabet its character classes span (digits, lower case,
/// upper case, everything else). A generated passphrase of 32 random bytes in hex (64
/// characters) estimates at some 330 bits; a short or repetitive one is refused.
/// (AMN-CRY-036)
pub fn check_new_passphrase(passphrase: &SecretBytes) -> Result<(), String> {
    let bytes = passphrase.expose();
    if bytes.len() < crate::keystore::MIN_PASSPHRASE_LEN {
        return Err(format!(
            "the passphrase is shorter than {} bytes",
            crate::keystore::MIN_PASSPHRASE_LEN
        ));
    }
    let mut seen = [false; 256];
    let (mut digit, mut lower, mut upper, mut other) = (false, false, false, false);
    for &b in bytes {
        seen[b as usize] = true;
        match b {
            b'0'..=b'9' => digit = true,
            b'a'..=b'z' => lower = true,
            b'A'..=b'Z' => upper = true,
            _ => other = true,
        }
    }
    let distinct = seen.iter().filter(|s| **s).count();
    if distinct < MIN_NEW_PASSPHRASE_DISTINCT {
        return Err(format!(
            "the passphrase uses only {distinct} distinct characters; generate one (see \
             docs/ops/KEY_CEREMONY.md)"
        ));
    }
    let pool = [(digit, 10), (lower, 26), (upper, 26), (other, 33)]
        .iter()
        .filter(|(present, _)| *present)
        .map(|(_, n)| n)
        .sum::<u32>();
    let bits = bytes.len() as f64 * f64::from(pool).log2();
    if bits < MIN_NEW_PASSPHRASE_BITS {
        return Err(format!(
            "the passphrase is too weak (about {bits:.0} bits, at least \
             {MIN_NEW_PASSPHRASE_BITS:.0} needed); generate one (see docs/ops/KEY_CEREMONY.md)"
        ));
    }
    Ok(())
}

/// Read a passphrase for a **new** keystore or a re-wrap: as
/// [`RootWrap::passphrase_from_file`] reads one, and then [`check_new_passphrase`].
/// (AMN-CRY-036)
pub fn new_passphrase_from_file(path: &Path) -> Result<SecretBytes, SignError> {
    let passphrase = RootWrap::passphrase_from_file(path)?;
    check_new_passphrase(&passphrase).map_err(|reason| SignError::KeyUnreadable {
        path: path.to_path_buf(),
        reason,
    })?;
    Ok(passphrase)
}

/// The PBKDF2 iteration count a keystore file's passphrase wrap was written with, or
/// `None` if it is not a version 3 passphrase-wrapped keystore. (AMN-CRY-036)
pub fn kdf_iterations(bytes: &[u8], wrap: &RootWrap) -> Option<u32> {
    // Only a keystore that opens is reported on: the count is not authenticated alone.
    Keystore::decode(bytes, wrap).ok()?;
    // magic, version, then the four length-prefixed header fields and two tag bytes.
    let mut at = crate::keystore::MAGIC.len() + 1;
    let lp = |at: &mut usize| -> Option<()> {
        let n = u32::from_le_bytes(bytes.get(*at..*at + 4)?.try_into().ok()?) as usize;
        *at += 4 + n;
        Some(())
    };
    lp(&mut at)?; // key id
    at += 1; // algorithm
    lp(&mut at)?; // verifying key
    lp(&mut at)?; // root key id
    at += 1; // root suite
    lp(&mut at)?; // root public key
    if *bytes.get(at)? != 1 {
        return None; // not a passphrase wrap
    }
    at += 1 + 32; // wrap kind, salt
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// Re-wrap a keystore's bytes: open them under `old`, wrap the same root under `new` at
/// the current [`KDF_ITERATIONS`], and check the result opens under `new` to the same
/// key id, verifying key and root, and unseals a signing key that signs under that
/// verifying key. `old` and `new` may be the same passphrase: that re-wraps at the
/// current cost with a fresh salt. (AMN-CRY-013) (AMN-CRY-036)
pub fn rewrap(
    bytes: &[u8],
    old: &RootWrap,
    new: &RootWrap,
    rng: &mut dyn Rng,
) -> Result<Vec<u8>, SignError> {
    let before = Keystore::decode(bytes, old)?;
    let rewrapped = before.encode_at(new, KDF_ITERATIONS, rng)?;
    check_same(&before, &Keystore::decode(&rewrapped, new)?)?;
    Ok(rewrapped)
}

/// Prove `after` holds the keys `before` held: the same key id, verifying key and root,
/// and a signing key that signs under the verifying key (a probe signature).
fn check_same(before: &Keystore, after: &Keystore) -> Result<(), SignError> {
    let differs = |what: &str| {
        SignError::Custodian(format!(
            "the re-wrapped keystore does not hold the same {what}; nothing replaced"
        ))
    };
    if after.key_id != before.key_id || after.verifying_key != before.verifying_key {
        return Err(differs("signing key"));
    }
    if after.root_key_id() != before.root_key_id() {
        return Err(differs("custody root"));
    }
    let root = after.signing_root()?;
    let probe = b"midgard-keystore/rewrap-probe/v1";
    let signature = root
        .sign(probe)
        .map_err(|e| SignError::Custodian(e.to_string()))?;
    let provider = pqc_agility::backend::fips::provider();
    let scheme = provider
        .sig_for(after.alg)
        .map_err(|e| SignError::Custodian(e.to_string()))?;
    scheme
        .verify(&before.verifying_key, probe, &signature)
        .map_err(|_| differs("signing key"))
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

/// Re-wrap the keystore at `path` from `old` to `new` without ever overwriting it in
/// place: the original is kept as `<path>.pre-rewrap`, the new file is staged as
/// `<path>.rewrap`, read back from disk and checked ([`rewrap`]), and renamed over
/// `path`. Returns the backup's path, which the operator removes once the new
/// passphrase is in place. On any failure `path` is unchanged and the staged file is
/// removed. (AMN-CRY-013) (AMN-CRY-036)
pub fn rewrap_file(
    path: &Path,
    old: &RootWrap,
    new: &RootWrap,
    rng: &mut dyn Rng,
) -> Result<PathBuf, SignError> {
    let original = std::fs::read(path).map_err(|e| SignError::KeyUnreadable {
        path: path.to_path_buf(),
        reason: e.to_string(),
    })?;
    let before = Keystore::decode(&original, old).map_err(|e| match e {
        SignError::KeystoreLocked(m) => {
            SignError::KeystoreLocked(format!("{}: {m}", path.display()))
        }
        other => other,
    })?;
    let rewrapped = before.encode_at(new, KDF_ITERATIONS, rng)?;

    let backup = with_suffix(path, BACKUP_SUFFIX);
    let staged = with_suffix(path, STAGED_SUFFIX);
    if backup.exists() {
        return Err(SignError::Write {
            path: backup,
            reason: "an earlier re-wrap's backup is still here; remove it (and the old \
                     passphrase) once that re-wrap is confirmed, then re-wrap again"
                .into(),
        });
    }
    write_restricted(&staged, &rewrapped)?;
    // Prove the file on disk, not the bytes in memory, before it takes the name.
    let checked = Keystore::read(&staged, new).and_then(|after| check_same(&before, &after));
    if let Err(e) = checked {
        let _ = std::fs::remove_file(&staged);
        return Err(e);
    }
    if let Err(e) = write_restricted(&backup, &original) {
        let _ = std::fs::remove_file(&staged);
        return Err(e);
    }
    std::fs::rename(&staged, path).map_err(|e| {
        let _ = std::fs::remove_file(&staged);
        SignError::Write {
            path: path.to_path_buf(),
            reason: format!("cannot put the re-wrapped keystore in place: {e}"),
        }
    })?;
    Ok(backup)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keystore::test_support::test_passphrase;

    fn strong() -> SecretBytes {
        SecretBytes::new(b"4f9c2e7a1b8d3f60c5e2a9174b3d8e0f".to_vec())
    }

    // (AMN-CRY-036): generated passphrases pass, short or low-variety ones do not.
    #[test]
    fn new_passphrases_must_be_strong() {
        assert!(check_new_passphrase(&strong()).is_ok());
        assert!(check_new_passphrase(&test_passphrase()).is_ok());
        for weak in [
            &b"short"[..],
            b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            b"abababababababababab",
            b"1234567890123456",
        ] {
            assert!(
                check_new_passphrase(&SecretBytes::new(weak.to_vec())).is_err(),
                "{}",
                String::from_utf8_lossy(weak)
            );
        }
    }

    // (AMN-CRY-036): a keystore written at another PBKDF2 count than the current one
    // opens, and a re-wrap writes it at the current count, under a new passphrase, with
    // the same keys. (AMN-CRY-013)
    #[test]
    fn a_keystore_at_another_count_opens_and_rewraps_at_the_current_one() {
        let mut rng = pqc_agility::OsRng;
        let ks =
            Keystore::generate("model-signing", pqc_agility::SigId::MlDsa65, &mut rng).unwrap();
        let old_pass = test_passphrase();
        let old = RootWrap::Passphrase(&old_pass);
        let other_count = KDF_ITERATIONS + 1_000;
        let bytes = ks.encode_at(&old, other_count, &mut rng).unwrap();
        assert_eq!(kdf_iterations(&bytes, &old), Some(other_count));
        Keystore::decode(&bytes, &old).expect("an older count still opens");

        let new_pass = strong();
        let new = RootWrap::Passphrase(&new_pass);
        let rewrapped = rewrap(&bytes, &old, &new, &mut rng).unwrap();
        assert_eq!(kdf_iterations(&rewrapped, &new), Some(KDF_ITERATIONS));
        assert!(matches!(
            Keystore::decode(&rewrapped, &old),
            Err(SignError::KeystoreLocked(_))
        ));
        let after = Keystore::decode(&rewrapped, &new).unwrap();
        assert_eq!(after.verifying_key, ks.verifying_key);
        assert_eq!(after.root_key_id(), ks.root_key_id());
    }

    // (AMN-CRY-013): the file is replaced atomically, the original kept as a backup that
    // still opens under the old passphrase, and a wrong old passphrase changes nothing.
    #[test]
    fn rewrap_file_keeps_a_backup_and_never_overwrites_in_place() {
        let dir = std::env::temp_dir().join(format!("attest-rewrap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("model-signing.keystore");
        let mut rng = pqc_agility::OsRng;
        let ks =
            Keystore::generate("model-signing", pqc_agility::SigId::MlDsa65, &mut rng).unwrap();
        let (old_pass, new_pass) = (test_passphrase(), strong());
        let (old, new) = (
            RootWrap::Passphrase(&old_pass),
            RootWrap::Passphrase(&new_pass),
        );
        ks.write(&path, &old, &mut rng).unwrap();
        let original = std::fs::read(&path).unwrap();

        // The wrong old passphrase: nothing changes, nothing is left behind.
        assert!(rewrap_file(&path, &new, &old, &mut rng).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert!(!with_suffix(&path, BACKUP_SUFFIX).exists());
        assert!(!with_suffix(&path, STAGED_SUFFIX).exists());

        let backup = rewrap_file(&path, &old, &new, &mut rng).unwrap();
        assert_eq!(std::fs::read(&backup).unwrap(), original);
        Keystore::read(&backup, &old).expect("the backup opens under the old passphrase");
        let after = Keystore::read(&path, &new).expect("the keystore opens under the new one");
        assert_eq!(after.verifying_key, ks.verifying_key);
        assert!(Keystore::read(&path, &old).is_err());
        // A second re-wrap waits until the operator has removed the backup.
        assert!(rewrap_file(&path, &new, &new, &mut rng).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
