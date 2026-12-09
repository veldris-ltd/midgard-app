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
use tauri::State;

use midgard_client_ffi as ffi;

use crate::session::{RestoreOutcome, Session};

/// Every command, in the order `build.rs` and the capability list them (`tests.rs`
/// checks the three agree).
#[cfg_attr(not(test), allow(dead_code))]
pub const COMMANDS: &[&str] = &[
    "data_source",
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
pub fn sign_in(session: State<'_, Session>, persona: String) -> Answer<SignedIn> {
    Ok(signed_in(session.sign_in(&persona)?))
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

#[tauri::command(async)]
pub fn lock(session: State<'_, Session>) -> Answer<()> {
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

#[tauri::command(async)]
pub fn rows(session: State<'_, Session>, collection: String) -> Answer<Vec<Row>> {
    session
        .rows(&collection)?
        .into_iter()
        .map(Row::try_from)
        .collect()
}

#[tauri::command(async)]
pub fn request_action(session: State<'_, Session>, action: ActionRequest) -> Answer<Queued> {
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

#[tauri::command(async)]
pub fn action_status(session: State<'_, Session>, action_id: String) -> Answer<ActionState> {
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
