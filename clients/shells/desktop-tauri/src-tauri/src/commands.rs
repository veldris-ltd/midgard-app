//! The commands the webview may invoke: one per session step the consoles need, and
//! nothing else. Each is listed in `build.rs` (so Tauri generates its permission) and
//! granted by name in `capabilities/default.json`; `tests.rs` keeps the three lists
//! equal. No command returns key material or a file path, and none takes a path.
//! `[FR-C-1]` `[DD-6]` `[AC-RF-CL-5b]` `[RF-CL-5]`
//!
//! What crosses to the webview is JSON in the shapes below (camelCase, as the
//! TypeScript SDK names fields); each console row is the JSON the core decoded it from
//! (`JsonRow::json`), so the consoles render it exactly as they render their mocks.

use serde::{Deserialize, Serialize};
use tauri::{Manager, State};

use midgard_client_ffi as ffi;

use crate::idle::Idle;
use crate::live::{self, LiveAnswer, LiveError, LiveInfo, LiveState};
use crate::server_check;
use crate::server_image::{self, Phase, ServerImage};
use crate::server_plan::{self, ServerPlan};
use crate::session::{RestoreOutcome, Session};
use crate::userdata::{self, DroppedFile, FeedView, MapLayer, UserData};

/// Every command, in the order `build.rs` and the capability list them (`tests.rs`
/// checks the three agree).
#[cfg_attr(not(test), allow(dead_code))]
pub const COMMANDS: &[&str] = &[
    "data_source",
    "enrolled",
    "enrol",
    "personas",
    "collections",
    "sign_in",
    "persona",
    "switch_persona",
    "lock",
    "status",
    "set_offline",
    "sync_now",
    "rows",
    "request_action",
    "action_status",
    "gateway_status",
    "connect_gateway",
    "disconnect_gateway",
    "user_data",
    "import_data",
    "remove_imported_data",
    "save_feed",
    "remove_feed",
    "follow_feeds",
    "user_layers",
    "data_chip",
    "dismiss_invite",
    "touch",
    "reset_device",
    "server_check",
    "server_plan",
    "server_image",
    "server_image_fetch",
    "server_image_cancel",
];

/// An error as the window shows it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandError {
    /// What failed, in words.
    pub message: String,
}

impl<E: std::fmt::Display> From<E> for CommandError {
    fn from(e: E) -> Self {
        CommandError {
            message: e.to_string(),
        }
    }
}

type Answer<T> = Result<T, CommandError>;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Persona {
    id: String,
    display: String,
    role: String,
    clearance_label: String,
    roles: Vec<String>,
}

impl From<ffi::PersonaInfo> for Persona {
    fn from(p: ffi::PersonaInfo) -> Self {
        Persona {
            id: p.id,
            display: p.display,
            role: p.role,
            clearance_label: p.clearance_label,
            roles: p.roles,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Collection {
    name: String,
    row_type: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Chips {
    sync_phase: &'static str,
    pending: u32,
    last_sync: Option<u64>,
    tier: &'static str,
    tier_reason: String,
    custody_floor: String,
    hardware_wrapped: bool,
}

impl From<ffi::StatusChips> for Chips {
    fn from(c: ffi::StatusChips) -> Self {
        Chips {
            sync_phase: match c.sync.phase {
                ffi::SyncPhase::Synced => "synced",
                ffi::SyncPhase::Syncing => "syncing",
                ffi::SyncPhase::Offline => "offline",
                ffi::SyncPhase::Conflict => "conflict",
            },
            pending: c.sync.pending,
            last_sync: c.sync.last_sync,
            tier: match c.tier.tier {
                ffi::InferenceTier::OnDevice => "on-device",
                ffi::InferenceTier::Remote => "remote",
                ffi::InferenceTier::Hybrid => "hybrid",
                ffi::InferenceTier::Disabled => "disabled",
            },
            tier_reason: c.tier.reason,
            custody_floor: c.custody.floor,
            hardware_wrapped: c.custody.hardware_wrapped,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignedIn {
    persona: Persona,
    chips: Chips,
    /// `fresh`, `restored`, `restored-pending-dropped`, `discarded-stale` or
    /// `discarded-unreadable`.
    restore: &'static str,
    kept: u32,
}

fn signed_in((info, outcome): (ffi::SessionInfo, RestoreOutcome)) -> SignedIn {
    let (restore, kept) = match outcome {
        RestoreOutcome::Fresh => ("fresh", 0),
        RestoreOutcome::Restored {
            kept,
            pending_dropped: false,
        } => ("restored", kept),
        RestoreOutcome::Restored {
            kept,
            pending_dropped: true,
        } => ("restored-pending-dropped", kept),
        RestoreOutcome::DiscardedStale => ("discarded-stale", 0),
        RestoreOutcome::DiscardedUnreadable => ("discarded-unreadable", 0),
    };
    SignedIn {
        persona: info.persona.into(),
        chips: info.chips.into(),
        restore,
        kept,
    }
}

fn level(l: ffi::MarkingLevelChip) -> &'static str {
    match l {
        ffi::MarkingLevelChip::Open => "open",
        ffi::MarkingLevelChip::Internal => "internal",
        ffi::MarkingLevelChip::Restricted => "restricted",
        ffi::MarkingLevelChip::Confidential => "confidential",
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    position: u32,
    id: Option<String>,
    marking_level: &'static str,
    marking_label: String,
    withheld: bool,
    /// `verified`, `device` or `unsigned` on an audit row.
    signature: Option<&'static str>,
    /// The row itself; absent when withheld.
    item: Option<Box<serde_json::value::RawValue>>,
}

impl TryFrom<ffi::JsonRow> for Row {
    type Error = CommandError;

    fn try_from(r: ffi::JsonRow) -> Result<Self, CommandError> {
        let item = match r.json {
            Some(text) => Some(serde_json::value::RawValue::from_string(text)?),
            None => None,
        };
        Ok(Row {
            position: r.position,
            id: r.id,
            marking_level: level(r.marking.level),
            marking_label: r.marking.label,
            withheld: r.withheld,
            signature: r.signature.map(|s| match s {
                ffi::SignatureStatus::Verified => "verified",
                ffi::SignatureStatus::Device => "device",
                ffi::SignatureStatus::Unsigned => "unsigned",
            }),
            item,
        })
    }
}

/// An action as the webview asks for it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionRequest {
    /// `<console>.<verb>`.
    verb: String,
    /// `<collection>/<row id>`.
    target: String,
    #[serde(default)]
    params: Vec<(String, String)>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Queued {
    action_id: String,
    chips: Chips,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionState {
    action_id: String,
    /// `queued`, `applied`, `refused`, `conflict` or `unknown`.
    state: &'static str,
    reason: Option<String>,
    audit_id: Option<String>,
    result: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Synced {
    pushed: u32,
    merged: u32,
    chips: Chips,
}

// ---- the commands --------------------------------------------------------------------

/// `none`, `demo` or `sample`.
#[tauri::command]
pub fn data_source(session: State<'_, Session>) -> &'static str {
    match session.data_source() {
        ffi::DataSourceKind::None => "none",
        ffi::DataSourceKind::Demo => "demo",
        ffi::DataSourceKind::Sample => "sample",
    }
}

#[tauri::command]
pub fn personas(session: State<'_, Session>) -> Vec<Persona> {
    session.personas().into_iter().map(Persona::from).collect()
}

#[tauri::command]
pub fn collections(session: State<'_, Session>) -> Vec<Collection> {
    session
        .collections()
        .into_iter()
        .map(|c| Collection {
            name: c.name,
            row_type: c.row_type,
        })
        .collect()
}

#[tauri::command(async)]
pub fn sign_in(
    session: State<'_, Session>,
    gateway: State<'_, LiveState>,
    data: State<'_, UserData>,
    idle: State<'_, Idle>,
    persona: String,
) -> Answer<SignedIn> {
    let s = signed_in(session.sign_in(&persona)?);
    // The idle lock's five minutes start now.
    idle.touch();
    // The user's feeds come back with the session: their rows on Heimdall's feed list,
    // and their addresses on the allow-list.
    data.allow_feeds(&session, &gateway);
    data.push_rows(&session);
    Ok(s)
}

/// The signed-in persona, or `null` when the client is locked: a console page asks
/// this first, and sends the user to sign in if there is none.
#[tauri::command(async)]
pub fn persona(session: State<'_, Session>) -> Option<Persona> {
    session.persona().map(Persona::from)
}

#[tauri::command(async)]
pub fn switch_persona(session: State<'_, Session>, persona: String) -> Answer<SignedIn> {
    Ok(signed_in(session.switch_persona(&persona)?))
}

/// Save, lock, and end any gateway session (as the Mac app's lock does).
#[tauri::command]
pub async fn lock(
    app: tauri::AppHandle,
    session: State<'_, Session>,
    gateway: State<'_, LiveState>,
    data: State<'_, UserData>,
) -> Answer<()> {
    gateway.disconnect().await;
    data.stop(&app);
    Ok(session.lock()?)
}

#[tauri::command(async)]
pub fn status(session: State<'_, Session>) -> Answer<Chips> {
    Ok(session.status()?.into())
}

#[tauri::command(async)]
pub fn set_offline(session: State<'_, Session>, offline: bool) -> Answer<Chips> {
    Ok(session.set_offline(offline)?.into())
}

#[tauri::command(async)]
pub fn sync_now(session: State<'_, Session>) -> Answer<Synced> {
    let r = session.sync_now()?;
    Ok(Synced {
        pushed: r.pushed,
        merged: r.merged,
        chips: r.chips.into(),
    })
}

/// A collection's rows. While a gateway is connected, Midgard's collections come from
/// it (nothing withheld: the gateway scoped them already), Admin's are "not served"
/// (empty), and every other console's stay the sample workspace's, as on the Mac.
#[tauri::command]
pub async fn rows(
    session: State<'_, Session>,
    gateway: State<'_, LiveState>,
    collection: String,
) -> Answer<Vec<Row>> {
    if let Some(l) = gateway
        .current()
        .filter(|_| live::is_gateway_console(&collection))
    {
        if !live::serves(&collection) {
            return Ok(Vec::new());
        }
        let row_type = session
            .row_type(&collection)
            .ok_or_else(|| CommandError::from(format!("no such collection: {collection}")))?;
        let json = match l.list(&gateway.http, &collection).await {
            Ok(j) => j,
            Err(e) => return Err(live_failure(&gateway, &l, e)),
        };
        return ffi::gateway_json_rows(row_type, json)
            .map_err(|e| match e {
                ffi::ClientError::Malformed { detail } => {
                    CommandError::from(format!("{}: {detail}", l.host))
                }
                e => CommandError::from(format!("{}: {}", l.host, crate::session::words(&e))),
            })?
            .into_iter()
            .map(Row::try_from)
            .collect();
    }
    session
        .rows(&collection)?
        .into_iter()
        .map(Row::try_from)
        .collect()
}

/// A gateway error as the window shows it, the session dropped if the gateway ended it.
fn live_failure(gateway: &LiveState, l: &live::Live, e: LiveError) -> CommandError {
    if e == LiveError::SignedOut {
        gateway.signed_out();
        return CommandError::from(e.message());
    }
    CommandError::from(format!("{}: {}", l.host, e.message()))
}

/// Queue an action. While a gateway is connected, Midgard's verbs run on it (its answer
/// read back with `action_status`), Admin's are refused, and every other console's
/// stay the core's, as on the Mac.
#[tauri::command]
pub async fn request_action(
    session: State<'_, Session>,
    gateway: State<'_, LiveState>,
    action: ActionRequest,
) -> Answer<Queued> {
    if let Some(l) = gateway
        .current()
        .filter(|_| live::is_gateway_console(&action.verb))
    {
        let answer = if action.verb.starts_with("admin.") {
            LiveAnswer::Refused(format!(
                "Not served by {}: disconnect to act on the sample data.",
                l.host
            ))
        } else {
            match l
                .run(&gateway.http, &action.verb, &action.target, &action.params)
                .await
            {
                None => LiveAnswer::Refused(format!(
                    "Not served by {}: this runs only on the sample data.",
                    l.host
                )),
                Some(Ok((audit, result))) => LiveAnswer::Applied { audit, result },
                Some(Err(e)) => {
                    if e == LiveError::SignedOut {
                        gateway.signed_out();
                    }
                    LiveAnswer::Refused(e.message())
                }
            }
        };
        return Ok(Queued {
            action_id: gateway.keep(answer),
            chips: session.status()?.into(),
        });
    }
    let (action_id, chips) = session.request_action(ffi::ActionInput {
        verb: action.verb,
        target: action.target,
        params: action
            .params
            .into_iter()
            .map(|(key, value)| ffi::KeyValue { key, value })
            .collect(),
    })?;
    Ok(Queued {
        action_id,
        chips: chips.into(),
    })
}

#[tauri::command]
pub async fn action_status(
    session: State<'_, Session>,
    gateway: State<'_, LiveState>,
    action_id: String,
) -> Answer<ActionState> {
    if action_id.starts_with(live::LIVE_ACTION_PREFIX) {
        let answer = gateway.answer(&action_id);
        return Ok(match answer {
            Some(LiveAnswer::Applied { audit, result }) => ActionState {
                action_id,
                state: "applied",
                reason: None,
                audit_id: audit,
                result: Some(result),
            },
            Some(LiveAnswer::Refused(reason)) => ActionState {
                action_id,
                state: "refused",
                reason: Some(reason),
                audit_id: None,
                result: None,
            },
            None => ActionState {
                action_id,
                state: "unknown",
                reason: None,
                audit_id: None,
                result: None,
            },
        });
    }
    let s = session.action_status(&action_id)?;
    Ok(ActionState {
        action_id: s.action_id,
        state: match s.state {
            ffi::ActionState::Queued => "queued",
            ffi::ActionState::Applied => "applied",
            ffi::ActionState::Refused => "refused",
            ffi::ActionState::Conflict => "conflict",
            ffi::ActionState::Unknown => "unknown",
        },
        reason: s.reason,
        audit_id: s.audit_id,
        result: s.result,
    })
}

// ---- setting the device up, and the live gateway ------------------------------------

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Enrolment {
    /// Whether this device is set up (the Mac app's "Set up this device" shows until it is).
    enrolled: bool,
    /// What protects (or will protect) its keys: `tpm` or `dpapi`.
    key_root: &'static str,
}

#[tauri::command(async)]
pub fn enrolled(session: State<'_, Session>) -> Answer<Enrolment> {
    Ok(Enrolment {
        enrolled: session.enrolled()?,
        key_root: session.key_root().word(),
    })
}

/// Set this device up; what protects its keys: `tpm` or `dpapi`.
#[tauri::command(async)]
pub fn enrol(session: State<'_, Session>) -> Answer<&'static str> {
    Ok(session.enrol()?.word())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GatewayStatus {
    /// The session, if signed in to a gateway.
    live: Option<LiveInfo>,
    /// The address and username last signed in with, to fill the form.
    address: String,
    username: String,
}

#[tauri::command(async)]
pub fn gateway_status(session: State<'_, Session>, gateway: State<'_, LiveState>) -> GatewayStatus {
    let (address, username) = session.remembered();
    GatewayStatus {
        live: gateway.current().as_ref().map(LiveInfo::from),
        address,
        username,
    }
}

/// Sign in to an organisation's server. The address is checked by the core (https, or
/// http on this device only); the password is used for this one request and dropped,
/// and the token stays in the host. On success the address and username are kept.
#[tauri::command]
pub async fn connect_gateway(
    session: State<'_, Session>,
    gateway: State<'_, LiveState>,
    address: String,
    username: String,
    password: String,
    code: Option<String>,
) -> Answer<LiveInfo> {
    let address = address.trim().to_string();
    let base = ffi::check_gateway_address(address.clone())
        .map_err(|e| CommandError::from(crate::session::words(&e)))?;
    gateway.disconnect().await;
    let l = gateway
        .connect(&base, &username, &password, code.as_deref())
        .await
        .map_err(|e| CommandError::from(e.message()))?;
    drop(password);
    let _ = session.remember(&address, &username);
    Ok(LiveInfo::from(&l))
}

#[tauri::command]
pub async fn disconnect_gateway(gateway: State<'_, LiveState>) -> Answer<()> {
    gateway.disconnect().await;
    Ok(())
}

// ---- Your Data --------------------------------------------------------------------------

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedFile {
    name: String,
    /// `records` or `observations`.
    kind: &'static str,
    objects: u32,
    links: u32,
    observations: u32,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserDataView {
    ontology_name: Option<String>,
    files: Vec<ImportedFile>,
    type_ids: Vec<String>,
    objects: u32,
    links: u32,
    /// Objects that lack the `operations` purpose: imported, but not readable here.
    unreadable: u32,
    feeds: Vec<FeedView>,
}

#[tauri::command(async)]
pub fn user_data(session: State<'_, Session>, data: State<'_, UserData>) -> UserDataView {
    let s = session.user_data_summary();
    UserDataView {
        ontology_name: s.ontology_name,
        files: s
            .files
            .into_iter()
            .map(|f| ImportedFile {
                name: f.name,
                kind: match f.kind {
                    ffi::DataFileKind::Records => "records",
                    ffi::DataFileKind::Observations => "observations",
                },
                objects: f.objects,
                links: f.links,
                observations: f.observations,
            })
            .collect(),
        type_ids: s.type_ids,
        objects: s.objects,
        links: s.links,
        unreadable: s.unreadable,
        feeds: data.feed_views(&session),
    }
}

/// Import the files the window read (the core checks them all or none, seals and
/// audits the import); the notice, in the Mac app's words.
#[tauri::command(async)]
pub fn import_data(
    session: State<'_, Session>,
    data: State<'_, UserData>,
    files: Vec<DroppedFile>,
) -> Answer<String> {
    let names: Vec<String> = files.iter().map(|f| f.name.clone()).collect();
    let (ontology, files) = userdata::sort_files(files)
        .map_err(|e| CommandError::from(format!("Import refused: {e}")))?;
    let outcome = session.import_data(ontology, files).map_err(|e| match e {
        crate::session::Failure::Client(ffi::ClientError::Refused { reason }) => {
            CommandError::from(format!("Import refused: {reason}"))
        }
        e => CommandError::from(format!("Import refused: {e}")),
    })?;
    data.push_rows(&session);
    let s = &outcome.summary;
    let observations: u32 = s.layers.iter().map(|l| l.total).sum();
    let mut notice = format!(
        "Imported {}: now {} object(s) and {} link(s){}. Recorded as {}.",
        names.join(", "),
        s.objects,
        s.links,
        if observations > 0 {
            format!(", {observations} observation(s)")
        } else {
            String::new()
        },
        outcome.audit_id
    );
    if s.unreadable > 0 {
        notice.push_str(&format!(
            " {} object(s) lack the operations purpose and cannot be read here.",
            s.unreadable
        ));
    }
    Ok(notice)
}

#[tauri::command(async)]
pub fn remove_imported_data(
    session: State<'_, Session>,
    data: State<'_, UserData>,
) -> Answer<String> {
    let audit = session.remove_imported_data()?;
    data.push_rows(&session);
    Ok(format!("Imported data removed. Recorded as {audit}."))
}

#[tauri::command(async)]
pub fn save_feed(
    app: tauri::AppHandle,
    data: State<'_, UserData>,
    id: Option<String>,
    name: String,
    url: String,
    interval: u64,
) -> Answer<()> {
    data.save_feed(&app, id, &name, &url, interval)
        .map_err(CommandError::from)
}

#[tauri::command(async)]
pub fn remove_feed(
    session: State<'_, Session>,
    gateway: State<'_, LiveState>,
    data: State<'_, UserData>,
    id: String,
) -> Answer<()> {
    data.remove_feed(&session, &gateway, &id)
        .map_err(CommandError::from)
}

/// Heimdall's picture opened (`on`) or closed: the feeds are polled only while it is open.
#[tauri::command(async)]
pub fn follow_feeds(
    app: tauri::AppHandle,
    session: State<'_, Session>,
    data: State<'_, UserData>,
    on: bool,
) {
    data.follow(&app, &session, on);
}

/// The user's layers on Heimdall's picture.
#[tauri::command(async)]
pub fn user_layers(
    session: State<'_, Session>,
    gateway: State<'_, LiveState>,
    data: State<'_, UserData>,
) -> Vec<MapLayer> {
    data.layers(&session, gateway.current().is_some())
}

/// The app bar's data chip and the sample-workspace invitation, as the Mac app's
/// `DataSourceChip` and `showsSampleInvite`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DataChip {
    /// The user has imported files ("SAMPLE WORKSPACE + IMPORTED").
    imported: bool,
    feeds: usize,
    /// Show the invitation: not dismissed, no gateway, nothing imported, no feeds.
    invite: bool,
}

#[tauri::command(async)]
pub fn data_chip(session: State<'_, Session>, gateway: State<'_, LiveState>) -> DataChip {
    let imported = !session.user_data_summary().files.is_empty();
    let feeds = userdata::feeds(&session).len();
    DataChip {
        imported,
        feeds,
        invite: !session.invite_dismissed()
            && gateway.current().is_none()
            && !imported
            && feeds == 0,
    }
}

#[tauri::command(async)]
pub fn dismiss_invite(session: State<'_, Session>) -> Answer<()> {
    Ok(session.dismiss_invite()?)
}

// ---- The idle lock, and resetting this device -----------------------------------------

/// The user did something on a page: the idle lock starts its five minutes again.
#[tauri::command(async)]
pub fn touch(idle: State<'_, Idle>) {
    idle.touch();
}

/// Reset this device, as the Mac app's lock screen does: sign out of the gateway, stop
/// the feeds, then the core reloads the sample data and the host deletes its files and
/// the platform key. The app starts again at "Set up this device".
#[tauri::command(async)]
pub async fn reset_device(
    app: tauri::AppHandle,
    session: State<'_, Session>,
    gateway: State<'_, LiveState>,
    data: State<'_, UserData>,
) -> Answer<()> {
    gateway.disconnect().await;
    data.stop(&app);
    gateway.set_feed_origins(Vec::new());
    Ok(session.reset()?)
}

/// Whether this computer can run a Midgard server, or nothing where this build does not
/// offer to set one up. It only looks (`server_check`). `[RC-33]`
#[tauri::command(async)]
pub fn server_check(app: tauri::AppHandle) -> Answer<Option<server_check::ServerCheck>> {
    if !server_check::offered() {
        return Ok(None);
    }
    let data = app.path().app_local_data_dir()?;
    Ok(Some(server_check::check(&data)))
}

/// What the server needs of this computer's settings, or nothing where this build does
/// not offer to set one up. It only looks. `[RC-33]`
#[tauri::command(async)]
pub fn server_plan(app: tauri::AppHandle) -> Answer<Option<ServerPlan>> {
    if !server_check::offered() {
        return Ok(None);
    }
    Ok(Some(server_plan::look(&app.path().app_local_data_dir()?)))
}

/// Where getting Midgard's own Linux has got to, or nothing where this build does not
/// offer to set a server up. `[RC-33]`
#[tauri::command(async)]
pub fn server_image(image: State<'_, ServerImage>) -> Option<Phase> {
    server_check::offered().then(|| image.phase())
}

/// Download Midgard's own Linux for this computer and verify it. It returns at once;
/// `server_image` tells the rest. Nothing is installed. `[RC-33]`
#[tauri::command(async)]
pub fn server_image_fetch(app: tauri::AppHandle, image: State<'_, ServerImage>) -> Answer<()> {
    if !server_check::offered() {
        return Err("this build does not set servers up".into());
    }
    let arch = server_check::linux_arch()
        .ok_or("there is no Midgard server for this computer's processor")?;
    let dir = app.path().app_local_data_dir()?.join(server_image::FOLDER);
    image.start(server_image::Source::release(), dir, arch);
    Ok(())
}

/// Stop the download, and keep nothing of it. `[RC-33]`
#[tauri::command(async)]
pub fn server_image_cancel(image: State<'_, ServerImage>) {
    image.cancel();
}
