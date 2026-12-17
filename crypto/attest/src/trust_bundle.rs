//! The release-key trust bundle: which release keys exist, the window in which each
//! may sign, and which are revoked. [AC-RF-SC-8b] [AC-RF-SC-8c] [RF-SC-8]
//!
//! A trust anchor file (`release-trust.pub`) says which keys *verify*. The bundle
//! says what each of those keys is *allowed* to do, and it is signed, so a verifier
//! takes it from the same place as everything else it trusts: a key it already
//! anchors.
//!
//! ```text
//! midgard-trust-bundle 1
//! version 2
//! issued 1765670400
//! key midgard-release-2026 ML-DSA-87 sha256:<64 hex> not-before 1762387200 not-after 1793923200 active
//! key midgard-release-2025 ML-DSA-87 sha256:<64 hex> not-before 1730851200 not-after 1762387200 revoked 1765670400 key-compromise
//! ```
//!
//! Times are Unix seconds. A window is half open, `[not-before, not-after)`. The
//! fingerprint is the SHA-256 of the key's verifying-key bytes, so an id can never be
//! quietly rebound to another key. Blank lines and `#` comments are ignored; anything
//! else that does not parse is a refusal, never a skipped line.
//!
//! The signature is a detached `.sig` envelope (the same `MGSIG1` format as an
//! artefact's), over the bundle file's bytes exactly as they lie on disk, in its own
//! domain, `midgard-trust-bundle-v1`, so a bundle signature can never stand for an
//! artefact's or the other way round.
//!
//! ## Who signs it (owner decision, 14 Dec 2026)
//! A release key listed in the bundle signs it: today, `midgard-release-2026` signs
//! its own. There is no separate offline root. What that means, and what the rules
//! below do about it:
//!
//! - **Revocation only grows.** A newer bundle must list every key the one it
//!   replaces listed, bound to the same key, and keep every revocation exactly as it
//!   was ([`TrustBundle::check_successor`]). Whoever holds a key can extend its
//!   window, but no later bundle can take a revocation back.
//! - **A revoked key signs no bundle.** Once a key is revoked, a bundle it signed is
//!   refused by anyone who holds the bundle that revoked it. A key may sign the bundle
//!   that revokes itself, so a compromise can be declared with the key that was
//!   compromised.
//! - **The newest bundle known wins.** The Bifrost registry keeps the newest it has
//!   adopted, and a host (`bifrost-agent`, `mg-verify --trust-state`) the newest it has
//!   applied, so an older one cannot be replayed to either. A release image applies the
//!   newest of the bundle it carries and one the operator places beside it
//!   (`mg-verify --trust-update`), so a revocation reaches images built before it. See
//!   [`crate::trust_pin`].
//!
//! ## Windows are enforced at signing and admission (owner decision, 14 Dec 2026)
//! Attestations carry no timestamp (they are byte-reproducible), so a verifier cannot
//! tell when an artefact was signed. A key's window therefore binds the moments that
//! can be dated: [`TrustBundle::usable_to_sign`] is checked by `mg-sign` before it signs
//! and by Bifrost before it admits. Verification refuses a **revoked** key, or one the
//! bundle does not list ([`TrustBundle::admit_signature`]); an expired key keeps
//! verifying what it signed, so a running enclosure does not stop when a key expires.

use std::collections::BTreeMap;
use std::fmt;

use pqc_agility::hash::sha256;
use pqc_agility::{SigId, VerifyingKey};

use crate::accept::{self, AcceptError, Domain};
use crate::backend::SigningBackend;
use crate::envelope::SigEnvelope;
use crate::{hex, TrustAnchors, APPROVED_RELEASE_ALGS};

/// The first line of every bundle.
pub const HEADER: &str = "midgard-trust-bundle 1";

/// The domain a bundle is signed under.
pub const TRUST_BUNDLE: Domain = Domain::new(b"midgard-trust-bundle-v1");

/// A bundle's file name beside the release anchor, as images and installs carry it.
pub const BUNDLE_FILE: &str = "release-trust.bundle";

/// The detached signature's path for a bundle at `path`.
pub fn sig_path(path: &std::path::Path) -> std::path::PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(crate::SIG_SUFFIX);
    std::path::PathBuf::from(s)
}

/// Whether a key may still be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyStatus {
    /// The key may sign within its window, and what it signed verifies.
    Active,
    /// The key is withdrawn: nothing it signed verifies, whenever it was signed.
    Revoked {
        /// When the revocation was declared (Unix seconds).
        at: u64,
        /// Why, as one lower-case token (`key-compromise`, `superseded`, …).
        reason: String,
    },
}

/// One release key's entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyEntry {
    /// The key id, as it appears in `.sig` envelopes and anchor files.
    pub key_id: String,
    /// The key's algorithm.
    pub alg: SigId,
    /// SHA-256 of the verifying-key bytes.
    pub fingerprint: [u8; 32],
    /// The first second the key may sign.
    pub not_before: u64,
    /// The first second it may no longer sign.
    pub not_after: u64,
    /// Active or revoked.
    pub status: KeyStatus,
}

/// A parsed, and (through [`TrustBundle::verify`]) authenticated, trust bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustBundle {
    /// Strictly increasing from one bundle to the next.
    pub version: u64,
    /// When the bundle was made (Unix seconds); informational.
    pub issued: u64,
    /// Every key, by id.
    pub keys: BTreeMap<String, KeyEntry>,
    /// The key that signed this bundle, once verified.
    pub signed_by: Option<String>,
}

/// Why a bundle, or a key under it, was refused. Every variant is a refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BundleError {
    /// The bundle text does not parse.
    Malformed(String),
    /// The signature envelope is unreadable, or for another domain.
    BadEnvelope(String),
    /// The bundle's signer is not a key the verifier anchors.
    UntrustedSigner(String),
    /// The signature does not verify.
    BadSignature(String),
    /// The signer is anchored but the bundle does not list it with that key.
    SignerNotListed(String),
    /// The signer is revoked by the bundle this one would replace.
    SignerRevoked(String),
    /// The bundle does not replace the one held: an older or equal version, a key
    /// dropped or rebound, or a revocation taken back.
    NotASuccessor(String),
    /// The key is not in the bundle.
    KeyNotListed(String),
    /// The key is revoked.
    KeyRevoked {
        /// The key.
        key_id: String,
        /// The revocation's reason.
        reason: String,
    },
    /// The key is outside its window (signing and admission only).
    OutsideWindow {
        /// The key.
        key_id: String,
        /// Its window's start.
        not_before: u64,
        /// Its window's end.
        not_after: u64,
        /// The time checked.
        now: u64,
    },
}

impl fmt::Display for BundleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BundleError::Malformed(m) => write!(f, "malformed trust bundle: {m}"),
            BundleError::BadEnvelope(m) => write!(f, "trust bundle signature unreadable: {m}"),
            BundleError::UntrustedSigner(id) => {
                write!(f, "trust bundle is signed by {id:?}, which is not an anchored key")
            }
            BundleError::BadSignature(m) => write!(f, "trust bundle signature refused: {m}"),
            BundleError::SignerNotListed(id) => write!(
                f,
                "trust bundle is signed by {id:?}, which the bundle does not list with that key"
            ),
            BundleError::SignerRevoked(id) => write!(
                f,
                "trust bundle is signed by {id:?}, which the bundle held here revokes"
            ),
            BundleError::NotASuccessor(m) => {
                write!(f, "trust bundle does not replace the one held: {m}")
            }
            BundleError::KeyNotListed(id) => {
                write!(f, "release key {id:?} is not in the trust bundle")
            }
            BundleError::KeyRevoked { key_id, reason } => {
                write!(f, "release key {key_id:?} is revoked ({reason})")
            }
            BundleError::OutsideWindow {
                key_id,
                not_before,
                not_after,
                now,
            } => write!(
                f,
                "release key {key_id:?} may sign only in [{not_before}, {not_after}), and it is {now}"
            ),
        }
    }
}

impl std::error::Error for BundleError {}

fn is_token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

fn number(s: &str, what: &str, n: usize) -> Result<u64, BundleError> {
    if s.is_empty() || s.len() > 19 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(BundleError::Malformed(format!(
            "line {n}: {what} {s:?} is not a number of seconds"
        )));
    }
    s.parse()
        .map_err(|_| BundleError::Malformed(format!("line {n}: {what} {s:?} is out of range")))
}

/// SHA-256 of a verifying key's bytes, as a bundle records it.
pub fn fingerprint(key: &VerifyingKey) -> [u8; 32] {
    sha256(key.as_bytes())
}

impl TrustBundle {
    /// Parse a bundle's text. Strict: the header first, then `version` and `issued`
    /// once each, then one or more `key` lines with distinct ids.
    pub fn parse(text: &str) -> Result<Self, BundleError> {
        let mut lines = text
            .lines()
            .enumerate()
            .map(|(i, l)| (i + 1, l.trim()))
            .filter(|(_, l)| !l.is_empty() && !l.starts_with('#'));
        match lines.next() {
            Some((_, l)) if l == HEADER => {}
            _ => {
                return Err(BundleError::Malformed(format!(
                    "the first line must be {HEADER:?}"
                )))
            }
        }
        let mut version = None;
        let mut issued = None;
        let mut keys = BTreeMap::new();
        for (n, line) in lines {
            let f: Vec<&str> = line.split_whitespace().collect();
            match f.as_slice() {
                ["version", v] if version.is_none() && keys.is_empty() => {
                    let v = number(v, "version", n)?;
                    if v == 0 {
                        return Err(BundleError::Malformed(format!(
                            "line {n}: version starts at 1"
                        )));
                    }
                    version = Some(v);
                }
                ["issued", t] if issued.is_none() && keys.is_empty() => {
                    issued = Some(number(t, "issued", n)?);
                }
                ["key", id, alg, fp, "not-before", nb, "not-after", na, rest @ ..] => {
                    if !is_token(id) {
                        return Err(BundleError::Malformed(format!(
                            "line {n}: key id {id:?} is not a plain token"
                        )));
                    }
                    let alg = APPROVED_RELEASE_ALGS
                        .iter()
                        .copied()
                        .find(|a| a.as_str() == *alg)
                        .ok_or_else(|| {
                            BundleError::Malformed(format!(
                                "line {n}: {alg} is not an approved release algorithm"
                            ))
                        })?;
                    let fingerprint = fp
                        .strip_prefix("sha256:")
                        .and_then(|h| if h.len() == 64 { hex::unhex(h) } else { None })
                        .and_then(|b| <[u8; 32]>::try_from(b).ok())
                        .ok_or_else(|| {
                            BundleError::Malformed(format!(
                                "line {n}: fingerprint must be sha256:<64 hex>"
                            ))
                        })?;
                    let not_before = number(nb, "not-before", n)?;
                    let not_after = number(na, "not-after", n)?;
                    if not_after <= not_before {
                        return Err(BundleError::Malformed(format!(
                            "line {n}: not-after must be later than not-before"
                        )));
                    }
                    let status = match rest {
                        ["active"] => KeyStatus::Active,
                        ["revoked", at, reason] if is_token(reason) => KeyStatus::Revoked {
                            at: number(at, "revoked", n)?,
                            reason: reason.to_string(),
                        },
                        _ => {
                            return Err(BundleError::Malformed(format!(
                                "line {n}: a key ends `active` or `revoked <seconds> <reason>`"
                            )))
                        }
                    };
                    if keys.contains_key(*id) {
                        return Err(BundleError::Malformed(format!(
                            "line {n}: key id {id:?} is listed more than once"
                        )));
                    }
                    keys.insert(
                        id.to_string(),
                        KeyEntry {
                            key_id: id.to_string(),
                            alg,
                            fingerprint,
                            not_before,
                            not_after,
                            status,
                        },
                    );
                }
                _ => {
                    return Err(BundleError::Malformed(format!(
                        "line {n}: expected `version`, `issued` or a `key` line, in that order"
                    )))
                }
            }
        }
        let version = version.ok_or_else(|| BundleError::Malformed("no version line".into()))?;
        let issued = issued.ok_or_else(|| BundleError::Malformed("no issued line".into()))?;
        if keys.is_empty() {
            return Err(BundleError::Malformed("the bundle lists no key".into()));
        }
        Ok(Self {
            version,
            issued,
            keys,
            signed_by: None,
        })
    }

    /// The bundle as text, in the form [`TrustBundle::parse`] reads.
    pub fn render(&self) -> String {
        let mut o = format!(
            "{HEADER}\nversion {}\nissued {}\n",
            self.version, self.issued
        );
        for k in self.keys.values() {
            o.push_str(&format!(
                "key {} {} sha256:{} not-before {} not-after {} ",
                k.key_id,
                k.alg.as_str(),
                hex::hex(&k.fingerprint),
                k.not_before,
                k.not_after
            ));
            match &k.status {
                KeyStatus::Active => o.push_str("active\n"),
                KeyStatus::Revoked { at, reason } => {
                    o.push_str(&format!("revoked {at} {reason}\n"))
                }
            }
        }
        o
    }

    /// Sign a bundle's bytes with `signer`, returning the `.sig` envelope's bytes. The
    /// bytes must parse, and must list the signer with its own key: a bundle its signer
    /// cannot be found in would never verify.
    pub fn sign(bytes: &[u8], signer: &dyn SigningBackend) -> Result<Vec<u8>, BundleError> {
        let text = std::str::from_utf8(bytes)
            .map_err(|_| BundleError::Malformed("the bundle is not UTF-8".into()))?;
        let bundle = Self::parse(text)?;
        bundle.lists(signer.key_id(), signer.verifying_key())?;
        let signature = signer
            .sign(&accept::preimage(&TRUST_BUNDLE, bytes))
            .map_err(|e| BundleError::BadSignature(e.to_string()))?;
        accept::accept(
            &TRUST_BUNDLE,
            bytes,
            signer.verifying_key(),
            &signature,
            &APPROVED_RELEASE_ALGS,
        )
        .map_err(|e: AcceptError| BundleError::BadSignature(e.to_string()))?;
        Ok(SigEnvelope {
            domain: TRUST_BUNDLE.label().to_vec(),
            key_id: signer.key_id().to_string(),
            signature,
        }
        .encode())
    }

    /// Authenticate a bundle: its envelope is in the bundle domain, its signer is an
    /// anchored key whose signature holds over the bytes, and the bundle lists that
    /// signer bound to the same key. Only then is the text trusted.
    pub fn verify(bytes: &[u8], sig: &[u8], anchors: &TrustAnchors) -> Result<Self, BundleError> {
        let env = SigEnvelope::parse(sig).map_err(|e| BundleError::BadEnvelope(e.to_string()))?;
        if env.domain != TRUST_BUNDLE.label() {
            return Err(BundleError::BadEnvelope(format!(
                "domain {:?} is not the trust-bundle domain",
                String::from_utf8_lossy(&env.domain)
            )));
        }
        let anchor = anchors
            .get(&env.key_id)
            .ok_or_else(|| BundleError::UntrustedSigner(env.key_id.clone()))?;
        accept::accept(
            &TRUST_BUNDLE,
            bytes,
            anchor,
            &env.signature,
            &APPROVED_RELEASE_ALGS,
        )
        .map_err(|e| BundleError::BadSignature(e.to_string()))?;
        let text = std::str::from_utf8(bytes)
            .map_err(|_| BundleError::Malformed("the bundle is not UTF-8".into()))?;
        let mut bundle = Self::parse(text)?;
        bundle.lists(&env.key_id, anchor)?;
        bundle.signed_by = Some(env.key_id);
        Ok(bundle)
    }

    fn lists(&self, key_id: &str, key: &VerifyingKey) -> Result<(), BundleError> {
        match self.keys.get(key_id) {
            Some(e) if e.alg == key.alg() && e.fingerprint == fingerprint(key) => Ok(()),
            _ => Err(BundleError::SignerNotListed(key_id.to_string())),
        }
    }

    /// Whether `self` may replace `held`: a later version, every key `held` lists
    /// still listed and bound to the same key, every revocation kept exactly, and a
    /// signer `held` does not revoke. The same version is accepted only for the same
    /// bundle, so re-applying what is already held is harmless.
    pub fn check_successor(&self, held: &TrustBundle) -> Result<(), BundleError> {
        if let Some(signer) = &self.signed_by {
            if let Some(KeyEntry {
                status: KeyStatus::Revoked { .. },
                ..
            }) = held.keys.get(signer)
            {
                return Err(BundleError::SignerRevoked(signer.clone()));
            }
        }
        if self.version == held.version {
            return if self.keys == held.keys && self.issued == held.issued {
                Ok(())
            } else {
                Err(BundleError::NotASuccessor(format!(
                    "version {} is already held with other contents",
                    self.version
                )))
            };
        }
        if self.version < held.version {
            return Err(BundleError::NotASuccessor(format!(
                "version {} is older than the {} held",
                self.version, held.version
            )));
        }
        for (id, old) in &held.keys {
            let new = self.keys.get(id).ok_or_else(|| {
                BundleError::NotASuccessor(format!("key {id:?} is no longer listed"))
            })?;
            if new.alg != old.alg || new.fingerprint != old.fingerprint {
                return Err(BundleError::NotASuccessor(format!(
                    "key {id:?} is bound to a different key"
                )));
            }
            if matches!(old.status, KeyStatus::Revoked { .. }) && new.status != old.status {
                return Err(BundleError::NotASuccessor(format!(
                    "key {id:?} was revoked, and a revocation is never taken back"
                )));
            }
        }
        Ok(())
    }

    /// The verification gate: what `key_id` signed is accepted only while the bundle
    /// lists it and it is not revoked. Its window is not checked here (see the module
    /// documentation).
    pub fn admit_signature(&self, key_id: &str) -> Result<&KeyEntry, BundleError> {
        let entry = self
            .keys
            .get(key_id)
            .ok_or_else(|| BundleError::KeyNotListed(key_id.to_string()))?;
        match &entry.status {
            KeyStatus::Active => Ok(entry),
            KeyStatus::Revoked { reason, .. } => Err(BundleError::KeyRevoked {
                key_id: key_id.to_string(),
                reason: reason.clone(),
            }),
        }
    }

    /// The signing and admission gate: `key_id` is listed, active, and `now` is in
    /// its window.
    pub fn usable_to_sign(&self, key_id: &str, now: u64) -> Result<&KeyEntry, BundleError> {
        let entry = self.admit_signature(key_id)?;
        if now < entry.not_before || now >= entry.not_after {
            return Err(BundleError::OutsideWindow {
                key_id: key_id.to_string(),
                not_before: entry.not_before,
                not_after: entry.not_after,
                now,
            });
        }
        Ok(entry)
    }

    /// The revoked keys, by id.
    pub fn revoked(&self) -> impl Iterator<Item = &KeyEntry> {
        self.keys
            .values()
            .filter(|k| matches!(k.status, KeyStatus::Revoked { .. }))
    }
}

/// Read a bundle and its `.sig` from disk and authenticate it.
pub fn read_verified(
    path: &std::path::Path,
    anchors: &TrustAnchors,
) -> Result<(TrustBundle, Vec<u8>, Vec<u8>), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let sig_file = sig_path(path);
    let sig =
        std::fs::read(&sig_file).map_err(|e| format!("cannot read {}: {e}", sig_file.display()))?;
    let bundle = TrustBundle::verify(&bytes, &sig, anchors)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((bundle, bytes, sig))
}

/// The current time in Unix seconds.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, status: KeyStatus) -> KeyEntry {
        KeyEntry {
            key_id: id.into(),
            alg: SigId::MlDsa87,
            fingerprint: [7; 32],
            not_before: 100,
            not_after: 200,
            status,
        }
    }

    fn bundle(version: u64, keys: Vec<KeyEntry>) -> TrustBundle {
        TrustBundle {
            version,
            issued: 50,
            keys: keys.into_iter().map(|k| (k.key_id.clone(), k)).collect(),
            signed_by: None,
        }
    }

    fn revoked() -> KeyStatus {
        KeyStatus::Revoked {
            at: 150,
            reason: "key-compromise".into(),
        }
    }

    #[test]
    fn render_and_parse_round_trip() {
        let b = bundle(
            3,
            vec![entry("a", KeyStatus::Active), entry("b", revoked())],
        );
        assert_eq!(TrustBundle::parse(&b.render()).unwrap(), b);
    }

    #[test]
    fn parsing_is_strict() {
        let good = bundle(1, vec![entry("a", KeyStatus::Active)]).render();
        for bad in [
            good.replace(HEADER, "midgard-trust-bundle 2"),
            good.replace("version 1", "version 0"),
            good.replace("version 1", "version -1"),
            good.replace("not-after 200", "not-after 100"),
            good.replace("sha256:", "sha512:"),
            good.replace(" active", " suspended"),
            good.replace(" active", " revoked 5"),
            good.replace("ML-DSA-87", "SLH-DSA-SHA2-128s"),
            format!("{good}{}", good.lines().last().unwrap()),
            format!("{good}trailing words\n"),
            good.replace("issued 50\n", ""),
        ] {
            assert!(TrustBundle::parse(&bad).is_err(), "accepted:\n{bad}");
        }
    }

    #[test]
    fn windows_bind_signing_and_revocation_binds_everything() {
        let b = bundle(
            1,
            vec![entry("a", KeyStatus::Active), entry("b", revoked())],
        );
        assert!(b.usable_to_sign("a", 100).is_ok());
        assert!(matches!(
            b.usable_to_sign("a", 99),
            Err(BundleError::OutsideWindow { .. })
        ));
        assert!(matches!(
            b.usable_to_sign("a", 200),
            Err(BundleError::OutsideWindow { .. })
        ));
        // An expired key still verifies what it signed.
        assert!(b.admit_signature("a").is_ok());
        assert!(matches!(
            b.admit_signature("b"),
            Err(BundleError::KeyRevoked { .. })
        ));
        assert!(matches!(
            b.admit_signature("c"),
            Err(BundleError::KeyNotListed(_))
        ));
    }

    #[test]
    fn a_successor_never_takes_a_revocation_back() {
        let held = bundle(
            2,
            vec![entry("a", KeyStatus::Active), entry("b", revoked())],
        );
        let same = held.clone();
        assert!(same.check_successor(&held).is_ok());

        let older = bundle(1, held.keys.values().cloned().collect());
        assert!(older.check_successor(&held).is_err());

        let unrevoked = bundle(
            3,
            vec![entry("a", KeyStatus::Active), entry("b", KeyStatus::Active)],
        );
        assert!(unrevoked.check_successor(&held).is_err());

        let dropped = bundle(3, vec![entry("a", KeyStatus::Active)]);
        assert!(dropped.check_successor(&held).is_err());

        let mut rebound = held.clone();
        rebound.version = 3;
        rebound.keys.get_mut("a").unwrap().fingerprint = [8; 32];
        assert!(rebound.check_successor(&held).is_err());

        let mut extended = held.clone();
        extended.version = 3;
        extended.keys.get_mut("a").unwrap().not_after = 900;
        assert!(extended.check_successor(&held).is_ok());

        let mut by_revoked = extended.clone();
        by_revoked.signed_by = Some("b".into());
        assert!(matches!(
            by_revoked.check_successor(&held),
            Err(BundleError::SignerRevoked(_))
        ));
    }
}
