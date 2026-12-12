//! The decision-support adapter. It assembles the A.8 prompt, calls the Mimir
//! option-provider seam, parses the ranked option set, and **grounds every option's
//! citations against the live picture**. The result is [`AdvisoryOptions`]: only
//! options whose every citation resolved are offered, re-ranked `1..n`; the rest are
//! returned separately as rejected, with the citations that did not resolve. It is
//! strictly advisory — it exposes no way to act. A human authorises any action
//! through `heimdall-workflow`. [FR-H-4] [NFR-AI-1] [AC-H-3] [VLD-ANB-MIDGARD-0079]

use std::collections::BTreeSet;

use heimdall_picture::Picture;

use crate::error::DecisionError;
use crate::options::{Citation, CitationKind, CourseOfAction, GroundedOption, OptionSet};
use crate::prompt::{assemble, AssembledPrompt};
use crate::provider::{ModelTrace, OptionProvider};

/// An option the adapter refused to offer: it cited nothing, or cited evidence that
/// does not resolve against the picture. Returned, not discarded, so operators and
/// evals can see what the model invented. [VLD-ANB-MIDGARD-0079]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedOption {
    /// The option as the model gave it (its original rank).
    pub option: CourseOfAction,
    /// The citations that did not resolve (empty when the option cited nothing).
    pub unresolved: Vec<Citation>,
}

/// The advisory result of a decision-support request. **Advisory by
/// construction** — there is no method that executes an option; acting requires
/// the audited human-gated workflow. [NFR-AI-1] [AC-H-3]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdvisoryOptions {
    /// The grounded options only, re-ranked `1..n` in the model's order, with the
    /// model's `unsupported` reason. [VLD-ANB-MIDGARD-0079]
    pub option_set: OptionSet,
    /// The same grounded options as [`GroundedOption`]s — the only input
    /// `heimdall-workflow` accepts to build a proposed action.
    pub grounded: Vec<GroundedOption>,
    /// Options refused because they cited nothing or cited evidence that does not
    /// resolve, each with its unresolved citations.
    pub rejected: Vec<RejectedOption>,
}

impl AdvisoryOptions {
    /// Always `true`: decision support proposes; it never acts. This is the
    /// structural counterpart to Forge's uncommitted preview. [NFR-AI-1]
    pub fn is_advisory(&self) -> bool {
        true
    }

    /// Whether the model's every option was grounded: at least one option is
    /// offered and none was rejected.
    pub fn all_grounded(&self) -> bool {
        !self.grounded.is_empty() && self.rejected.is_empty()
    }

    /// The grounded option at `rank` (in the re-ranked, grounded set).
    pub fn grounding_for(&self, rank: u32) -> Option<&GroundedOption> {
        self.grounded.iter().find(|g| g.rank() == rank)
    }
}

/// The prompt a strict option set is generated with, by its library id. [RF-CA-10]
pub const A8_PROMPT_ID: &str = "A.8";

/// What a strict option request decided. Each is advisory: none carries a way to act.
/// [RF-CA-10] [AC-RF-H-4a]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OptionsVerdict {
    /// Every option the model gave cites evidence and every citation resolves.
    Offered(AdvisoryOptions),
    /// The model offered no option: the picture does not support one. Carries the
    /// model's reason, or a fixed one when it gave none.
    InsufficientEvidence {
        /// Why no option was offered.
        reason: String,
    },
    /// The whole response was refused: it did not parse, or an option cited nothing
    /// or cited evidence the picture does not hold. No option is offered, not even
    /// the grounded ones. [AC-RF-CA-10b]
    Rejected {
        /// Why, as a short stable reason: `malformed`, `uncited` or `unresolved`.
        reason: &'static str,
        /// The parse error, or the options refused with their unresolved citations.
        detail: String,
        /// The options refused (empty when the response did not parse).
        rejected: Vec<RejectedOption>,
    },
}

/// What a strict option set was generated from, so it can be reconstructed: the
/// prompt by id and version, the picture the prompt held by digest and size, and the
/// model and its audited call when the provider says. [AC-RF-CA-10e]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionsLineage {
    /// The prompt's library id ([`A8_PROMPT_ID`]).
    pub prompt_id: &'static str,
    /// `sha256:` and the first 16 hex digits of the digest of the prompt's system
    /// text: a change to the prompt or its data-handling rule is a new version.
    pub prompt_version: String,
    /// `sha256:` and the first 16 hex digits of the digest of the rendered picture
    /// the prompt held.
    pub picture_digest: String,
    /// How many entities the prompt held.
    pub entities: usize,
    /// The model and the inference plane's audit sequence, when known.
    pub model: Option<ModelTrace>,
}

/// The outcome of [`request_strict_options`]: the verdict and its lineage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrictOptions {
    /// What was decided.
    pub verdict: OptionsVerdict,
    /// What it was generated from.
    pub lineage: OptionsLineage,
}

/// Options as the running service offers them: [`request_options`], refusing the
/// whole response unless every option is grounded, and with the lineage of what was
/// asked. The prompt holds only `picture`, so a caller passes only what the
/// requester may read. An inference failure is an error (the caller reports it as
/// unavailable); everything the model said is a verdict. [RF-CA-10] [AC-RF-CA-10b]
pub fn request_strict_options<P: OptionProvider + ?Sized>(
    picture: &Picture,
    decision_point: &str,
    provider: &P,
) -> Result<StrictOptions, DecisionError> {
    let prompt = assemble(picture, decision_point);
    let (raw, model) = provider.generate_traced(&prompt)?;
    let lineage = lineage_of(&prompt, picture.entity_count(), model);
    let verdict = match OptionSet::parse(&raw) {
        Err(e) => OptionsVerdict::Rejected {
            reason: "malformed",
            detail: e.to_string(),
            rejected: Vec::new(),
        },
        Ok(set) => {
            let advisory = ground(picture, set);
            if !advisory.rejected.is_empty() {
                let uncited = advisory
                    .rejected
                    .iter()
                    .any(|r| r.option.citations.is_empty());
                let detail = advisory
                    .rejected
                    .iter()
                    .map(|r| {
                        if r.unresolved.is_empty() {
                            format!("option {} cites nothing", r.option.rank)
                        } else {
                            let cited: Vec<&str> =
                                r.unresolved.iter().map(|c| c.raw.as_str()).collect();
                            format!("option {} cites {}", r.option.rank, cited.join(", "))
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
                OptionsVerdict::Rejected {
                    reason: if uncited { "uncited" } else { "unresolved" },
                    detail,
                    rejected: advisory.rejected,
                }
            } else if advisory.grounded.is_empty() {
                OptionsVerdict::InsufficientEvidence {
                    reason: advisory
                        .option_set
                        .unsupported
                        .clone()
                        .filter(|r| !r.trim().is_empty())
                        .unwrap_or_else(|| "the model offered no option".into()),
                }
            } else {
                OptionsVerdict::Offered(advisory)
            }
        }
    };
    Ok(StrictOptions { verdict, lineage })
}

fn lineage_of(
    prompt: &AssembledPrompt,
    entities: usize,
    model: Option<ModelTrace>,
) -> OptionsLineage {
    OptionsLineage {
        prompt_id: A8_PROMPT_ID,
        prompt_version: short_digest(prompt.system_text().as_bytes()),
        picture_digest: short_digest(prompt.picture_text.as_bytes()),
        entities,
        model,
    }
}

/// `sha256:` and the first 16 hex digits of the digest of `bytes`.
fn short_digest(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let digest = pqc_agility::sha256(bytes);
    digest[..8]
        .iter()
        .fold(String::from("sha256:"), |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        })
}

/// Ask Mimir (via `provider`) for ranked, cited options addressing `decision_point`
/// over `picture`. The result is always advisory; every option is grounded against
/// the picture, and only grounded ones are offered. Fails closed if inference fails
/// or the response is malformed (including duplicate or gapped ranks).
/// [FR-H-4] [AC-H-3] [VLD-ANB-MIDGARD-0079]
pub fn request_options<P: OptionProvider>(
    picture: &Picture,
    decision_point: &str,
    provider: &P,
) -> Result<AdvisoryOptions, DecisionError> {
    let prompt = assemble(picture, decision_point);
    let raw = provider.generate(&prompt)?;
    let option_set = OptionSet::parse(&raw)?;
    Ok(ground(picture, option_set))
}

/// Ground every option of `option_set` against `picture`.
fn ground(picture: &Picture, option_set: OptionSet) -> AdvisoryOptions {
    // The grounding sets: valid entity ids and the feeds that actually contributed.
    let entity_ids: BTreeSet<&str> = picture.entities().map(|e| e.id.0.as_str()).collect();
    let feed_ids: BTreeSet<&str> = picture
        .entities()
        .flat_map(|e| e.sources.iter().map(|s| s.as_str()))
        .collect();

    // An option is grounded iff it cites at least one item and every citation
    // resolves. Grounded options keep the model's order and are re-ranked 1..n.
    let mut grounded = Vec::new();
    let mut rejected = Vec::new();
    for opt in option_set.options {
        let unresolved: Vec<Citation> = opt
            .citations
            .iter()
            .filter(|c| !resolves(c, &entity_ids, &feed_ids))
            .cloned()
            .collect();
        if opt.citations.is_empty() || !unresolved.is_empty() {
            rejected.push(RejectedOption {
                option: opt,
                unresolved,
            });
        } else {
            let rank = grounded.len() as u32 + 1;
            grounded.push(GroundedOption::new(CourseOfAction { rank, ..opt }));
        }
    }

    AdvisoryOptions {
        option_set: OptionSet {
            options: grounded
                .iter()
                .cloned()
                .map(GroundedOption::into_inner)
                .collect(),
            unsupported: option_set.unsupported,
        },
        grounded,
        rejected,
    }
}

/// Whether a citation resolves to a real picture element.
fn resolves(c: &Citation, entity_ids: &BTreeSet<&str>, feed_ids: &BTreeSet<&str>) -> bool {
    match c.kind {
        // A track shares its entity's id in this phase.
        CitationKind::Entity | CitationKind::Track => entity_ids.contains(c.id.as_str()),
        CitationKind::Feed => feed_ids.contains(c.id.as_str()),
        CitationKind::Unknown => false,
    }
}
