//! A gateway's list answer becomes rows with the marking each item states; a marking
//! that is stated but not understood is refused, never shown as `open` (review of
//! #104). [FR-C-1] [AC-C-11]

use midgard_client_core::marking::MarkingLevel;
use midgard_client_core::source::Delivered;
use midgard_client_core::user_data::gateway_delivery;

fn markings(text: &str) -> Vec<(String, MarkingLevel, Vec<String>)> {
    gateway_delivery(text)
        .unwrap()
        .into_iter()
        .map(|d| match d {
            Delivered::Row { id, marking, .. } => {
                (id, marking.level(), marking.compartments().to_vec())
            }
            other => panic!("not a row: {other:?}"),
        })
        .collect()
}

#[test]
fn known_markings_are_kept_and_the_highest_of_several_wins() {
    let rows = markings(
        r#"[{"id":"a","marking":"internal"},
            {"id":"b","markings":[{"level":"internal","compartments":[]},{"level":"confidential","compartments":["OPS-N"]}]},
            {"id":"c"},
            {"id":"d","marking":null,"markings":null}]"#,
    );
    assert_eq!(
        rows,
        vec![
            ("a".into(), MarkingLevel::Internal, vec![]),
            ("b".into(), MarkingLevel::Confidential, vec!["OPS-N".into()]),
            ("c".into(), MarkingLevel::Open, vec![]),
            ("d".into(), MarkingLevel::Open, vec![]),
        ]
    );
}

#[test]
fn a_marking_not_understood_refuses_the_answer() {
    for (answer, why) in [
        (r#"[{"id":"x","marking":"secret"}]"#, "an unknown level"),
        (
            r#"[{"id":"x","marking":"INTERNAL"}]"#,
            "a level in another case",
        ),
        (
            r#"[{"id":"x","marking":3}]"#,
            "a level that is not a string",
        ),
        (
            r#"[{"id":"x","markings":[{"level":"internal"},{"level":"top-secret"}]}]"#,
            "one unknown level among several",
        ),
        (
            r#"[{"id":"x","markings":[{"compartments":[]}]}]"#,
            "an entry with no level",
        ),
        (
            r#"[{"id":"x","markings":["internal"]}]"#,
            "an entry that is not an object",
        ),
        (
            r#"[{"id":"x","markings":[{"level":"internal","compartments":[7]}]}]"#,
            "a compartment that is not a string",
        ),
        (
            r#"[{"id":"x","markings":[{"level":"internal","compartments":"OPS-N"}]}]"#,
            "compartments that are not a list",
        ),
        (
            r#"[{"id":"x","markings":"internal"}]"#,
            "markings that are not a list",
        ),
    ] {
        let err = gateway_delivery(answer).expect_err(why);
        assert!(err.starts_with("row x: "), "{why}: {err}");
        assert!(
            err.ends_with("refused rather than shown as open"),
            "{why}: {err}"
        );
    }
}
