//! Failed-login throttling: after a few wrong credentials a username is locked for a
//! while, and each further failure doubles the wait. [RC-37] [NFR-SEC-1]
//!
//! The count is kept per username exactly as submitted — known or not, so a lockout is
//! no oracle for which names exist. While a name is locked its logins are refused
//! before the password is checked, so even the right password waits. A success, or a
//! quiet spell of [`FAILURE_WINDOW`], clears the count; the window is longer than the
//! longest lock, so a lock lapses before the count that set it and the next failure
//! locks the name again at once.
//!
//! Each attempt is reserved under the throttle's lock before its password is checked
//! ([`LoginThrottle::begin_attempt`]) and released once the check is done
//! ([`LoginThrottle::finish_attempt`]). Attempts in flight count towards the free
//! failures, so however many arrive at once no more than [`FREE_FAILURES`] + 1
//! passwords are checked for a name before it locks, and no more than
//! [`MAX_IN_FLIGHT`] at a time. When the table is full, lapsed entries go first, then
//! the unlocked entry idle longest; locked entries are evicted last, soonest-expiring
//! first, so a flood of made-up names cannot clear a chosen name's lock.
//!
//! Anyone who can reach the edge can lock any name, an operator's included; the
//! per-source bucket below is the compensating control, and the rest is accepted as
//! residual risk. [VLD-ANB-MIDGARD-0019]
//!
//! Every login field is bounded before any of this is touched ([`MAX_USERNAME_BYTES`],
//! [`MAX_PASSWORD_BYTES`], [`MAX_TOTP_CHARS`]), so the names kept here are at most
//! [`MAX_TRACKED`] of at most 128 bytes each. Spreading guesses across many names
//! (password spraying) is limited by source instead: the edge gives each client address
//! a token bucket of [`LOGIN_SOURCE_BURST`] attempts refilling at
//! [`LOGIN_SOURCE_PER_SEC`] a second, shared by the login and administration routes,
//! and refuses an attempt past it before any password is checked. Behind a reverse
//! proxy every client reaches the edge from the proxy's one address, so there that
//! bucket is one for the whole site unless the proxy is named with `--trusted-proxy`:
//! a request from it is charged to the client its `X-Forwarded-For` names, and the
//! header is ignored from any other peer. The bucket is never keyed on the username,
//! or a spray across names would get a fresh one per name.
//!
//! Throttled attempts are coalesced on the ledger rather than written one per probe: a
//! locked name's first throttled attempt is recorded and later ones are counted onto
//! its next recorded event, and a throttled source is recorded at most once per
//! [`SOURCE_RECORD_INTERVAL`] with the count suppressed since. [VLD-ANB-MIDGARD-0005]
//!
//! An IPv6 client is charged by its /64, the prefix one subscriber is routed, so
//! rotating addresses within it gains no fresh allowance ([`source_bucket`]). A name's
//! lock, and the failure count behind it, are written to a sealed journal where the
//! gateway keeps one ([`LoginThrottle::open_persisted`]), so a restart does not clear
//! an active lock; the per-source buckets are still in memory. (AMN-CRY-024)

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::Path;

use audit_writer::{SealedJournal, Sealer};

/// The domain lock records are sealed under. (AMN-CRY-024)
const LOCK_DOMAIN: &[u8] = b"midgard-login-locks-v1";

/// The key a client address's source allowance is kept under: an IPv4 address as it
/// is, an IPv6 address by its /64 (`2001:db8:1:2::/64`), since one subscriber is
/// routed a whole /64 and could otherwise rotate through it for fresh allowances. An
/// IPv4-mapped IPv6 address counts as the IPv4 address. (AMN-CRY-024) [NFR-SEC-1]
pub fn source_bucket(ip: IpAddr) -> String {
    match ip.to_canonical() {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => {
            let s = v6.segments();
            let prefix = std::net::Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0);
            format!("{prefix}/64")
        }
    }
}

/// Failures a name may have before it is locked.
pub const FREE_FAILURES: u32 = 5;
/// The first lockout, in seconds; each later failure doubles it, up to [`MAX_LOCKOUT`].
pub const FIRST_LOCKOUT: u64 = 30;
/// The longest lockout, in seconds.
pub const MAX_LOCKOUT: u64 = 900;
/// Seconds without a failure after which a name's count is forgotten. Longer than
/// [`MAX_LOCKOUT`], so the count outlives the lock it set. [VLD-ANB-MIDGARD-0019]
pub const FAILURE_WINDOW: u64 = 1_800;
const _: () = assert!(FAILURE_WINDOW > MAX_LOCKOUT);
/// Passwords checked at once for one name; a further attempt is refused as busy
/// rather than queued. [VLD-ANB-MIDGARD-0019]
pub const MAX_IN_FLIGHT: u32 = 4;
/// Most names, and most sources, tracked at once. A flood of made-up names evicts the
/// oldest entries rather than growing without bound.
pub const MAX_TRACKED: usize = 10_000;

/// The longest username a login may carry, in bytes; with [`MAX_TRACKED`] it bounds
/// the throttle's keys at about 1.3 MB. [VLD-ANB-MIDGARD-0005]
pub const MAX_USERNAME_BYTES: usize = 128;
/// The longest password a login may carry, in bytes. [VLD-ANB-MIDGARD-0005]
pub const MAX_PASSWORD_BYTES: usize = 1024;
/// The longest one-time code a login may carry, in characters. [VLD-ANB-MIDGARD-0005]
pub const MAX_TOTP_CHARS: usize = 16;

/// Login attempts one source address may make in a burst. [VLD-ANB-MIDGARD-0005]
pub const LOGIN_SOURCE_BURST: f64 = 20.0;
/// Login attempts a second one source address's allowance refills at.
/// [VLD-ANB-MIDGARD-0005]
pub const LOGIN_SOURCE_PER_SEC: f64 = 0.5;
/// Seconds between ledger rows for one throttled source; the attempts in between are
/// counted onto the next row. [VLD-ANB-MIDGARD-0005]
pub const SOURCE_RECORD_INTERVAL: u64 = 60;

/// Why [`LoginThrottle::begin_attempt`] refused an attempt before its password was
/// checked. [VLD-ANB-MIDGARD-0019]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The name is locked by repeated failures for `retry_after` more seconds.
    Locked { retry_after: u64 },
    /// Enough attempts on the name are already being checked; try again in
    /// `retry_after` seconds. Not a failure.
    Busy { retry_after: u64 },
}

/// How a reserved attempt ended, for [`LoginThrottle::finish_attempt`].
/// [VLD-ANB-MIDGARD-0019]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The credentials verified: the name starts again from no failures.
    Success,
    /// The credentials did not verify: the failure counts towards a lock.
    Failure,
    /// Neither: the check could not complete (token issuance failed, say). The slot
    /// is released and nothing is counted.
    Error,
}

#[derive(Debug, Clone, Copy)]
struct Failures {
    count: u32,
    last: u64,
    locked_until: u64,
    /// Attempts reserved by [`LoginThrottle::begin_attempt`] and not yet finished.
    in_flight: u32,
    /// The lock (its `locked_until`) whose first throttled attempt is on the ledger.
    recorded_lock: u64,
    /// Throttled attempts kept off the ledger since that one.
    suppressed: u32,
}

#[derive(Debug, Clone, Copy)]
struct SourceRecord {
    /// When this source's last ledger row was written.
    recorded_at: u64,
    /// Throttled attempts kept off the ledger since then.
    suppressed: u64,
}

/// Per-username failure counts and lockouts, and when each throttled source was last
/// recorded.
#[derive(Default)]
pub struct LoginThrottle {
    names: BTreeMap<String, Failures>,
    sources: BTreeMap<String, SourceRecord>,
    /// Locked entries evicted because every entry was locked.
    evicted_locked: u64,
    /// Where locks are kept across a restart, if anywhere. (AMN-CRY-024)
    journal: Option<SealedJournal>,
    /// Lock records the journal could not take. (AMN-CRY-024)
    unpersisted: u64,
}

impl std::fmt::Debug for LoginThrottle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoginThrottle")
            .field("tracked", &self.names.len())
            .field("persisted", &self.journal.is_some())
            .finish_non_exhaustive()
    }
}

/// One lock record: the name, its failure count, its last failure and its lock's end.
fn encode_lock(name: &str, f: &Failures) -> Vec<u8> {
    let mut o = Vec::with_capacity(name.len() + 24);
    o.extend_from_slice(&(name.len() as u32).to_le_bytes());
    o.extend_from_slice(name.as_bytes());
    o.extend_from_slice(&f.count.to_le_bytes());
    o.extend_from_slice(&f.last.to_le_bytes());
    o.extend_from_slice(&f.locked_until.to_le_bytes());
    o
}

fn decode_lock(b: &[u8]) -> Option<(String, u32, u64, u64)> {
    let n = u32::from_le_bytes(b.get(..4)?.try_into().ok()?) as usize;
    let name = std::str::from_utf8(b.get(4..4 + n)?).ok()?.to_string();
    let rest = b.get(4 + n..)?;
    if rest.len() != 20 {
        return None;
    }
    let count = u32::from_le_bytes(rest[..4].try_into().ok()?);
    let last = u64::from_le_bytes(rest[4..12].try_into().ok()?);
    let until = u64::from_le_bytes(rest[12..20].try_into().ok()?);
    Some((name, count, last, until))
}

impl LoginThrottle {
    /// An empty throttle.
    pub fn new() -> Self {
        Self::default()
    }

    /// A throttle that keeps each lock, and the failure count behind it, in the sealed
    /// journal at `path`, restoring those still live at `now` as it opens: a restart
    /// does not clear an active lock. A journal over [`MAX_TRACKED`] records is
    /// rewritten with the live ones alone. (AMN-CRY-024) [NFR-SEC-1]
    pub fn open_persisted(path: &Path, sealer: Box<dyn Sealer>, now: u64) -> Result<Self, String> {
        let shared: std::sync::Arc<dyn Sealer> = std::sync::Arc::from(sealer);
        let open = |p: &Path| {
            SealedJournal::open(p, Box::new(Shared(shared.clone())), LOCK_DOMAIN)
                .map_err(|e| format!("the login lock journal does not open: {e}"))
        };
        let (journal, records) = open(path)?;
        let mut throttle = Self::new();
        for record in &records {
            let (name, count, last, until) =
                decode_lock(record).ok_or("the login lock journal holds a malformed record")?;
            let live = now < until || now.saturating_sub(last) < FAILURE_WINDOW;
            if !live || count == 0 {
                throttle.names.remove(&name);
                continue;
            }
            if throttle.names.len() >= MAX_TRACKED && !throttle.names.contains_key(&name) {
                continue;
            }
            let f = throttle.entry(&name, last);
            f.count = count;
            f.last = last;
            f.locked_until = until;
        }
        let journal = if records.len() > MAX_TRACKED {
            drop(journal);
            let staging = path.with_extension("compacting");
            let _ = std::fs::remove_file(&staging);
            {
                let (mut fresh, _) = open(&staging)?;
                for (name, f) in &throttle.names {
                    fresh
                        .append(&encode_lock(name, f))
                        .map_err(|e| format!("cannot compact the login lock journal: {e}"))?;
                }
            }
            std::fs::rename(&staging, path)
                .map_err(|e| format!("cannot replace {}: {e}", path.display()))?;
            open(path)?.0
        } else {
            journal
        };
        throttle.journal = Some(journal);
        Ok(throttle)
    }

    /// Lock records the journal could not take since this throttle opened; each such
    /// lock still holds until a restart. (AMN-CRY-024)
    pub fn unpersisted(&self) -> u64 {
        self.unpersisted
    }

    /// Write `username`'s state to the journal, if there is one.
    fn persist(&mut self, username: &str) {
        let (Some(journal), Some(f)) = (self.journal.as_mut(), self.names.get(username)) else {
            return;
        };
        if journal.append(&encode_lock(username, f)).is_err() {
            self.unpersisted += 1;
        }
    }

    /// Reserve an attempt on `username` before its password is checked, under the
    /// same lock as the count it is checked against, so concurrent attempts cannot all
    /// pass a check made before any of them is recorded. Refused if the name is locked,
    /// if [`MAX_IN_FLIGHT`] attempts on it are already being checked, or if the
    /// attempts in flight could already spend its free failures; one attempt at a time
    /// is still let through once a lock has lapsed, so its failure can lock the name
    /// again. Every `Ok` must be followed by [`Self::finish_attempt`].
    /// [VLD-ANB-MIDGARD-0019]
    pub fn begin_attempt(&mut self, username: &str, now: u64) -> Result<(), Refusal> {
        if let Some(f) = self.names.get_mut(username) {
            if now < f.locked_until {
                return Err(Refusal::Locked {
                    retry_after: f.locked_until - now,
                });
            }
            if f.in_flight == 0 && now.saturating_sub(f.last) >= FAILURE_WINDOW {
                f.count = 0;
            }
            if f.in_flight >= MAX_IN_FLIGHT
                || (f.in_flight > 0 && f.count.saturating_add(f.in_flight) > FREE_FAILURES)
            {
                // Kept off the ledger, and named on the name's next recorded event.
                f.suppressed = f.suppressed.saturating_add(1);
                return Err(Refusal::Busy { retry_after: 1 });
            }
            f.in_flight += 1;
            return Ok(());
        }
        self.entry(username, now).in_flight = 1;
        Ok(())
    }

    /// Release an attempt reserved by [`Self::begin_attempt`] and record how it ended;
    /// returns the lockout `username` now carries, in seconds, if this failure locked
    /// it. [VLD-ANB-MIDGARD-0019]
    pub fn finish_attempt(&mut self, username: &str, outcome: Outcome, now: u64) -> Option<u64> {
        if let Some(f) = self.names.get_mut(username) {
            f.in_flight = f.in_flight.saturating_sub(1);
        }
        match outcome {
            Outcome::Success => {
                self.record_success(username);
                None
            }
            Outcome::Failure => self.record_failure(username, now),
            Outcome::Error => None,
        }
    }

    /// Seconds until `username` may try again, or `None` if it may try now.
    pub fn retry_after(&self, username: &str, now: u64) -> Option<u64> {
        self.names
            .get(username)
            .filter(|f| now < f.locked_until)
            .map(|f| f.locked_until - now)
    }

    /// Record a failed login for `username`; returns the lockout it now carries, in
    /// seconds, if this failure locked it.
    pub fn record_failure(&mut self, username: &str, now: u64) -> Option<u64> {
        let f = self.entry(username, now);
        if now.saturating_sub(f.last) >= FAILURE_WINDOW {
            f.count = 0;
        }
        f.count = f.count.saturating_add(1);
        f.last = now;
        let over = f.count.checked_sub(FREE_FAILURES + 1)?;
        let lockout = FIRST_LOCKOUT
            .checked_shl(over)
            .unwrap_or(MAX_LOCKOUT)
            .min(MAX_LOCKOUT);
        f.locked_until = now.saturating_add(lockout);
        self.persist(username);
        Some(lockout)
    }

    /// Record a successful login: `username` starts again from no failures. Attempts
    /// on it still in flight keep their reservations.
    pub fn record_success(&mut self, username: &str) {
        // A name that had been locked starts again from no failures after a restart
        // too. (AMN-CRY-024)
        let was_locked = self
            .names
            .get(username)
            .is_some_and(|f| f.count > FREE_FAILURES);
        if was_locked && self.journal.is_some() {
            if let Some(journal) = self.journal.as_mut() {
                let cleared = Failures {
                    count: 0,
                    last: 0,
                    locked_until: 0,
                    in_flight: 0,
                    recorded_lock: 0,
                    suppressed: 0,
                };
                if journal.append(&encode_lock(username, &cleared)).is_err() {
                    self.unpersisted += 1;
                }
            }
        }
        match self.names.get_mut(username) {
            Some(f) if f.in_flight > 0 => {
                f.count = 0;
                f.locked_until = 0;
            }
            Some(_) => {
                self.names.remove(username);
            }
            None => {}
        }
    }

    /// Locked entries evicted because every tracked entry was locked; zero unless the
    /// table has been filled with locks. [VLD-ANB-MIDGARD-0019]
    pub fn evicted_locked(&self) -> u64 {
        self.evicted_locked
    }

    /// `username`'s entry, made if absent (evicting first if the table is full).
    fn entry(&mut self, username: &str, now: u64) -> &mut Failures {
        if !self.names.contains_key(username) && self.names.len() >= MAX_TRACKED {
            self.evict(now);
        }
        self.names.entry(username.to_string()).or_insert(Failures {
            count: 0,
            last: now,
            locked_until: 0,
            in_flight: 0,
            recorded_lock: 0,
            suppressed: 0,
        })
    }

    /// Note a login refused because `username` is locked: `true` if it is the lock's
    /// first such attempt, to be recorded on the ledger; `false` if one already is, and
    /// this one is counted for [`Self::take_suppressed`] instead.
    pub fn note_throttled(&mut self, username: &str) -> bool {
        let Some(f) = self.names.get_mut(username) else {
            return true;
        };
        if f.recorded_lock == f.locked_until {
            f.suppressed = f.suppressed.saturating_add(1);
            false
        } else {
            f.recorded_lock = f.locked_until;
            true
        }
    }

    /// The throttled attempts on `username` kept off the ledger since its last recorded
    /// one, for its next recorded event to name; the count starts again from zero.
    pub fn take_suppressed(&mut self, username: &str) -> u32 {
        self.names
            .get_mut(username)
            .map_or(0, |f| std::mem::take(&mut f.suppressed))
    }

    /// Note a login refused because `source` is over its allowance: `Some(n)` if it is
    /// to be recorded on the ledger now — the first for this source, or the first
    /// [`SOURCE_RECORD_INTERVAL`] after its last row — with the `n` attempts kept off
    /// the ledger since; `None` if it is counted instead.
    pub fn note_source_throttled(&mut self, source: &str, now: u64) -> Option<u64> {
        let fresh = SourceRecord {
            recorded_at: now,
            suppressed: 0,
        };
        if let Some(r) = self.sources.get_mut(source) {
            if now.saturating_sub(r.recorded_at) < SOURCE_RECORD_INTERVAL {
                r.suppressed = r.suppressed.saturating_add(1);
                return None;
            }
            return Some(std::mem::replace(r, fresh).suppressed);
        }
        if self.sources.len() >= MAX_TRACKED {
            self.evict_source(now);
        }
        self.sources.insert(source.to_string(), fresh);
        Some(0)
    }

    /// How many names are tracked.
    pub fn tracked(&self) -> usize {
        self.names.len()
    }

    /// The bytes the tracked names' keys hold.
    pub fn key_bytes(&self) -> usize {
        self.names.keys().map(String::len).sum()
    }

    /// Drop every source whose last row is over [`SOURCE_RECORD_INTERVAL`] old; if none
    /// is, the one recorded longest ago.
    fn evict_source(&mut self, now: u64) {
        let before = self.sources.len();
        self.sources
            .retain(|_, r| now.saturating_sub(r.recorded_at) < SOURCE_RECORD_INTERVAL);
        if self.sources.len() == before {
            if let Some(oldest) = self
                .sources
                .iter()
                .min_by_key(|(_, r)| r.recorded_at)
                .map(|(source, _)| source.clone())
            {
                self.sources.remove(&oldest);
            }
        }
    }

    /// Drop every name whose count has lapsed. If none has, drop the unlocked name idle
    /// longest (one with no attempt in flight before one with); only if every name is
    /// locked, the one whose lock ends soonest, counted in `evicted_locked`. A live
    /// lock is never cleared for its age. [VLD-ANB-MIDGARD-0019]
    fn evict(&mut self, now: u64) {
        let before = self.names.len();
        self.names.retain(|_, f| {
            now < f.locked_until || f.in_flight > 0 || now.saturating_sub(f.last) < FAILURE_WINDOW
        });
        if self.names.len() < before {
            return;
        }
        let unlocked = self
            .names
            .iter()
            .filter(|(_, f)| now >= f.locked_until)
            .min_by_key(|(_, f)| (f.in_flight > 0, f.last))
            .map(|(name, _)| name.clone());
        let victim = match unlocked {
            Some(name) => name,
            None => {
                let Some(soonest) = self
                    .names
                    .iter()
                    .min_by_key(|(_, f)| f.locked_until)
                    .map(|(name, _)| name.clone())
                else {
                    return;
                };
                self.evicted_locked += 1;
                soonest
            }
        };
        self.names.remove(&victim);
    }
}

/// One sealer behind the journal and its compaction.
struct Shared(std::sync::Arc<dyn Sealer>);

impl Sealer for Shared {
    fn seal(&self, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, audit_writer::AuditError> {
        self.0.seal(aad, plaintext)
    }

    fn unseal(&self, aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>, audit_writer::AuditError> {
        self.0.unseal(aad, sealed)
    }

    // The journal tags its records and head under the origin key, and the operator's
    // upgrade reads untagged records: both must reach the real sealer, or the journal
    // refuses to open. (AMN-CRY-001) (AMN-CRY-024) [NFR-SEC-1]
    fn authenticate(&self, label: &[u8], msg: &[u8]) -> Result<[u8; 32], audit_writer::AuditError> {
        self.0.authenticate(label, msg)
    }

    // A rotated custody root still verifies its predecessors' tags (AMN-CRY-013).
    fn verify_authenticated(
        &self,
        label: &[u8],
        msg: &[u8],
        tag: &[u8; 32],
    ) -> Result<bool, audit_writer::AuditError> {
        self.0.verify_authenticated(label, msg, tag)
    }

    fn accepts_legacy(&self) -> bool {
        self.0.accepts_legacy()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: u64 = 1_800_000_000;

    /// Seals nothing: enough to show what the journal keeps.
    struct Clear;
    impl Sealer for Clear {
        fn seal(&self, _: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, audit_writer::AuditError> {
            Ok(plaintext.to_vec())
        }
        fn unseal(&self, _: &[u8], sealed: &[u8]) -> Result<Vec<u8>, audit_writer::AuditError> {
            Ok(sealed.to_vec())
        }
        // The journal authenticates its records and head with the sealer's origin
        // secret (AMN-CRY-001, AMN-CRY-010); a fixed test key stands in for it.
        fn authenticate(
            &self,
            label: &[u8],
            msg: &[u8],
        ) -> Result<[u8; 32], audit_writer::AuditError> {
            let mut input = label.to_vec();
            input.extend_from_slice(msg);
            Ok(pqc_agility::hmac_sha256(
                b"login-throttle test origin key",
                &input,
            ))
        }
    }

    /// (AMN-CRY-024) [NFR-SEC-1] Two addresses in one IPv6 /64 share a source bucket;
    /// another /64, and IPv4 addresses, do not; a mapped IPv4 address is the IPv4 one.
    #[test]
    fn an_ipv6_64_is_one_source() {
        let a: IpAddr = "2001:db8:1:2::1".parse().unwrap();
        let b: IpAddr = "2001:db8:1:2:ffff:ffff:ffff:fffe".parse().unwrap();
        let c: IpAddr = "2001:db8:1:3::1".parse().unwrap();
        assert_eq!(source_bucket(a), source_bucket(b));
        assert_eq!(source_bucket(a), "2001:db8:1:2::/64");
        assert_ne!(source_bucket(a), source_bucket(c));
        let v4: IpAddr = "192.0.2.7".parse().unwrap();
        let mapped: IpAddr = "::ffff:192.0.2.7".parse().unwrap();
        assert_eq!(source_bucket(v4), "192.0.2.7");
        assert_eq!(source_bucket(mapped), source_bucket(v4));
        assert_ne!(
            source_bucket("192.0.2.8".parse().unwrap()),
            source_bucket(v4)
        );
    }

    /// (AMN-CRY-024) [NFR-SEC-1] A restart does not clear an active lock: the lock and
    /// its count come back from the journal, and a success clears them for good.
    #[test]
    fn a_restart_does_not_clear_an_active_lock() {
        let path = std::env::temp_dir().join(format!("login-locks-{}.journal", std::process::id()));
        let _ = std::fs::remove_file(&path);
        {
            let mut t = LoginThrottle::open_persisted(&path, Box::new(Clear), T).unwrap();
            for _ in 0..=FREE_FAILURES {
                t.begin_attempt("op", T).unwrap();
                t.finish_attempt("op", Outcome::Failure, T);
            }
            assert_eq!(t.retry_after("op", T), Some(FIRST_LOCKOUT));
            t.record_failure("other", T);
        }
        let mut t = LoginThrottle::open_persisted(&path, Box::new(Clear), T + 5).unwrap();
        assert_eq!(t.retry_after("op", T + 5), Some(FIRST_LOCKOUT - 5));
        assert_eq!(
            t.begin_attempt("op", T + 5),
            Err(Refusal::Locked {
                retry_after: FIRST_LOCKOUT - 5
            })
        );
        // Once the lock lapses one more failure locks it again, for longer.
        let later = T + FIRST_LOCKOUT;
        t.begin_attempt("op", later).unwrap();
        assert_eq!(
            t.finish_attempt("op", Outcome::Failure, later),
            Some(FIRST_LOCKOUT * 2)
        );
        let lapsed = later + FIRST_LOCKOUT * 2;
        t.begin_attempt("op", lapsed).unwrap();
        t.finish_attempt("op", Outcome::Success, lapsed);
        drop(t);
        let t = LoginThrottle::open_persisted(&path, Box::new(Clear), lapsed).unwrap();
        assert_eq!(t.retry_after("op", lapsed), None);
        assert_eq!(t.unpersisted(), 0);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_name_is_locked_after_its_free_failures_and_the_wait_doubles() {
        let mut t = LoginThrottle::new();
        for i in 0..FREE_FAILURES - 1 {
            assert_eq!(t.record_failure("olivia", T + u64::from(i)), None);
            assert_eq!(t.retry_after("olivia", T + u64::from(i)), None);
        }
        assert_eq!(t.record_failure("olivia", T), None, "the last free failure");
        assert_eq!(t.record_failure("olivia", T), Some(FIRST_LOCKOUT));
        assert_eq!(t.retry_after("olivia", T + 10), Some(FIRST_LOCKOUT - 10));
        assert_eq!(t.retry_after("olivia", T + FIRST_LOCKOUT), None);
        assert_eq!(t.record_failure("olivia", T + 40), Some(2 * FIRST_LOCKOUT));
    }

    #[test]
    fn the_lockout_is_capped() {
        let mut t = LoginThrottle::new();
        let mut last = None;
        for _ in 0..80 {
            last = t.record_failure("olivia", T);
        }
        assert_eq!(last, Some(MAX_LOCKOUT));
    }

    #[test]
    fn a_success_or_a_quiet_window_clears_the_count() {
        let mut t = LoginThrottle::new();
        for _ in 0..FREE_FAILURES {
            t.record_failure("olivia", T);
        }
        t.record_success("olivia");
        assert_eq!(t.record_failure("olivia", T), None);

        let mut t = LoginThrottle::new();
        for _ in 0..FREE_FAILURES {
            t.record_failure("victor", T);
        }
        let later = T + FAILURE_WINDOW;
        assert_eq!(t.record_failure("victor", later), None, "the count lapsed");
    }

    #[test]
    fn names_are_counted_apart() {
        let mut t = LoginThrottle::new();
        for _ in 0..=FREE_FAILURES {
            t.record_failure("olivia", T);
        }
        assert!(t.retry_after("olivia", T).is_some());
        assert_eq!(t.retry_after("victor", T), None);
    }

    #[test]
    fn a_flood_of_names_stays_bounded() {
        let mut t = LoginThrottle::new();
        for i in 0..MAX_TRACKED + 50 {
            t.record_failure(&format!("guess-{i}"), T);
        }
        assert!(t.names.len() <= MAX_TRACKED);
    }

    #[test]
    fn suppressed_attempts_are_counted_per_name() {
        // [VLD-ANB-MIDGARD-0005] [AC-11.4]
        let mut t = LoginThrottle::new();
        for _ in 0..=FREE_FAILURES {
            t.record_failure("olivia", T);
            t.record_failure("victor", T);
        }
        assert!(
            t.note_throttled("olivia"),
            "the lock's first throttled attempt"
        );
        for _ in 0..5 {
            assert!(!t.note_throttled("olivia"), "later ones are counted");
        }
        assert!(t.note_throttled("victor"), "another name's lock is its own");
        assert_eq!(t.take_suppressed("olivia"), 5);
        assert_eq!(t.take_suppressed("olivia"), 0, "the count is taken once");
        assert_eq!(t.take_suppressed("victor"), 0);

        // A new lock has its own first throttled attempt on the ledger.
        let relock = T + FIRST_LOCKOUT;
        t.record_failure("olivia", relock);
        assert!(t.retry_after("olivia", relock).is_some());
        assert!(t.note_throttled("olivia"));
    }

    #[test]
    fn source_records_are_bounded() {
        // [VLD-ANB-MIDGARD-0005] [AC-11.3]
        let mut t = LoginThrottle::new();
        assert_eq!(t.note_source_throttled("10.0.0.9", T), Some(0));
        for _ in 0..4 {
            assert_eq!(t.note_source_throttled("10.0.0.9", T + 1), None);
        }
        assert_eq!(
            t.note_source_throttled("10.0.0.9", T + SOURCE_RECORD_INTERVAL),
            Some(4),
            "once a minute, with the count suppressed since"
        );

        for i in 0..MAX_TRACKED + 50 {
            t.note_source_throttled(&format!("source-{i}"), T + SOURCE_RECORD_INTERVAL);
        }
        assert!(t.sources.len() <= MAX_TRACKED);
    }

    #[test]
    fn a_locked_name_survives_a_flood_of_new_names() {
        // [VLD-ANB-MIDGARD-0019] [AC-12.2]
        let mut t = LoginThrottle::new();
        for _ in 0..=FREE_FAILURES {
            t.begin_attempt("victim", T).unwrap();
            t.finish_attempt("victim", Outcome::Failure, T);
        }
        assert!(t.retry_after("victim", T).is_some());
        for i in 0..20_000 {
            let name = format!("guess-{i}");
            t.begin_attempt(&name, T).unwrap();
            t.finish_attempt(&name, Outcome::Failure, T);
        }
        assert!(t.names.len() <= MAX_TRACKED);
        assert!(
            t.retry_after("victim", T).is_some(),
            "the flood did not clear the lock"
        );
        assert_eq!(t.evicted_locked(), 0);
    }

    #[test]
    fn when_every_entry_is_locked_the_soonest_expiring_goes_first() {
        // [VLD-ANB-MIDGARD-0019] [AC-12.2]
        let mut t = LoginThrottle::new();
        // "early" fails first, so it has the oldest `last`, but holds the longest lock.
        for _ in 0..FREE_FAILURES + 3 {
            t.record_failure("early", T);
        }
        for i in 1..MAX_TRACKED {
            for _ in 0..=FREE_FAILURES {
                t.record_failure(&format!("locked-{i}"), T + 1);
            }
        }
        // "soonest" is locked last, at the first lockout, which ends before any other.
        t.names.remove("locked-1");
        for _ in 0..=FREE_FAILURES {
            t.record_failure("soonest", T);
        }
        assert_eq!(t.names.len(), MAX_TRACKED);

        t.record_failure("newcomer", T + 2);
        assert_eq!(t.evicted_locked(), 1);
        assert!(t.retry_after("soonest", T + 2).is_none(), "evicted");
        assert!(
            t.retry_after("early", T + 2).is_some(),
            "not evicted for age"
        );
        assert!(t.retry_after("locked-2", T + 2).is_some());
    }

    #[test]
    fn concurrent_attempts_are_reserved_on_entry() {
        // [VLD-ANB-MIDGARD-0019] [AC-12.1] [AC-12.4]
        let mut t = LoginThrottle::new();
        for i in 0..MAX_IN_FLIGHT {
            assert_eq!(t.begin_attempt("olivia", T), Ok(()), "attempt {i}");
        }
        assert_eq!(
            t.begin_attempt("olivia", T),
            Err(Refusal::Busy { retry_after: 1 }),
            "no more than MAX_IN_FLIGHT at once"
        );
        for _ in 0..MAX_IN_FLIGHT {
            assert_eq!(t.finish_attempt("olivia", Outcome::Failure, T), None);
        }
        // Four failures counted: two more may be checked at once, the free failure and
        // the one that would lock, and no third.
        assert_eq!(t.begin_attempt("olivia", T), Ok(()));
        assert_eq!(t.begin_attempt("olivia", T), Ok(()));
        assert_eq!(
            t.begin_attempt("olivia", T),
            Err(Refusal::Busy { retry_after: 1 }),
            "the attempts in flight could already spend the free failures"
        );
        assert_eq!(t.finish_attempt("olivia", Outcome::Failure, T), None);
        assert_eq!(
            t.finish_attempt("olivia", Outcome::Failure, T),
            Some(FIRST_LOCKOUT),
            "the sixth failure locks"
        );
        assert_eq!(
            t.begin_attempt("olivia", T + 1),
            Err(Refusal::Locked {
                retry_after: FIRST_LOCKOUT - 1
            })
        );

        // Once the lock lapses one attempt at a time is checked, and its failure locks
        // the name again.
        let lapsed = T + FIRST_LOCKOUT;
        assert_eq!(t.begin_attempt("olivia", lapsed), Ok(()));
        assert_eq!(
            t.begin_attempt("olivia", lapsed),
            Err(Refusal::Busy { retry_after: 1 })
        );
        assert_eq!(
            t.finish_attempt("olivia", Outcome::Failure, lapsed),
            Some(2 * FIRST_LOCKOUT)
        );
    }

    #[test]
    fn an_error_outcome_releases_the_slot_without_counting() {
        // [VLD-ANB-MIDGARD-0019] [AC-12.4]
        let mut t = LoginThrottle::new();
        for _ in 0..MAX_IN_FLIGHT {
            t.begin_attempt("olivia", T).unwrap();
        }
        for _ in 0..MAX_IN_FLIGHT {
            assert_eq!(t.finish_attempt("olivia", Outcome::Error, T), None);
        }
        // Nothing was counted: all the free failures are still there.
        for i in 0..FREE_FAILURES {
            t.begin_attempt("olivia", T).unwrap();
            assert_eq!(
                t.finish_attempt("olivia", Outcome::Failure, T),
                None,
                "failure {i}"
            );
        }
        t.begin_attempt("olivia", T).unwrap();
        assert_eq!(
            t.finish_attempt("olivia", Outcome::Failure, T),
            Some(FIRST_LOCKOUT)
        );
    }

    #[test]
    fn a_success_keeps_the_reservations_still_in_flight() {
        // [VLD-ANB-MIDGARD-0019]
        let mut t = LoginThrottle::new();
        t.begin_attempt("olivia", T).unwrap();
        t.begin_attempt("olivia", T).unwrap();
        t.finish_attempt("olivia", Outcome::Success, T);
        t.finish_attempt("olivia", Outcome::Failure, T);
        assert_eq!(t.names["olivia"].in_flight, 0);
        assert_eq!(t.names["olivia"].count, 1, "counted from the success");
        t.record_success("olivia");
        assert_eq!(t.tracked(), 0, "nothing in flight: the entry goes");
    }

    #[test]
    fn the_count_outlives_the_longest_lock() {
        // [VLD-ANB-MIDGARD-0019] [AC-12.3]
        let mut t = LoginThrottle::new();
        let mut lockout = None;
        while lockout != Some(MAX_LOCKOUT) {
            lockout = t.record_failure("olivia", T);
        }
        let lapsed = T + MAX_LOCKOUT + 1;
        assert_eq!(t.retry_after("olivia", lapsed), None, "the lock lapsed");
        assert_eq!(
            t.record_failure("olivia", lapsed),
            Some(MAX_LOCKOUT),
            "the count persisted, so the next failure locks again at once"
        );
        let quiet = lapsed + FAILURE_WINDOW;
        assert_eq!(
            t.record_failure("olivia", quiet),
            None,
            "after a quiet window the count has lapsed"
        );
    }
}
