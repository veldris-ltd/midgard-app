//! # midgard-client-sync — offline-first CRDT sync
//!
//! Every client works disconnected: an edit is a local **CRDT operation** applied
//! immediately and queued; on reconnect the queued ops are pushed and remote ops
//! merged, and the merge is **conflict-free** — commutative, associative, and
//! idempotent — so every replica converges to byte-identical state with no data
//! loss regardless of the order ops arrive. `[FR-C-4]` `[AC-C-4]`
//!
//! The state is a **last-writer-wins map**: an object is a set of fields, each a
//! register carrying its value and a [`Version`]. A version is a Lamport clock
//! paired with the replica id, giving a **total order** with a deterministic
//! tie-break — so two replicas that have seen the same ops resolve every conflict
//! identically without coordination.
//!
//! - Concurrent edits to *different* fields both survive (no loss).
//! - Concurrent edits to the *same* field resolve to the higher `(lamport,
//!   replica)` — the standard LWW rule, applied identically everywhere.
//! - A delete is a tombstone (a register with no value), itself LWW-ordered, so a
//!   later re-create on any replica wins over an earlier delete.
//!
//! A remote op whose Lamport value is more than [`DEFAULT_MAX_CLOCK_SKEW`] (or the
//! replica's configured bound) ahead of the local clock is **refused**, never merged:
//! ops arrive from other devices through the relay, and one stamped near `u64::MAX`
//! would otherwise drag every replica's clock to the top, where new edits could no
//! longer be ordered after it. `[FR-C-4]` (AMN-CRY-033)
//!
//! This crate is pure logic with **zero dependencies** and no crypto: ops are
//! sealed in transit and at rest by the layers above (`midgard-client-store`,
//! `midgard-client-enclosure`). `[KDD-1]`

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

mod error;
pub use error::SyncError;

/// How far ahead of the local clock a remote op's Lamport value may be: 2^32 edits,
/// far more than any device makes, and far below `u64::MAX`. [FR-C-4] (AMN-CRY-033)
pub const DEFAULT_MAX_CLOCK_SKEW: u64 = 1 << 32;

/// An object identifier in the local cache.
pub type ObjectId = String;
/// A field name within an object.
pub type Field = String;

/// A version stamp: a Lamport clock plus the originating replica id. Ordered by
/// `(lamport, replica)` — a **total order** so every replica breaks ties the same
/// way. Two distinct edits never share a version (a replica bumps its clock on
/// each edit), so equal versions imply the identical op → idempotent merges.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    /// Lamport logical clock at the time of the edit.
    pub lamport: u64,
    /// The replica that produced the edit.
    pub replica: String,
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.lamport
            .cmp(&other.lamport)
            .then_with(|| self.replica.cmp(&other.replica))
    }
}

/// A single conflict-free operation. Self-contained: it carries everything the
/// merge needs, so ops can be applied in any order on any replica. A `value` of
/// `None` is a delete (tombstone).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncOp {
    /// Target object.
    pub object: ObjectId,
    /// Target field.
    pub field: Field,
    /// New value, or `None` to delete the field.
    pub value: Option<Vec<u8>>,
    /// The version this edit carries.
    pub version: Version,
}

impl SyncOp {
    /// Canonical, length-prefixed byte encoding — an op the shell can treat as an
    /// **opaque blob** to hand across the FFI binding and push to the enclosure
    /// relay, without ever touching the CRDT internals (KDD-1). Deterministic and
    /// dependency-free. [RT-58] [FR-C-1]
    pub fn encode(&self) -> Vec<u8> {
        fn put_bytes(o: &mut Vec<u8>, b: &[u8]) {
            o.extend_from_slice(&(b.len() as u32).to_le_bytes());
            o.extend_from_slice(b);
        }
        let mut o = Vec::new();
        put_bytes(&mut o, self.object.as_bytes());
        put_bytes(&mut o, self.field.as_bytes());
        match &self.value {
            Some(v) => {
                o.push(1);
                put_bytes(&mut o, v);
            }
            None => o.push(0), // tombstone (delete)
        }
        o.extend_from_slice(&self.version.lamport.to_le_bytes());
        put_bytes(&mut o, self.version.replica.as_bytes());
        o
    }

    /// Decode an op produced by [`encode`](SyncOp::encode). **Fails closed** on any
    /// malformed input — a truncated or oversized op is rejected, never applied.
    /// [RT-58]
    pub fn decode(bytes: &[u8]) -> Result<Self, SyncError> {
        let mut r = OpReader { b: bytes, pos: 0 };
        let object = r.string()?;
        let field = r.string()?;
        let value = match r.u8()? {
            0 => None,
            1 => Some(r.bytes()?),
            _ => return Err(SyncError::MalformedOp("bad value tag".into())),
        };
        let lamport = r.u64()?;
        let replica = r.string()?;
        r.finish()?;
        Ok(SyncOp {
            object,
            field,
            value,
            version: Version { lamport, replica },
        })
    }
}

/// A bounds-checked cursor for [`SyncOp::decode`]; every read past the end fails
/// closed with a [`SyncError::MalformedOp`].
struct OpReader<'a> {
    b: &'a [u8],
    pos: usize,
}
impl<'a> OpReader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], SyncError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| SyncError::MalformedOp("length overflow".into()))?;
        if end > self.b.len() {
            return Err(SyncError::MalformedOp("unexpected end of op".into()));
        }
        let s = &self.b[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, SyncError> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, SyncError> {
        let s = self.take(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn u64(&mut self) -> Result<u64, SyncError> {
        let s = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(s);
        Ok(u64::from_le_bytes(a))
    }
    fn bytes(&mut self) -> Result<Vec<u8>, SyncError> {
        let n = self.u32()? as usize;
        Ok(self.take(n)?.to_vec())
    }
    fn string(&mut self) -> Result<String, SyncError> {
        String::from_utf8(self.bytes()?).map_err(|_| SyncError::MalformedOp("invalid utf-8".into()))
    }
    fn finish(self) -> Result<(), SyncError> {
        if self.pos == self.b.len() {
            Ok(())
        } else {
            Err(SyncError::MalformedOp("trailing bytes".into()))
        }
    }
}

/// A last-writer-wins register: the current value (or a tombstone) and the
/// version that set it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Register {
    version: Version,
    value: Option<Vec<u8>>,
}

/// One replica of the shared state: its local view, its Lamport clock, and the
/// queue of not-yet-synced ops.
#[derive(Clone, Debug)]
pub struct Replica {
    id: String,
    lamport: u64,
    state: BTreeMap<(ObjectId, Field), Register>,
    pending: Vec<SyncOp>,
    max_skew: u64,
}

impl Replica {
    /// A fresh, empty replica with a stable id. The id participates in version
    /// tie-breaks, so it must be unique per device/session.
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            lamport: 0,
            state: BTreeMap::new(),
            pending: Vec::new(),
            max_skew: DEFAULT_MAX_CLOCK_SKEW,
        }
    }

    /// Accept remote ops at most `skew` ahead of the local clock (default
    /// [`DEFAULT_MAX_CLOCK_SKEW`]). (AMN-CRY-033)
    pub fn with_max_clock_skew(mut self, skew: u64) -> Self {
        self.max_skew = skew;
        self
    }

    /// The highest Lamport value a remote op may carry now: the clock plus the skew,
    /// and never `u64::MAX`, which would leave no room for a following edit.
    fn clock_limit(&self) -> u64 {
        self.lamport.saturating_add(self.max_skew).min(u64::MAX - 1)
    }

    fn check_clock(&self, op: &SyncOp) -> Result<(), SyncError> {
        let limit = self.clock_limit();
        if op.version.lamport > limit {
            return Err(SyncError::ClockTooFarAhead {
                got: op.version.lamport,
                limit,
            });
        }
        Ok(())
    }

    /// This replica's id.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Set `field` on `object` to `value`, applied locally and queued for sync.
    /// Returns the op so the caller can also hand it to the store/enclosure.
    pub fn set(
        &mut self,
        object: impl Into<String>,
        field: impl Into<String>,
        value: Vec<u8>,
    ) -> SyncOp {
        self.local_edit(object.into(), field.into(), Some(value))
    }

    /// Delete `field` on `object` (a tombstone), applied locally and queued.
    pub fn delete(&mut self, object: impl Into<String>, field: impl Into<String>) -> SyncOp {
        self.local_edit(object.into(), field.into(), None)
    }

    fn local_edit(&mut self, object: ObjectId, field: Field, value: Option<Vec<u8>>) -> SyncOp {
        // Saturating: a clock pushed to u64::MAX (by a remote op, a requeued one or a
        // restored value) never panics; edits made there tie on the counter and are
        // ordered by replica id (review of #104).
        self.lamport = self.lamport.saturating_add(1);
        let op = SyncOp {
            object,
            field,
            value,
            version: Version {
                lamport: self.lamport,
                replica: self.id.clone(),
            },
        };
        self.apply(&op);
        self.pending.push(op.clone());
        op
    }

    /// Merge a remote op. Idempotent, commutative, and associative: applying the
    /// same op twice, or ops in any order, yields the same state. Advances the
    /// local Lamport clock so subsequent local edits causally follow what we have
    /// seen. An op too far ahead of the clock is refused with
    /// [`SyncError::ClockTooFarAhead`] and changes nothing. `[AC-C-4]` (AMN-CRY-033)
    pub fn merge(&mut self, op: &SyncOp) -> Result<(), SyncError> {
        self.check_clock(op)?;
        self.lamport = self.lamport.max(op.version.lamport);
        self.apply(op);
        Ok(())
    }

    /// Merge many remote ops, all or none: every op is checked against the clock
    /// before any is applied, so a refused batch changes nothing. (AMN-CRY-033)
    pub fn merge_all<'a, I>(&mut self, ops: I) -> Result<(), SyncError>
    where
        I: IntoIterator<Item = &'a SyncOp>,
    {
        let ops: Vec<&SyncOp> = ops.into_iter().collect();
        for op in &ops {
            self.check_clock(op)?;
        }
        for op in ops {
            self.lamport = self.lamport.max(op.version.lamport);
            self.apply(op);
        }
        Ok(())
    }

    /// The LWW resolution, shared by local edits and remote merges: an op wins iff
    /// its version strictly dominates the register currently present. Equal
    /// versions are the same op, so keeping the incumbent is idempotent.
    fn apply(&mut self, op: &SyncOp) {
        let key = (op.object.clone(), op.field.clone());
        let wins = match self.state.get(&key) {
            Some(existing) => op.version > existing.version,
            None => true,
        };
        if wins {
            self.state.insert(
                key,
                Register {
                    version: op.version.clone(),
                    value: op.value.clone(),
                },
            );
        }
    }

    /// The current value of a field, or `None` if absent or deleted.
    pub fn get(&self, object: &str, field: &str) -> Option<&[u8]> {
        self.state
            .get(&(object.to_string(), field.to_string()))
            .and_then(|r| r.value.as_deref())
    }

    /// A canonical snapshot of all live (non-tombstoned) fields. Two replicas that
    /// have merged the same op set produce identical snapshots — the convergence
    /// invariant. `BTreeMap` makes the snapshot deterministic.
    pub fn snapshot(&self) -> BTreeMap<(ObjectId, Field), Vec<u8>> {
        self.state
            .iter()
            .filter_map(|(k, r)| r.value.as_ref().map(|v| (k.clone(), v.clone())))
            .collect()
    }

    /// The ops queued locally and not yet acknowledged by the enclosure.
    pub fn pending(&self) -> &[SyncOp] {
        &self.pending
    }

    /// Whether there is unsynced work.
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Take the queued ops to push on reconnect, clearing the queue. Call once the
    /// push is durably accepted by the enclosure relay. `[FR-C-4]`
    pub fn drain_pending(&mut self) -> Vec<SyncOp> {
        std::mem::take(&mut self.pending)
    }

    /// Restore ops that were queued but never acknowledged (for example across a
    /// relaunch): applied and queued again with their original versions, so pushing
    /// them again is idempotent at the enclosure (it answers a re-push with the
    /// decision it already made). An op already queued is not queued twice.
    /// `[FR-C-4]`
    pub fn requeue(&mut self, ops: Vec<SyncOp>) {
        for op in ops {
            if op.version.lamport > self.lamport {
                self.lamport = op.version.lamport;
            }
            self.apply(&op);
            if !self.pending.contains(&op) {
                self.pending.push(op);
            }
        }
    }

    /// The Lamport clock: the highest version counter this replica has made or seen.
    pub fn lamport(&self) -> u64 {
        self.lamport
    }

    /// Raise the clock to at least `lamport` (restored across a relaunch), so the
    /// next edit's version is above every version made or seen before. Never lowers
    /// it. `[FR-C-4]`
    pub fn observe(&mut self, lamport: u64) {
        self.lamport = self.lamport.max(lamport);
    }

    /// Drop the local view and the queue (a persona switch), keeping the id and the
    /// Lamport clock so a later edit never reuses a version this replica has made.
    /// `[FR-C-4]`
    pub fn forget(&mut self) {
        self.state.clear();
        self.pending.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A clock pushed to u64::MAX by observe, merge or requeue never panics on the
    /// next edit (review of #104).
    #[test]
    fn a_clock_at_u64_max_saturates_instead_of_panicking() {
        let mut r = Replica::new("a");
        r.observe(u64::MAX);
        assert_eq!(r.set("obj:1", "t", b"x".to_vec()).version.lamport, u64::MAX);

        let mut far = Replica::new("z");
        far.observe(u64::MAX - 1);
        let op = far.set("obj:2", "t", b"y".to_vec());
        assert_eq!(op.version.lamport, u64::MAX);
        let mut m = Replica::new("b").with_max_clock_skew(u64::MAX);
        m.observe(u64::MAX - 1);
        m.merge(&op).unwrap_err();
        m.observe(u64::MAX);
        assert_eq!(m.set("obj:2", "t", b"w".to_vec()).version.lamport, u64::MAX);
        let mut q = Replica::new("c");
        q.requeue(vec![op]);
        assert_eq!(q.set("obj:3", "t", b"v".to_vec()).version.lamport, u64::MAX);
    }

    /// AMN-CRY-033: an op stamped u64::MAX is refused, and the replica's state and
    /// clock are exactly as before. [FR-C-4] [AC-C-4]
    #[test]
    fn a_remote_op_at_u64_max_is_refused_and_changes_nothing() {
        let mut r = Replica::new("a");
        r.set("obj:1", "t", b"mine".to_vec());
        let (clock, state) = (r.lamport(), r.snapshot());
        let hostile = SyncOp {
            object: "obj:1".into(),
            field: "t".into(),
            value: Some(b"theirs".to_vec()),
            version: Version {
                lamport: u64::MAX,
                replica: "z".into(),
            },
        };
        assert!(matches!(
            r.merge(&hostile),
            Err(SyncError::ClockTooFarAhead { got: u64::MAX, .. })
        ));
        assert_eq!((r.lamport(), r.snapshot()), (clock, state.clone()));
        // Even with no skew bound at all, u64::MAX itself is never accepted.
        let mut open = Replica::new("b").with_max_clock_skew(u64::MAX);
        assert!(open.merge(&hostile).is_err());
        assert_eq!(open.lamport(), 0);
        // In a batch, one such op refuses the whole batch.
        let fine = SyncOp {
            version: Version {
                lamport: 2,
                replica: "z".into(),
            },
            ..hostile.clone()
        };
        assert!(r.merge_all([&fine, &hostile]).is_err());
        assert_eq!((r.lamport(), r.snapshot()), (clock, state));
    }

    /// AMN-CRY-033: the bound is relative to the local clock: an op just inside it
    /// merges and advances the clock; one past it does not. [FR-C-4]
    #[test]
    fn the_clock_bound_follows_the_local_clock() {
        let mut r = Replica::new("a").with_max_clock_skew(10);
        r.observe(5);
        let at = |lamport| SyncOp {
            object: "o".into(),
            field: "f".into(),
            value: Some(vec![1]),
            version: Version {
                lamport,
                replica: "z".into(),
            },
        };
        assert!(matches!(
            r.merge(&at(16)),
            Err(SyncError::ClockTooFarAhead { got: 16, limit: 15 })
        ));
        r.merge(&at(15)).unwrap();
        assert_eq!(r.lamport(), 15);
        r.merge(&at(25)).unwrap();
        // A local edit after the largest accepted op still follows it, and never
        // panics: the clock cannot be pushed to the top by a remote op.
        assert!(r.set("o", "g", vec![2]).version.lamport > 25);
    }

    #[test]
    fn local_edit_is_visible_and_queued() {
        let mut r = Replica::new("a");
        r.set("obj:1", "title", b"hello".to_vec());
        assert_eq!(r.get("obj:1", "title"), Some(&b"hello"[..]));
        assert_eq!(r.pending().len(), 1);
        assert!(r.has_pending());
    }

    #[test]
    fn drain_clears_the_queue_but_keeps_state() {
        let mut r = Replica::new("a");
        r.set("obj:1", "title", b"hello".to_vec());
        let drained = r.drain_pending();
        assert_eq!(drained.len(), 1);
        assert!(!r.has_pending());
        assert_eq!(r.get("obj:1", "title"), Some(&b"hello"[..]));
    }

    #[test]
    fn delete_tombstones_the_field() {
        let mut r = Replica::new("a");
        r.set("obj:1", "title", b"hello".to_vec());
        r.delete("obj:1", "title");
        assert_eq!(r.get("obj:1", "title"), None);
    }

    #[test]
    fn merge_is_idempotent() {
        let mut a = Replica::new("a");
        let op = a.set("obj:1", "title", b"x".to_vec());
        let mut b = Replica::new("b");
        b.merge(&op).unwrap();
        let before = b.snapshot();
        b.merge(&op).unwrap();
        b.merge(&op).unwrap();
        assert_eq!(before, b.snapshot());
    }

    #[test]
    fn concurrent_same_field_resolves_by_version_deterministically() {
        // Two replicas edit the same field concurrently (same lamport). The higher
        // replica id wins on both sides — no coordination, identical outcome.
        let mut a = Replica::new("a");
        let mut b = Replica::new("b");
        let oa = a.set("obj:1", "title", b"from-a".to_vec());
        let ob = b.set("obj:1", "title", b"from-b".to_vec());
        assert_eq!(oa.version.lamport, ob.version.lamport);
        a.merge(&ob).unwrap();
        b.merge(&oa).unwrap();
        assert_eq!(a.snapshot(), b.snapshot());
        // "b" > "a" in the tie-break, so b's write wins on both.
        assert_eq!(a.get("obj:1", "title"), Some(&b"from-b"[..]));
    }

    #[test]
    fn requeued_ops_are_pending_again_with_their_versions() {
        let mut a = Replica::new("dev");
        a.set("o", "f", b"1".to_vec());
        let saved = a.drain_pending();
        let mut b = Replica::new("dev");
        b.requeue(saved.clone());
        assert_eq!(b.pending(), &saved[..]);
        assert_eq!(b.get("o", "f"), Some(&b"1"[..]));
        let next = b.set("o", "g", b"2".to_vec());
        assert!(next.version.lamport > saved[0].version.lamport);
    }

    #[test]
    fn requeueing_twice_queues_each_op_once() {
        let mut a = Replica::new("dev");
        a.set("o", "f", b"1".to_vec());
        a.set("o", "g", b"2".to_vec());
        let saved = a.drain_pending();
        let mut b = Replica::new("dev");
        b.requeue(saved.clone());
        b.requeue(saved.clone());
        assert_eq!(b.pending(), &saved[..]);
    }

    #[test]
    fn forget_drops_the_view_and_the_queue_but_keeps_the_clock() {
        let mut a = Replica::new("dev");
        let first = a.set("o", "f", b"1".to_vec());
        a.forget();
        assert_eq!(a.get("o", "f"), None);
        assert!(a.snapshot().is_empty());
        assert!(!a.has_pending());
        // A later edit never reuses a version this replica has made.
        assert!(a.set("o", "f", b"2".to_vec()).version > first.version);
    }

    #[test]
    fn an_observed_clock_is_never_reused() {
        let mut a = Replica::new("dev");
        assert_eq!(a.lamport(), 0);
        a.observe(41);
        a.observe(7); // never lowers it
        assert_eq!(a.lamport(), 41);
        assert_eq!(a.set("o", "f", b"1".to_vec()).version.lamport, 42);
    }

    #[test]
    fn concurrent_distinct_fields_both_survive() {
        let mut a = Replica::new("a");
        let mut b = Replica::new("b");
        let oa = a.set("obj:1", "title", b"t".to_vec());
        let ob = b.set("obj:1", "body", b"y".to_vec());
        a.merge(&ob).unwrap();
        b.merge(&oa).unwrap();
        assert_eq!(a.get("obj:1", "title"), Some(&b"t"[..]));
        assert_eq!(a.get("obj:1", "body"), Some(&b"y"[..]));
        assert_eq!(a.snapshot(), b.snapshot());
    }
}
