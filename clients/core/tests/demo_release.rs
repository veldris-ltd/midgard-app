//! The core's demo release is the repository's: `DEMO_RELEASE` equals
//! `clients/demo/RELEASE`, which the demo tools read, and every piece of demo data
//! the core relies on is there for it. The workspace version may move ahead of it to
//! the next candidate; the data moves only once that candidate is tagged.
//! [AC-C-13] [FR-C-5]

use std::path::PathBuf;

use midgard_client_core::sample_source::SAMPLE_RELEASE;
use midgard_client_core::DEMO_RELEASE;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn the_demo_release_is_the_one_the_demo_tools_read() {
    let pinned = std::fs::read_to_string(repo().join("clients/demo/RELEASE")).unwrap();
    assert_eq!(
        pinned.trim(),
        DEMO_RELEASE,
        "clients/demo/RELEASE and midgard_client_core::DEMO_RELEASE must name the same release"
    );
    assert_eq!(SAMPLE_RELEASE, DEMO_RELEASE);
}

#[test]
fn the_demo_data_exists_for_the_demo_release() {
    for path in [
        format!("clients/demo/datasets/{DEMO_RELEASE}.mgdemo"),
        format!("clients/demo/fixtures/{DEMO_RELEASE}/manifest.json"),
        format!("clients/demo/golden/{DEMO_RELEASE}"),
        format!("clients/demo/sample/{DEMO_RELEASE}/sample.json"),
    ] {
        assert!(repo().join(&path).exists(), "missing {path}");
    }
}
