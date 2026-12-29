//! What the Forge worker says of its jobs, for the Forge console: each job's source,
//! columns, mapping and schedule, and how its last run ended. [FR-F-2] [AC-M-4]
//!
//! The worker serves nothing; it already calls the gateway's mesh door to sync records,
//! and sends its report there too ([`REPORT_JOBS`]). A workload that policy lets
//! `SyncRecords` may report: it says what it syncs. The first report from a workload since
//! the gateway started is in the ledger; the ones that follow, one a minute, are not, and
//! a refused one always is.
//!
//! Reports are kept in memory, one a workload, with the time each arrived, so a console
//! can say how old it is; a gateway that has just started holds none until the worker's
//! next. `GET /api/v1/forge/jobs` answers with the jobs whose records the caller's
//! clearance would let them read: a job's marking is the marking of what it syncs.
//! [NFR-SEC-2]

use std::collections::BTreeMap;

use policy::{dominates, Clearance, Marking};
use service_runtime::marking::parse_marking;
use service_runtime::strict_json::{array, identifier, object, only_keys, text, unique};

use crate::json::{parse, Json};

/// The method a workload reports its jobs with.
pub const REPORT_JOBS: &str = "ReportJobs";
/// The one report version this build reads.
const REPORT_VERSION: i64 = 1;
/// The most a report may hold.
const MAX_REPORT_BYTES: usize = 1024 * 1024;
const MAX_JOBS: usize = 1_000;
/// The longest text in a report.
const MAX_TEXT: usize = 512;
/// The most workloads whose report is kept.
const MAX_WORKERS: usize = 16;

/// One workload's last report.
pub(crate) struct Report {
    at: u64,
    jobs: Vec<(Marking, Json)>,
}

/// The reports held, by the workload that sent each.
#[derive(Default)]
pub(crate) struct Reports(BTreeMap<String, Report>);

impl Reports {
    /// Whether any workload has reported since the gateway started.
    pub(crate) fn any(&self) -> bool {
        !self.0.is_empty()
    }

    /// Whether `worker` has reported since the gateway started.
    pub(crate) fn has(&self, worker: &str) -> bool {
        self.0.contains_key(worker)
    }

    /// Keep `report` as `worker`'s, unless too many others already have one.
    pub(crate) fn keep(&mut self, worker: &str, report: Report) -> Result<(), &'static str> {
        if !self.has(worker) && self.0.len() >= MAX_WORKERS {
            return Err("too many workloads report jobs here");
        }
        self.0.insert(worker.to_string(), report);
        Ok(())
    }

    /// The jobs `clearance` dominates, and when each workload last reported.
    pub(crate) fn to_json(&self, clearance: &Clearance, now: u64) -> Json {
        let seconds = |t: u64| Json::Int(i64::try_from(t).unwrap_or(i64::MAX));
        let workers = self
            .0
            .iter()
            .map(|(name, report)| {
                let jobs = report
                    .jobs
                    .iter()
                    .filter(|(marking, _)| dominates(clearance, marking))
                    .map(|(_, job)| job.clone())
                    .collect();
                Json::obj(vec![
                    ("name", Json::s(name)),
                    ("reportedAt", seconds(report.at)),
                    ("jobs", Json::Arr(jobs)),
                ])
            })
            .collect();
        Json::obj(vec![("now", seconds(now)), ("workers", Json::Arr(workers))])
    }
}

/// Read a report that arrived at `at`: `{"version": 1, "jobs": [...]}`, each job with its
/// `id` and `marking` (`BAND[:COMPARTMENT,...]`) and only the fields the worker is known
/// to send, no text longer than [`MAX_TEXT`] characters.
pub(crate) fn read(body: &[u8], at: u64) -> Result<Report, String> {
    if body.len() > MAX_REPORT_BYTES {
        return Err(format!("a report is at most {MAX_REPORT_BYTES} bytes"));
    }
    let doc = std::str::from_utf8(body)
        .map_err(|_| "the report is not UTF-8".to_string())
        .and_then(|t| parse(t).map_err(|e| format!("the report is not JSON: {e}")))?;
    only_keys(
        object(&doc, "the report")?,
        "the report",
        &["version", "jobs"],
    )?;
    if doc.get("version") != Some(&Json::Int(REPORT_VERSION)) {
        return Err("unsupported report version".into());
    }
    let items = array(&doc, "the report", "jobs")?;
    if items.len() > MAX_JOBS {
        return Err(format!("a report holds at most {MAX_JOBS} jobs"));
    }
    let mut jobs = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let at = format!("jobs[{i}]");
        only_keys(
            object(item, &at)?,
            &at,
            &[
                "id", "marking", "every", "due", "source", "columns", "object", "links", "last",
                "synced", "failures",
            ],
        )?;
        identifier(item, &at, "id")?;
        let marking =
            parse_marking(text(item, &at, "marking")?).map_err(|e| format!("{at}: {e}"))?;
        printable(item).map_err(|e| format!("{at}: {e}"))?;
        jobs.push((marking, item.clone()));
    }
    unique(jobs.iter().filter_map(|(_, j)| j.str_field("id")), "job id")?;
    Ok(Report { at, jobs })
}

/// Every text in `value` is short and has no control characters.
fn printable(value: &Json) -> Result<(), String> {
    let check = |s: &str| {
        if s.chars().count() > MAX_TEXT || s.chars().any(char::is_control) {
            return Err(format!(
                "text must be at most {MAX_TEXT} printable characters"
            ));
        }
        Ok(())
    };
    match value {
        Json::Str(s) => check(s),
        Json::Arr(items) => items.iter().try_for_each(printable),
        Json::Obj(fields) => fields.iter().try_for_each(|(name, value)| {
            check(name)?;
            printable(value)
        }),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use policy::{ClassificationLevel, Compartment};

    use super::*;

    fn job(id: &str, marking: &str) -> String {
        format!(r#"{{"id":"{id}","marking":"{marking}","every":60}}"#)
    }

    fn report(jobs: &[String]) -> String {
        format!(r#"{{"version":1,"jobs":[{}]}}"#, jobs.join(","))
    }

    #[test]
    fn a_reader_sees_only_the_jobs_their_clearance_dominates() {
        let sent = report(&[job("open", "open"), job("high", "restricted:OPS")]);
        let mut held = Reports::default();
        assert!(!held.any());
        held.keep("w", read(sent.as_bytes(), 7).unwrap()).unwrap();
        assert!(held.any() && held.has("w") && !held.has("x"));
        let seen = |level, compartments: &[&str]| {
            held.to_json(
                &Clearance {
                    level: ClassificationLevel(level),
                    compartments: compartments
                        .iter()
                        .map(|c| Compartment(c.to_string()))
                        .collect(),
                },
                9,
            )
            .encode()
        };
        for json in [seen(1, &["OPS"]), seen(3, &[])] {
            assert!(
                json.contains(r#""id":"open""#) && !json.contains("high"),
                "{json}"
            );
        }
        let all = seen(2, &["OPS"]);
        assert!(all.contains(r#""id":"high""#), "{all}");
        assert!(
            all.starts_with(r#"{"now":9,"workers":[{"name":"w","reportedAt":7,"#),
            "{all}"
        );
    }

    #[test]
    fn a_report_is_read_strictly() {
        for bad in [
            "".to_string(),
            r#"{"version":2,"jobs":[]}"#.to_string(),
            r#"{"version":1,"jobs":[],"more":1}"#.to_string(),
            report(&[job("a", "secret")]),
            report(&[job("a", "open"), job("a", "open")]),
            report(&[job("a b", "open")]),
            report(&[r#"{"id":"a","marking":"open","password":"x"}"#.to_string()]),
            report(&[r#"{"id":"a","marking":"open","last":{"reason":"x\u001b"}}"#.to_string()]),
            report(&[format!(
                r#"{{"id":"a","marking":"open","last":{{"reason":"{}"}}}}"#,
                "x".repeat(MAX_TEXT + 1)
            )]),
            report(&vec![job("a", "open"); MAX_JOBS + 1]),
        ] {
            assert!(
                read(bad.as_bytes(), 0).is_err(),
                "{}",
                &bad[..bad.len().min(90)]
            );
        }
    }

    #[test]
    fn so_many_workloads_and_no_more() {
        let mut held = Reports::default();
        let empty = || read(br#"{"version":1,"jobs":[]}"#, 0).unwrap();
        for i in 0..MAX_WORKERS {
            held.keep(&format!("w{i}"), empty()).unwrap();
        }
        assert!(held.keep("one-more", empty()).is_err());
        assert!(held.keep("w0", empty()).is_ok());
    }
}
