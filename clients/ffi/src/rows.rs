//! Rows as the shells get them: each one shown in full (its typed read model, marking
//! chip and, for an audit row, its signature status) or withheld by level only.
//! `[FR-C-1]` `[AC-C-13]` `[NFR-PQ-3]`

use midgard_client_core::consoles as core;
use midgard_client_core::keystore::{Keystore, TrustRoot};
use midgard_client_core::marking::{MarkingLevel, RowMarking, Visible};
use midgard_client_core::session::Session;
use midgard_client_core::source::DataSource;

use attest::json::Json;
use midgard_client_core::consoles::decode::{DecodeError, FromJson};
use midgard_client_core::demo::canon;

use crate::client::{MarkingChip, MarkingLevelChip};
use crate::ClientError;

/// What an audit row's signature check found, as the session decided it (a source's
/// own claim is never passed on).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SignatureStatus {
    /// Verified under the pinned demo-audit anchor, in the core: show a check mark.
    Verified,
    /// Signed by this device's audit key for one of its own actions, and verified
    /// under it: show a check mark.
    Device,
    /// Nothing checked: no check mark.
    Unsigned,
}

impl SignatureStatus {
    /// From the status word the session writes into every audit row's `pqSignature`.
    fn of(word: &str) -> Self {
        match word {
            "verified" => SignatureStatus::Verified,
            "device" => SignatureStatus::Device,
            _ => SignatureStatus::Unsigned,
        }
    }
}

/// One row of a collection.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ConsoleRow {
    /// Position in the collection.
    pub position: u32,
    /// `None` when withheld.
    pub id: Option<String>,
    /// The marking chip; a withheld row's names its level only.
    pub marking: MarkingChip,
    /// Above the session's clearance.
    pub withheld: bool,
    /// For an audit row (`AuditRecord`) only; `None` for every other row and every
    /// withheld row.
    pub signature: Option<SignatureStatus>,
    /// The row, typed; `None` when withheld.
    pub item: Option<RowItem>,
}

/// A row as a shell that renders the web consoles gets it (the Windows client): the
/// JSON the row was decoded from, once the session has decoded it strictly as its
/// read model, with the same marking chip and withholding as [`ConsoleRow`]. Not a
/// UniFFI record: the Apple shells read typed rows. `[FR-C-1]` `[AC-C-13]` `[RF-CL-5]`
#[derive(Debug, Clone, PartialEq)]
pub struct JsonRow {
    /// Position in the collection.
    pub position: u32,
    /// `None` when withheld.
    pub id: Option<String>,
    /// The marking chip; a withheld row's names its level only.
    pub marking: MarkingChip,
    /// Above the session's clearance.
    pub withheld: bool,
    /// An audit row's signature status, as on [`ConsoleRow`].
    pub signature: Option<SignatureStatus>,
    /// The row's canonical JSON; `None` when withheld.
    pub json: Option<String>,
}

/// Decodes as `T`, strictly, and keeps the JSON it decoded: a row reaches the webview
/// only if it is a well-formed `T`.
struct Checked<T> {
    json: Json,
    _t: std::marker::PhantomData<T>,
}

impl<T: FromJson> FromJson for Checked<T> {
    fn from_json(v: &Json, path: &str) -> Result<Self, DecodeError> {
        T::from_json(v, path)?;
        Ok(Checked {
            json: v.clone(),
            _t: std::marker::PhantomData,
        })
    }
}

fn json_row(position: usize, audit: bool, v: Visible<Json>) -> JsonRow {
    let position = u32::try_from(position).unwrap_or(u32::MAX);
    match v {
        Visible::Shown { id, marking, item } => JsonRow {
            position,
            id: Some(id),
            marking: chip(&marking),
            withheld: false,
            signature: audit.then(|| {
                let word = match item.get("pqSignature") {
                    Some(Json::Str(w)) => w.as_str(),
                    _ => "",
                };
                SignatureStatus::of(word)
            }),
            json: Some(canon::encode(&item)),
        },
        Visible::Withheld { level } => JsonRow {
            position,
            id: None,
            marking: MarkingChip {
                level: level_chip(level),
                label: level.as_str().to_uppercase(),
            },
            withheld: true,
            signature: None,
            json: None,
        },
    }
}

pub(crate) fn level_chip(l: MarkingLevel) -> MarkingLevelChip {
    match l {
        MarkingLevel::Open => MarkingLevelChip::Open,
        MarkingLevel::Internal => MarkingLevelChip::Internal,
        MarkingLevel::Restricted => MarkingLevelChip::Restricted,
        MarkingLevel::Confidential => MarkingLevelChip::Confidential,
    }
}

pub(crate) fn chip(m: &RowMarking) -> MarkingChip {
    MarkingChip {
        level: level_chip(m.level()),
        label: m.label(),
    }
}

fn row(position: usize, v: Visible<RowItem>) -> ConsoleRow {
    let position = u32::try_from(position).unwrap_or(u32::MAX);
    match v {
        Visible::Shown { id, marking, item } => ConsoleRow {
            position,
            id: Some(id),
            marking: chip(&marking),
            withheld: false,
            signature: match &item {
                RowItem::AuditRecord { item } => Some(SignatureStatus::of(&item.pq_signature)),
                _ => None,
            },
            item: Some(item),
        },
        Visible::Withheld { level } => ConsoleRow {
            position,
            id: None,
            marking: MarkingChip {
                level: level_chip(level),
                label: level.as_str().to_uppercase(),
            },
            withheld: true,
            signature: None,
            item: None,
        },
    }
}

/// Leave the top-level `key` out of every row of a delivery (see `decoded_rows`).
fn drop_extra_key_everywhere(delivered: &mut [midgard_client_core::source::Delivered], key: &str) {
    let ids: Vec<String> = delivered
        .iter()
        .filter_map(|d| match d {
            midgard_client_core::source::Delivered::Row { id, .. } => Some(id.clone()),
            _ => None,
        })
        .collect();
    for id in ids {
        midgard_client_core::user_data::drop_extra_key(delivered, &format!("$[{id}]"), key);
    }
}

macro_rules! row_items {
    ($($module:ident :: $ty:ident),* $(,)?) => {
        /// A row's read model, one variant per type a collection may declare
        /// (`midgard_client_core::consoles::ROW_TYPES`).
        #[derive(Debug, Clone, PartialEq, uniffi::Enum)]
        #[allow(clippy::large_enum_variant)]
        pub enum RowItem {
            $(
                $ty {
                    /// The row.
                    item: crate::generated::$module::$ty,
                },
            )*
        }

        /// The read-model type names [`RowItem`] covers.
        pub fn row_types() -> Vec<&'static str> {
            vec![$(stringify!($ty)),*]
        }

        /// The rows of `collection`, whose read model is `type_name`, decoded and
        /// clearance-filtered by the session.
        pub(crate) fn typed_rows<K: Keystore + TrustRoot, S: DataSource>(
            s: &mut Session<K, S>,
            type_name: &str,
            collection: &str,
        ) -> Result<Vec<ConsoleRow>, ClientError> {
            let rows: Vec<Visible<RowItem>> = match type_name {
                $(
                    stringify!($ty) => s
                        .rows::<core::$module::$ty>(collection)?
                        .into_iter()
                        .map(|v| v.map(|x| RowItem::$ty { item: x.into() }))
                        .collect(),
                )*
                other => {
                    return Err(ClientError::Malformed {
                        detail: format!("{collection}: no binding for row type {other:?}"),
                    })
                }
            };
            Ok(rows.into_iter().enumerate().map(|(i, v)| row(i, v)).collect())
        }

        /// A gateway's list answer, decoded strictly as the read model `type_name`.
        pub(crate) fn decoded_rows(
            type_name: &str,
            mut delivered: Vec<midgard_client_core::source::Delivered>,
        ) -> Result<Vec<ConsoleRow>, ClientError> {
            // A key a row adds beyond its read model is left out (at most 16), never a
            // nested one: the gateway's audit rows carry `outcome`.
            for _ in 0..16 {
                let probe = match type_name {
                    $(
                        stringify!($ty) => midgard_client_core::source::decode_rows::<core::$module::$ty>(delivered.clone()).err(),
                    )*
                    _ => None,
                };
                let Some(e) = probe else { break };
                let Some(key) = e.reason.strip_prefix("unknown key \"").and_then(|k| k.strip_suffix('"')) else { break };
                if !midgard_client_core::user_data::drop_extra_key(&mut delivered, &e.path, key) {
                    break;
                }
                // Every row of the answer decodes as the same read model, so a top-level
                // key it lacks is left out of all of them at once: a list longer than the
                // pass limit (a gateway's 50 audit rows, each with `outcome`) decodes too.
                drop_extra_key_everywhere(&mut delivered, key);
            }
            let malformed = |e: midgard_client_core::consoles::decode::DecodeError| ClientError::Malformed {
                detail: format!("the gateway's answer does not decode as {type_name}: {e}"),
            };
            let rows: Vec<Visible<RowItem>> = match type_name {
                $(
                    stringify!($ty) => midgard_client_core::source::decode_rows::<core::$module::$ty>(delivered)
                        .map_err(malformed)?
                        .into_iter()
                        .map(|v| v.map(|x| RowItem::$ty { item: x.into() }))
                        .collect(),
                )*
                other => {
                    return Err(ClientError::Malformed {
                        detail: format!("no binding for row type {other:?}"),
                    })
                }
            };
            Ok(rows
                .into_iter()
                .enumerate()
                .map(|(i, v)| {
                    let mut r = row(i, v);
                    // This device checked no signature of the gateway's: no check mark.
                    if r.signature.is_some() {
                        r.signature = Some(SignatureStatus::Unsigned);
                    }
                    r
                })
                .collect())
        }

        /// A gateway's list answer as [`JsonRow`]s: decoded strictly as `type_name`, with
        /// the same extra-key leniency as [`decoded_rows`], each row given as the JSON it
        /// was decoded from. For the Windows client, whose consoles render JSON.
        /// `[RF-CL-5]`
        pub(crate) fn decoded_json_rows(
            type_name: &str,
            mut delivered: Vec<midgard_client_core::source::Delivered>,
        ) -> Result<Vec<JsonRow>, ClientError> {
            for _ in 0..16 {
                let probe = match type_name {
                    $(
                        stringify!($ty) => midgard_client_core::source::decode_rows::<core::$module::$ty>(delivered.clone()).err(),
                    )*
                    _ => None,
                };
                let Some(e) = probe else { break };
                let Some(key) = e.reason.strip_prefix("unknown key \"").and_then(|k| k.strip_suffix('"')) else { break };
                if !midgard_client_core::user_data::drop_extra_key(&mut delivered, &e.path, key) {
                    break;
                }
                // Every row of the answer decodes as the same read model, so a top-level
                // key it lacks is left out of all of them at once: a list longer than the
                // pass limit (a gateway's 50 audit rows, each with `outcome`) decodes too.
                drop_extra_key_everywhere(&mut delivered, key);
            }
            let malformed = |e: midgard_client_core::consoles::decode::DecodeError| ClientError::Malformed {
                detail: format!("the gateway's answer does not decode as {type_name}: {e}"),
            };
            let rows: Vec<Visible<Json>> = match type_name {
                $(
                    stringify!($ty) => midgard_client_core::source::decode_rows::<Checked<core::$module::$ty>>(delivered)
                        .map_err(malformed)?
                        .into_iter()
                        .map(|v| v.map(|c| c.json))
                        .collect(),
                )*
                other => {
                    return Err(ClientError::Malformed {
                        detail: format!("no binding for row type {other:?}"),
                    })
                }
            };
            let audit = type_name == "AuditRecord";
            Ok(rows
                .into_iter()
                .enumerate()
                .map(|(i, v)| {
                    let mut r = json_row(i, audit, v);
                    // This device checked no signature of the gateway's: no check mark.
                    if r.signature.is_some() {
                        r.signature = Some(SignatureStatus::Unsigned);
                    }
                    r
                })
                .collect())
        }

        /// The rows of `collection` as [`JsonRow`]s: decoded and clearance-filtered by
        /// the session exactly as [`typed_rows`] does, each shown row given as the JSON
        /// it was decoded from.
        pub(crate) fn json_rows<K: Keystore + TrustRoot, S: DataSource>(
            s: &mut Session<K, S>,
            type_name: &str,
            collection: &str,
        ) -> Result<Vec<JsonRow>, ClientError> {
            let rows: Vec<Visible<Json>> = match type_name {
                $(
                    stringify!($ty) => s
                        .rows::<Checked<core::$module::$ty>>(collection)?
                        .into_iter()
                        .map(|v| v.map(|c| c.json))
                        .collect(),
                )*
                other => {
                    return Err(ClientError::Malformed {
                        detail: format!("{collection}: no binding for row type {other:?}"),
                    })
                }
            };
            let audit = type_name == "AuditRecord";
            Ok(rows.into_iter().enumerate().map(|(i, v)| json_row(i, audit, v)).collect())
        }
    };
}

/// A gateway's list answer as JSON rows, for the Windows client: [`gateway_rows`]'s
/// decoding, each row given as its JSON. Not exported through UniFFI. `[AC-C-13]`
/// `[RF-CL-5]`
pub fn gateway_json_rows(row_type: String, json: String) -> Result<Vec<JsonRow>, ClientError> {
    let delivered = midgard_client_core::user_data::gateway_delivery(&json)
        .map_err(|detail| ClientError::Malformed { detail })?;
    decoded_json_rows(&row_type, delivered)
}

/// A gateway's list answer (`GET /object-types`, `/policies`, `/audit`, …) as the rows a
/// screen reads, decoded strictly as `row_type`. Nothing is withheld: the gateway has
/// scoped the answer already. Audit rows never show a check mark. `[AC-C-13]`
#[uniffi::export]
pub fn gateway_rows(row_type: String, json: String) -> Result<Vec<ConsoleRow>, ClientError> {
    let delivered = midgard_client_core::user_data::gateway_delivery(&json)
        .map_err(|detail| ClientError::Malformed { detail })?;
    decoded_rows(&row_type, delivered)
}

// The same list as the core's registry (`consoles/mod.rs`); the test below keeps
// the two equal.
row_items! {
    admin::AdminApproval,
    admin::AdminBinding,
    admin::AdminBreakGlass,
    admin::AdminConfigCommit,
    admin::AdminConfigSimulation,
    admin::AdminCopilotTurn,
    admin::AdminLedgerEntry,
    admin::AdminOverview,
    admin::AdminRegistryItem,
    admin::AdminRole,
    common::AuditRecord,
    bifrost::BifrostArtefact,
    bifrost::BifrostBundle,
    bifrost::BifrostChannel,
    bifrost::BifrostFleetNode,
    bifrost::BifrostRelease,
    bifrost::BifrostRing,
    bifrost::BifrostRollback,
    forge::ForgeConnector,
    forge::ForgeDataset,
    forge::ForgeHealthCheck,
    forge::ForgePipeline,
    forge::ForgeProjection,
    forge::ForgeSchedule,
    forge::ForgeTransform,
    heimdall::HeimdallDecision,
    heimdall::HeimdallEntity,
    heimdall::HeimdallFeed,
    motion::HeimdallMotion,
    heimdall::HeimdallPicture,
    heimdall::HeimdallSyncSite,
    heimdall::HeimdallTrack,
    heimdall::HeimdallWorkflow,
    midgard::MidgardApproval,
    midgard::MidgardComputeJob,
    midgard::MidgardIdentity,
    midgard::MidgardKeyRecord,
    midgard::MidgardObjectInstance,
    midgard::MidgardObjectType,
    midgard::MidgardPolicyRule,
    midgard::MidgardRolloutState,
    midgard::MidgardRpcSurface,
    midgard::MidgardSearchGraph,
    midgard::MidgardSloMetric,
    mimir::MimirAgent,
    mimir::MimirEval,
    mimir::MimirFeedbackItem,
    mimir::MimirGuardrail,
    mimir::MimirLogicFn,
    mimir::MimirModel,
    mimir::MimirSession,
    studio::MimirStudioExchange,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_core_row_type_has_a_binding_and_no_other() {
        let mut ours = row_types();
        let mut core: Vec<&str> = core::ROW_TYPES.to_vec();
        ours.sort_unstable();
        core.sort_unstable();
        assert_eq!(ours, core);
    }

    #[test]
    fn signature_words_map_and_anything_else_is_unsigned() {
        assert_eq!(SignatureStatus::of("verified"), SignatureStatus::Verified);
        assert_eq!(SignatureStatus::of("device"), SignatureStatus::Device);
        assert_eq!(SignatureStatus::of("none"), SignatureStatus::Unsigned);
        assert_eq!(SignatureStatus::of("ML-DSA ✓"), SignatureStatus::Unsigned);
    }
}
