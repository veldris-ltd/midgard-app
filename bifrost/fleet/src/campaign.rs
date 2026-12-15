//! Ringed rollouts the fleet manager drives, and the fleet's kill switch. [RF-B-2]
//! [RF-B-3]
//!
//! An operator starts a rollout of a channel to the version `channels.json` declares
//! for it ([`RolloutSpec`]). The installations on the channel that are not on that
//! version become the rollout's members, split into rings in id order: the sizes the
//! spec names (the canary first), then every remaining member as the broad ring.
//!
//! Agents pull their work. An installation in a ring the rollout has reached is handed
//! a [`Directive::Install`] of the target until it reports running it. At most the
//! spec's `max_in_flight` installations hold an unanswered install assignment at once
//! (0: no limit); an assignment stops counting once it is answered or has expired.
//! A ring is ready when every member checks in healthy on the target, and it is
//! promoted only once it has stayed ready for the spec's `soak` seconds: any member
//! that stops being healthy on the target restarts the soak. The rollout then moves to
//! the next ring, and is complete after the last. [`Fleet::waiting`] names what a
//! ring is waiting for. [AC-RF-B-3a] [AC-RF-B-3c] Any member that reports its install
//! rolled back or failed, or checks in unhealthy on the target, rolls the whole rollout
//! back: no further ring is reached, and every member of a reached ring is handed a
//! [`Directive::Revert`] to the version it ran when the rollout started, until it runs
//! it again. That is the orchestrator's health-gate-then-revert discipline
//! (`bifrost_rollout::Orchestrator::roll_out_live`), driven by live check-ins.
//!
//! The kill switch stops all of it at once. While it is engaged no installation is
//! handed anything, no ring advances and no rollout starts. Engaging it and clearing it
//! are both under dual control: one operator asks, with a reason, and a different
//! operator approves. A request lapses after [`REQUEST_TTL`] seconds unapproved, and a
//! request for the other action replaces it. [AC-RF-B-3d]
//!
//! Every function here is pure: the caller supplies who and when, and
//! [`crate::DurableFleet`] journals each change before it is made.

use std::collections::BTreeMap;

use bifrost_rollout::VersionId;

use crate::agent::{AgentReport, InstallResult, MAX_CHANNEL, MAX_VERSION};
use crate::Fleet;

/// The most rings a spec may name before the broad ring.
pub const MAX_RINGS: usize = 8;
/// The longest artefact name a spec may carry, in bytes.
pub const MAX_ARTEFACT: usize = 128;
/// The longest kill-switch reason, in bytes.
pub const MAX_REASON: usize = 256;
/// How long a kill-switch request waits for a second operator, in seconds.
pub const REQUEST_TTL: u64 = 3600;
/// The longest soak a spec may ask for: 30 days, in seconds.
pub const MAX_SOAK: u64 = 30 * 86_400;

/// What an operator asks for when starting a rollout: the payload of the fleet
/// server's `StartRollout` method.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RolloutSpec {
    /// The channel to roll out.
    pub channel: String,
    /// The version to roll it to: the one `channels.json` declares for it.
    pub version: VersionId,
    /// The release artefact's file name, as the agents' artefact source holds it.
    pub artefact: String,
    /// The SHA-256 of the artefact's bytes.
    pub sha256: [u8; 32],
    /// Ring sizes before the broad ring, canary first. Each is at least 1.
    pub rings: Vec<u32>,
    /// How long each ring must stay healthy on the target before the next is
    /// reached, in seconds. [AC-RF-B-3a]
    pub soak: u64,
    /// The most installations that may hold an unanswered install assignment at
    /// once; 0 is no limit. [AC-RF-B-3c]
    pub max_in_flight: u32,
}

impl RolloutSpec {
    /// Canonical bytes (length-prefixed, no serde).
    pub fn encode(&self) -> Vec<u8> {
        let mut o = Vec::new();
        put_str(&mut o, &self.channel);
        put_str(&mut o, &self.version.0);
        put_str(&mut o, &self.artefact);
        o.extend_from_slice(&self.sha256);
        o.push(self.rings.len() as u8);
        for r in &self.rings {
            o.extend_from_slice(&r.to_le_bytes());
        }
        o.extend_from_slice(&self.soak.to_le_bytes());
        o.extend_from_slice(&self.max_in_flight.to_le_bytes());
        o
    }

    /// Decode a spec. Fails closed on truncation, trailing bytes, a field out of
    /// bounds, a version or artefact name that is not a plain file name, more than
    /// [`MAX_RINGS`] rings or a ring of size 0.
    pub fn decode(b: &[u8]) -> Result<Self, &'static str> {
        let mut r = Reader { b, p: 0 };
        let channel = r.string(MAX_CHANNEL)?;
        let version = VersionId(r.string(MAX_VERSION)?);
        if !plain_file_name(&version.0) {
            return Err("rollout spec: the version is not a plain name");
        }
        let artefact = r.string(MAX_ARTEFACT)?;
        if !plain_file_name(&artefact) {
            return Err("rollout spec: the artefact is not a plain file name");
        }
        let sha256: [u8; 32] = r
            .take(32)?
            .try_into()
            .map_err(|_| "rollout spec: truncated")?;
        let n = r.take(1)?[0] as usize;
        if n > MAX_RINGS {
            return Err("rollout spec: too many rings");
        }
        let mut rings = Vec::with_capacity(n);
        for _ in 0..n {
            let size = u32::from_le_bytes(
                r.take(4)?
                    .try_into()
                    .map_err(|_| "rollout spec: truncated")?,
            );
            if size == 0 {
                return Err("rollout spec: a ring of size 0");
            }
            rings.push(size);
        }
        let soak = u64::from_le_bytes(
            r.take(8)?
                .try_into()
                .map_err(|_| "rollout spec: truncated")?,
        );
        if soak > MAX_SOAK {
            return Err("rollout spec: soak longer than 30 days");
        }
        let max_in_flight = u32::from_le_bytes(
            r.take(4)?
                .try_into()
                .map_err(|_| "rollout spec: truncated")?,
        );
        if r.p != b.len() {
            return Err("rollout spec: trailing bytes");
        }
        Ok(Self {
            channel,
            version,
            artefact,
            sha256,
            rings,
            soak,
            max_in_flight,
        })
    }
}

/// Whether `name` is a file name and nothing more: no separator, no `..`, no
/// control character, not empty, not hidden.
pub fn plain_file_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
}

/// What an installation is told to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Directive {
    /// Install the release `version` from the artefact named `artefact`, whose bytes
    /// hash to `sha256`, and switch to it.
    Install {
        /// The release.
        version: VersionId,
        /// Its artefact's file name.
        artefact: String,
        /// The SHA-256 of the artefact's bytes.
        sha256: [u8; 32],
    },
    /// Switch back to the release `version`, which the host already holds.
    Revert {
        /// The release to switch back to.
        version: VersionId,
    },
}

impl Directive {
    /// The version the directive leaves the installation on.
    pub fn version(&self) -> &VersionId {
        match self {
            Self::Install { version, .. } | Self::Revert { version } => version,
        }
    }
}

/// A rollout's state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RolloutState {
    /// Rings are being worked through.
    Active,
    /// Every ring reached the target and is healthy.
    Completed,
    /// A member failed; every reached ring is being reverted.
    RolledBack {
        /// The installation whose failure rolled it back.
        install: String,
        /// What it reported.
        reason: String,
    },
}

impl RolloutState {
    /// The state's name, as the fleet status shows it.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Completed => "completed",
            Self::RolledBack { .. } => "rolled-back",
        }
    }
}

/// A member of a rollout: an installation and the version it ran when the rollout
/// started, which a rollback returns it to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    /// The installation.
    pub install_id: String,
    /// The version it ran at the start.
    pub from: VersionId,
}

/// A rollout the fleet manager is driving.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rollout {
    /// Its id, unique in this fleet.
    pub id: u64,
    /// The channel.
    pub channel: String,
    /// The target version.
    pub version: VersionId,
    /// The target's artefact file name.
    pub artefact: String,
    /// The SHA-256 of the target artefact's bytes.
    pub sha256: [u8; 32],
    /// The members, ring by ring, canary first.
    pub rings: Vec<Vec<Member>>,
    /// The ring reached: every ring up to and including it has been handed the target.
    pub ring: usize,
    /// How long each ring soaks before the next is reached, in seconds.
    pub soak: u64,
    /// The most install assignments unanswered at once; 0 is no limit.
    pub max_in_flight: u32,
    /// Since when the reached ring has been ready (every member healthy on the
    /// target), if it is.
    pub ready_since: Option<u64>,
    /// Where it stands.
    pub state: RolloutState,
    /// The operator who started it.
    pub started_by: String,
    /// When it started (the manager's clock).
    pub started_at: u64,
}

impl Rollout {
    /// The ring index of `install_id` in this rollout, if it is a member.
    pub fn ring_of(&self, install_id: &str) -> Option<(usize, &Member)> {
        self.rings.iter().enumerate().find_map(|(i, ring)| {
            ring.iter()
                .find(|m| m.install_id == install_id)
                .map(|m| (i, m))
        })
    }
}

/// Who engaged the kill switch, who approved it, when and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Engaged {
    /// The operator who asked.
    pub by: String,
    /// The second operator, who approved.
    pub approved_by: String,
    /// When it was approved (the manager's clock).
    pub at: u64,
    /// Why.
    pub reason: String,
}

/// A kill-switch action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchAction {
    /// Engage the switch.
    Engage,
    /// Clear it.
    Clear,
}

impl SwitchAction {
    /// The action's name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Engage => "engage",
            Self::Clear => "clear",
        }
    }
}

/// A kill-switch action one operator asked for, awaiting a second.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchRequest {
    /// The action.
    pub action: SwitchAction,
    /// The operator who asked.
    pub by: String,
    /// When (the manager's clock).
    pub at: u64,
    /// Why.
    pub reason: String,
}

/// The fleet's kill switch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KillSwitch {
    /// Set while the switch is engaged.
    pub engaged: Option<Engaged>,
    /// An action awaiting a second operator.
    pub request: Option<SwitchRequest>,
}

/// An assignment handed out and not yet answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pending {
    /// The assignment's sequence number.
    pub seq: u64,
    /// The rollout it serves.
    pub rollout: u64,
    /// Until when it is valid: after that it no longer counts as in flight.
    pub expires: u64,
    /// Whether it is an install (a revert does not count against the limit).
    pub install: bool,
}

/// The fleet's rollout control: rollouts, the kill switch, and each installation's
/// assignment sequence.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Control {
    /// Every rollout, by id.
    pub rollouts: BTreeMap<u64, Rollout>,
    /// The id the next rollout takes.
    pub next_id: u64,
    /// The kill switch.
    pub kill: KillSwitch,
    /// The last sequence number issued to each installation. Assignments to one
    /// installation carry strictly increasing numbers, and its agent acts only on a
    /// number above the last it acted on.
    pub issued: BTreeMap<String, u64>,
    /// The assignment each installation was last handed, until it reports on it.
    pub pending: BTreeMap<String, Pending>,
}

/// Why a rollout or kill-switch action was refused. Nothing changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlError {
    /// The kill switch is engaged.
    Halted,
    /// The channel is not declared.
    UnknownChannel(String),
    /// The spec's version is not the one `channels.json` declares for the channel.
    NotDesired {
        /// The declared version.
        desired: VersionId,
    },
    /// The channel already has an active rollout.
    AlreadyRolling(u64),
    /// Every installation on the channel already runs the version.
    NothingToDo,
    /// The kill switch is already engaged.
    AlreadyEngaged,
    /// The kill switch is not engaged.
    NotEngaged,
    /// The operator who asked for a kill-switch action cannot also approve it.
    SameOperator,
}

impl std::fmt::Display for ControlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Halted => write!(f, "the kill switch is engaged"),
            Self::UnknownChannel(c) => write!(f, "channel \"{c}\" is not configured"),
            Self::NotDesired { desired } => write!(
                f,
                "the channel's declared version is {}; declare the new one in channels.json first",
                desired.0
            ),
            Self::AlreadyRolling(id) => write!(f, "rollout {id} is already active on the channel"),
            Self::NothingToDo => write!(f, "every installation on the channel runs that version"),
            Self::AlreadyEngaged => write!(f, "the kill switch is already engaged"),
            Self::NotEngaged => write!(f, "the kill switch is not engaged"),
            Self::SameOperator => write!(
                f,
                "a different operator must approve this kill-switch action"
            ),
        }
    }
}
impl std::error::Error for ControlError {}

/// What a kill-switch request did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitchOutcome {
    /// Recorded; a different operator must now approve.
    Requested,
    /// Approved by a second operator: done.
    Done {
        /// Who asked.
        requested_by: String,
    },
}

impl Fleet {
    /// The rollout control state.
    pub fn control(&self) -> &Control {
        &self.control
    }

    /// The control state after starting `spec` as `by` at `now`, or why it cannot
    /// start. Changes nothing.
    pub fn plan_rollout(
        &self,
        spec: &RolloutSpec,
        by: &str,
        now: u64,
    ) -> Result<Control, ControlError> {
        let control = &self.control;
        if control.kill.engaged.is_some() {
            return Err(ControlError::Halted);
        }
        let desired = self
            .channel_desired(&spec.channel)
            .ok_or_else(|| ControlError::UnknownChannel(spec.channel.clone()))?;
        if desired != &spec.version {
            return Err(ControlError::NotDesired {
                desired: desired.clone(),
            });
        }
        if let Some(r) = control
            .rollouts
            .values()
            .find(|r| r.channel == spec.channel && r.state == RolloutState::Active)
        {
            return Err(ControlError::AlreadyRolling(r.id));
        }
        let mut members: Vec<Member> = self
            .installations()
            .filter(|i| i.channel == spec.channel && i.version != spec.version)
            .map(|i| Member {
                install_id: i.id.clone(),
                from: i.version.clone(),
            })
            .collect();
        if members.is_empty() {
            return Err(ControlError::NothingToDo);
        }
        let mut rings = Vec::new();
        for &size in &spec.rings {
            if members.is_empty() {
                break;
            }
            let take = (size as usize).min(members.len());
            rings.push(members.drain(..take).collect::<Vec<_>>());
        }
        if !members.is_empty() {
            rings.push(members);
        }
        let mut next = control.clone();
        let id = next.next_id;
        next.next_id += 1;
        next.rollouts.insert(
            id,
            Rollout {
                id,
                channel: spec.channel.clone(),
                version: spec.version.clone(),
                artefact: spec.artefact.clone(),
                sha256: spec.sha256,
                rings,
                ring: 0,
                soak: spec.soak,
                max_in_flight: spec.max_in_flight,
                ready_since: None,
                state: RolloutState::Active,
                started_by: by.to_string(),
                started_at: now,
            },
        );
        Ok(next)
    }

    /// The control state after `by` asks at `now` for the kill-switch `action`, with
    /// `reason`, and what that did. The first operator's request is recorded; the same
    /// request from a different operator, within [`REQUEST_TTL`], carries it out. A
    /// lapsed request, or one for the other action, is replaced. [AC-RF-B-3d]
    pub fn plan_switch(
        &self,
        action: SwitchAction,
        by: &str,
        reason: &str,
        now: u64,
    ) -> Result<(Control, SwitchOutcome), ControlError> {
        let kill = &self.control.kill;
        match (action, &kill.engaged) {
            (SwitchAction::Engage, Some(_)) => return Err(ControlError::AlreadyEngaged),
            (SwitchAction::Clear, None) => return Err(ControlError::NotEngaged),
            _ => {}
        }
        let mut next = self.control.clone();
        let standing = kill
            .request
            .as_ref()
            .filter(|r| r.action == action && now.saturating_sub(r.at) <= REQUEST_TTL);
        match standing {
            None => {
                next.kill.request = Some(SwitchRequest {
                    action,
                    by: by.to_string(),
                    at: now,
                    reason: reason.to_string(),
                });
                Ok((next, SwitchOutcome::Requested))
            }
            Some(r) if r.by == by => Err(ControlError::SameOperator),
            Some(r) => {
                let requested_by = r.by.clone();
                next.kill.request = None;
                match action {
                    SwitchAction::Engage => {
                        next.kill.engaged = Some(Engaged {
                            by: r.by.clone(),
                            approved_by: by.to_string(),
                            at: now,
                            reason: r.reason.clone(),
                        });
                    }
                    SwitchAction::Clear => {
                        next.kill.engaged = None;
                        // Rings may have finished soaking while it was engaged.
                        advance_all(self, &mut next, now);
                    }
                }
                Ok((next, SwitchOutcome::Done { requested_by }))
            }
        }
    }

    /// What `install_id` should be told to do at `now`, and the rollout it serves;
    /// `None` while the kill switch is engaged, when there is nothing for it, or when
    /// its install would put more than the rollout's `max_in_flight` in flight.
    pub fn directive_for(&self, install_id: &str, now: u64) -> Option<(u64, Directive)> {
        if self.control.kill.engaged.is_some() {
            return None;
        }
        let running = &self.installs.get(install_id)?.version;
        // The newest rollout the installation is a member of decides.
        let rollout = self
            .control
            .rollouts
            .values()
            .rev()
            .find(|r| r.ring_of(install_id).is_some())?;
        let (ring, member) = rollout.ring_of(install_id)?;
        if ring > rollout.ring {
            return None;
        }
        match &rollout.state {
            RolloutState::Active if running != &rollout.version => {
                if rollout.max_in_flight > 0 {
                    let others = self.in_flight(rollout.id, now, Some(install_id));
                    if others >= rollout.max_in_flight as usize {
                        return None;
                    }
                }
                Some((
                    rollout.id,
                    Directive::Install {
                        version: rollout.version.clone(),
                        artefact: rollout.artefact.clone(),
                        sha256: rollout.sha256,
                    },
                ))
            }
            RolloutState::RolledBack { .. } if running != &member.from => Some((
                rollout.id,
                Directive::Revert {
                    version: member.from.clone(),
                },
            )),
            _ => None,
        }
    }

    /// How many installations hold an unanswered, unexpired install assignment for
    /// `rollout` at `now`, not counting `except`. [AC-RF-B-3c]
    pub fn in_flight(&self, rollout: u64, now: u64, except: Option<&str>) -> usize {
        self.control
            .pending
            .iter()
            .filter(|(id, p)| {
                p.rollout == rollout && p.install && now < p.expires && Some(id.as_str()) != except
            })
            .count()
    }

    /// The control state after handing `install_id` an assignment for `rollout`, valid
    /// until `expires`: its next sequence number, recorded as issued and pending.
    /// Returns that number.
    pub fn plan_issue(
        &self,
        install_id: &str,
        rollout: u64,
        install: bool,
        expires: u64,
    ) -> (Control, u64) {
        let mut next = self.control.clone();
        let seq = next.issued.get(install_id).copied().unwrap_or(0) + 1;
        next.issued.insert(install_id.to_string(), seq);
        next.pending.insert(
            install_id.to_string(),
            Pending {
                seq,
                rollout,
                expires,
                install,
            },
        );
        (next, seq)
    }

    /// The control state after promoting every ring that has soaked by `now`, if that
    /// changes anything. Nothing moves while the kill switch is engaged.
    pub fn plan_advance(&self, now: u64) -> Option<Control> {
        if self.control.kill.engaged.is_some() {
            return None;
        }
        let mut next = self.control.clone();
        advance_all(self, &mut next, now);
        (next != self.control).then_some(next)
    }

    /// What an active rollout's reached ring is waiting for at `now`, named: the
    /// members not yet healthy on the target, or the soak time left. `None` when the
    /// rollout is not active. [AC-RF-B-3a]
    pub fn waiting(&self, rollout: &Rollout, now: u64) -> Option<String> {
        if rollout.state != RolloutState::Active {
            return None;
        }
        if self.control.kill.engaged.is_some() {
            return Some("the kill switch is engaged".into());
        }
        let ring = &rollout.rings[rollout.ring];
        let not_ready: Vec<&str> = ring
            .iter()
            .filter(|m| !self.healthy_on(&m.install_id, &rollout.version))
            .map(|m| m.install_id.as_str())
            .collect();
        if !not_ready.is_empty() {
            return Some(format!(
                "ring {}: not yet healthy on {}: {}",
                rollout.ring,
                rollout.version.0,
                not_ready.join(", ")
            ));
        }
        let silent: Vec<&str> = ring
            .iter()
            .filter(|m| !self.ready(&m.install_id, &rollout.version, now))
            .map(|m| m.install_id.as_str())
            .collect();
        if !silent.is_empty() {
            return Some(format!(
                "ring {}: not checked in for over {} s: {}",
                rollout.ring,
                self.fresh_within(),
                silent.join(", ")
            ));
        }
        let since = rollout.ready_since.unwrap_or(now);
        let left = (since + rollout.soak).saturating_sub(now);
        Some(format!("ring {}: soaking, {left} s left", rollout.ring))
    }

    /// Whether `install_id` last reported itself healthy on `version`, however long ago.
    fn healthy_on(&self, install_id: &str, version: &VersionId) -> bool {
        self.checkin(install_id)
            .is_some_and(|c| &c.version == version && c.healthy)
    }

    /// Whether `install_id` counts towards its ring's soak at `now`: healthy on
    /// `version` in a check-in no older than [`Fleet::fresh_within`]. A member that
    /// reported healthy once and then fell silent is not ready, so its ring's soak
    /// stops and the next ring is not reached. [AC-RF-B-3a]
    fn ready(&self, install_id: &str, version: &VersionId, now: u64) -> bool {
        self.checkin(install_id).is_some_and(|c| {
            &c.version == version
                && c.healthy
                && now.saturating_sub(c.last_seen) <= self.fresh_within()
        })
    }

    /// The control state after `report` was recorded at `now`, if it changes anything:
    /// a pending assignment answered, a rollout rolled back, a ring's soak started or
    /// restarted, a ring advanced or a rollout completed. Call it after the check-in is
    /// recorded, so it sees the reported version.
    pub fn plan_observe(&self, report: &AgentReport, now: u64) -> Option<Control> {
        let mut next = self.control.clone();
        let id = &report.install_id;

        // An answer to the assignment it was last handed.
        let mut failure: Option<(u64, String)> = None;
        if let (Some(outcome), Some(pending)) = (report.outcome, next.pending.get(id).copied()) {
            if outcome.seq == pending.seq {
                next.pending.remove(id);
                if outcome.result != InstallResult::Installed {
                    failure = Some((
                        pending.rollout,
                        format!("assignment {} {}", outcome.seq, outcome.result.name()),
                    ));
                }
            }
        }
        // Unhealthy on the target of an active rollout it was handed.
        if failure.is_none() && !report.healthy {
            if let Some(r) = next.rollouts.values().rev().find(|r| {
                r.state == RolloutState::Active
                    && r.version == report.version
                    && r.ring_of(id).is_some_and(|(ring, _)| ring <= r.ring)
            }) {
                failure = Some((r.id, "unhealthy on the target".to_string()));
            }
        }
        if let Some((rollout, reason)) = failure {
            if let Some(r) = next.rollouts.get_mut(&rollout) {
                if r.state == RolloutState::Active {
                    r.state = RolloutState::RolledBack {
                        install: id.clone(),
                        reason,
                    };
                }
            }
        }
        if next.kill.engaged.is_none() {
            advance_all(self, &mut next, now);
        }
        (next != self.control).then_some(next)
    }

    /// Replace the control state: what the journal replays.
    pub(crate) fn set_control(&mut self, control: Control) {
        self.control = control;
    }
}

/// Advance every active rollout past each ring whose members all run the target, last
/// checked in healthy within the fleet's freshness window, and have done so for the
/// rollout's soak; complete it after its last ring. A ring that is ready starts its
/// soak at `now`; one that is not loses it.
fn advance_all(fleet: &Fleet, control: &mut Control, now: u64) {
    for r in control.rollouts.values_mut() {
        while r.state == RolloutState::Active {
            let ready = r.rings[r.ring]
                .iter()
                .all(|m| fleet.ready(&m.install_id, &r.version, now));
            if !ready {
                r.ready_since = None;
                break;
            }
            let since = *r.ready_since.get_or_insert(now);
            if now < since.saturating_add(r.soak) {
                break;
            }
            r.ready_since = None;
            if r.ring + 1 == r.rings.len() {
                r.state = RolloutState::Completed;
            } else {
                r.ring += 1;
            }
        }
    }
}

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
            .ok_or("rollout spec: truncated")?;
        let s = &self.b[self.p..e];
        self.p = e;
        Ok(s)
    }
    fn string(&mut self, max: usize) -> Result<String, &'static str> {
        let b = self.take(4)?;
        let n = u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize;
        if n > max {
            return Err("rollout spec: field too long");
        }
        if n == 0 {
            return Err("rollout spec: empty field");
        }
        let s =
            String::from_utf8(self.take(n)?.to_vec()).map_err(|_| "rollout spec: invalid utf8")?;
        if s.chars().any(char::is_control) {
            return Err("rollout spec: field has control characters");
        }
        Ok(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spec_round_trips_and_is_bounded() {
        let spec = RolloutSpec {
            channel: "stable".into(),
            version: VersionId::new("1.6.0"),
            artefact: "midgard-1.6.0.tar".into(),
            sha256: [7; 32],
            rings: vec![1, 5],
            soak: 600,
            max_in_flight: 2,
        };
        assert_eq!(RolloutSpec::decode(&spec.encode()).unwrap(), spec);
        for artefact in ["../etc/passwd", "a/b", ".hidden", ""] {
            let bad = RolloutSpec {
                artefact: artefact.into(),
                ..spec.clone()
            };
            assert!(RolloutSpec::decode(&bad.encode()).is_err(), "{artefact}");
        }
        let zero = RolloutSpec {
            rings: vec![0],
            ..spec.clone()
        };
        assert!(RolloutSpec::decode(&zero.encode()).is_err());
        let many = RolloutSpec {
            rings: vec![1; MAX_RINGS + 1],
            ..spec.clone()
        };
        assert!(RolloutSpec::decode(&many.encode()).is_err());
        let long = RolloutSpec {
            soak: MAX_SOAK + 1,
            ..spec
        };
        assert!(RolloutSpec::decode(&long.encode()).is_err());
    }
}
