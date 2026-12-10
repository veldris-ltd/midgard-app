//! AMN-CRY-031 [AC-C-9] [NFR-PQ-3]: the client keystore signs authentication assertions
//! in exactly the domain-separated construction `attest::accept` defines, under the label
//! it registers (and checks is distinct from every other purpose's).

#![cfg(feature = "backend-fips")]
use attest::accept::{preimage, CLIENT_AUTH_ASSERTION, CLIENT_MODEL};
use midgard_client_keystore::{assertion_signing_bytes, AuthChallenge, CLIENT_AUTH_LABEL};

#[test]
fn the_client_auth_assertion_uses_the_registered_label_and_construction() {
    assert_eq!(CLIENT_AUTH_LABEL, CLIENT_AUTH_ASSERTION.label());
    let challenge = AuthChallenge::new([9; 32]);
    let mut body = (4u32).to_le_bytes().to_vec();
    body.extend_from_slice(b"cred");
    body.extend_from_slice(&[9; 32]);
    assert_eq!(
        assertion_signing_bytes("cred", &challenge),
        preimage(&CLIENT_AUTH_ASSERTION, &body)
    );
    // The on-device model label (built in midgard-client-inference) is the registered one.
    assert_eq!(CLIENT_MODEL.label(), b"midgard-client-model-v1");
}
