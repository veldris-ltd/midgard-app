//! What a state directory configures about credentials, read the same way by the
//! gateway at boot and by `mg-admin`: the password hasher with its optional pepper and
//! the deny list of known-compromised passwords (AMN-CRY-026), and the token key, kept
//! apart from the issuer (mesh CA) key, with the key rotated out before it
//! (AMN-CRY-020). [NFR-SEC-2] [AC-RF-IAM-1e]
//!
//! ## Rotating the token key
//! `mg-admin token rotate` moves `keys/token.keystore` to `keys/token.previous.keystore`
//! and writes a new one. On its next start the gateway signs with the new key and still
//! accepts tokens signed with the previous one, so no session is cut short; once the
//! token lifetime (one hour) has passed since the rotation, delete the previous
//! keystore (or rotate again, which replaces it).

use attest::{Keystore, RootWrap};
use iam::{DenyList, Idp, Pbkdf2Hasher};
use pqc_agility::{SecretBytes, SigningKey, VerifyingKey};

use crate::state_dir::StateDir;

/// The production password hasher, peppered with `keys/password-pepper.key` when the
/// operator has provisioned one. A pepper file that is not 32 to 64 bytes is refused.
/// (AMN-CRY-026)
pub fn password_hasher(state: &StateDir) -> Result<Pbkdf2Hasher, String> {
    let path = state.password_pepper();
    match std::fs::read(&path) {
        Ok(bytes) => {
            let bytes = SecretBytes::new(bytes);
            Pbkdf2Hasher::production()
                .with_pepper(bytes.expose())
                .map_err(|e| format!("{}: {e}", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Pbkdf2Hasher::production()),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

/// The deny list: the built-in one and `password-denylist.txt` if present.
/// (AMN-CRY-026)
pub fn password_denylist(state: &StateDir) -> Result<DenyList, String> {
    let path = state.password_denylist();
    if path.exists() {
        DenyList::from_file(&path)
    } else {
        Ok(DenyList::builtin())
    }
}

/// A keystore's verifying key and its signing key.
fn keypair(path: &std::path::Path, wrap: &RootWrap) -> Result<(VerifyingKey, SigningKey), String> {
    let keystore = Keystore::read(path, wrap)
        .map_err(|e| format!("cannot open the token keystore {}: {e}", path.display()))?;
    let root = keystore
        .signing_root()
        .map_err(|e| format!("cannot unseal the token key: {e}"))?;
    let signing_key = SigningKey::new(
        keystore.alg,
        SecretBytes::new(root.expose_signing_key().expose().to_vec()),
    );
    Ok((keystore.verifying_key.clone(), signing_key))
}

/// The IdP for `issuer_id` over the issuer keypair given, signing tokens with
/// `keys/token.keystore` when the state directory has one (and with the issuer key
/// otherwise, as a directory made before the split does), and the verifying key of
/// the token key rotated out, if any. (AMN-CRY-020)
pub fn idp(
    state: &StateDir,
    issuer_id: &str,
    issuer: (VerifyingKey, SigningKey),
    wrap: &RootWrap,
) -> Result<(Idp, Vec<VerifyingKey>), String> {
    let (vk, sk) = issuer;
    let idp = if state.token_keystore().exists() {
        let (token_vk, token_sk) = keypair(&state.token_keystore(), wrap)?;
        Idp::from_keys(issuer_id, vk, sk, token_vk, token_sk)
    } else {
        Idp::from_key(issuer_id, vk, sk)
    }
    .map_err(|e| format!("the issuer and token keystores do not hold a usable IdP: {e}"))?;
    let previous = if state.previous_token_keystore().exists() {
        let keystore = Keystore::read(&state.previous_token_keystore(), wrap).map_err(|e| {
            format!(
                "cannot open the previous token keystore {}: {e}",
                state.previous_token_keystore().display()
            )
        })?;
        vec![keystore.verifying_key.clone()]
    } else {
        Vec::new()
    };
    Ok((idp, previous))
}

/// What each file under `keys/` is for, as the inventory names it.
fn purpose_of(file: &str) -> Option<(&'static str, &'static str)> {
    Some(match file {
        "idp.keystore" => ("Issuer (mesh CA and revocation lists)", "active"),
        "token.keystore" => ("Access tokens", "active"),
        "token.previous.keystore" => ("Access tokens (rotated out)", "retiring"),
        "audit.keystore" => ("Audit ledger", "active"),
        "actor-hash.key" => ("Unenrolled username hashing (HMAC-SHA256)", "active"),
        "password-pepper.key" => ("Password hashing pepper (Argon2id secret)", "active"),
        _ => return None,
    })
}

/// A unix time as `YYYY-MM-DD` (UTC).
fn date_of(secs: u64) -> String {
    // Howard Hinnant's days-to-civil, for the proleptic Gregorian calendar.
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// The keys the state directory actually holds, for `GET /api/v1/keys`: one row per
/// key file under `keys/`, with the key id and algorithm read from each keystore,
/// whether it is wrapped under the keystore passphrase, and when the file was last
/// written. Nothing is fabricated: a file the inventory does not know is left out, and
/// a keystore that does not open under `wrap` is an error. (AMN-CRY-040) [AC-M-4]
pub fn key_inventory(state: &StateDir, wrap: &RootWrap) -> Result<crate::json::Json, String> {
    use crate::json::Json;
    let dir = state.keys();
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .map_err(|e| format!("cannot list {}: {e}", dir.display()))?
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| purpose_of(name).is_some())
        .collect();
    names.sort();
    let mut rows = Vec::new();
    for name in names {
        let path = dir.join(&name);
        let (purpose, status) = purpose_of(&name).expect("filtered above");
        let written = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| date_of(d.as_secs()))
            .unwrap_or_default();
        let (id, alg, custody, wrapped) = if name.ends_with(".keystore") {
            let keystore = Keystore::read(&path, wrap)
                .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
            (
                keystore.key_id.clone(),
                keystore.alg.as_str().to_string(),
                "software keystore, root wrapped under the keystore passphrase",
                true,
            )
        } else {
            let alg = if name == "actor-hash.key" {
                "HMAC-SHA256"
            } else {
                "Argon2id secret"
            };
            (name.clone(), alg.to_string(), "file, owner-only", false)
        };
        rows.push(Json::obj(vec![
            ("id", Json::s(&id)),
            ("purpose", Json::s(purpose)),
            ("alg", Json::s(&alg)),
            ("custody", Json::s(custody)),
            ("wrapped", Json::Bool(wrapped)),
            ("rotated", Json::s(&written)),
            ("status", Json::s(status)),
            ("file", Json::s(&format!("keys/{name}"))),
        ]));
    }
    Ok(Json::Arr(rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (AMN-CRY-040) The date rendering the inventory uses.
    #[test]
    fn dates_render_in_utc() {
        assert_eq!(date_of(0), "1970-01-01");
        assert_eq!(date_of(1_800_000_000), "2027-01-15");
        assert_eq!(date_of(951_782_400), "2000-02-29");
    }
}
