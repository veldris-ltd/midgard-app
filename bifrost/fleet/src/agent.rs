//! On-host fleet agents. An agent runs on each installation and periodically
//! **checks in** — reporting the version it is actually running and its health — to
//! the fleet manager over PQ-mTLS. The check-in payload is [`AgentReport`]; the
//! manager records it (last-seen stamped by its own clock) so fleet state reflects
//! live installed versions and can flag nodes that have gone silent. [FR-B-3]
//!
//! This module owns only the wire payload (encode/decode, no serde); the PQ-mTLS
//! session is established by the caller with `crypto/pq-mtls`, and the manager-side
//! bookkeeping lives on [`crate::Fleet`].
//!
//! Every string a report carries is bounded at the decoder: an install id of at most
//! [`MAX_INSTALL_ID`] bytes, a channel and a version of at most [`MAX_CHANNEL`] and
//! [`MAX_VERSION`], none empty and none with a control character. A report outside
//! those bounds fails to decode, with a fixed message. [VLD-ANB-MIDGARD-0042]

use bifrost_rollout::VersionId;

/// The longest install id a report may carry, in bytes.
pub const MAX_INSTALL_ID: usize = 128;
/// The longest channel name a report may carry, in bytes.
pub const MAX_CHANNEL: usize = 64;
/// The longest version a report may carry, in bytes.
pub const MAX_VERSION: usize = 64;

/// What an agent did with the last assignment it acted on. [RF-B-2]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallResult {
    /// The release was installed, switched to and passed its health check.
    Installed,
    /// The release was switched to, failed its health check, and the previous release
    /// was switched back.
    RolledBack,
    /// The release was refused or could not be staged; nothing was switched.
    Failed,
}

impl InstallResult {
    fn tag(self) -> u8 {
        match self {
            Self::Installed => 0,
            Self::RolledBack => 1,
            Self::Failed => 2,
        }
    }

    fn from_tag(t: u8) -> Result<Self, &'static str> {
        match t {
            0 => Ok(Self::Installed),
            1 => Ok(Self::RolledBack),
            2 => Ok(Self::Failed),
            _ => Err("agent report: unknown install result"),
        }
    }

    /// The result's name, as the fleet status and the audit trail show it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Installed => "installed",
            Self::RolledBack => "rolled-back",
            Self::Failed => "failed",
        }
    }
}

/// The outcome of the assignment with sequence number `seq`. [RF-B-2]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    /// The assignment's sequence number.
    pub seq: u64,
    /// What came of it.
    pub result: InstallResult,
}

/// One agent check-in: what an installation reports about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentReport {
    /// The reporting installation's id.
    pub install_id: String,
    /// The channel it follows.
    pub channel: String,
    /// The version it is actually running right now.
    pub version: VersionId,
    /// Whether the installation reports itself healthy.
    pub healthy: bool,
    /// The outcome of the last assignment the agent acted on, if any. A report from an
    /// agent built before assignments existed carries none. [RF-B-2]
    pub outcome: Option<Outcome>,
}

impl AgentReport {
    /// Build a report.
    pub fn new(
        install_id: impl Into<String>,
        channel: impl Into<String>,
        version: VersionId,
        healthy: bool,
    ) -> Self {
        Self {
            install_id: install_id.into(),
            channel: channel.into(),
            version,
            healthy,
            outcome: None,
        }
    }

    /// This report, carrying the outcome of an assignment. [RF-B-2]
    pub fn with_outcome(mut self, outcome: Outcome) -> Self {
        self.outcome = Some(outcome);
        self
    }

    /// Canonical bytes for the check-in message (length-prefixed, no serde). This is
    /// what the agent seals over the PQ-mTLS record layer.
    pub fn encode(&self) -> Vec<u8> {
        let mut o = Vec::new();
        put_str(&mut o, &self.install_id);
        put_str(&mut o, &self.channel);
        put_str(&mut o, &self.version.0);
        o.push(self.healthy as u8);
        if let Some(outcome) = self.outcome {
            o.push(OUTCOME_TAG);
            o.extend_from_slice(&outcome.seq.to_le_bytes());
            o.push(outcome.result.tag());
        }
        o
    }

    /// Decode a check-in message. Fails closed on truncation, trailing bytes, and a
    /// field that is too long, empty or holds a control character. An outcome is an
    /// optional tail, so a report from an earlier agent still decodes.
    pub fn decode(b: &[u8]) -> Result<Self, &'static str> {
        let mut r = Reader { b, p: 0 };
        let install_id = r.string(MAX_INSTALL_ID)?;
        let channel = r.string(MAX_CHANNEL)?;
        let version = VersionId(r.string(MAX_VERSION)?);
        let healthy = r.u8()? != 0;
        let outcome = if r.p == b.len() {
            None
        } else {
            if r.u8()? != OUTCOME_TAG {
                return Err("agent report: trailing bytes");
            }
            let seq = u64::from_le_bytes(
                r.take(8)?
                    .try_into()
                    .map_err(|_| "agent report: truncated")?,
            );
            Some(Outcome {
                seq,
                result: InstallResult::from_tag(r.u8()?)?,
            })
        };
        if r.p != b.len() {
            return Err("agent report: trailing bytes");
        }
        Ok(Self {
            install_id,
            channel,
            version,
            healthy,
            outcome,
        })
    }
}

/// The tag that opens a report's optional outcome tail.
const OUTCOME_TAG: u8 = 1;

fn put_str(o: &mut Vec<u8>, s: &str) {
    o.extend_from_slice(&(s.len() as u32).to_le_bytes());
    o.extend_from_slice(s.as_bytes());
}

struct Reader<'a> {
    b: &'a [u8],
    p: usize,
}
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], &'static str> {
        let e = self
            .p
            .checked_add(n)
            .filter(|&e| e <= self.b.len())
            .ok_or("agent report: truncated")?;
        let s = &self.b[self.p..e];
        self.p = e;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, &'static str> {
        Ok(self.take(1)?[0])
    }
    /// A length-prefixed string of at most `max` bytes, not empty and with no control
    /// character. The length is checked before anything is copied.
    fn string(&mut self, max: usize) -> Result<String, &'static str> {
        let b = self.take(4)?;
        let n = u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize;
        if n > max {
            return Err("agent report: field too long");
        }
        if n == 0 {
            return Err("agent report: empty field");
        }
        let s =
            String::from_utf8(self.take(n)?.to_vec()).map_err(|_| "agent report: invalid utf8")?;
        if s.chars().any(char::is_control) {
            return Err("agent report: field has control characters");
        }
        Ok(s)
    }
}

/// An operator's request to move an installation to another configured channel: the
/// payload of the fleet server's `SetChannel` method. The same length-prefixed
/// encoding and the same bounds as an [`AgentReport`]. [VLD-ANB-MIDGARD-0042]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelAssignment {
    /// The installation to move.
    pub install_id: String,
    /// The configured channel it is to follow.
    pub channel: String,
}

impl ChannelAssignment {
    /// Build an assignment.
    pub fn new(install_id: impl Into<String>, channel: impl Into<String>) -> Self {
        Self {
            install_id: install_id.into(),
            channel: channel.into(),
        }
    }

    /// Canonical bytes (length-prefixed, no serde).
    pub fn encode(&self) -> Vec<u8> {
        let mut o = Vec::new();
        put_str(&mut o, &self.install_id);
        put_str(&mut o, &self.channel);
        o
    }

    /// Decode an assignment, with the bounds of [`AgentReport::decode`].
    pub fn decode(b: &[u8]) -> Result<Self, &'static str> {
        let mut r = Reader { b, p: 0 };
        let install_id = r.string(MAX_INSTALL_ID)?;
        let channel = r.string(MAX_CHANNEL)?;
        if r.p != b.len() {
            return Err("agent report: trailing bytes");
        }
        Ok(Self {
            install_id,
            channel,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_round_trips() {
        let r = AgentReport::new("host-a", "stable", VersionId::new("1.4.0"), true);
        assert_eq!(AgentReport::decode(&r.encode()).unwrap(), r);
        assert!(AgentReport::decode(b"\x00").is_err());
    }

    #[test]
    fn a_report_carries_an_outcome_and_one_without_still_decodes() {
        // [RF-B-2]
        let plain = AgentReport::new("host-a", "stable", VersionId::new("1.4.0"), true);
        let with = plain.clone().with_outcome(Outcome {
            seq: 7,
            result: InstallResult::RolledBack,
        });
        assert_eq!(AgentReport::decode(&with.encode()).unwrap(), with);
        assert_eq!(AgentReport::decode(&plain.encode()).unwrap().outcome, None);
        let mut bad = with.encode();
        *bad.last_mut().unwrap() = 9;
        assert!(AgentReport::decode(&bad).is_err());
        let mut long = with.encode();
        long.push(0);
        assert!(AgentReport::decode(&long).is_err());
    }

    #[test]
    fn assignment_round_trips_within_the_bounds() {
        // [VLD-ANB-MIDGARD-0042]
        let a = ChannelAssignment::new("host-a", "canary");
        assert_eq!(ChannelAssignment::decode(&a.encode()).unwrap(), a);
        assert!(ChannelAssignment::decode(&ChannelAssignment::new("host-a", "").encode()).is_err());
        let long = "c".repeat(MAX_CHANNEL + 1);
        assert_eq!(
            ChannelAssignment::decode(&ChannelAssignment::new("host-a", long).encode()),
            Err("agent report: field too long")
        );
    }
}
