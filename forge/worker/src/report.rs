//! What the worker tells the gateway of its jobs, for the Forge console: each one's
//! source, columns, mapping and schedule, and how its last run ended. [FR-F-2] [AC-M-4]
//!
//! A source is named by its kind and what is read from it (a file's name, a database, a
//! bucket and prefix, a topic), never its address, user, query or secret. A failed run
//! gives the reason fit for a log ([`RunFailure`](crate::RunFailure)). The report holds
//! no rows. Each job carries the marking its objects do, and the gateway shows it to
//! those cleared for them.

use forge_dataset_store::ColumnType;
use service_runtime::json::Json;
use service_runtime::marking::band;

use crate::{Job, Source};

/// The gateway method jobs are reported with (`http_gateway::forge_report::REPORT_JOBS`).
pub const REPORT_JOBS: &str = "ReportJobs";
/// The longest text the gateway takes.
const MAX_TEXT: usize = 512;

/// How a job's last run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LastRun {
    /// It read its source.
    Done {
        /// `synced`, `unchanged` or `nothing new`.
        outcome: String,
        /// The dataset version's content id.
        version: String,
        /// Rows read.
        rows: usize,
        /// Objects projected.
        objects: usize,
        /// Links projected.
        links: usize,
    },
    /// It failed, and why.
    Failed(String),
}

/// What the worker knows of one job since it started.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobState {
    /// The last run: when it started, and how it ended.
    pub last: Option<(u64, LastRun)>,
    /// When the enclosure last took its records.
    pub synced: Option<u64>,
    /// The dataset version it took then, so an unchanged source is not synced again.
    pub synced_version: Option<String>,
    /// How many runs have failed since one did not.
    pub failures: u32,
}

impl JobState {
    /// The run started at `now` read its source.
    pub fn done(&mut self, now: u64, run: &crate::Run, outcome: &str, synced: bool) {
        self.last = Some((
            now,
            LastRun::Done {
                outcome: outcome.to_string(),
                version: run.version.clone(),
                rows: run.rows,
                objects: run.objects,
                links: run.links,
            },
        ));
        if synced {
            self.synced = Some(now);
        }
        self.failures = 0;
    }

    /// The run started at `now` failed for `reason`.
    pub fn failed(&mut self, now: u64, reason: &str) {
        self.last = Some((now, LastRun::Failed(reason.to_string())));
        self.failures = self.failures.saturating_add(1);
    }
}

/// The report of `jobs`, each with its state and when it is next due, if it is.
pub fn report<'a>(jobs: impl Iterator<Item = (&'a Job, &'a JobState, Option<u64>)>) -> String {
    let jobs = jobs.map(|(job, state, due)| one(job, state, due)).collect();
    Json::obj(vec![("version", Json::Int(1)), ("jobs", Json::Arr(jobs))]).encode()
}

fn one(job: &Job, state: &JobState, due: Option<u64>) -> Json {
    let marking = &job.objects.marking;
    let mut marked = band(marking.level).to_string();
    for (i, c) in marking.compartments.iter().enumerate() {
        marked.push(if i == 0 { ':' } else { ',' });
        marked.push_str(&c.0);
    }
    let columns = job
        .schema
        .columns
        .iter()
        .map(|c| {
            Json::obj(vec![
                ("name", plain(&c.name)),
                (
                    "type",
                    Json::s(match c.ty {
                        ColumnType::Text => "text",
                        ColumnType::Int => "int",
                        ColumnType::Float => "float",
                        ColumnType::Bool => "bool",
                        ColumnType::Bytes => "bytes",
                    }),
                ),
                ("nullable", Json::Bool(c.nullable)),
            ])
        })
        .collect();
    let properties = job
        .objects
        .properties
        .iter()
        .map(|p| {
            Json::obj(vec![
                ("name", plain(&p.property)),
                ("column", plain(&p.column)),
            ])
        })
        .collect();
    let links = job
        .links
        .iter()
        .map(|l| {
            Json::obj(vec![
                ("type", plain(&l.link_type)),
                ("from", plain(&l.source_id_column)),
                ("to", plain(&l.target_id_column)),
            ])
        })
        .collect();
    let last = match &state.last {
        None => Json::Null,
        Some((at, LastRun::Failed(reason))) => Json::obj(vec![
            ("at", seconds(*at)),
            ("outcome", Json::s("failed")),
            ("reason", plain(reason)),
        ]),
        Some((
            at,
            LastRun::Done {
                outcome,
                version,
                rows,
                objects,
                links,
            },
        )) => Json::obj(vec![
            ("at", seconds(*at)),
            ("outcome", Json::s(outcome)),
            ("version", Json::s(version)),
            ("rows", count(*rows)),
            ("objects", count(*objects)),
            ("links", count(*links)),
        ]),
    };
    let (kind, name) = source(&job.source);
    Json::obj(vec![
        ("id", Json::s(&job.id)),
        ("marking", Json::s(&marked)),
        ("every", seconds(job.every)),
        ("due", due.map_or(Json::Null, seconds)),
        (
            "source",
            Json::obj(vec![("kind", Json::s(kind)), ("name", plain(&name))]),
        ),
        ("columns", Json::Arr(columns)),
        (
            "object",
            Json::obj(vec![
                ("type", plain(&job.objects.type_id)),
                ("key", plain(&job.objects.id_column)),
                ("properties", Json::Arr(properties)),
            ]),
        ),
        ("links", Json::Arr(links)),
        ("last", last),
        ("synced", state.synced.map_or(Json::Null, seconds)),
        ("failures", Json::Int(i64::from(state.failures))),
    ])
}

/// The kind of a source and what is read from it.
fn source(source: &Source) -> (&'static str, String) {
    match source {
        Source::File { path, .. } => (
            "file",
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        ),
        Source::Postgres { database, .. } => ("postgres", database.clone()),
        Source::S3 { bucket, prefix, .. } => ("s3", format!("{bucket}/{prefix}")),
        Source::Kafka { topic, .. } => ("kafka", topic.clone()),
    }
}

/// `text` as the gateway takes it: no control characters, and no longer than it allows.
fn plain(text: &str) -> Json {
    Json::Str(
        text.chars()
            .filter(|c| !c.is_control())
            .take(MAX_TEXT)
            .collect(),
    )
}

fn seconds(s: u64) -> Json {
    Json::Int(i64::try_from(s).unwrap_or(i64::MAX))
}

fn count(n: usize) -> Json {
    Json::Int(i64::try_from(n).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::parse_jobs;

    /// A database job's report says what is read, not where from or as whom.
    #[test]
    fn a_report_names_no_address_user_query_or_secret() {
        let jobs = parse_jobs(
            r#"{ "version": 1, "jobs": [{ "id": "crews", "every": 60,
                "source": { "postgres": { "host": "db.internal", "port": 5432,
                    "database": "rosters", "user": "reader", "password": "pg-secret",
                    "query": "SELECT id FROM people" },
                  "columns": [ { "name": "id", "type": "text" } ] },
                "objects": { "type": "crew", "key": "id", "marking": "restricted",
                    "compartments": ["A", "B"], "purposes": ["operations"],
                    "properties": { "name": "id" } } }] }"#,
            Path::new("/data"),
        )
        .unwrap();
        let mut state = JobState::default();
        let said = |state: &JobState| report([(&jobs[0], state, Some(90))].into_iter());
        let first = said(&state);
        assert!(
            first.contains(r#""last":null"#) && first.contains(r#""due":90"#),
            "{first}"
        );
        assert!(first.contains(r#""marking":"restricted:A,B""#), "{first}");
        assert!(
            first.contains(r#""source":{"kind":"postgres","name":"rosters"}"#),
            "{first}"
        );
        for secret in ["db.internal", "5432", "reader", "pg-secret", "SELECT"] {
            assert!(!first.contains(secret), "{secret} in {first}");
        }

        state.failed(30, "no\u{1b} answer");
        state.failed(40, &"x".repeat(MAX_TEXT + 9));
        assert_eq!(state.failures, 2);
        let failed = said(&state);
        assert!(
            failed.contains(&format!(r#""reason":"{}""#, "x".repeat(MAX_TEXT))),
            "{failed}"
        );
        assert!(failed.contains(r#""failures":2"#), "{failed}");
    }
}
