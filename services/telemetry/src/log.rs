//! Structured logging. A [`LogRecord`] is a level + target + message + ordered
//! key/value fields, optionally carrying the active trace/span ids so logs correlate
//! with traces. Records go to a [`LogSink`]; the shipped sinks write **inside the
//! enclosure** — a buffer (tests) or stdout as JSON lines (captured by the local log
//! collector). There is no network sink. [NFR-PRV-1] [RC-33]
//!
//! Every record carries the time it was made, `ts`, in RFC 3339 UTC with milliseconds,
//! taken from the host clock when the record is built. The clock is the host's, so the
//! deployment must keep it synchronised (NTP or an equivalent; see
//! docs/ops/MONITORING.md). (AMN-SOC-007) [AC-RF-RT-3a]

use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::escape::json_escape;

/// Log severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Fine-grained diagnostic.
    Debug,
    /// Normal operation.
    Info,
    /// Something unexpected but handled.
    Warn,
    /// A failure.
    Error,
}

impl Level {
    /// The lowercase level name.
    pub fn as_str(&self) -> &'static str {
        match self {
            Level::Debug => "debug",
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Error => "error",
        }
    }
}

/// A single structured log record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogRecord {
    /// When the record was made: milliseconds since the Unix epoch, UTC.
    pub timestamp_ms: u64,
    /// Severity.
    pub level: Level,
    /// The emitting subsystem, e.g. `http-gateway`.
    pub target: String,
    /// The message.
    pub message: String,
    /// Ordered structured fields.
    pub fields: Vec<(String, String)>,
    /// The active trace id (hex), if any.
    pub trace_id: Option<String>,
    /// The active span id (hex), if any.
    pub span_id: Option<String>,
}

impl LogRecord {
    /// Render as one JSON line (no serde).
    pub fn to_json(&self) -> String {
        let mut o = String::from("{");
        o.push_str(&format!("\"ts\":\"{}\"", rfc3339_millis(self.timestamp_ms)));
        o.push_str(&format!(",\"level\":\"{}\"", self.level.as_str()));
        o.push_str(&format!(",\"target\":\"{}\"", json_escape(&self.target)));
        o.push_str(&format!(",\"message\":\"{}\"", json_escape(&self.message)));
        if let Some(t) = &self.trace_id {
            o.push_str(&format!(",\"trace_id\":\"{}\"", json_escape(t)));
        }
        if let Some(s) = &self.span_id {
            o.push_str(&format!(",\"span_id\":\"{}\"", json_escape(s)));
        }
        for (k, v) in &self.fields {
            o.push_str(&format!(",\"{}\":\"{}\"", json_escape(k), json_escape(v)));
        }
        o.push('}');
        o
    }
}

/// Milliseconds since the Unix epoch now, from the host clock; 0 if the clock reads
/// before 1970, which then shows in the record rather than being hidden.
pub fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// `ms` since the Unix epoch as RFC 3339 UTC with milliseconds,
/// e.g. `2026-12-10T01:16:00.123Z`. Pure std: the civil date is computed from the day
/// count (Howard Hinnant's days-to-civil algorithm).
pub fn rfc3339_millis(ms: u64) -> String {
    let secs = ms / 1000;
    let millis = ms % 1000;
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// A destination for log records — always in-enclosure.
pub trait LogSink: Send + Sync {
    /// Emit one record.
    fn emit(&self, record: &LogRecord);
}

/// A buffer sink (tests / in-memory capture).
#[derive(Default)]
pub struct BufferSink {
    records: Mutex<Vec<LogRecord>>,
}

impl BufferSink {
    /// A new empty buffer.
    pub fn new() -> Self {
        Self::default()
    }
    /// A snapshot of the captured records.
    pub fn records(&self) -> Vec<LogRecord> {
        self.records.lock().expect("log buffer").clone()
    }
    /// The number of records captured.
    pub fn len(&self) -> usize {
        self.records.lock().expect("log buffer").len()
    }
    /// Whether nothing has been logged.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl LogSink for BufferSink {
    fn emit(&self, record: &LogRecord) {
        self.records
            .lock()
            .expect("log buffer")
            .push(record.clone());
    }
}

/// A sink that writes each record as a JSON line to stdout — captured by the local,
/// in-enclosure log collector. No network. [NFR-PRV-1]
pub struct StdoutJsonSink;

impl LogSink for StdoutJsonSink {
    fn emit(&self, record: &LogRecord) {
        println!("{}", record.to_json());
    }
}

/// A logger bound to a target and a sink, optionally stamping a trace/span context.
pub struct Logger<'a> {
    target: String,
    sink: &'a dyn LogSink,
    trace_id: Option<String>,
    span_id: Option<String>,
}

impl<'a> Logger<'a> {
    /// A logger for `target` over `sink`.
    pub fn new(target: &str, sink: &'a dyn LogSink) -> Self {
        Self {
            target: target.to_string(),
            sink,
            trace_id: None,
            span_id: None,
        }
    }

    /// Attach a trace/span context so emitted logs correlate with the trace.
    pub fn with_context(mut self, trace_id: &str, span_id: &str) -> Self {
        self.trace_id = Some(trace_id.to_string());
        self.span_id = Some(span_id.to_string());
        self
    }

    /// Emit a record at `level` with structured `fields`.
    pub fn log(&self, level: Level, message: &str, fields: &[(&str, &str)]) {
        let record = LogRecord {
            timestamp_ms: now_millis(),
            level,
            target: self.target.clone(),
            message: message.to_string(),
            fields: fields
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            trace_id: self.trace_id.clone(),
            span_id: self.span_id.clone(),
        };
        self.sink.emit(&record);
    }

    /// Info-level convenience.
    pub fn info(&self, message: &str, fields: &[(&str, &str)]) {
        self.log(Level::Info, message, fields);
    }
    /// Warn-level convenience.
    pub fn warn(&self, message: &str, fields: &[(&str, &str)]) {
        self.log(Level::Warn, message, fields);
    }
    /// Error-level convenience.
    pub fn error(&self, message: &str, fields: &[(&str, &str)]) {
        self.log(Level::Error, message, fields);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Log records carry an RFC 3339 UTC timestamp. (AMN-SOC-007) [AC-RF-RT-3a]
    #[test]
    fn rfc3339_formats_known_instants() {
        assert_eq!(rfc3339_millis(0), "1970-01-01T00:00:00.000Z");
        // 2000-02-29T12:34:56.789Z: a leap day in a century leap year.
        assert_eq!(rfc3339_millis(951_827_696_789), "2000-02-29T12:34:56.789Z");
        // 2026-12-10T01:16:00.123Z.
        assert_eq!(
            rfc3339_millis(1_796_865_360_123),
            "2026-12-10T01:16:00.123Z"
        );
        // 2100-03-01: 2100 is not a leap year.
        assert_eq!(
            rfc3339_millis(4_107_542_400_000),
            "2100-03-01T00:00:00.000Z"
        );
    }

    /// Every emitted record is stamped, and the stamp leads the JSON line. [AC-RF-RT-3a]
    #[test]
    fn emitted_records_carry_a_timestamp() {
        let sink = BufferSink::new();
        let before = now_millis();
        Logger::new("t", &sink).info("hello", &[("k", "v")]);
        let after = now_millis();
        let r = &sink.records()[0];
        assert!(r.timestamp_ms >= before && r.timestamp_ms <= after);
        let line = r.to_json();
        assert!(line.starts_with("{\"ts\":\""), "{line}");
        assert!(line.contains(&rfc3339_millis(r.timestamp_ms)));
    }
}
