//! The live gateway connection: the Windows port of the Mac app's `LiveGateway`,
//! `LiveRoutes` and `UserHTTP` (clients/shells/apple/Sources/MidgardKit/UserData/).
//! `[FR-C-1]` `[AC-C-13]` `[AC-M-4]` `[RF-CL-5]`
//!
//! The host makes every request, never the webview: the token lives in this process's
//! memory only, is never written, logged or sent to the page, and the password is used
//! for the one login request and dropped. The core checks the address
//! (`check_gateway_address`) and decodes every answer strictly (`gateway_json_rows`).
//!
//! What the host enforces itself, as the Mac app does:
//! - only origins on an allow-list are reached (the gateway while connecting or live);
//! - `https`, or plain `http` to this device only (127.0.0.1, localhost, [::1]); no
//!   credentials in a URL;
//! - no redirects (a 3xx is "could not be reached"), so no answer comes from, and no
//!   bearer goes to, another origin;
//! - 15 s per request, TLS 1.2 or later with the system's trust store, no cookies, no
//!   cache;
//! - at most 8 MiB per answer: a larger declared length is refused before reading, and
//!   reading stops once the body passes it.
//!
//! Like the Mac apps, a gateway serves Midgard's screens only: the collections in
//! [`LISTS`] and `midgard.objects`, and the verbs in [`call`]. Admin is "not served";
//! Heimdall, Forge, Mimir and Bifrost stay on the sample workspace.

use std::collections::BTreeSet;
use std::time::Duration;

use serde_json::{json, Map, Value};

/// Every request's limit, as the Mac app's.
const TIMEOUT: Duration = Duration::from_secs(15);
/// The largest answer read.
const MAX_BODY: usize = 8 * 1024 * 1024;
/// Hosts plain `http` may reach: this device only.
const LOOPBACK: [&str; 3] = ["127.0.0.1", "localhost", "::1"];

/// Collection → the gateway's `GET` path, as `LiveRoutes.lists`.
pub const LISTS: &[(&str, &str)] = &[
    ("midgard.objectTypes", "/object-types"),
    ("midgard.approvals", "/approvals"),
    ("midgard.audit", "/audit?limit=50"),
    ("midgard.policies", "/policies"),
    ("midgard.identities", "/identities"),
    ("midgard.keys", "/keys"),
    ("midgard.computeJobs", "/compute"),
    ("midgard.observability", "/observability"),
    ("midgard.resilience", "/resilience"),
    ("midgard.contractSurface", "/sdk-surface"),
];

/// Read by querying each object type (`POST /query`), as the console's object list is.
pub const OBJECTS: &str = "midgard.objects";

/// Whether the gateway serves `collection`.
pub fn serves(collection: &str) -> bool {
    collection == OBJECTS || LISTS.iter().any(|(c, _)| *c == collection)
}

/// Whether a collection or verb belongs to the consoles a gateway takes over (Midgard)
/// or refuses (Admin) while live.
pub fn is_gateway_console(name: &str) -> bool {
    name.starts_with("midgard.") || name.starts_with("admin.")
}

/// Why a request did not give an answer, in the Mac app's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveError {
    /// The gateway answered with an error status: its `{"error"}` or "<host> answered <code>".
    Refused(u16, String),
    /// The token is no longer accepted (401 after sign-in).
    SignedOut,
    /// No usable answer (unreachable, redirect, timeout).
    Unreachable(String),
    /// The answer was not what was asked for.
    Malformed(String),
}

impl LiveError {
    /// The message the window shows.
    pub fn message(&self) -> String {
        match self {
            LiveError::Refused(_, m) | LiveError::Unreachable(m) | LiveError::Malformed(m) => {
                m.clone()
            }
            LiveError::SignedOut => "The gateway ended the session: sign in again.".into(),
        }
    }
}

impl std::fmt::Display for LiveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

/// A signed-in gateway session. The token is never serialised: [`Live`] gives the
/// window only [`LiveInfo`].
#[derive(Clone)]
pub struct Live {
    /// The base URL (`https://host[:port]/api/v1`).
    pub base: String,
    /// `host[:port]`, for messages and the chip.
    pub host: String,
    /// "HTTPS", or "LOOPBACK" for plain http on this device.
    pub transport: &'static str,
    token: String,
    pub subject: String,
    pub clearance: String,
    pub roles: Vec<String>,
    pub compartments: Vec<String>,
    pub purpose: String,
}

impl std::fmt::Debug for Live {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the token.
        f.debug_struct("Live")
            .field("host", &self.host)
            .field("subject", &self.subject)
            .finish_non_exhaustive()
    }
}

/// `scheme://host:port` of a URL, with default ports filled in: what the allow-list
/// holds. `None` for anything this client would refuse to reach.
pub fn origin(url: &str) -> Option<String> {
    let u = reqwest::Url::parse(url).ok()?;
    if !u.username().is_empty() || u.password().is_some() {
        return None;
    }
    let host = u
        .host_str()?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    let scheme = u.scheme();
    match scheme {
        "https" => {}
        "http" if LOOPBACK.contains(&host.as_str()) => {}
        _ => return None,
    }
    let port = u.port_or_known_default()?;
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host
    };
    Some(format!("{scheme}://{host}:{port}"))
}

/// `host[:port]` as the chip and messages name it.
fn host_label(base: &str) -> String {
    reqwest::Url::parse(base)
        .ok()
        .and_then(|u| {
            u.host_str().map(|h| {
                u.port()
                    .map_or_else(|| h.to_string(), |p| format!("{h}:{p}"))
            })
        })
        .unwrap_or_else(|| base.to_string())
}

/// The HTTP client every live request goes through.
pub struct Http {
    client: reqwest::Client,
    allowed: std::sync::Mutex<BTreeSet<String>>,
}

impl Http {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(TIMEOUT)
            .connect_timeout(TIMEOUT)
            .min_tls_version(reqwest::tls::Version::TLS_1_2)
            .user_agent("MidgardWindows/0.1")
            .build()
            .expect("the HTTP client builds with fixed settings");
        Http {
            client,
            allowed: std::sync::Mutex::new(BTreeSet::new()),
        }
    }

    /// Allow exactly these origins from now on.
    pub fn allow_only(&self, origins: impl IntoIterator<Item = String>) {
        let mut a = self.allowed.lock().unwrap_or_else(|p| p.into_inner());
        a.clear();
        a.extend(origins);
    }

    fn allowed(&self, url: &str) -> bool {
        origin(url).is_some_and(|o| {
            self.allowed
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .contains(&o)
        })
    }

    /// Send a request; the answer's body on a 2xx, or why not.
    pub async fn send(
        &self,
        method: reqwest::Method,
        url: &str,
        body: Option<&Value>,
        bearer: Option<&str>,
        host: &str,
    ) -> Result<Vec<u8>, LiveError> {
        if !self.allowed(url) {
            return Err(LiveError::Unreachable(format!(
                "{host} is not on the list of addresses this app may reach"
            )));
        }
        let mut req = self
            .client
            .request(method, url)
            .header(reqwest::header::ACCEPT, "application/json");
        if let Some(b) = body {
            req = req
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(serde_json::to_vec(b).unwrap_or_default());
        }
        if let Some(t) = bearer {
            req = req.bearer_auth(t);
        }
        let unreachable = || {
            LiveError::Unreachable(format!(
                "{host} could not be reached (no answer, a redirect, or the 15 s limit)"
            ))
        };
        let mut resp = req.send().await.map_err(|_| unreachable())?;
        let status = resp.status();
        if status.is_redirection() {
            return Err(unreachable());
        }
        // No redirects are followed, so the answer is from the origin asked; checked
        // anyway, as the Mac app does.
        if origin(resp.url().as_str()) != origin(url) {
            return Err(unreachable());
        }
        let too_big =
            || LiveError::Unreachable(format!("{host} sent more than 8 MiB; nothing was read"));
        if resp.content_length().is_some_and(|n| n > MAX_BODY as u64) {
            return Err(too_big());
        }
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|_| unreachable())? {
            if body.len() + chunk.len() > MAX_BODY {
                return Err(too_big());
            }
            body.extend_from_slice(&chunk);
        }
        if status.is_success() {
            return Ok(body);
        }
        let said = serde_json::from_slice::<Value>(&body)
            .ok()
            .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string));
        if status.as_u16() == 401 {
            // After sign-in, the token is no longer accepted; at sign-in, the login was
            // refused, in the gateway's words or the Mac app's.
            return Err(match bearer {
                Some(_) => LiveError::SignedOut,
                None => {
                    LiveError::Refused(401, said.unwrap_or_else(|| "invalid credentials".into()))
                }
            });
        }
        Err(LiveError::Refused(
            status.as_u16(),
            said.unwrap_or_else(|| format!("{host} answered {}", status.as_u16())),
        ))
    }
}

fn json_of(bytes: &[u8], host: &str) -> Result<Value, LiveError> {
    serde_json::from_slice(bytes)
        .map_err(|_| LiveError::Malformed(format!("{host}: the answer could not be read.")))
}

/// Sign in: `POST <base>/login` (with `totp` only when a code is given), then `GET
/// <base>/whoami`. `base` is what the core's `check_gateway_address` gave.
pub async fn login(
    http: &Http,
    base: &str,
    username: &str,
    password: &str,
    code: Option<&str>,
) -> Result<Live, LiveError> {
    let host = host_label(base);
    let transport = match reqwest::Url::parse(base).map(|u| u.scheme().to_string()) {
        Ok(s) if s == "https" => "HTTPS",
        _ => "LOOPBACK",
    };
    let mut body = json!({ "username": username, "password": password });
    if let Some(c) = code.filter(|c| !c.is_empty()) {
        body["totp"] = json!(c);
    }
    let answer = http
        .send(
            reqwest::Method::POST,
            &format!("{base}/login"),
            Some(&body),
            None,
            &host,
        )
        .await?;
    let token = json_of(&answer, &host)?
        .get("token")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .ok_or_else(|| LiveError::Malformed(format!("{host}'s login answer carried no token")))?;
    let me = json_of(
        &http
            .send(
                reqwest::Method::GET,
                &format!("{base}/whoami"),
                None,
                Some(&token),
                &host,
            )
            .await?,
        &host,
    )?;
    let strings = |k: &str| -> Vec<String> {
        me.get(k)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    };
    let text = |k: &str, default: &str| {
        me.get(k)
            .and_then(Value::as_str)
            .unwrap_or(default)
            .to_string()
    };
    Ok(Live {
        base: base.to_string(),
        host,
        transport,
        token,
        subject: text("subject", username),
        clearance: text("clearance", "open"),
        roles: strings("roles"),
        compartments: strings("compartments"),
        purpose: text("purpose", "operations"),
    })
}

impl Live {
    /// `POST /logout`: best effort; the token is dropped either way.
    pub async fn logout(&self, http: &Http) {
        let _ = http
            .send(
                reqwest::Method::POST,
                &format!("{}/logout", self.base),
                Some(&json!({})),
                Some(&self.token),
                &self.host,
            )
            .await;
    }

    async fn get(&self, http: &Http, path: &str) -> Result<Vec<u8>, LiveError> {
        http.send(
            reqwest::Method::GET,
            &format!("{}{path}", self.base),
            None,
            Some(&self.token),
            &self.host,
        )
        .await
    }

    async fn post(&self, http: &Http, path: &str, body: &Value) -> Result<Vec<u8>, LiveError> {
        http.send(
            reqwest::Method::POST,
            &format!("{}{path}", self.base),
            Some(body),
            Some(&self.token),
            &self.host,
        )
        .await
    }

    /// A served collection's answer, as the JSON list the core decodes: a list route's
    /// answer as it is, or every object type queried (`POST /query`, up to 500 each)
    /// for `midgard.objects`.
    pub async fn list(&self, http: &Http, collection: &str) -> Result<String, LiveError> {
        if let Some((_, path)) = LISTS.iter().find(|(c, _)| *c == collection) {
            let body = self.get(http, path).await?;
            return String::from_utf8(body)
                .map_err(|_| LiveError::Malformed(format!("{}: not UTF-8", self.host)));
        }
        if collection != OBJECTS {
            return Ok("[]".into());
        }
        let types = json_of(&self.get(http, "/object-types").await?, &self.host)?;
        let mut all = Vec::new();
        for t in types.as_array().cloned().unwrap_or_default() {
            let Some(api) = t.get("apiName").and_then(Value::as_str) else {
                continue;
            };
            let answer = json_of(
                &self
                    .post(
                        http,
                        "/query",
                        &json!({ "objectType": api, "maxResults": 500 }),
                    )
                    .await?,
                &self.host,
            )?;
            all.extend(
                answer
                    .get("results")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default(),
            );
        }
        Ok(Value::Array(all).to_string())
    }

    /// One of Midgard's actions on the gateway: its answer (with the gateway's own
    /// `auditId`), or why not. `None` if the gateway does not run this verb.
    pub async fn run(
        &self,
        http: &Http,
        verb: &str,
        target: &str,
        params: &[(String, String)],
    ) -> Option<Result<(Option<String>, String), LiveError>> {
        let (path, body) = call(verb, target, params, self)?;
        Some(match self.post(http, &path, &body).await {
            Ok(answer) => {
                let audit = serde_json::from_slice::<Value>(&answer)
                    .ok()
                    .and_then(|v| v.get("auditId").and_then(Value::as_str).map(str::to_string));
                Ok((audit, String::from_utf8_lossy(&answer).into_owned()))
            }
            Err(e) => Err(e),
        })
    }
}

/// A parameter's JSON value (`where`), or its text.
fn value(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string()))
}

/// One of the console's actions as the gateway's call: its path and body, as
/// `LiveRoutes.call`; `None` for a verb the gateway does not run.
pub fn call(
    verb: &str,
    target: &str,
    params: &[(String, String)],
    s: &Live,
) -> Option<(String, Value)> {
    let p = |k: &str| {
        params
            .iter()
            .rev()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.as_str())
    };
    let (collection, id) = target.split_once('/').unwrap_or((target, ""));
    let int = |k: &str| p(k).and_then(|v| v.parse::<i64>().ok());
    match verb {
        "midgard.query" if collection == "midgard.objectTypes" => {
            let mut b = Map::new();
            b.insert("objectType".into(), json!(id));
            b.insert("maxResults".into(), json!(int("maxResults").unwrap_or(5)));
            if let Some(w) = p("where") {
                b.insert("where".into(), value(w));
            }
            if let Some(o) = p("orderBy").filter(|o| !o.is_empty()) {
                b.insert("orderBy".into(), json!(o));
            }
            if p("descending") == Some("true") {
                b.insert("descending".into(), json!(true));
            }
            if let Some(off) = int("offset") {
                b.insert("offset".into(), json!(off));
            }
            Some(("/query".into(), Value::Object(b)))
        }
        "midgard.searchAround" if collection == "midgard.objectTypes" => {
            let seed = p("seedId").filter(|s| !s.is_empty()).unwrap_or("*");
            let mut b = Map::new();
            b.insert("seedId".into(), json!(format!("{id}/{seed}")));
            b.insert("hops".into(), json!(int("hops").unwrap_or(2)));
            if let Some(l) = int("limit") {
                b.insert("limit".into(), json!(l));
            }
            Some(("/search-around".into(), Value::Object(b)))
        }
        "midgard.simulatePolicy" => Some((
            "/policy/simulate".into(),
            json!({
                "subject": s.subject,
                "purpose": p("purpose").unwrap_or(&s.purpose),
                "clearance": s.clearance,
                "roles": s.roles,
                "marking": p("marking").unwrap_or("open"),
            }),
        )),
        "midgard.requestApproval" => Some((
            "/approvals".into(),
            json!({ "actionType": p("actionType").unwrap_or(""), "target": id }),
        )),
        "midgard.decideApproval" => {
            let decision = if p("approve") == Some("true") {
                "approve"
            } else {
                "reject"
            };
            let escaped: String = id
                .bytes()
                .map(|b| match b {
                    b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                        (b as char).to_string()
                    }
                    _ => format!("%{b:02X}"),
                })
                .collect();
            Some((format!("/approvals/{escaped}/{decision}"), json!({})))
        }
        "midgard.applyAction" => {
            let mut b =
                json!({ "actionType": p("actionType").unwrap_or(""), "params": { "target": id } });
            if let Some(t) = p("humanGateToken").filter(|t| !t.is_empty()) {
                b["humanGateToken"] = json!(t);
            }
            Some(("/actions".into(), b))
        }
        _ => None,
    }
}

/// What the window may know of the session: never the token.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveInfo {
    pub host: String,
    pub transport: &'static str,
    pub subject: String,
    pub clearance: String,
    pub compartments: Vec<String>,
    pub purpose: String,
}

impl From<&Live> for LiveInfo {
    fn from(l: &Live) -> Self {
        LiveInfo {
            host: l.host.clone(),
            transport: l.transport,
            subject: l.subject.clone(),
            clearance: l.clearance.clone(),
            compartments: l.compartments.clone(),
            purpose: l.purpose.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live() -> Live {
        Live {
            base: "https://gw.example.org/api/v1".into(),
            host: "gw.example.org".into(),
            transport: "HTTPS",
            token: "secret-token".into(),
            subject: "a.user".into(),
            clearance: "restricted".into(),
            roles: vec!["operator".into()],
            compartments: vec![],
            purpose: "operations".into(),
        }
    }

    #[test]
    fn only_https_or_loopback_http_without_credentials_has_an_origin() {
        assert_eq!(
            origin("https://GW.example.org/api/v1").as_deref(),
            Some("https://gw.example.org:443")
        );
        assert_eq!(
            origin("http://127.0.0.1:7710/api/v1").as_deref(),
            Some("http://127.0.0.1:7710")
        );
        assert_eq!(
            origin("http://localhost:7710/x").as_deref(),
            Some("http://localhost:7710")
        );
        assert_eq!(
            origin("http://[::1]:7710/x").as_deref(),
            Some("http://[::1]:7710")
        );
        assert_eq!(
            origin("http://gw.example.org/api/v1"),
            None,
            "plain http off this device"
        );
        assert_eq!(origin("http://127.0.0.2:7710/"), None, "only 127.0.0.1");
        assert_eq!(
            origin("https://user:pw@gw.example.org/"),
            None,
            "no credentials in a URL"
        );
        assert_eq!(origin("ftp://gw.example.org/"), None);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_origin_not_on_the_list_is_never_reached() {
        let http = Http::new();
        http.allow_only(["https://gw.example.org:443".to_string()]);
        let e = http
            .send(
                reqwest::Method::GET,
                "https://elsewhere.example.org/api/v1/audit",
                None,
                Some("t"),
                "elsewhere.example.org",
            )
            .await
            .unwrap_err();
        assert_eq!(
            e,
            LiveError::Unreachable(
                "elsewhere.example.org is not on the list of addresses this app may reach".into()
            )
        );
    }

    #[test]
    fn the_routes_are_the_mac_apps() {
        let s = live();
        let ps = |v: &[(&str, &str)]| {
            v.iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect::<Vec<_>>()
        };
        let (path, body) = call(
            "midgard.query",
            "midgard.objectTypes/aircraft",
            &ps(&[
                ("maxResults", "2"),
                ("where", r#"[{"property":"*","op":"contains","value":"x"}]"#),
                ("descending", "true"),
            ]),
            &s,
        )
        .unwrap();
        assert_eq!(path, "/query");
        assert_eq!(body["objectType"], "aircraft");
        assert_eq!(body["maxResults"], 2);
        assert_eq!(body["where"][0]["op"], "contains");
        assert_eq!(body["descending"], true);
        let (path, body) = call(
            "midgard.searchAround",
            "midgard.objectTypes/aircraft",
            &ps(&[("seedId", "1000"), ("hops", "3")]),
            &s,
        )
        .unwrap();
        assert_eq!(
            (
                path.as_str(),
                body["seedId"].as_str(),
                body["hops"].as_i64()
            ),
            ("/search-around", Some("aircraft/1000"), Some(3))
        );
        let (path, _) = call(
            "midgard.decideApproval",
            "midgard.approvals/APR 1/x",
            &ps(&[("approve", "true")]),
            &s,
        )
        .unwrap();
        assert_eq!(path, "/approvals/APR%201%2Fx/approve");
        let (_, body) = call(
            "midgard.simulatePolicy",
            "midgard.policies/*",
            &ps(&[("marking", "restricted")]),
            &s,
        )
        .unwrap();
        assert_eq!(
            (body["subject"].as_str(), body["purpose"].as_str()),
            (Some("a.user"), Some("operations"))
        );
        let (path, body) = call(
            "midgard.applyAction",
            "midgard.objects/aircraft/1000",
            &ps(&[("actionType", "a"), ("humanGateToken", "APR-1")]),
            &s,
        )
        .unwrap();
        assert_eq!(
            (
                path.as_str(),
                body["params"]["target"].as_str(),
                body["humanGateToken"].as_str()
            ),
            ("/actions", Some("aircraft/1000"), Some("APR-1"))
        );
        assert!(
            call("admin.approve", "admin.approvals/A-1", &[], &s).is_none(),
            "Admin is not served"
        );
        assert!(
            call("midgard.query", "midgard.objects/x", &[], &s).is_none(),
            "a query names a type"
        );
        assert!(
            serves("midgard.audit")
                && serves("midgard.objects")
                && !serves("admin.approvals")
                && !serves("heimdall.tracks")
        );
    }

    #[test]
    fn the_token_never_shows() {
        let s = live();
        assert!(!format!("{s:?}").contains("secret-token"));
        let info = serde_json::to_string(&LiveInfo::from(&s)).unwrap();
        assert!(!info.contains("secret-token"), "{info}");
    }
}

/// The live connection the commands share: the client, the session if signed in, and
/// the answers of actions run on the gateway, read back as the core's are.
pub struct LiveState {
    pub http: Http,
    live: std::sync::Mutex<Option<Live>>,
    /// The gateway's origin while connecting or live, and the user's feeds' origins:
    /// together, the allow-list (as the Mac app's `UserHTTP`).
    gateway_origin: std::sync::Mutex<Option<String>>,
    feed_origins: std::sync::Mutex<Vec<String>>,
    actions: std::sync::Mutex<std::collections::HashMap<String, LiveAnswer>>,
    next: std::sync::atomic::AtomicU64,
}

/// An action run on the gateway, kept for `action_status`.
#[derive(Debug, Clone)]
pub enum LiveAnswer {
    Applied {
        audit: Option<String>,
        result: String,
    },
    Refused(String),
}

/// Ids of actions run on the gateway, told apart from the core's.
pub const LIVE_ACTION_PREFIX: &str = "live-";

impl LiveState {
    pub fn new() -> Self {
        LiveState {
            http: Http::new(),
            live: std::sync::Mutex::new(None),
            gateway_origin: std::sync::Mutex::new(None),
            feed_origins: std::sync::Mutex::new(Vec::new()),
            actions: std::sync::Mutex::new(Default::default()),
            next: std::sync::atomic::AtomicU64::new(1),
        }
    }

    /// Recompute the allow-list from the gateway and the feeds.
    fn allow(&self) {
        let mut all: Vec<String> = self
            .feed_origins
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if let Some(g) = self
            .gateway_origin
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
        {
            all.push(g);
        }
        self.http.allow_only(all);
    }

    fn set_gateway_origin(&self, o: Option<String>) {
        *self
            .gateway_origin
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = o;
        self.allow();
    }

    /// The feeds' origins, as the feeds change.
    pub fn set_feed_origins(&self, origins: Vec<String>) {
        *self.feed_origins.lock().unwrap_or_else(|p| p.into_inner()) = origins;
        self.allow();
    }

    /// The session, if signed in.
    pub fn current(&self) -> Option<Live> {
        self.live.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Sign in to the gateway at `base` (already checked by the core).
    pub async fn connect(
        &self,
        base: &str,
        username: &str,
        password: &str,
        code: Option<&str>,
    ) -> Result<Live, LiveError> {
        self.set_gateway_origin(origin(base));
        match login(&self.http, base, username, password, code).await {
            Ok(l) => {
                *self.live.lock().unwrap_or_else(|p| p.into_inner()) = Some(l.clone());
                Ok(l)
            }
            Err(e) => {
                self.set_gateway_origin(None);
                Err(e)
            }
        }
    }

    /// Sign out (best effort) and forget the session; nothing is reachable after.
    pub async fn disconnect(&self) {
        let l = self.live.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(l) = l {
            l.logout(&self.http).await;
        }
        self.set_gateway_origin(None);
        self.actions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
    }

    /// The gateway ended the session (401): forget it.
    pub fn signed_out(&self) {
        *self.live.lock().unwrap_or_else(|p| p.into_inner()) = None;
        self.set_gateway_origin(None);
    }

    /// Keep an action's answer; its id for `action_status`.
    pub fn keep(&self, answer: LiveAnswer) -> String {
        let n = self.next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let id = format!("{LIVE_ACTION_PREFIX}{n}");
        self.actions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id.clone(), answer);
        id
    }

    /// An action's answer, by id.
    pub fn answer(&self, id: &str) -> Option<LiveAnswer> {
        self.actions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)
            .cloned()
    }
}
