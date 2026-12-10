//! AMN-CRY-031 [NFR-PQ-3] [FR-H-3] [FR-H-6]: Heimdall signs observations and picture
//! deltas in exactly the domain-separated construction `attest::accept` defines, under
//! the labels it registers (and checks are distinct from every other purpose's).
//! `heimdall-picture` carries no dependencies, so it builds the preimage itself; this
//! holds it to the one definition.

use attest::accept::{preimage, HEIMDALL_OBSERVATION, HEIMDALL_PICTURE_DELTA};
use heimdall_picture::{FeedId, Observation, PictureDelta, OBSERVATION_LABEL, PICTURE_DELTA_LABEL};

#[test]
fn heimdall_signs_under_the_registered_labels_in_the_shared_construction() {
    assert_eq!(OBSERVATION_LABEL, HEIMDALL_OBSERVATION.label());
    assert_eq!(PICTURE_DELTA_LABEL, HEIMDALL_PICTURE_DELTA.label());

    let obs = Observation::new("obs-1", FeedId("radar-1".into()), "air-track", "trk", 100)
        .with_sequence(7);
    assert_eq!(
        obs.signing_bytes(),
        preimage(&HEIMDALL_OBSERVATION, &obs.canonical_bytes())
    );
    let bytes = b"any delta bytes";
    assert_eq!(
        PictureDelta::signing_bytes(bytes),
        preimage(&HEIMDALL_PICTURE_DELTA, bytes)
    );
    assert_ne!(
        PictureDelta::signing_bytes(&obs.canonical_bytes()),
        obs.signing_bytes()
    );
}
