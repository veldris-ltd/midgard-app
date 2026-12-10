//! Sync error type. Hand-rolled (no `thiserror`) to keep the crate dependency-free.

use std::fmt;

/// An error from the sync engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncError {
    /// An op referenced a replica id that does not match the expected shape.
    MalformedOp(String),
    /// A remote op's Lamport value is further ahead of the local clock than the
    /// replica accepts (or is `u64::MAX`): it would exhaust the clock. Refused; state
    /// and clock are unchanged. [FR-C-4] (AMN-CRY-033)
    ClockTooFarAhead {
        /// The op's Lamport value.
        got: u64,
        /// The highest value accepted at the local clock this op met.
        limit: u64,
    },
}

impl fmt::Display for SyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SyncError::MalformedOp(d) => write!(f, "malformed sync op: {d}"),
            SyncError::ClockTooFarAhead { got, limit } => write!(
                f,
                "sync op clock {got} is beyond the accepted limit {limit}: refused"
            ),
        }
    }
}

impl std::error::Error for SyncError {}
