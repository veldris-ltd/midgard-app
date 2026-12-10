//! Trust anchors with a validity period and revocation. [NFR-PQ-3] [AC-B-1] [RC-28]
//!
//! An anchor file holds one line per key, in the form `mg-sign keygen
//! --export-verifying-key` (and `mg-model keygen`) writes, optionally followed by a
//! validity period, and any number of revocation lines:
//!
//! ```text
//! # comment
//! ML-DSA-87 midgard-release-2026 <hex> not-before=2026-11-06 not-after=2028-11-05
//! ML-DSA-87 midgard-release-2025 <hex>
//! revoked midgard-release-2025 compromised 2026-12-01, ticket MG-1234
//! ```
//!
//! - **Validity.** `not-before=` and `not-after=` take a UTC date (`2026-11-06`) or a UTC
//!   instant (`2026-11-06T12:00:00Z`). A date-only `not-before` starts at the beginning
//!   of that day and a date-only `not-after` runs to the end of it. A key without either
//!   bound is open-ended on that side, which is how anchors written before validity
//!   existed keep working unchanged. A signature carries no trusted time, so validity is
//!   judged at the moment of verification: once a key's `not-after` has passed nothing
//!   signed under it is accepted, whenever it was signed. (AMN-CRY-015)
//! - **Revocation.** `revoked <key-id> [reason…]` withdraws a key id. A revocation in any
//!   anchor file a verifier is given wins over that key id's anchor line in any other
//!   file, so a revocation can be distributed as its own file beside the pinned set.
//!   Revocation needs no signature of its own: it can only take trust away, never add it,
//!   so the worst a forged revocation does is refuse a release, which fails closed.
//!   (AMN-CRY-015)
//!
//! A malformed line is an error, never a silently skipped anchor, and so is an unknown
//! `name=value` field: a misspelt `not-after` must not leave a key open-ended.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use pqc_agility::{SigId, VerifyingKey};

use crate::hex;

/// The first word of a revocation line.
pub const REVOKED: &str = "revoked";

/// When a key may be used: seconds since the Unix epoch, UTC, both bounds inclusive.
/// `None` is open-ended on that side.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Validity {
    /// The first second the key is valid.
    pub not_before: Option<u64>,
    /// The last second the key is valid.
    pub not_after: Option<u64>,
}

impl Validity {
    /// No bound on either side: how every anchor written before validity existed reads.
    pub const OPEN: Validity = Validity {
        not_before: None,
        not_after: None,
    };

    /// Whether `now` lies inside the period.
    pub fn contains(&self, now: u64) -> bool {
        self.not_before.is_none_or(|nb| now >= nb) && self.not_after.is_none_or(|na| now <= na)
    }
}

/// Why an anchored key is not usable now. Every variant is a refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnchorError {
    /// No anchor names this key id.
    Unknown,
    /// The key id is revoked.
    Revoked,
    /// The key's validity has not begun.
    NotYetValid {
        /// The first second it is valid.
        not_before: u64,
    },
    /// The key's validity has ended.
    Expired {
        /// The last second it was valid.
        not_after: u64,
    },
}

impl fmt::Display for AnchorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AnchorError::Unknown => write!(f, "not a trusted key"),
            AnchorError::Revoked => write!(f, "revoked"),
            AnchorError::NotYetValid { not_before } => {
                write!(f, "not valid before {}", format_time(*not_before))
            }
            AnchorError::Expired { not_after } => {
                write!(f, "expired at the end of {}", format_time(*not_after))
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Anchor {
    key: VerifyingKey,
    validity: Validity,
}

/// The keys a verifier will accept.
///
/// There is no constructor that reads a default location: anchors are supplied
/// explicitly, and an empty set is a refusal rather than a bypass.
#[derive(Debug, Default, Clone)]
pub struct TrustAnchors {
    keys: BTreeMap<String, Anchor>,
    revoked: BTreeSet<String>,
}

impl TrustAnchors {
    /// An empty set. Verifying against it always refuses.
    pub fn new() -> Self {
        Self::default()
    }

    /// Trust `key_id` with this verifying key, with no validity bound.
    pub fn insert(&mut self, key_id: impl Into<String>, key: VerifyingKey) -> &mut Self {
        self.insert_with_validity(key_id, key, Validity::OPEN)
    }

    /// Trust `key_id` with this verifying key during `validity`.
    pub fn insert_with_validity(
        &mut self,
        key_id: impl Into<String>,
        key: VerifyingKey,
        validity: Validity,
    ) -> &mut Self {
        self.keys.insert(key_id.into(), Anchor { key, validity });
        self
    }

    /// Revoke `key_id`: nothing signed under it is accepted, whatever anchors it.
    pub fn revoke(&mut self, key_id: impl Into<String>) -> &mut Self {
        self.revoked.insert(key_id.into());
        self
    }

    /// Parse an anchor file (see the module docs). Only the release algorithms
    /// ([`crate::APPROVED_RELEASE_ALGS`]) are accepted.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut out = Self::new();
        for (n, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let at = |m: String| format!("line {}: {m}", n + 1);
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts[0] == REVOKED {
                let id = parts
                    .get(1)
                    .ok_or_else(|| at("expected `revoked <key-id> [reason]`".into()))?;
                out.revoked.insert((*id).to_string());
                continue;
            }
            if parts.len() < 3 {
                return Err(at("expected `<alg> <key-id> <hex>`".into()));
            }
            let alg = crate::APPROVED_RELEASE_ALGS
                .iter()
                .copied()
                .find(|a| a.as_str() == parts[0])
                .ok_or_else(|| at(format!("{} is not an approved release algorithm", parts[0])))?;
            let bytes = hex::unhex(parts[2])
                .filter(|b| !b.is_empty())
                .ok_or_else(|| at("key is not valid hex".into()))?;
            let validity = parse_validity(&parts[3..]).map_err(at)?;
            if out.keys.contains_key(parts[1]) {
                return Err(at(format!(
                    "key id {:?} is listed more than once",
                    parts[1]
                )));
            }
            out.insert_with_validity(parts[1], VerifyingKey::new(alg, bytes), validity);
        }
        Ok(out)
    }

    /// Fold another anchor set into this one.
    ///
    /// The same key id carrying the same key and validity is harmless and is accepted.
    /// The same key id carrying a *different* key or validity is an error: which one a
    /// verifier trusts must not depend on the order its anchor files were named in.
    /// Revocations are united: a key revoked in either set is revoked in the result.
    pub fn merge(&mut self, other: TrustAnchors) -> Result<&mut Self, String> {
        for (id, anchor) in other.keys {
            match self.keys.get(&id) {
                Some(have)
                    if have.key.alg() == anchor.key.alg()
                        && have.key.as_bytes() == anchor.key.as_bytes()
                        && have.validity == anchor.validity => {}
                Some(_) => return Err(format!("key id {id:?} is anchored to two different keys")),
                None => {
                    self.keys.insert(id, anchor);
                }
            }
        }
        self.revoked.extend(other.revoked);
        Ok(self)
    }

    /// Whether no key is usable at all: none is anchored, or every one is revoked.
    pub fn is_empty(&self) -> bool {
        self.iter().next().is_none()
    }

    /// How many anchored keys are not revoked.
    pub fn len(&self) -> usize {
        self.iter().count()
    }

    /// An anchor that is not revoked, whatever its validity. Use [`check`](Self::check)
    /// to decide whether a signature under it is acceptable now.
    pub fn get(&self, key_id: &str) -> Option<&VerifyingKey> {
        if self.revoked.contains(key_id) {
            return None;
        }
        self.keys.get(key_id).map(|a| &a.key)
    }

    /// The anchor for `key_id`, if it is usable at `now` (seconds since the epoch):
    /// anchored, not revoked, and inside its validity. [AC-B-1] (AMN-CRY-015)
    pub fn check(&self, key_id: &str, now: u64) -> Result<&VerifyingKey, AnchorError> {
        if self.revoked.contains(key_id) {
            return Err(AnchorError::Revoked);
        }
        let anchor = self.keys.get(key_id).ok_or(AnchorError::Unknown)?;
        if let Some(not_before) = anchor.validity.not_before.filter(|nb| now < *nb) {
            return Err(AnchorError::NotYetValid { not_before });
        }
        if let Some(not_after) = anchor.validity.not_after.filter(|na| now > *na) {
            return Err(AnchorError::Expired { not_after });
        }
        Ok(&anchor.key)
    }

    /// The validity of an anchored key id.
    pub fn validity(&self, key_id: &str) -> Option<Validity> {
        self.keys.get(key_id).map(|a| a.validity)
    }

    /// Whether `key_id` is revoked.
    pub fn is_revoked(&self, key_id: &str) -> bool {
        self.revoked.contains(key_id)
    }

    /// Every anchor that is not revoked, by key id, in key-id order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &VerifyingKey)> {
        self.keys
            .iter()
            .filter(|(id, _)| !self.revoked.contains(id.as_str()))
            .map(|(id, a)| (id.as_str(), &a.key))
    }

    /// Every key of `alg` usable at `now`, in key-id order: for verifiers that take a
    /// list of keys rather than a key id (an offline bundle names no key).
    pub fn usable(&self, alg: SigId, now: u64) -> Vec<(&str, &VerifyingKey)> {
        self.keys
            .iter()
            .filter(|(id, a)| a.key.alg() == alg && self.check(id, now).is_ok())
            .map(|(id, a)| (id.as_str(), &a.key))
            .collect()
    }
}

/// Seconds since the Unix epoch now. A clock before 1970 reads as 0, which is before
/// every `not-before`, so a broken clock refuses rather than accepts a bounded key.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn parse_validity(fields: &[&str]) -> Result<Validity, String> {
    let mut v = Validity::OPEN;
    for field in fields {
        let (name, value) = field
            .split_once('=')
            .ok_or_else(|| format!("unexpected {field:?} after the key"))?;
        match name {
            "not-before" if v.not_before.is_none() => {
                v.not_before = Some(parse_time(value, false)?);
            }
            "not-after" if v.not_after.is_none() => {
                v.not_after = Some(parse_time(value, true)?);
            }
            "not-before" | "not-after" => return Err(format!("{name} is given twice")),
            other => return Err(format!("unknown anchor field {other:?}")),
        }
    }
    if let (Some(nb), Some(na)) = (v.not_before, v.not_after) {
        if nb > na {
            return Err("not-before is after not-after".into());
        }
    }
    Ok(v)
}

/// Parse `YYYY-MM-DD` or `YYYY-MM-DDTHH:MM:SSZ` (UTC) into seconds since the epoch. A
/// date alone is the first second of that day, or with `end_of_day` the last.
pub fn parse_time(s: &str, end_of_day: bool) -> Result<u64, String> {
    let bad = || format!("{s:?} is not a UTC date (YYYY-MM-DD) or time (YYYY-MM-DDTHH:MM:SSZ)");
    let (date, time) = match s.split_once('T') {
        Some((d, t)) => (d, Some(t.strip_suffix('Z').ok_or_else(bad)?)),
        None => (s, None),
    };
    let num = |t: &str, len: usize| -> Result<u64, String> {
        if t.len() != len || !t.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad());
        }
        t.parse().map_err(|_| bad())
    };
    let d: Vec<&str> = date.split('-').collect();
    let [y, m, dd] = d.as_slice() else {
        return Err(bad());
    };
    let (y, m, dd) = (num(y, 4)?, num(m, 2)?, num(dd, 2)?);
    if y < 1970 || !(1..=12).contains(&m) || dd < 1 || dd > days_in_month(y, m) {
        return Err(bad());
    }
    let day_start = days_from_civil(y, m, dd) * 86_400;
    match time {
        None if end_of_day => Ok(day_start + 86_399),
        None => Ok(day_start),
        Some(t) => {
            let p: Vec<&str> = t.split(':').collect();
            let [hh, mm, ss] = p.as_slice() else {
                return Err(bad());
            };
            let (hh, mm, ss) = (num(hh, 2)?, num(mm, 2)?, num(ss, 2)?);
            if hh > 23 || mm > 59 || ss > 59 {
                return Err(bad());
            }
            Ok(day_start + hh * 3600 + mm * 60 + ss)
        }
    }
}

/// Format seconds since the epoch as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn format_time(t: u64) -> String {
    let (days, secs) = (t / 86_400, t % 86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
}

fn is_leap(y: u64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in_month(y: u64, m: u64) -> u64 {
    match m {
        2 if is_leap(y) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days from 1970-01-01 to the given date (y >= 1970).
fn days_from_civil(y: u64, m: u64, d: u64) -> u64 {
    let mut days = 0;
    for year in 1970..y {
        days += if is_leap(year) { 366 } else { 365 };
    }
    for month in 1..m {
        days += days_in_month(y, month);
    }
    days + d - 1
}

fn civil_from_days(mut days: u64) -> (u64, u64, u64) {
    let mut y = 1970;
    loop {
        let len = if is_leap(y) { 366 } else { 365 };
        if days < len {
            break;
        }
        days -= len;
        y += 1;
    }
    let mut m = 1;
    while days >= days_in_month(y, m) {
        days -= days_in_month(y, m);
        m += 1;
    }
    (y, m, days + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "ML-DSA-87 k aabb";

    #[test]
    fn times_parse_and_format_in_utc() {
        assert_eq!(parse_time("1970-01-01", false), Ok(0));
        assert_eq!(parse_time("1970-01-01", true), Ok(86_399));
        assert_eq!(parse_time("2026-11-06T12:00:00Z", false), Ok(1_793_966_400));
        assert_eq!(format_time(1_793_966_400), "2026-11-06T12:00:00Z");
        assert_eq!(
            parse_time("2028-02-29", false).map(format_time).unwrap(),
            "2028-02-29T00:00:00Z"
        );
        for bad in [
            "2027-02-29",
            "2026-13-01",
            "2026-1-01",
            "26-01-01",
            "2026-01-01T12:00:00",
            "2026-01-01T24:00:00Z",
            "yesterday",
        ] {
            assert!(parse_time(bad, false).is_err(), "{bad}");
        }
    }

    // [AC-B-1] (AMN-CRY-015): an anchor line without a validity is open-ended, as every
    // committed anchor is.
    #[test]
    fn an_anchor_without_validity_is_open_ended() {
        let a = TrustAnchors::parse(KEY).unwrap();
        assert_eq!(a.validity("k"), Some(Validity::OPEN));
        assert!(a.check("k", 0).is_ok());
        assert!(a.check("k", u64::MAX).is_ok());
    }

    // [AC-B-1] (AMN-CRY-015)
    #[test]
    fn a_key_is_usable_only_inside_its_validity() {
        let a = TrustAnchors::parse(&format!("{KEY} not-before=2026-01-01 not-after=2026-12-31"))
            .unwrap();
        let start = parse_time("2026-01-01", false).unwrap();
        let end = parse_time("2026-12-31", true).unwrap();
        assert!(matches!(
            a.check("k", start - 1),
            Err(AnchorError::NotYetValid { .. })
        ));
        assert!(a.check("k", start).is_ok());
        assert!(a.check("k", end).is_ok());
        assert!(matches!(
            a.check("k", end + 1),
            Err(AnchorError::Expired { .. })
        ));
        assert_eq!(a.check("nobody", start), Err(AnchorError::Unknown));
    }

    // [AC-B-1] (AMN-CRY-015)
    #[test]
    fn a_revocation_in_any_file_wins() {
        let mut a = TrustAnchors::parse(KEY).unwrap();
        a.merge(TrustAnchors::parse("revoked k compromised, ticket 1\n").unwrap())
            .unwrap();
        assert_eq!(a.check("k", 0), Err(AnchorError::Revoked));
        assert!(a.get("k").is_none());
        assert!(
            a.is_empty(),
            "a set whose only key is revoked trusts nothing"
        );
        // The other order too.
        let mut b = TrustAnchors::parse("revoked k\n").unwrap();
        b.merge(TrustAnchors::parse(KEY).unwrap()).unwrap();
        assert_eq!(b.check("k", 0), Err(AnchorError::Revoked));
    }

    #[test]
    fn malformed_validity_is_refused_not_ignored() {
        for bad in [
            format!("{KEY} not-afer=2026-01-01"),
            format!("{KEY} not-after"),
            format!("{KEY} not-after=2026-01-01 not-after=2027-01-01"),
            format!("{KEY} not-before=2027-01-01 not-after=2026-01-01"),
            format!("{KEY} extra"),
            "revoked".to_string(),
        ] {
            assert!(TrustAnchors::parse(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn merging_one_key_with_two_validities_is_refused() {
        let mut a = TrustAnchors::parse(KEY).unwrap();
        assert!(a
            .merge(TrustAnchors::parse(&format!("{KEY} not-after=2030-01-01")).unwrap())
            .is_err());
    }
}
