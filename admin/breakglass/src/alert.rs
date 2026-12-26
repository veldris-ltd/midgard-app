//! Real-time break-glass alerting. The sink is a trait: a deployment uses the sealed
//! [`AlertStore`], which keeps every alert until a person acknowledges it and after,
//! while tests may use a deterministic recorder. Neither touches a network.
//! `[FR-AD-8]` `[AC-AD-12]` `[RF-CA-11]`

use audit_writer::{SealedJournal, Sealer};

use crate::durable::{put_str, R};
use crate::error::BreakGlassError;

/// The kind of break-glass alert.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertKind {
    /// Emergency elevation was granted (raised immediately). `[FR-AD-8]`
    Granted,
    /// A grant reached its time-box and expired without a post-hoc review yet.
    ExpiredUnreviewed,
    /// The post-hoc review was recorded. `[RF-CA-11]`
    Reviewed,
}

/// A break-glass alert delivered to security officers in real time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreakGlassAlert {
    /// When it happened (Unix seconds).
    pub at: u64,
    /// What happened.
    pub kind: AlertKind,
    /// The grant id.
    pub grant_id: String,
    /// The elevated principal.
    pub principal: String,
    /// Human-readable detail.
    pub detail: String,
}

/// A sink that receives break-glass alerts as they happen.
pub trait Alerter {
    /// Record an alert where security officers read it. An error refuses the grant it
    /// announces, so it must mean the alert was not recorded. Must not block on
    /// anything external. [RF-CA-11]
    fn alert(&mut self, alert: BreakGlassAlert) -> Result<(), BreakGlassError>;
}

/// A deterministic in-memory alerter (tests / dev): records alerts in order.
#[derive(Debug, Default)]
pub struct RecordingAlerter {
    alerts: Vec<BreakGlassAlert>,
}

impl RecordingAlerter {
    /// A new empty recorder.
    pub fn new() -> Self {
        Self { alerts: Vec::new() }
    }

    /// The alerts raised so far, in order.
    pub fn alerts(&self) -> &[BreakGlassAlert] {
        &self.alerts
    }

    /// How many alerts of a given kind have been raised.
    pub fn count(&self, kind: AlertKind) -> usize {
        self.alerts.iter().filter(|a| a.kind == kind).count()
    }
}

impl Alerter for RecordingAlerter {
    fn alert(&mut self, alert: BreakGlassAlert) -> Result<(), BreakGlassError> {
        self.alerts.push(alert);
        Ok(())
    }
}

// ---- the sealed alert store ------------------------------------------------

const DOMAIN: &[u8] = b"midgard-admin-breakglass-alerts-v1";
const OP_RAISED: u8 = 0;
const OP_ACKNOWLEDGED: u8 = 1;

/// Who acknowledged an alert, and when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Acknowledgement {
    /// The administrator.
    pub by: String,
    /// When (Unix seconds).
    pub at: u64,
}

/// An alert as it is kept: never deleted, only acknowledged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredAlert {
    /// Its id, `alert-<n>`, counting from 1 in the order raised.
    pub id: String,
    /// The alert.
    pub alert: BreakGlassAlert,
    /// Its acknowledgement, once a person has seen it.
    pub acknowledged: Option<Acknowledgement>,
}

/// Break-glass alerts in a [`SealedJournal`]: sealed and `fsync`ed before the grant
/// they announce is opened, and replayed on boot, so an alert nobody has acknowledged
/// is still waiting after a restart. Nothing removes one. [RF-CA-11] [FR-AD-8]
pub struct AlertStore {
    journal: SealedJournal,
    alerts: Vec<StoredAlert>,
}

impl AlertStore {
    /// Open (creating if absent) the store at `path`, replaying it. A malformed
    /// record fails the open.
    pub fn open(
        path: impl AsRef<std::path::Path>,
        sealer: Box<dyn Sealer>,
    ) -> Result<Self, BreakGlassError> {
        let (journal, records) = SealedJournal::open(path, sealer, DOMAIN)
            .map_err(|e| BreakGlassError::Io(e.to_string()))?;
        let mut alerts: Vec<StoredAlert> = Vec::new();
        for record in &records {
            let mut r = R { b: record, p: 0 };
            match r.u8()? {
                OP_RAISED => {
                    let alert = BreakGlassAlert {
                        at: r.u64()?,
                        kind: match r.u8()? {
                            0 => AlertKind::Granted,
                            1 => AlertKind::ExpiredUnreviewed,
                            2 => AlertKind::Reviewed,
                            _ => return Err(malformed()),
                        },
                        grant_id: r.s()?,
                        principal: r.s()?,
                        detail: r.s()?,
                    };
                    alerts.push(StoredAlert {
                        id: alert_id(alerts.len()),
                        alert,
                        acknowledged: None,
                    });
                }
                OP_ACKNOWLEDGED => {
                    let id = r.s()?;
                    let by = r.s()?;
                    let at = r.u64()?;
                    alerts
                        .iter_mut()
                        .find(|a| a.id == id)
                        .ok_or_else(malformed)?
                        .acknowledged = Some(Acknowledgement { by, at });
                }
                _ => return Err(malformed()),
            }
            if r.p != record.len() {
                return Err(malformed());
            }
        }
        Ok(Self { journal, alerts })
    }

    /// Every alert, oldest first, acknowledged ones included.
    pub fn alerts(&self) -> &[StoredAlert] {
        &self.alerts
    }

    /// Record that `by` has seen alert `id`. The first acknowledgement stands: a
    /// second is refused. [RF-CA-11]
    pub fn acknowledge(
        &mut self,
        id: &str,
        by: &str,
        now: u64,
    ) -> Result<&StoredAlert, BreakGlassError> {
        let i = self
            .alerts
            .iter()
            .position(|a| a.id == id)
            .ok_or_else(|| BreakGlassError::UnknownAlert(id.to_string()))?;
        if self.alerts[i].acknowledged.is_some() {
            return Err(BreakGlassError::AlreadyAcknowledged(id.to_string()));
        }
        let mut o = vec![OP_ACKNOWLEDGED];
        put_str(&mut o, id);
        put_str(&mut o, by);
        o.extend_from_slice(&now.to_le_bytes());
        self.journal
            .append(&o)
            .map_err(|e| BreakGlassError::Io(e.to_string()))?;
        self.alerts[i].acknowledged = Some(Acknowledgement {
            by: by.to_string(),
            at: now,
        });
        Ok(&self.alerts[i])
    }
}

impl Alerter for AlertStore {
    fn alert(&mut self, alert: BreakGlassAlert) -> Result<(), BreakGlassError> {
        let mut o = vec![OP_RAISED];
        o.extend_from_slice(&alert.at.to_le_bytes());
        o.push(match alert.kind {
            AlertKind::Granted => 0,
            AlertKind::ExpiredUnreviewed => 1,
            AlertKind::Reviewed => 2,
        });
        put_str(&mut o, &alert.grant_id);
        put_str(&mut o, &alert.principal);
        put_str(&mut o, &alert.detail);
        self.journal
            .append(&o)
            .map_err(|e| BreakGlassError::AlertNotRecorded(e.to_string()))?;
        self.alerts.push(StoredAlert {
            id: alert_id(self.alerts.len()),
            alert,
            acknowledged: None,
        });
        Ok(())
    }
}

fn alert_id(index: usize) -> String {
    format!("alert-{}", index + 1)
}

fn malformed() -> BreakGlassError {
    BreakGlassError::Io("a break-glass alert record is malformed".into())
}
