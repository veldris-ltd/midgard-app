//! AC-C-10 (on-device model PQ-signature verified on load, fail closed; the signature
//! covers the model id and release under its own purpose label, and an older release
//! is refused, AMN-CRY-031) and the "audited" half of AC-C-6 (a served request seals a
//! verifiable audit entry).
#![cfg(feature = "test-backend")]

use audit_writer::{verify_chain, AuditWriter, InMemoryLedger, LedgerId};
use midgard_client_inference::{
    model_signing_bytes, seal_audit, serve, sign_model, verify_and_load, verify_and_load_at_floor,
    Connectivity, DeviceCapability, InferenceError, InferenceRequest, MockOnDeviceRuntime,
    MockRemoteInference, ModelFloor, PrivacyFirstReasoner, PrivacyPreference, SignedModel,
    TaskComplexity, TierContext, CLIENT_MODEL_LABEL,
};
use pqc_agility::backend::test_backend::{provider as test_provider, TestSig};
use pqc_agility::hash::sha256;
use pqc_agility::{SeedRng, SigId, SignatureScheme};

const ALG: SigId = SigId::MlDsa65;

// --- AC-C-10: model signature verification --------------------------------

#[test]
fn a_correctly_signed_model_loads() {
    let provider = test_provider();
    let scheme = TestSig::new(ALG);
    let (vk, sk) = scheme.keypair(&mut SeedRng::new(1)).unwrap();

    let bytes = b"int4-quantised-weights-blob";
    let sig = sign_model(&scheme, &sk, "gemma-int4", 3, bytes).unwrap();
    let model = SignedModel {
        id: "gemma-int4".into(),
        release: 3,
        bytes,
        signature: sig,
    };

    let loaded = verify_and_load(&model, &vk, &provider).unwrap();
    assert_eq!(loaded.id, "gemma-int4");
    assert_eq!(loaded.release, 3);
    assert_eq!(loaded.digest, sha256(bytes));
}

#[test]
fn a_tampered_model_fails_closed() {
    let provider = test_provider();
    let scheme = TestSig::new(ALG);
    let (vk, sk) = scheme.keypair(&mut SeedRng::new(2)).unwrap();

    let bytes = b"int4-quantised-weights-blob";
    let sig = sign_model(&scheme, &sk, "gemma-int4", 1, bytes).unwrap();

    // The bytes are swapped after signing — the digest no longer matches.
    let tampered = b"int4-quantised-weights-TAMPERED";
    let model = SignedModel {
        id: "gemma-int4".into(),
        release: 1,
        bytes: tampered,
        signature: sig,
    };

    let err = verify_and_load(&model, &vk, &provider).unwrap_err();
    assert_eq!(err, InferenceError::ModelSignatureInvalid);
}

#[test]
fn a_model_signed_by_the_wrong_key_fails_closed() {
    let provider = test_provider();
    let scheme = TestSig::new(ALG);
    let (_vk, sk) = scheme.keypair(&mut SeedRng::new(3)).unwrap();
    // A different (attacker) key pair — not the pinned Veldris key.
    let (attacker_vk, _attacker_sk) = scheme.keypair(&mut SeedRng::new(999)).unwrap();

    let bytes = b"weights";
    let sig = sign_model(&scheme, &sk, "m", 1, bytes).unwrap();
    let model = SignedModel {
        id: "m".into(),
        release: 1,
        bytes,
        signature: sig,
    };

    // Verifying against the wrong key must fail closed.
    let err = verify_and_load(&model, &attacker_vk, &provider).unwrap_err();
    assert_eq!(err, InferenceError::ModelSignatureInvalid);
}

/// AMN-CRY-031 [AC-C-10]: the signature covers the model id and release under the
/// client-model purpose label: presented under another id or release it fails, and so
/// does the old bare-digest signature or one made under another purpose's label.
#[test]
fn a_model_signature_binds_its_id_and_release_and_its_purpose() {
    let provider = test_provider();
    let scheme = TestSig::new(ALG);
    let (vk, sk) = scheme.keypair(&mut SeedRng::new(4)).unwrap();
    let bytes = b"weights";
    let good = sign_model(&scheme, &sk, "gemma-int4", 2, bytes).unwrap();
    let present = |id: &str, release: u64, signature: pqc_agility::Signature| {
        verify_and_load(
            &SignedModel {
                id: id.into(),
                release,
                bytes,
                signature,
            },
            &vk,
            &provider,
        )
    };
    assert!(present("gemma-int4", 2, good.clone()).is_ok());
    assert_eq!(
        present("other-model", 2, good.clone()).unwrap_err(),
        InferenceError::ModelSignatureInvalid
    );
    assert_eq!(
        present("gemma-int4", 9, good).unwrap_err(),
        InferenceError::ModelSignatureInvalid
    );

    // The old construction: a bare digest.
    let bare = scheme.sign(&sk, &sha256(bytes)).unwrap();
    assert!(present("gemma-int4", 2, bare).is_err());
    // The same statement under another purpose's label (the client auth assertion's).
    let statement =
        &model_signing_bytes("gemma-int4", 2, &sha256(bytes))[1 + CLIENT_MODEL_LABEL.len()..];
    let label = b"midgard-client-auth-assertion-v1";
    let mut other = vec![label.len() as u8];
    other.extend_from_slice(label);
    other.extend_from_slice(statement);
    let wrong_purpose = scheme.sign(&sk, &other).unwrap();
    assert!(present("gemma-int4", 2, wrong_purpose).is_err());
}

/// AMN-CRY-031 [AC-C-10]: an older signed release of a model, or the same release with
/// other contents, is refused once a newer one has loaded.
#[test]
fn an_older_signed_model_release_is_refused() {
    let provider = test_provider();
    let scheme = TestSig::new(ALG);
    let (vk, sk) = scheme.keypair(&mut SeedRng::new(5)).unwrap();
    let mut floor = ModelFloor::new();
    let load = |floor: &mut ModelFloor, release: u64, bytes: &[u8]| {
        verify_and_load_at_floor(
            &SignedModel {
                id: "gemma-int4".into(),
                release,
                bytes,
                signature: sign_model(&scheme, &sk, "gemma-int4", release, bytes).unwrap(),
            },
            &vk,
            &provider,
            floor,
        )
    };
    load(&mut floor, 2, b"release two").unwrap();
    load(&mut floor, 2, b"release two").unwrap();
    assert!(matches!(
        load(&mut floor, 1, b"release one").unwrap_err(),
        InferenceError::ModelRollback { floor: 2, .. }
    ));
    assert!(load(&mut floor, 2, b"another two").is_err());
    load(&mut floor, 3, b"release three").unwrap();
    let restored =
        ModelFloor::from_entries(floor.entries().map(|(id, r, d)| (id.to_string(), r, *d)));
    assert_eq!(restored, floor);
}

// --- AC-C-6 (audited): a served request seals a verifiable audit entry ------

#[test]
fn a_served_request_seals_a_verifiable_audit_entry() {
    // Serve a remote request …
    let c = TierContext {
        capability: DeviceCapability {
            ram_mb: 1024,
            has_accelerator: false,
            on_device_model: false,
        },
        connectivity: Connectivity::Online,
        allow_egress: true,
        privacy: PrivacyPreference::Standard,
        complexity: TaskComplexity::Heavy,
    };
    let request = InferenceRequest::new("analyse", vec!["obj:1".into()]);
    let served = serve(
        &c,
        &request,
        Some(&MockOnDeviceRuntime),
        Some(&MockRemoteInference),
        &PrivacyFirstReasoner,
    )
    .unwrap();

    // … and seal its audit note into a PQ-signed ledger.
    let scheme = TestSig::new(ALG);
    let (vk, sk) = scheme.keypair(&mut SeedRng::new(7)).unwrap();
    let mut writer = AuditWriter::new(
        InMemoryLedger::new(),
        Box::new(TestSig::new(ALG)),
        sk,
        vk.clone(),
        LedgerId("client-inference".into()),
    );
    let seq = seal_audit(
        &mut writer,
        &served.audit,
        "device:analyst-7",
        "mimir:inference",
        "2026-07-09T12:00:00Z",
    )
    .unwrap();
    assert_eq!(seq, 0);

    // The chain verifies — the inference is auditable and tamper-evident.
    let provider = test_provider();
    let resolver = |alg: SigId| if alg == ALG { Some(vk.clone()) } else { None };
    verify_chain(writer.entries(), &provider, writer.ledger_id(), &resolver).unwrap();
    assert!(writer.entries()[0].record.action.0.contains("tier=Remote"));
}
