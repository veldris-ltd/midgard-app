//! Which action types leave Heimdall, how, to whom and within what limits. [RF-H-4]
//! [FR-H-5]
//!
//! `heimdall-feed` reads `connectors.json`:
//!
//! ```json
//! { "version": 1, "connectors": [
//!   { "actionType": "annotate-track", "mode": "note" },
//!   { "actionType": "dispatch-asset", "mode": "handoff",
//!     "addr": "dispatch:7750", "server": "dispatch-desk",
//!     "params": { "asset": { "text": 64 } } },
//!   { "actionType": "cue-sensor", "mode": "direct",
//!     "addr": "sensors:7750", "server": "sensor-manager", "maxMarking": "open",
//!     "params": { "bearing": { "min": 0, "max": 359.9 },
//!                 "field": { "choice": ["wide", "narrow"] } } } ] }
//! ```
//!
//! Loading is strict: an unknown or repeated key, a type listed twice, a missing
//! receiver, free text in direct control, or a mode that does not fit the type's class
//! in the action catalogue refuses the whole file.

use std::collections::BTreeMap;

use heimdall_workflow::{ActionClass, ActionTypeCatalog};
use policy::Marking;
use service_runtime::json::{parse, Json};
use service_runtime::marking::{open_marking, parse_marking};
use service_runtime::strict_json::{array, no_repeated_keys, object, only_keys, strings, text};

/// The one file format version this build reads.
pub const VERSION: i64 = 1;
/// The most parameters an action type may declare.
pub const MAX_PARAMS: usize = 16;
/// The longest text parameter that may be declared, in characters.
pub const MAX_TEXT: usize = 256;
/// How long an order waits for its receipt when the connector does not say, seconds.
pub const DEFAULT_TIMEOUT: u64 = 20;
/// The longest it may be told to wait: less than the gateway waits for Heimdall.
pub const MAX_TIMEOUT: u64 = 25;

/// How an action of a type is carried out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Inside Heimdall: a note on the tracks it cites. Nothing is sent.
    Note,
    /// The receiving system takes the order and decides what to do with it.
    Handoff,
    /// The receiving side drives equipment at once, within declared limits.
    Direct,
}

impl Mode {
    /// The mode's name in files and answers.
    pub fn label(self) -> &'static str {
        match self {
            Self::Note => "note",
            Self::Handoff => "handoff",
            Self::Direct => "direct",
        }
    }

    /// The mode named `s`.
    pub fn parse(s: &str) -> Option<Self> {
        [Self::Note, Self::Handoff, Self::Direct]
            .into_iter()
            .find(|m| m.label() == s)
    }
}

/// What one parameter may be.
#[derive(Debug, Clone, PartialEq)]
pub enum ParamSpec {
    /// A number from `min` to `max`, inclusive.
    Number {
        /// The least accepted.
        min: f64,
        /// The most accepted.
        max: f64,
    },
    /// One of these words.
    Choice(Vec<String>),
    /// Printable text of at most this many characters. Hand-off only.
    Text(usize),
}

impl ParamSpec {
    fn check(&self, value: &str) -> Result<(), String> {
        match self {
            Self::Number { min, max } => match value.parse::<f64>() {
                Ok(v) if plain_decimal(value) && (*min..=*max).contains(&v) => Ok(()),
                _ => Err(format!("must be a plain number from {min} to {max}")),
            },
            Self::Choice(words) if words.iter().any(|w| w == value) => Ok(()),
            Self::Choice(words) => Err(format!("must be one of {}", words.join(", "))),
            Self::Text(max) => {
                let n = value.chars().count();
                if n == 0 || n > *max || value.chars().any(char::is_control) {
                    Err(format!("must be 1 to {max} printable characters"))
                } else {
                    Ok(())
                }
            }
        }
    }

    fn parse(v: &Json, at: &str) -> Result<Self, String> {
        let fields = strict(v, at, &["min", "max", "choice", "text"])?;
        let keys: Vec<&str> = fields.iter().map(|(k, _)| k.as_str()).collect();
        let number = |key: &str| match v.get(key) {
            Some(Json::Int(i)) => Ok(*i as f64),
            Some(Json::Num(n)) if n.is_finite() => Ok(*n),
            _ => Err(format!("{at}: '{key}' must be a number")),
        };
        match keys.as_slice() {
            ["min", "max"] | ["max", "min"] => {
                let (min, max) = (number("min")?, number("max")?);
                if min > max {
                    return Err(format!("{at}: 'min' is above 'max'"));
                }
                Ok(Self::Number { min, max })
            }
            ["choice"] => {
                let words = strings(v, at, "choice")?;
                let printable = |w: &String| Self::Text(MAX_TEXT).check(w).is_ok();
                if words.is_empty() || !words.iter().all(printable) {
                    return Err(format!("{at}: 'choice' lists printable words"));
                }
                Ok(Self::Choice(words))
            }
            ["text"] => match v.get("text") {
                Some(Json::Int(n)) if (1..=MAX_TEXT as i64).contains(n) => {
                    Ok(Self::Text(*n as usize))
                }
                _ => Err(format!("{at}: 'text' is a length from 1 to {MAX_TEXT}")),
            },
            _ => Err(format!(
                "{at}: give 'min' and 'max', or 'choice', or 'text'"
            )),
        }
    }
}

/// The parameters an action type takes. Every one declared must be given, and nothing
/// else may be.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Params(BTreeMap<String, ParamSpec>);

impl Params {
    /// Read the `params` of the entry `v` for `mode`. Direct control takes no free
    /// text: a machine is never handed words nobody bounded.
    pub fn parse(v: &Json, at: &str, mode: Mode) -> Result<Self, String> {
        let Some(declared) = v.get("params") else {
            return Ok(Self::default());
        };
        let at = format!("{at}.params");
        let fields = object(declared, &at)?;
        no_repeated_keys(fields, &at)?;
        if fields.len() > MAX_PARAMS {
            return Err(format!("{at}: more than {MAX_PARAMS} parameters"));
        }
        let mut out = BTreeMap::new();
        for (name, spec) in fields {
            let at = format!("{at}.{name}");
            if !param_name(name) {
                return Err(format!(
                    "{at}: a name is 1 to 32 letters, digits or '-', starting with a letter"
                ));
            }
            let spec = ParamSpec::parse(spec, &at)?;
            if mode == Mode::Direct && matches!(spec, ParamSpec::Text(_)) {
                return Err(format!("{at}: direct control takes no free text"));
            }
            out.insert(name.clone(), spec);
        }
        Ok(Self(out))
    }

    /// What is declared, as a connector file declares it: for a client to ask for the
    /// right values. The service checks them whatever the client did.
    pub fn to_json(&self) -> Json {
        let number = |v: f64| match v {
            v if v.fract() == 0.0 && v.abs() < 1e15 => Json::Int(v as i64),
            v => Json::Num(v),
        };
        Json::Obj(
            self.0
                .iter()
                .map(|(name, spec)| {
                    let spec = match spec {
                        ParamSpec::Number { min, max } => {
                            Json::obj(vec![("min", number(*min)), ("max", number(*max))])
                        }
                        ParamSpec::Choice(words) => Json::obj(vec![(
                            "choice",
                            Json::Arr(words.iter().map(|w| Json::s(w)).collect()),
                        )]),
                        ParamSpec::Text(n) => Json::obj(vec![("text", Json::Int(*n as i64))]),
                    };
                    (name.clone(), spec)
                })
                .collect(),
        )
    }

    /// Check `given` against what is declared.
    pub fn check(&self, given: &BTreeMap<String, String>) -> Result<(), String> {
        if let Some(extra) = given.keys().find(|k| !self.0.contains_key(*k)) {
            return Err(format!("parameter '{extra}' is not declared"));
        }
        for (name, spec) in &self.0 {
            let value = given
                .get(name)
                .ok_or_else(|| format!("parameter '{name}' is required"))?;
            spec.check(value)
                .map_err(|e| format!("parameter '{name}' {e}"))?;
        }
        Ok(())
    }
}

/// Whether `s` is written with digits, a point and a minus only: no exponent, sign or
/// word that a site's command might read differently.
fn plain_decimal(s: &str) -> bool {
    s.chars()
        .all(|c| c.is_ascii_digit() || c == '.' || c == '-')
}

fn param_name(s: &str) -> bool {
    s.len() <= 32
        && s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// Who receives an action type's orders, and what may be sent there.
#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    /// The receiver's address.
    pub addr: String,
    /// The mesh identity that must answer there.
    pub server: String,
    /// The purpose the channel is opened for.
    pub purpose: String,
    /// The highest marking an order sent there may carry.
    pub max_marking: Marking,
    /// How long to wait for the receipt, in seconds.
    pub timeout: u64,
}

/// How one action type is carried out.
#[derive(Debug, Clone, PartialEq)]
pub struct Connector {
    /// The way it is carried out.
    pub mode: Mode,
    /// The parameters it takes.
    pub params: Params,
    /// Where its orders go; `None` for a note.
    pub route: Option<Route>,
}

impl Connector {
    /// Who carries the type out, and how: what an order is bound to once it may have been
    /// sent, so asking again for its receipt never asks, or tells, anyone else.
    pub fn via(&self) -> String {
        match &self.route {
            Some(route) => format!("{}:{}", self.mode.label(), route.server),
            None => self.mode.label().to_string(),
        }
    }
}

/// Every action type that can be carried out.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Connectors(BTreeMap<String, Connector>);

impl Connectors {
    /// Read `connectors.json` against the deployment's action catalogue.
    pub fn parse(file: &str, catalog: &ActionTypeCatalog) -> Result<Self, String> {
        let file = parse(file)?;
        strict(&file, "the file", &["version", "connectors"])?;
        version(&file)?;
        let mut out = BTreeMap::new();
        for (i, v) in array(&file, "the file", "connectors")?.iter().enumerate() {
            let at = format!("connectors[{i}]");
            let keys = [
                "actionType",
                "mode",
                "addr",
                "server",
                "purpose",
                "maxMarking",
                "timeout",
                "params",
            ];
            strict(v, &at, &keys)?;
            let (action_type, mode) = head(v, &at)?;
            let class = catalog.class_of(&action_type).ok_or_else(|| {
                format!("{at}: '{action_type}' is not in the action-type catalogue")
            })?;
            let fits = match class {
                ActionClass::Informational => mode == Mode::Note,
                ActionClass::Consequential => mode != Mode::Note,
            };
            if !fits {
                return Err(format!(
                    "{at}: '{action_type}' is {class}, which mode '{}' is not for",
                    mode.label()
                ));
            }
            let connector = Connector {
                mode,
                params: Params::parse(v, &at, mode)?,
                route: route(v, &at, mode)?,
            };
            if out.insert(action_type.clone(), connector).is_some() {
                return Err(format!("{at}: '{action_type}' is listed twice"));
            }
        }
        Ok(Self(out))
    }

    /// How `action_type` is carried out, if it can be.
    pub fn get(&self, action_type: &str) -> Option<&Connector> {
        self.0.get(action_type)
    }

    /// Every action type and its connector, in type order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Connector)> {
        self.0.iter().map(|(t, c)| (t.as_str(), c))
    }
}

/// An entry's `actionType` and `mode`.
pub(crate) fn head(v: &Json, at: &str) -> Result<(String, Mode), String> {
    let mode = text(v, at, "mode")?;
    let mode = Mode::parse(mode)
        .ok_or_else(|| format!("{at}: mode '{mode}' is not note, handoff or direct"))?;
    Ok((text(v, at, "actionType")?.to_string(), mode))
}

fn route(v: &Json, at: &str, mode: Mode) -> Result<Option<Route>, String> {
    if mode == Mode::Note {
        for key in [
            "addr",
            "server",
            "purpose",
            "maxMarking",
            "timeout",
            "params",
        ] {
            if v.get(key).is_some() {
                return Err(format!("{at}: a note takes no '{key}'"));
            }
        }
        return Ok(None);
    }
    Ok(Some(Route {
        addr: text(v, at, "addr")?.to_string(),
        server: text(v, at, "server")?.to_string(),
        purpose: match v.get("purpose") {
            None => "situational-awareness".to_string(),
            Some(_) => text(v, at, "purpose")?.to_string(),
        },
        max_marking: match v.get("maxMarking") {
            None => open_marking(),
            Some(_) => parse_marking(text(v, at, "maxMarking")?)
                .map_err(|e| format!("{at}: 'maxMarking': {e}"))?,
        },
        timeout: match v.get("timeout") {
            None => DEFAULT_TIMEOUT,
            Some(Json::Int(n)) if (1..=MAX_TIMEOUT as i64).contains(n) => *n as u64,
            Some(_) => return Err(format!("{at}: 'timeout' is 1 to {MAX_TIMEOUT} seconds")),
        },
    }))
}

/// The fields of `v`, an object holding no key but `allowed`, none twice.
pub(crate) fn strict<'a>(
    v: &'a Json,
    at: &str,
    allowed: &[&str],
) -> Result<&'a [(String, Json)], String> {
    let fields = object(v, at)?;
    only_keys(fields, at, allowed)?;
    no_repeated_keys(fields, at)?;
    Ok(fields)
}

pub(crate) fn version(file: &Json) -> Result<(), String> {
    match file.get("version") {
        Some(Json::Int(VERSION)) => Ok(()),
        _ => Err(format!("'version' must be {VERSION}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(entry: &str) -> Result<Connectors, String> {
        let catalog = ActionTypeCatalog::new()
            .with("annotate-track", ActionClass::Informational)
            .with("cue-sensor", ActionClass::Consequential);
        Connectors::parse(
            &format!(r#"{{"version": 1, "connectors": [{entry}]}}"#),
            &catalog,
        )
    }

    const SENSOR: &str = r#"{"actionType": "cue-sensor", "mode": "direct",
        "addr": "s:1", "server": "sensors",
        "params": {"bearing": {"min": 0, "max": 359.9}, "field": {"choice": ["wide", "narrow"]}}}"#;

    /// [RF-H-4] [FR-H-5]
    #[test]
    fn a_parameter_must_be_declared_given_and_within_its_limits() {
        let c = one(SENSOR).unwrap();
        let params = &c.get("cue-sensor").unwrap().params;
        let given = |b: &str, f: &str| {
            BTreeMap::from([("bearing".into(), b.into()), ("field".into(), f.into())])
        };
        assert_eq!(params.check(&given("90.5", "wide")), Ok(()));
        for (b, f) in [
            ("360", "wide"),
            ("-1", "wide"),
            ("NaN", "wide"),
            ("inf", "wide"),
            ("1e2", "wide"),
            ("+90", "wide"),
            ("90; rm", "wide"),
            ("90", "everything"),
        ] {
            assert!(params.check(&given(b, f)).is_err(), "{b} {f}");
        }
        // What a client is told is what the file declared.
        assert_eq!(
            params.to_json(),
            parse(
                r#"{"bearing": {"min": 0, "max": 359.9}, "field": {"choice": ["wide", "narrow"]}}"#
            )
            .unwrap()
        );
        let mut extra = given("90", "wide");
        extra.insert("power".into(), "9".into());
        assert!(params.check(&extra).is_err());
        assert!(params.check(&BTreeMap::new()).is_err());
    }

    /// [RF-H-4] [FR-H-5]
    #[test]
    fn a_connector_that_is_not_exact_refuses_the_file() {
        assert!(one(r#"{"actionType": "annotate-track", "mode": "note"}"#).is_ok());
        let informational =
            r#"{"actionType": "annotate-track", "mode": "direct", "addr": "a", "server": "b"}"#;
        for (bad, why) in [
            (SENSOR.replace(r#""server": "sensors","#, ""), "server"),
            (SENSOR.replace(r#""addr": "s:1","#, ""), "addr"),
            (SENSOR.replace("direct", "auto"), "auto"),
            (SENSOR.replace("direct", "note"), "consequential"),
            (SENSOR.replace("cue-sensor", "other"), "catalogue"),
            (
                SENSOR.replace(r#"{"choice": ["wide", "narrow"]}"#, r#"{"text": 9}"#),
                "free text",
            ),
            (SENSOR.replace("359.9", "-5"), "above"),
            (SENSOR.replace(r#""mode""#, r#""modes""#), "mode"),
            (format!("{SENSOR},{SENSOR}"), "twice"),
            (informational.to_string(), "informational"),
        ] {
            let e = one(&bad).unwrap_err();
            assert!(e.contains(why), "{why}: {e}");
        }
    }
}
