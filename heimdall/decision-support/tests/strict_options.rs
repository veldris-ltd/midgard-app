//! RF-CA-10 — strict options, as the running service offers them: one ungrounded
//! option refuses the whole response, no option is an explicit insufficient-evidence
//! verdict, an inference failure is an error the service reports as unavailable, and
//! every verdict carries the lineage that reconstructs it. [AC-RF-CA-10b]
//! [AC-RF-CA-10e]

use std::collections::{BTreeMap, BTreeSet};

use heimdall_decision_support::{
    request_strict_options, DecisionError, MockOptionProvider, OptionsVerdict,
    UnavailableOptionProvider, A8_PROMPT_ID,
};
use heimdall_picture::{EntityId, LayerId, Picture, Track, TrackedEntity};

fn picture() -> Picture {
    let mut p = Picture::new();
    p.upsert_entity(entity("A123", "radar"));
    p.upsert_entity(entity("S9", "sonar"));
    p
}

fn entity(id: &str, feed: &str) -> TrackedEntity {
    TrackedEntity {
        id: EntityId(id.into()),
        entity_key: id.into(),
        kind: "track".into(),
        layer: LayerId("air".into()),
        sources: BTreeSet::from([feed.to_string()]),
        track: Track {
            first_seen: 100,
            last_seen: 105,
            observation_count: 2,
            last_received: 105,
        },
        classification: None,
        latest_attrs: BTreeMap::new(),
        marking: heimdall_picture::open_marking(),
    }
}

fn option(rank: u32, citations: &[&str]) -> String {
    let cites: Vec<String> = citations.iter().map(|c| format!("\"{c}\"")).collect();
    format!(
        r#"{{"rank": {rank}, "title": "Option {rank}", "summary": "Do {rank}.",
            "citations": [{}], "expected_effect": "e", "risks": ["r"]}}"#,
        cites.join(", ")
    )
}

fn response(options: &[String]) -> String {
    format!(
        r#"{{"options": [{}], "unsupported": null}}"#,
        options.join(", ")
    )
}

#[test]
fn every_option_grounded_is_offered() {
    let raw = response(&[option(1, &["entity:A123"]), option(2, &["feed:sonar"])]);
    let out =
        request_strict_options(&picture(), "what now?", &MockOptionProvider::new(raw)).unwrap();
    let OptionsVerdict::Offered(advisory) = out.verdict else {
        panic!("offered: {:?}", out.verdict)
    };
    assert_eq!(advisory.grounded.len(), 2);
    assert!(advisory.is_advisory());
}

#[test]
fn one_uncited_option_refuses_the_whole_response() {
    let raw = response(&[option(1, &["entity:A123"]), option(2, &[])]);
    let out =
        request_strict_options(&picture(), "what now?", &MockOptionProvider::new(raw)).unwrap();
    match out.verdict {
        OptionsVerdict::Rejected {
            reason, rejected, ..
        } => {
            assert_eq!(reason, "uncited");
            assert_eq!(rejected.len(), 1);
        }
        other => panic!("rejected whole: {other:?}"),
    }
}

#[test]
fn one_citation_the_picture_does_not_hold_refuses_the_whole_response() {
    let raw = response(&[option(1, &["entity:A123"]), option(2, &["entity:GHOST"])]);
    let out =
        request_strict_options(&picture(), "what now?", &MockOptionProvider::new(raw)).unwrap();
    match out.verdict {
        OptionsVerdict::Rejected { reason, detail, .. } => {
            assert_eq!(reason, "unresolved");
            assert!(detail.contains("entity:GHOST"), "{detail}");
        }
        other => panic!("rejected whole: {other:?}"),
    }
}

#[test]
fn a_response_that_does_not_parse_is_refused() {
    let out = request_strict_options(
        &picture(),
        "what now?",
        &MockOptionProvider::new("I think you should cue the radar."),
    )
    .unwrap();
    assert!(matches!(
        out.verdict,
        OptionsVerdict::Rejected {
            reason: "malformed",
            ..
        }
    ));
}

#[test]
fn no_option_is_insufficient_evidence() {
    let raw = r#"{"options": [], "unsupported": "nothing in the picture bears on it"}"#;
    let out =
        request_strict_options(&picture(), "what now?", &MockOptionProvider::new(raw)).unwrap();
    assert_eq!(
        out.verdict,
        OptionsVerdict::InsufficientEvidence {
            reason: "nothing in the picture bears on it".into()
        }
    );
}

#[test]
fn inference_failure_is_an_error_not_a_verdict() {
    assert!(matches!(
        request_strict_options(&picture(), "what now?", &UnavailableOptionProvider),
        Err(DecisionError::Infer(_))
    ));
}

#[test]
fn the_lineage_names_the_prompt_and_the_picture_it_held() {
    let raw = response(&[option(1, &["entity:A123"])]);
    let provider = MockOptionProvider::new(raw);
    let a = request_strict_options(&picture(), "q", &provider).unwrap();
    let b = request_strict_options(&picture(), "another question", &provider).unwrap();
    assert_eq!(a.lineage.prompt_id, A8_PROMPT_ID);
    assert!(a.lineage.prompt_version.starts_with("sha256:"));
    assert_eq!(a.lineage.prompt_version.len(), "sha256:".len() + 16);
    assert_eq!(a.lineage.entities, 2);
    assert_eq!(a.lineage.model, None, "the mock serves no model");
    // The same prompt and picture, the same versions, whatever the boundary drawn.
    assert_eq!(a.lineage.prompt_version, b.lineage.prompt_version);
    assert_eq!(a.lineage.picture_digest, b.lineage.picture_digest);

    let mut smaller = picture();
    smaller.remove_entity(&EntityId("S9".into()));
    let c = request_strict_options(&smaller, "q", &provider).unwrap();
    assert_ne!(c.lineage.picture_digest, a.lineage.picture_digest);
    assert_eq!(c.lineage.entities, 1);
}
