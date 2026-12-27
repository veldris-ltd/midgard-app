//! What the worker writes in its ledger about its runs: enough to show what each job
//! did, without one signed entry for every run that did nothing.
//!
//! Every sync is an entry. A run that found nothing to sync, or that failed, is an entry
//! the first time it happens; the same again is counted, and the count is written as one
//! entry a day ([`SUMMARY_AFTER`]), with the first and last time it happened. A sync
//! closes a failure: what was counted of it is written, and the next one is an entry at
//! once. Counts are also written when the worker is told to stop, so a restart keeps
//! them; a worker that is killed loses the counts since its last summary, which its log
//! still holds run by run. An entry is about 5 KB, never removed, and read back at every
//! start, so one per run filled a 128 MiB volume in a week. [AC-M-4] [FR-F-2]

use std::collections::BTreeMap;

use fabric::LedgerStore;
use governance::{AuditContext, Governance, GovernanceError, Outcome};

use crate::error_class;

/// Seconds between two summaries of a job's repeated runs.
pub const SUMMARY_AFTER: u64 = 86_400;
/// Kinds of run told apart for one job at a time. A kind past this is recorded and
/// counted as [`OTHER_FAILURES`], so varying failure text cannot fill the ledger.
pub const MAX_KINDS: usize = 16;
/// The class of the failures past [`MAX_KINDS`].
pub const OTHER_FAILURES: &str = "other failures";

/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunEnd<'a> {
    /// The gateway accepted the records of `version`.
    Synced { version: &'a str },
    /// There was nothing to sync: `outcome` says why (`unchanged`, `nothing new`).
    Quiet { outcome: &'a str, version: &'a str },
    /// The run failed, for a reason of this class.
    Failed { class: &'a str },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Quiet(String),
    Failed(String),
}

/// Runs of one kind counted since the last entry about them.
#[derive(Debug, Default)]
struct Repeats {
    count: u64,
    first: u64,
    last: u64,
}

struct Job {
    since: u64,
    kinds: BTreeMap<Kind, Repeats>,
}

/// The worker's record of its runs. See the [module docs](self).
pub struct RunAudit {
    service: String,
    jobs: BTreeMap<String, Job>,
}

impl RunAudit {
    /// A record for the runs of `service`, with nothing counted yet.
    pub fn new(service: &str) -> Self {
        Self {
            service: service.to_string(),
            jobs: BTreeMap::new(),
        }
    }

    /// Record that a run of `job` ended as `end` at `now`: as an entry, or in a count.
    /// An error means the ledger refused an entry that was due; a count it could not
    /// write is kept and tried again at the next run.
    pub fn record<L: LedgerStore>(
        &mut self,
        audit: &mut Governance<L>,
        job: &str,
        end: RunEnd<'_>,
        now: u64,
    ) -> Result<(), GovernanceError> {
        let service = self.service.as_str();
        let state = self.jobs.entry(job.to_string()).or_insert_with(|| Job {
            since: now,
            kinds: BTreeMap::new(),
        });
        // A clock set back starts a new period too, rather than a very long one.
        let due = now < state.since || now - state.since >= SUMMARY_AFTER;
        let summarised = if due {
            let written = summarise(audit, service, job, state, now, false);
            if written.is_ok() {
                state.since = now;
            }
            written
        } else {
            Ok(())
        };
        let recorded = match end {
            RunEnd::Synced { version } => {
                let closed = summarise(audit, service, job, state, now, true);
                let entry = ran(audit, service, job, version, "synced", now);
                closed.and(entry)
            }
            RunEnd::Quiet { outcome, version } => {
                state.count_or(Kind::Quiet(outcome.to_string()), now, |_| {
                    ran(audit, service, job, version, outcome, now)
                })
            }
            RunEnd::Failed { class } => {
                state.count_or(Kind::Failed(error_class(class)), now, |kind| {
                    let (Kind::Failed(class) | Kind::Quiet(class)) = kind;
                    crate::record_failed_run(audit, service, job, class, now).map(|_| ())
                })
            }
        };
        summarised.and(recorded)
    }

    /// Write every count now: the worker is stopping. Tries every job, and returns the
    /// first error.
    pub fn finish<L: LedgerStore>(
        &mut self,
        audit: &mut Governance<L>,
        now: u64,
    ) -> Result<(), GovernanceError> {
        let mut result = Ok(());
        for (job, state) in &mut self.jobs {
            result = result.and(summarise(audit, &self.service, job, state, now, false));
        }
        result
    }
}

impl Job {
    /// Count a run of `kind`, or record it with `entry` if it is the first.
    fn count_or(
        &mut self,
        mut kind: Kind,
        now: u64,
        entry: impl FnOnce(&Kind) -> Result<(), GovernanceError>,
    ) -> Result<(), GovernanceError> {
        if !self.kinds.contains_key(&kind)
            && self.kinds.len() >= MAX_KINDS
            && matches!(kind, Kind::Failed(_))
        {
            kind = Kind::Failed(OTHER_FAILURES.to_string());
        }
        if let Some(repeats) = self.kinds.get_mut(&kind) {
            if repeats.count == 0 {
                repeats.first = now;
            }
            repeats.count += 1;
            repeats.last = now;
            return Ok(());
        }
        // Known only once it is on the ledger: a refused entry is tried again.
        entry(&kind)?;
        self.kinds.insert(kind, Repeats::default());
        Ok(())
    }
}

/// Write the count of each of the job's kinds, or with `synced` only of its failures,
/// which a sync has closed. A closed failure is forgotten, and so is a kind that did not
/// repeat: its next run is an entry again.
fn summarise<L: LedgerStore>(
    audit: &mut Governance<L>,
    service: &str,
    job: &str,
    state: &mut Job,
    now: u64,
    synced: bool,
) -> Result<(), GovernanceError> {
    let kinds: Vec<Kind> = state
        .kinds
        .keys()
        .filter(|kind| !synced || matches!(kind, Kind::Failed(_)))
        .cloned()
        .collect();
    for kind in kinds {
        let Some(repeats) = state.kinds.get_mut(&kind) else {
            continue;
        };
        let repeated = repeats.count > 0;
        if repeated {
            let runs = format!(
                "{}-more-runs:{}-to-{}",
                repeats.count, repeats.first, repeats.last
            );
            match &kind {
                Kind::Quiet(outcome) => audit.record_event(
                    service,
                    "RUN forge job: repeats",
                    &format!("job:{job}:{outcome}:{runs}"),
                    now,
                )?,
                Kind::Failed(class) => audit.record_event_with(
                    service,
                    "RUN forge job failed: repeats",
                    &format!("job:{job}:{runs}"),
                    now,
                    AuditContext {
                        outcome: Outcome::Failed,
                        reason: Some(class.clone()),
                        ..AuditContext::default()
                    },
                )?,
            };
            *repeats = Repeats::default();
        }
        if synced || !repeated {
            state.kinds.remove(&kind);
        }
    }
    Ok(())
}

fn ran<L: LedgerStore>(
    audit: &mut Governance<L>,
    service: &str,
    job: &str,
    version: &str,
    outcome: &str,
    now: u64,
) -> Result<(), GovernanceError> {
    let short = version.get(..16).unwrap_or(version);
    audit
        .record_event(
            service,
            "RUN forge job",
            &format!("job:{job}:{short}:{outcome}"),
            now,
        )
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{governance_over, RefusingLedger};
    use fabric::InMemoryLedger;

    const T0: u64 = 1_800_000_000;
    const UNCHANGED: RunEnd<'static> = RunEnd::Quiet {
        outcome: "unchanged",
        version: "0123456789abcdef0123",
    };
    const SYNCED: RunEnd<'static> = RunEnd::Synced {
        version: "0123456789abcdef0123",
    };
    const REFUSED: RunEnd<'static> = RunEnd::Failed { class: "connect" };

    fn rows(audit: &Governance<InMemoryLedger>) -> Vec<String> {
        audit
            .audit_entries()
            .iter()
            .map(|e| format!("{} {}", e.record.action.0, e.record.resource.0))
            .collect()
    }

    /// The first unchanged run is an entry, a day of the same is one more, and the
    /// count and its times cover every run. [AC-M-4]
    #[test]
    fn a_day_of_unchanged_runs_is_one_counted_entry() {
        let mut audit = governance_over(InMemoryLedger::new());
        let mut runs = RunAudit::new("forge-worker");
        for i in 0..=2 * 2880 {
            let now = T0 + i * 30;
            runs.record(&mut audit, "aircraft", UNCHANGED, now).unwrap();
        }
        let (day, half) = (SUMMARY_AFTER, 30);
        assert_eq!(
            rows(&audit),
            [
                "RUN forge job job:aircraft:0123456789abcdef:unchanged".to_string(),
                format!(
                    "RUN forge job: repeats job:aircraft:unchanged:2879-more-runs:{}-to-{}",
                    T0 + half,
                    T0 + day - half
                ),
                format!(
                    "RUN forge job: repeats job:aircraft:unchanged:2880-more-runs:{}-to-{}",
                    T0 + day,
                    T0 + 2 * day - half
                ),
            ]
        );
    }

    /// No sync is ever only counted, however often one comes.
    #[test]
    fn every_sync_is_an_entry() {
        let mut audit = governance_over(InMemoryLedger::new());
        let mut runs = RunAudit::new("forge-worker");
        for i in 0..50 {
            runs.record(&mut audit, "aircraft", SYNCED, T0 + i).unwrap();
        }
        assert_eq!(audit.audit_entries().len(), 50);
    }

    /// An outage is its first failure and, once a sync ends it, how many followed; the
    /// next outage is an entry at once. Counting of unchanged runs goes on across it.
    /// [VLD-ANB-MIDGARD-0072]
    #[test]
    fn a_sync_closes_an_outage() {
        let mut audit = governance_over(InMemoryLedger::new());
        let mut runs = RunAudit::new("forge-worker");
        let steps = [
            UNCHANGED, UNCHANGED, REFUSED, REFUSED, REFUSED, SYNCED, REFUSED, SYNCED, UNCHANGED,
        ];
        for (i, end) in steps.into_iter().enumerate() {
            runs.record(&mut audit, "aircraft", end, T0 + i as u64)
                .unwrap();
        }
        let failed = &audit.audit_entries()[2].record;
        assert_eq!(failed.context.outcome, Outcome::Failed);
        assert_eq!(failed.context.reason.as_deref(), Some("connect"));
        assert_eq!(
            rows(&audit),
            [
                "RUN forge job job:aircraft:0123456789abcdef:unchanged".to_string(),
                "RUN forge job failed job:aircraft".to_string(),
                format!(
                    "RUN forge job failed: repeats job:aircraft:2-more-runs:{}-to-{}",
                    T0 + 3,
                    T0 + 4
                ),
                "RUN forge job job:aircraft:0123456789abcdef:synced".to_string(),
                "RUN forge job failed job:aircraft".to_string(),
                "RUN forge job job:aircraft:0123456789abcdef:synced".to_string(),
            ]
        );
        runs.finish(&mut audit, T0 + 9).unwrap();
        assert_eq!(
            rows(&audit)[6..],
            [format!(
                "RUN forge job: repeats job:aircraft:unchanged:2-more-runs:{}-to-{}",
                T0 + 1,
                T0 + 8
            )]
        );
        // Written once: stopping again has nothing to add.
        runs.finish(&mut audit, T0 + 9).unwrap();
        assert_eq!(audit.audit_entries().len(), 7);
    }

    /// Failure text that differs every time cannot put an entry on the ledger every
    /// time, and one job's kinds are not another's.
    #[test]
    fn varying_failures_are_bounded() {
        let mut audit = governance_over(InMemoryLedger::new());
        let mut runs = RunAudit::new("forge-worker");
        for i in 0..500u64 {
            let class = format!("odd {i}");
            let end = RunEnd::Failed { class: &class };
            runs.record(&mut audit, "aircraft", end, T0 + i).unwrap();
        }
        assert_eq!(audit.audit_entries().len(), MAX_KINDS + 1);
        let last = &audit.audit_entries()[MAX_KINDS].record;
        assert_eq!(last.context.reason.as_deref(), Some(OTHER_FAILURES));
        runs.record(&mut audit, "facilities", REFUSED, T0).unwrap();
        assert_eq!(audit.audit_entries().len(), MAX_KINDS + 2);
    }

    /// A ledger that refuses a due entry is reported every time, not only at first,
    /// and a count that could not be written is kept for the next try. [AC-M-4]
    #[test]
    fn a_refused_entry_is_reported_and_a_refused_count_kept() {
        let mut refusing = governance_over(RefusingLedger);
        let mut runs = RunAudit::new("forge-worker");
        for i in 0..3 {
            assert!(runs
                .record(&mut refusing, "aircraft", UNCHANGED, T0 + i)
                .is_err());
        }
        let mut audit = governance_over(InMemoryLedger::new());
        for i in 3..6 {
            runs.record(&mut audit, "aircraft", UNCHANGED, T0 + i)
                .unwrap();
        }
        assert!(runs.finish(&mut refusing, T0 + 6).is_err());
        runs.finish(&mut audit, T0 + 7).unwrap();
        assert_eq!(
            rows(&audit)[1],
            format!(
                "RUN forge job: repeats job:aircraft:unchanged:2-more-runs:{}-to-{}",
                T0 + 4,
                T0 + 5
            )
        );
    }
}
