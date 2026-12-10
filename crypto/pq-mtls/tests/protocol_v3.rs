//! Protocol version 3: version negotiation cannot be pushed down to version 2, each
//! signature's algorithm field is bound by the signature and the transcript, and a
//! set encoded in anything but its one canonical order is refused.
//! [NFR-SEC-1] [AC-M-3] [AMN-CRY-008]

mod common;

use common::SeedRng;
use policy::{ClassificationLevel, Compartment, Purpose};
use pq_mtls::{
    decode_message, encode_message, ClientHello, HandshakeMessage, Initiator, MtlsError, Posture,
    Responder, TransportError, PROTOCOL_VERSION,
};
use pqc_agility::SigId;

fn fixtures() -> (common::Ca, common::Party, common::Party) {
    let ca = common::ca(1);
    let client = common::party("analyst-svc", &["analyst"], 10, &ca);
    let server = common::party("gateway", &["server"], 20, &ca);
    (ca, client, server)
}

/// Run `f` with a fresh initiator and responder over the same fixtures.
fn with_pair<T>(posture: Posture, f: impl FnOnce(&mut Initiator, &mut Responder) -> T) -> T {
    let (ca, client, server) = fixtures();
    let provider = common::provider();
    let pdp = common::permit_pdp("analyst");
    let mut crng = SeedRng::new(1);
    let mut srng = SeedRng::new(2);
    let mut init = Initiator::new(
        &provider,
        client.cert.clone(),
        &client.signing_key,
        ca.anchor.clone(),
        server.cert.identity.id.clone(),
        Purpose("investigation".into()),
        posture,
        &mut crng,
    );
    let mut resp = Responder::new(
        &provider,
        server.cert.clone(),
        &server.signing_key,
        ca.anchor.clone(),
        &pdp,
        common::channel_resource(ClassificationLevel::UNCLASSIFIED, &["investigation"]),
        &mut srng,
    );
    f(&mut init, &mut resp)
}

#[test]
fn this_release_speaks_version_3() {
    assert_eq!(PROTOCOL_VERSION, 3);
    with_pair(Posture::unclassified(), |init, _| {
        assert_eq!(init.start().version, 3);
    });
}

/// A version 2 peer's first flight decodes (the message layout is unchanged) and is
/// refused by version, before anything is sent back.
#[test]
fn a_version_2_peer_is_refused() {
    with_pair(Posture::unclassified(), |init, resp| {
        let mut hello = init.start();
        hello.version = 2;
        let wire = encode_message(&HandshakeMessage::ClientHello(hello));
        let HandshakeMessage::ClientHello(decoded) = decode_message(&wire).unwrap() else {
            panic!("a ClientHello decodes as one");
        };
        assert!(matches!(
            resp.on_client_hello(decoded),
            Err(MtlsError::UnsupportedVersion(2))
        ));
    });
}

/// Downgrade: an on-path party that rewrites the version of a version 3 client's
/// hello gets a refusal, and one that leaves it alone gets a version 3 session. No
/// rewrite of the hello yields a session on another version, and every rewrite that
/// keeps the responder talking breaks the client's check of the server signature,
/// which covers the hello the client sent.
#[test]
fn a_version_3_pair_never_settles_on_version_2() {
    for v in [0u8, 1, 2, 4, 0xff] {
        with_pair(Posture::unclassified(), |init, resp| {
            let mut hello = init.start();
            hello.version = v;
            assert!(
                matches!(resp.on_client_hello(hello), Err(MtlsError::UnsupportedVersion(x)) if x == v),
                "version {v} must be refused"
            );
        });
    }
    // The responder accepts the client's hello only as version 3 and signs over it, so
    // a hello the client did not send (here: another purpose) fails at the client.
    with_pair(Posture::unclassified(), |init, resp| {
        let mut hello: ClientHello = init.start();
        hello.purpose = Purpose("other".into());
        let sh = resp.on_client_hello(hello).unwrap();
        assert!(matches!(
            init.on_server_hello(sh),
            Err(MtlsError::PeerSignatureInvalid)
        ));
    });
}

/// The server's signature algorithm field must be the certificate's, and is covered
/// by the signature: a relabelled field is refused.
#[test]
fn the_server_signature_algorithm_is_bound() {
    with_pair(Posture::unclassified(), |init, resp| {
        let hello = init.start();
        let mut sh = resp.on_client_hello(hello).unwrap();
        sh.sig_alg = SigId::MlDsa87;
        assert!(matches!(
            init.on_server_hello(sh),
            Err(MtlsError::PeerSignatureInvalid)
        ));
    });
}

/// The client's signature algorithm field likewise.
#[test]
fn the_client_signature_algorithm_is_bound() {
    with_pair(Posture::unclassified(), |init, resp| {
        let hello = init.start();
        let sh = resp.on_client_hello(hello).unwrap();
        let mut cke = init.on_server_hello(sh).unwrap();
        cke.sig_alg = SigId::MlDsa87;
        assert!(matches!(
            resp.on_client_key_exchange(cke),
            Err(MtlsError::PeerSignatureInvalid)
        ));
    });
}

/// A completed version 3 handshake: both ends agree, and a Finished flipped by one
/// bit is refused.
#[test]
fn key_confirmation_covers_the_whole_transcript() {
    with_pair(Posture::unclassified(), |init, resp| {
        let hello = init.start();
        let sh = resp.on_client_hello(hello).unwrap();
        let cke = init.on_server_hello(sh).unwrap();
        let (mut fin, _server_session) = resp.on_client_key_exchange(cke).unwrap();
        fin.finished_r[31] ^= 0x80;
        assert!(matches!(
            init.on_finished(fin),
            Err(MtlsError::KeyConfirmationFailed)
        ));
    });
    with_pair(Posture::unclassified(), |init, resp| {
        let (cs, ss) = pq_mtls::mutual_handshake(init, resp).unwrap();
        assert_eq!(cs.channel_binding(), ss.channel_binding());
    });
}

/// Sets (roles, compartments, purposes) have one encoding: members in increasing
/// order. A reordered or duplicated member is refused, so no two encodings decode to
/// one value.
#[test]
fn a_set_in_non_canonical_order_is_refused() {
    with_pair(Posture::unclassified(), |init, _| {
        let mut hello = init.start();
        hello.posture = Posture {
            level: ClassificationLevel::UNCLASSIFIED,
            compartments: [Compartment("a".into()), Compartment("b".into())]
                .into_iter()
                .collect(),
        };
        let wire = encode_message(&HandshakeMessage::ClientHello(hello));
        // The posture's two members are the frame's last ten bytes.
        let n = wire.len();
        assert_eq!(&wire[n - 10..], b"\x01\0\0\0a\x01\0\0\0b");
        let mut swapped = wire.clone();
        swapped[n - 10..].copy_from_slice(b"\x01\0\0\0b\x01\0\0\0a");
        let mut duplicated = wire.clone();
        duplicated[n - 10..].copy_from_slice(b"\x01\0\0\0a\x01\0\0\0a");
        for bad in [swapped, duplicated] {
            assert!(matches!(
                decode_message(&bad),
                Err(TransportError::Malformed(m)) if m.contains("canonical")
            ));
        }
        assert!(decode_message(&wire).is_ok());
    });
}
