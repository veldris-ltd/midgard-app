//! The pinned audit key: the public key a ledger is checked with, taken from a
//! source independent of the keystore that signs it. [MG-SEC-05]
//!
//! Checking a ledger with the verifying key from its own signing keystore proves
//! nothing against whoever can replace that keystore: they sign a ledger of their
//! choosing with a key of their choosing and it "verifies". A [`PinnedKey`] is
//! supplied by the operator at verify time (a trust-anchor file kept away from the
//! keystore, a config value), and a verifier refuses any signer whose key is not the
//! pinned one ([`PinnedKey::check`]) and verifies only under the pin
//! ([`crate::verify::verify_ledger`]).
//!
//! The text form is the trust-anchor line `attest::Keystore::export_verifying_key`
//! writes, `<alg> <key-id> <hex>`, so `mg-admin init`'s `trust/audit.pub` can be
//! copied out as the pin unchanged.
//!
//! ## A pin set: the audit key can be replaced (AMN-CRY-013)
//!
//! A pin may name the audit key's **generations** in order, one line each. Every line
//! but the last ends `until-roll`: that key is valid in a ledger only up to and
//! including the signed key-roll record ([`crate::roll`]) that names its successor,
//! the next line. The last line is the current key, the only one that may sign new
//! entries ([`PinnedKey::check`]). So a key's validity range in each ledger is fixed
//! by that ledger's own signed records, and the pin says which keys, in which order,
//! the operator trusts:
//!
//! ```text
//! ML-DSA-65 midgard-audit 9f1c...e0 until-roll
//! ML-DSA-65 midgard-audit 03aa...71
//! ```
//!
//! A single line without `until-roll` is the original one-key pin, unchanged.

use std::path::Path;

use pqc_agility::{SigId, VerifyingKey};

use crate::error::AuditError;

/// Every signature algorithm a pin may name, by its stable string id.
const PIN_ALGS: [SigId; 4] = [
    SigId::MlDsa44,
    SigId::MlDsa65,
    SigId::MlDsa87,
    SigId::SlhDsaSha2_128s,
];

/// The marker on every pin line but the last: the key is valid until the roll
/// record that names its successor. (AMN-CRY-013)
const UNTIL_ROLL: &str = "until-roll";

/// The audit verifying keys a ledger must verify under: one key, or a set of
/// generations whose last is current. [MG-SEC-05] (AMN-CRY-013)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedKey {
    /// `(key id, key)` in generation order; never empty.
    keys: Vec<(String, VerifyingKey)>,
}

fn bad(why: impl Into<String>) -> AuditError {
    AuditError::Store(format!("audit key pin: {}", why.into()))
}

impl PinnedKey {
    /// Pin a key held in memory.
    pub fn new(key: VerifyingKey) -> Self {
        Self {
            keys: vec![("audit".into(), key)],
        }
    }

    /// Parse a pin: exactly one `<alg> <key-id> <hex>` line, or a pin set of several,
    /// every one but the last ending `until-roll` (see the module documentation).
    /// Blank lines and `#` comments are ignored; no line, a malformed one, or a set
    /// whose markers are not exactly that is an error — never a silently absent pin.
    pub fn parse(text: &str) -> Result<Self, AuditError> {
        let lines: Vec<&str> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect();
        if lines.is_empty() {
            return Err(bad("no key line"));
        }
        let last = lines.len() - 1;
        let mut keys: Vec<(String, VerifyingKey)> = Vec::with_capacity(lines.len());
        for (i, line) in lines.iter().enumerate() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            let (alg, key_id, hex, until_roll) = match parts[..] {
                [alg, key_id, hex] => (alg, key_id, hex, false),
                [alg, key_id, hex, UNTIL_ROLL] => (alg, key_id, hex, true),
                _ => return Err(bad("expected `<alg> <key-id> <hex> [until-roll]`")),
            };
            if until_roll != (i < last) {
                return Err(bad(if last == 0 {
                    "a single pinned key is current and takes no `until-roll`"
                } else {
                    "more than one key line: every key but the last must end `until-roll`, \
                     and the last (current) key must not"
                }));
            }
            let alg = PIN_ALGS
                .iter()
                .copied()
                .find(|a| a.as_str() == alg)
                .ok_or_else(|| bad(format!("{alg} is not a signature algorithm")))?;
            let bytes = unhex(hex).ok_or_else(|| bad("the key is not valid hex"))?;
            if bytes.is_empty() {
                return Err(bad("the key is empty"));
            }
            let key = VerifyingKey::new(alg, bytes);
            if keys.iter().any(|(_, k)| k == &key) {
                return Err(bad("a key appears twice in the pin set"));
            }
            keys.push((key_id.to_string(), key));
        }
        Ok(Self { keys })
    }

    /// Read and parse a pin file.
    pub fn read(path: impl AsRef<Path>) -> Result<Self, AuditError> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path)
            .map_err(|e| bad(format!("cannot read {}: {e}", path.display())))?;
        Self::parse(&text)
    }

    /// The pin set with `next` added as the new current key, under `key_id`: what the
    /// pin becomes when the audit key is rolled. Refuses a key already in the set.
    /// (AMN-CRY-013)
    pub fn rolled_to(&self, key_id: &str, next: VerifyingKey) -> Result<Self, AuditError> {
        if self.keys.iter().any(|(_, k)| k == &next) {
            return Err(bad("the new audit key is already in the pin set"));
        }
        let mut keys = self.keys.clone();
        keys.push((key_id.to_string(), next));
        Ok(Self { keys })
    }

    /// The pin in its text form, which [`PinnedKey::parse`] reads back.
    pub fn to_text(&self) -> String {
        let last = self.keys.len() - 1;
        let mut text = String::new();
        for (i, (id, key)) in self.keys.iter().enumerate() {
            text.push_str(&format!(
                "{} {id} {}{}\n",
                key.alg().as_str(),
                hex(key.as_bytes()),
                if i < last { " until-roll" } else { "" }
            ));
        }
        text
    }

    /// The current pinned key: the only one that may sign new entries and
    /// checkpoints.
    pub fn key(&self) -> &VerifyingKey {
        &self.keys[self.keys.len() - 1].1
    }

    /// Every pinned key, in generation order; the last is [`PinnedKey::key`].
    pub fn generations(&self) -> Vec<&VerifyingKey> {
        self.keys.iter().map(|(_, k)| k).collect()
    }

    /// Refuse a signer whose key is not the current pinned one — e.g. a keystore that
    /// was swapped for another, or one still holding a key the pin set has retired.
    /// [MG-SEC-05]
    pub fn check(&self, signer: &VerifyingKey) -> Result<(), AuditError> {
        if signer == self.key() {
            Ok(())
        } else {
            Err(AuditError::KeyNotPinned)
        }
    }

    /// Resolve the key for an entry's algorithm, for [`crate::verify::verify_chain`]
    /// over a ledger written before checkpoints (and so before any key roll): the
    /// first pinned key, and only for its own algorithm.
    pub fn resolve(&self, alg: SigId) -> Option<VerifyingKey> {
        let first = &self.keys[0].1;
        (alg == first.alg()).then(|| first.clone())
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    let nib = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    s.as_bytes()
        .chunks(2)
        .map(|p| Some(nib(p[0])? << 4 | nib(p[1])?))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_trust_anchor_line_and_refuses_anything_else() {
        let pin = PinnedKey::parse("# audit\nML-DSA-65 midgard-audit 0a0B\n").unwrap();
        assert_eq!(
            pin.key(),
            &VerifyingKey::new(SigId::MlDsa65, vec![0x0a, 0x0b])
        );
        assert!(pin.check(pin.key()).is_ok());
        assert!(matches!(
            pin.check(&VerifyingKey::new(SigId::MlDsa65, vec![0x0a, 0x0c])),
            Err(AuditError::KeyNotPinned)
        ));
        for text in [
            "",
            "# only a comment",
            "ML-DSA-65 k 0a\nML-DSA-65 k2 0b",
            "ML-DSA-65 0a",
            "RSA-2048 k 0a",
            "ML-DSA-65 k 0g",
            "ML-DSA-65 k 0",
        ] {
            assert!(PinnedKey::parse(text).is_err(), "{text:?} must not pin");
        }
    }

    /// A pin set names the generations in order; only the last is current, and the
    /// markers must say so. (AMN-CRY-013) [NFR-PQ-3]
    #[test]
    fn a_pin_set_names_generations_and_only_the_last_signs() {
        let text = "ML-DSA-65 a 0a until-roll\nML-DSA-65 a 0b until-roll\nML-DSA-65 a 0c\n";
        let pin = PinnedKey::parse(text).unwrap();
        assert_eq!(pin.generations().len(), 3);
        assert_eq!(pin.key(), &VerifyingKey::new(SigId::MlDsa65, vec![0x0c]));
        assert!(
            pin.check(pin.generations()[0]).is_err(),
            "a retired key signs nothing"
        );
        assert_eq!(PinnedKey::parse(&pin.to_text()).unwrap(), pin);
        for text in [
            "ML-DSA-65 a 0a until-roll",
            "ML-DSA-65 a 0a\nML-DSA-65 a 0b until-roll",
            "ML-DSA-65 a 0a until-roll\nML-DSA-65 a 0a",
            "ML-DSA-65 a 0a until-roll\nML-DSA-65 a 0b\nML-DSA-65 a 0c",
        ] {
            assert!(PinnedKey::parse(text).is_err(), "{text:?} must not pin");
        }
        let one = PinnedKey::parse("ML-DSA-65 a 0a").unwrap();
        let rolled = one
            .rolled_to("a", VerifyingKey::new(SigId::MlDsa65, vec![0x0b]))
            .unwrap();
        assert_eq!(
            rolled.to_text(),
            "ML-DSA-65 a 0a until-roll\nML-DSA-65 a 0b\n"
        );
        assert!(rolled.rolled_to("a", one.key().clone()).is_err());
    }
}
