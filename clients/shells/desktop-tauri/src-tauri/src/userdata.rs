//! Your Data: the user's own files, feeds and their layers on Heimdall's picture. The
//! Windows port of the Mac app's `UserDataModel` and `PictureUserLayers`
//! (clients/shells/apple/Sources/MidgardKit/UserData/). `[FR-C-5]` `[FR-H-1]` `[DD-1]`
//! `[RF-CL-5]`
//!
//! The core checks, seals and audits an import (`import_data`), restores it after each
//! sign-in, parses feeds' observations (`parse_observations`) and keeps Heimdall's feed
//! rows (`set_user_feeds`). The host reads the files the window hands it, keeps the
//! sealed copy and its generation (`store.rs`), and polls the feeds, through the same
//! allow-listed client as the gateway (`live.rs`), only while Heimdall's picture is
//! open. No feed request carries a credential.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use midgard_client_ffi::{self as ffi, NamedFile, UserLayerInfo};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::live::{self, LiveState};
use crate::session::Session;

/// The largest file read, as the Mac app's (and the core's) limit.
pub const MAX_FILE: usize = 16 * 1024 * 1024;
/// A feed is polled no more often than this.
pub const MIN_INTERVAL: u64 = 30;

/// A feed the user added: a name (its layer's), an address, an interval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedConfig {
    pub id: String,
    pub name: String,
    pub url: String,
    pub interval: u64,
}

/// A feed's last answer.
#[derive(Debug, Clone, Default)]
struct FeedState {
    layers: Vec<UserLayerInfo>,
    error: Option<String>,
    last_fetch: Option<u64>,
}

/// The feeds, their last answers and their pollers.
pub struct UserData {
    states: Mutex<HashMap<String, FeedState>>,
    followers: Mutex<usize>,
    pollers: Mutex<HashMap<String, tauri::async_runtime::JoinHandle<()>>>,
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// A file the window read and hands over.
#[derive(Debug, Deserialize)]
pub struct DroppedFile {
    pub name: String,
    pub text: String,
}

/// Split the files into the ontology (named `ontology.json`, or any JSON object with an
/// `objectTypes` key) and the data files, as the Mac app's `read`; refuse what it
/// refuses. Only the file name is kept, never a path.
pub fn sort_files(files: Vec<DroppedFile>) -> Result<(Option<NamedFile>, Vec<NamedFile>), String> {
    let mut ontology: Option<NamedFile> = None;
    let mut data = Vec::new();
    for f in files {
        let name = f
            .name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(&f.name)
            .to_string();
        if f.text.len() > MAX_FILE {
            return Err(format!(
                "{name}: larger than 16 MiB; split it into several files"
            ));
        }
        let is_ontology = name.eq_ignore_ascii_case("ontology.json")
            || serde_json::from_str::<Value>(&f.text)
                .ok()
                .is_some_and(|v| v.get("objectTypes").is_some());
        let file = NamedFile { name, text: f.text };
        if is_ontology {
            if ontology.is_some() {
                return Err("pick one ontology.json, not two".into());
            }
            ontology = Some(file);
        } else {
            data.push(file);
        }
    }
    Ok((ontology, data))
}

/// The feeds the user keeps, read from the store (`[]` if none or unreadable).
pub fn feeds(session: &Session) -> Vec<FeedConfig> {
    serde_json::from_str(&session.feeds_json()).unwrap_or_default()
}

impl UserData {
    pub fn new() -> Self {
        UserData {
            states: Mutex::new(HashMap::new()),
            followers: Mutex::new(0),
            pollers: Mutex::new(HashMap::new()),
        }
    }

    /// Put the feeds' origins on the allow-list, as they are now.
    pub fn allow_feeds(&self, session: &Session, gateway: &LiveState) {
        let origins = feeds(session)
            .iter()
            .filter_map(|f| live::origin(&f.url))
            .collect();
        gateway.set_feed_origins(origins);
    }

    /// Add (or, with an id, change) a feed: a name, an address by the core's rule, an
    /// interval of at least 30 s. The refusal in the Mac app's words, if any.
    pub fn save_feed(
        &self,
        app: &tauri::AppHandle,
        id: Option<String>,
        name: &str,
        url: &str,
        interval: u64,
    ) -> Result<(), String> {
        use tauri::Manager;
        let session = app.state::<Session>();
        let gateway = app.state::<LiveState>();
        let (session, gateway) = (session.inner(), gateway.inner());
        let name = name.trim();
        if name.is_empty() {
            return Err("Give the feed a name: it names its layer on the picture.".into());
        }
        let checked = ffi::check_feed_address(url.trim().to_string()).map_err(|e| match e {
            ffi::ClientError::Refused { reason } => reason,
            _ => format!("Refusing a feed URL that does not parse: {url}"),
        })?;
        let feed = FeedConfig {
            id: id.unwrap_or_else(|| format!("feed-{}-{}", now(), rand_suffix())),
            name: name.to_string(),
            url: checked,
            interval: interval.max(MIN_INTERVAL),
        };
        let mut all = feeds(session);
        match all.iter_mut().find(|f| f.id == feed.id) {
            Some(f) => *f = feed.clone(),
            None => all.push(feed.clone()),
        }
        session
            .save_feeds_json(&serde_json::to_string(&all).unwrap_or_else(|_| "[]".into()))
            .map_err(|e| e.to_string())?;
        self.allow_feeds(session, gateway);
        if *self.followers.lock().unwrap_or_else(|p| p.into_inner()) > 0 {
            self.restart(app, feed);
        }
        self.push_rows(session);
        Ok(())
    }

    /// Take a feed away, with its layer.
    pub fn remove_feed(
        &self,
        session: &Session,
        gateway: &LiveState,
        id: &str,
    ) -> Result<(), String> {
        if let Some(t) = self
            .pollers
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(id)
        {
            t.abort();
        }
        self.states
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(id);
        let all: Vec<FeedConfig> = feeds(session).into_iter().filter(|f| f.id != id).collect();
        session
            .save_feeds_json(&serde_json::to_string(&all).unwrap_or_else(|_| "[]".into()))
            .map_err(|e| e.to_string())?;
        self.allow_feeds(session, gateway);
        self.push_rows(session);
        Ok(())
    }

    /// Heimdall's picture opened (`on`) or closed: poll every feed while one is open.
    pub fn follow(&self, app: &tauri::AppHandle, session: &Session, on: bool) {
        let mut n = self.followers.lock().unwrap_or_else(|p| p.into_inner());
        if on {
            *n += 1;
            if *n == 1 {
                drop(n);
                for f in feeds(session) {
                    self.restart(app, f);
                }
            }
        } else {
            *n = n.saturating_sub(1);
            if *n == 0 {
                drop(n);
                for (_, t) in self
                    .pollers
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .drain()
                {
                    t.abort();
                }
            }
        }
    }

    /// Stop every feed's polling (locking, or resetting this device). Heimdall's page
    /// starts them again when it opens after the next sign-in.
    pub fn stop(&self, _app: &tauri::AppHandle) {
        *self.followers.lock().unwrap_or_else(|p| p.into_inner()) = 0;
        for (_, t) in self
            .pollers
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .drain()
        {
            t.abort();
        }
        self.states
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
    }

    fn restart(&self, app: &tauri::AppHandle, feed: FeedConfig) {
        use tauri::Manager;
        let app = app.clone();
        let id = feed.id.clone();
        let task = tauri::async_runtime::spawn(async move {
            loop {
                {
                    let data = app.state::<UserData>();
                    let session = app.state::<Session>();
                    let gateway = app.state::<LiveState>();
                    data.poll(&session, &gateway, &feed).await;
                }
                tokio::time::sleep(Duration::from_secs(feed.interval.max(MIN_INTERVAL))).await;
            }
        });
        if let Some(old) = self
            .pollers
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id, task)
        {
            old.abort();
        }
    }

    /// Fetch a feed once (no credential) and parse its observations (the core's parser).
    async fn poll(&self, session: &Session, gateway: &LiveState, feed: &FeedConfig) {
        let host = reqwest::Url::parse(&feed.url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_else(|| feed.url.clone());
        let answer = gateway
            .http
            .send(reqwest::Method::GET, &feed.url, None, None, &host)
            .await;
        let mut state = FeedState {
            last_fetch: Some(now()),
            ..FeedState::default()
        };
        match answer {
            Ok(body) => match ffi::parse_observations(
                feed.name.clone(),
                String::from_utf8_lossy(&body).into_owned(),
            ) {
                Ok(layers) => state.layers = layers,
                Err(ffi::ClientError::Refused { reason }) => state.error = Some(reason),
                Err(_) => state.error = Some(format!("{host}: the answer could not be read")),
            },
            Err(e) => state.error = Some(e.message()),
        }
        self.states
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(feed.id.clone(), state);
        self.push_rows(session);
    }

    /// Heimdall's feed rows for the user's own: each imported observations layer and
    /// each feed URL, as the Mac app's `pushFeedRows`.
    pub fn push_rows(&self, session: &Session) {
        let mut rows = Vec::new();
        for layer in session.user_data_summary().layers {
            rows.push(ffi::UserFeed {
                id: format!("file:{}:{}", layer.source, layer.feed),
                name: layer.feed.clone(),
                kind: "observations file".into(),
                rate: "file".into(),
                status_label: "UNVERIFIED FEED".into(),
                failing: false,
            });
        }
        let states = self
            .states
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        for f in feeds(session) {
            let error = states.get(&f.id).and_then(|s| s.error.clone());
            rows.push(ffi::UserFeed {
                id: format!("url:{}", f.id),
                name: f.name.clone(),
                kind: "feed URL".into(),
                rate: format!("every {} s", f.interval),
                status_label: error.as_ref().map_or_else(
                    || "UNVERIFIED FEED".into(),
                    |e| format!("UNVERIFIED FEED · {e}"),
                ),
                failing: error.is_some(),
            });
        }
        let _ = session.set_user_feeds(rows);
    }

    /// Each feed's state, for the Your Data page.
    pub fn feed_views(&self, session: &Session) -> Vec<FeedView> {
        let states = self
            .states
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        feeds(session)
            .into_iter()
            .map(|f| {
                let s = states.get(&f.id).cloned().unwrap_or_default();
                FeedView {
                    observations: s.layers.iter().map(|l| l.total).sum(),
                    error: s.error,
                    last_fetch: s.last_fetch,
                    config: f,
                }
            })
            .collect()
    }

    /// The layers on Heimdall's picture: each imported observation file's and each feed's
    /// last answer ("UNVERIFIED FEED"), and, while no gateway is connected, one per
    /// imported object type whose objects carry a position, from the objects this
    /// persona may read ("IMPORTED"), as the Mac app's `refreshUserLayers`.
    pub fn layers(&self, session: &Session, live: bool) -> Vec<MapLayer> {
        let summary = session.user_data_summary();
        let mut out = Vec::new();
        for l in &summary.layers {
            out.push(MapLayer::observations(
                format!("file:{}:{}", l.source, l.feed),
                "file",
                l,
            ));
        }
        let states = self
            .states
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        for f in feeds(session) {
            if let Some(s) = states.get(&f.id) {
                for l in &s.layers {
                    out.push(MapLayer::observations(
                        format!("url:{}:{}", f.id, l.feed),
                        "feed",
                        l,
                    ));
                }
            }
        }
        if !summary.type_ids.is_empty() && !live {
            let mut by_type: HashMap<String, (u32, Vec<MapPoint>)> = HashMap::new();
            for row in session.rows("midgard.objects").unwrap_or_default() {
                let Some(json) = row.json else { continue };
                let Ok(o) = serde_json::from_str::<Value>(&json) else {
                    continue;
                };
                let Some(type_id) = o.get("typeId").and_then(Value::as_str) else {
                    continue;
                };
                if !summary.type_ids.iter().any(|t| t == type_id) {
                    continue;
                }
                let entry = by_type.entry(type_id.to_string()).or_default();
                entry.0 += 1;
                let values = o.get("propertyValues").cloned().unwrap_or_default();
                if let Some((lat, lon)) = position(&values) {
                    let id = o
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let label = values
                        .get("name")
                        .and_then(Value::as_str)
                        .map_or_else(|| id.clone(), str::to_string);
                    entry.1.push(MapPoint {
                        id,
                        label,
                        kind: type_id.to_string(),
                        lat,
                        lon,
                        observed_at: None,
                    });
                }
            }
            let mut types: Vec<_> = by_type
                .into_iter()
                .filter(|(_, (_, p))| !p.is_empty())
                .collect();
            types.sort_by(|a, b| a.0.cmp(&b.0));
            for (type_id, (total, points)) in types {
                out.push(MapLayer {
                    id: format!("objects:{type_id}"),
                    name: format!("{type_id} · IMPORTED"),
                    origin: "objects",
                    total,
                    points,
                });
            }
        }
        out
    }
}

/// A position from float-like properties, in range (`lat`/`latitude`,
/// `lon`/`lng`/`longitude`), as the Mac app's `position`.
fn position(values: &Value) -> Option<(f64, f64)> {
    let obj = values.as_object()?;
    let find = |names: &[&str]| {
        obj.iter().find_map(|(k, v)| {
            if !names.contains(&k.to_lowercase().as_str()) {
                return None;
            }
            let x = match v {
                Value::Number(n) => n.as_f64(),
                Value::String(s) => s.trim().parse::<f64>().ok(),
                _ => None,
            }?;
            x.is_finite().then_some(x)
        })
    };
    let lat = find(&["lat", "latitude"])?;
    let lon = find(&["lon", "lng", "longitude"])?;
    ((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon)).then_some((lat, lon))
}

fn rand_suffix() -> u64 {
    // An id need only be unique among this device's feeds: the clock's nanoseconds do.
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0)
}

/// A feed as the Your Data page shows it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedView {
    #[serde(flatten)]
    pub config: FeedConfig,
    pub observations: u32,
    pub error: Option<String>,
    pub last_fetch: Option<u64>,
}

/// A point on Heimdall's picture.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MapPoint {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub lat: f64,
    pub lon: f64,
    pub observed_at: Option<i64>,
}

/// A layer of the user's on Heimdall's picture.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MapLayer {
    pub id: String,
    /// "<feed> · UNVERIFIED FEED" or "<type> · IMPORTED".
    pub name: String,
    /// `file`, `feed` or `objects`.
    pub origin: &'static str,
    pub total: u32,
    pub points: Vec<MapPoint>,
}

impl MapLayer {
    fn observations(id: String, origin: &'static str, l: &UserLayerInfo) -> Self {
        MapLayer {
            id,
            name: format!("{} · UNVERIFIED FEED", l.feed),
            origin,
            total: l.total,
            points: l
                .points
                .iter()
                .map(|p| MapPoint {
                    id: p.id.clone(),
                    label: p.label.clone(),
                    kind: p.kind.clone(),
                    lat: p.lat,
                    lon: p.lon,
                    observed_at: Some(p.observed_at),
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ontology_is_found_by_name_or_by_shape_and_only_one_is_taken() {
        let f = |n: &str, t: &str| DroppedFile {
            name: n.into(),
            text: t.into(),
        };
        let (o, d) = sort_files(vec![
            f("C:\\data\\Ontology.JSON", "{}"),
            f("rows.jsonl", "{}"),
        ])
        .unwrap();
        assert_eq!(
            o.unwrap().name,
            "Ontology.JSON",
            "the name only, never the path"
        );
        assert_eq!(d.len(), 1);
        let (o, _) = sort_files(vec![f("types.json", r#"{"objectTypes":[]}"#)]).unwrap();
        assert!(
            o.is_some(),
            "a JSON object with objectTypes is the ontology"
        );
        assert_eq!(
            sort_files(vec![
                f("ontology.json", "{}"),
                f("b.json", r#"{"objectTypes":[]}"#)
            ])
            .unwrap_err(),
            "pick one ontology.json, not two"
        );
        let big = "x".repeat(MAX_FILE + 1);
        assert_eq!(
            sort_files(vec![f("big.json", &big)]).unwrap_err(),
            "big.json: larger than 16 MiB; split it into several files"
        );
    }

    #[test]
    fn a_position_is_read_as_the_mac_app_reads_it() {
        assert_eq!(
            position(&serde_json::json!({"lat": "51.5", "Lon": -0.12})),
            Some((51.5, -0.12))
        );
        assert_eq!(
            position(&serde_json::json!({"latitude": 10, "longitude": 20})),
            Some((10.0, 20.0))
        );
        assert_eq!(
            position(&serde_json::json!({"lat": 91, "lon": 0})),
            None,
            "out of range"
        );
        assert_eq!(position(&serde_json::json!({"lat": "x", "lon": 0})), None);
        assert_eq!(position(&serde_json::json!({"name": "a"})), None);
    }
}
