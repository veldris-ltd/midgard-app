//! Loading a service's mesh identity from files fails closed: a certificate issued to
//! another service, a keystore that does not hold the certified key, or an anchor from
//! another issuer is refused; and the service's own audit ledger survives a reopen but
//! not tampering. [NFR-SEC-1] [RC-09] [AC-M-4]
#![cfg(feature = "backend-fips")]

use std::path::{Path, PathBuf};

use attest::keystore::test_support::test_passphrase;
use attest::Keystore;
use attest::RootWrap;
use governance::Governance;
use iam::{Idp, IDP_SIG_ALG};
use policy::{DefaultPdp, PolicySet, Role};
use pq_mtls::{encode_anchor, encode_cert, ServiceId, WorkloadIdentity};
use pqc_agility::OsRng;
use service_runtime::ServiceIdentity;

fn scratch(tag: &str) -> PathBuf {
    let uniq = Box::into_raw(Box::new(0u8)) as usize;
    let dir = std::env::temp_dir().join(format!(
        "runtime-identity-{tag}-{}-{uniq}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// What `mg-admin mesh issue` writes, for `service` under `idp`.
fn issue(idp: &Idp, dir: &Path, service: &str, roles: &[&str]) {
    let key = Keystore::generate(service, IDP_SIG_ALG, &mut OsRng).unwrap();
    let audit = Keystore::generate(&format!("{service}-audit"), IDP_SIG_ALG, &mut OsRng).unwrap();
    let cert = idp
        .certify(
            &WorkloadIdentity {
                id: ServiceId(service.into()),
                roles: roles.iter().map(|r| Role(r.to_string())).collect(),
                sig_alg: IDP_SIG_ALG,
                verifying_key: key.verifying_key.clone(),
            },
            pq_mtls::CertTerms::new(
                1,
                0,
                u64::MAX,
                pq_mtls::Posture::at(policy::ClassificationLevel::TOP_SECRET),
            ),
        )
        .unwrap();
    key.write(
        &dir.join(format!("{service}.keystore")),
        &RootWrap::Passphrase(&test_passphrase()),
        &mut OsRng,
    )
    .unwrap();
    audit
        .write(
            &dir.join(format!("{service}.audit.keystore")),
            &RootWrap::Passphrase(&test_passphrase()),
            &mut OsRng,
        )
        .unwrap();
    std::fs::write(dir.join(format!("{service}.cert")), encode_cert(&cert)).unwrap();
    std::fs::write(dir.join("mesh.anchor"), encode_anchor(&idp.trust_anchor())).unwrap();
    let crl = idp.sign_crl(1, 0, u64::MAX, Default::default()).unwrap();
    std::fs::write(dir.join("mesh.crl"), pq_mtls::encode_crl(&crl)).unwrap();
    // The pinned audit key and the first-start marker. (AMN-CRY-009)
    std::fs::write(
        service_runtime::audit_pin_file(dir, service),
        audit.export_verifying_key(),
    )
    .unwrap();
    std::fs::write(service_runtime::first_start_marker(dir, service), b"").unwrap();
}

fn refused(dir: &Path, service: &str) -> String {
    ServiceIdentity::load(dir, service, &RootWrap::Passphrase(&test_passphrase()))
        .err()
        .expect("the identity is refused")
}

#[test]
fn an_issued_identity_loads_and_its_ledger_survives_a_reopen_but_not_tampering() {
    let idp = Idp::generate("midgard-idp", &mut OsRng).unwrap();
    let dir = scratch("load");
    issue(&idp, &dir, "mimir-server", &["inference-server"]);

    let identity = ServiceIdentity::load(
        &dir,
        "mimir-server",
        &RootWrap::Passphrase(&test_passphrase()),
    )
    .expect("loads");
    assert_eq!(identity.roles(), ["inference-server"]);
    assert_eq!(identity.anchor, idp.trust_anchor());

    let ledger = dir.join("mimir.ledger");
    let pdp = || DefaultPdp::new(PolicySet::new(vec![]).unwrap());
    {
        let writer = identity.audit_writer(&ledger, "mimir-inference").unwrap();
        // A new ledger starts with the sealed-state record. (AMN-CRY-001)
        assert_eq!(writer.entries().len(), 1);
        let mut gov = Governance::with_audit(pdp(), writer);
        assert_eq!(gov.record_event("test", "BOOT", "mimir", 1).unwrap(), 1);
    }
    {
        let writer = identity.audit_writer(&ledger, "mimir-inference").unwrap();
        assert_eq!(writer.entries().len(), 2, "the entries were recovered");
        let mut gov = Governance::with_audit(pdp(), writer);
        assert_eq!(gov.record_event("test", "BOOT", "mimir", 2).unwrap(), 2);
    }

    let mut bytes = std::fs::read(&ledger).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0x01;
    std::fs::write(&ledger, bytes).unwrap();
    assert!(
        identity.audit_writer(&ledger, "mimir-inference").is_err(),
        "a tampered ledger is not appended to"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_identity_that_does_not_verify_is_refused() {
    let idp = Idp::generate("midgard-idp", &mut OsRng).unwrap();

    let missing = scratch("missing");
    assert!(refused(&missing, "mimir-server").contains("cannot read"));

    let other_cert = scratch("other-cert");
    issue(&idp, &other_cert, "mimir-server", &["inference-server"]);
    issue(&idp, &other_cert, "forge-worker", &["inference-consumer"]);
    std::fs::copy(
        other_cert.join("forge-worker.cert"),
        other_cert.join("mimir-server.cert"),
    )
    .unwrap();
    let e = refused(&other_cert, "mimir-server");
    assert!(e.contains("is issued to 'forge-worker'"), "{e}");

    let other_key = scratch("other-key");
    issue(&idp, &other_key, "mimir-server", &["inference-server"]);
    issue(&idp, &other_key, "forge-worker", &["inference-consumer"]);
    std::fs::copy(
        other_key.join("forge-worker.keystore"),
        other_key.join("mimir-server.keystore"),
    )
    .unwrap();
    let e = refused(&other_key, "mimir-server");
    assert!(e.contains("does not hold the key"), "{e}");

    let rogue = Idp::generate("midgard-idp", &mut OsRng).unwrap();
    let other_anchor = scratch("other-anchor");
    issue(&idp, &other_anchor, "mimir-server", &["inference-server"]);
    std::fs::write(
        other_anchor.join("mesh.anchor"),
        encode_anchor(&rogue.trust_anchor()),
    )
    .unwrap();
    // The list in the directory is signed by the real CA, not the swapped-in anchor.
    let e = refused(&other_anchor, "mimir-server");
    assert!(e.contains("is not a revocation list signed by"), "{e}");
    let rogue_crl = rogue.sign_crl(1, 0, u64::MAX, Default::default()).unwrap();
    std::fs::write(
        other_anchor.join("mesh.crl"),
        pq_mtls::encode_crl(&rogue_crl),
    )
    .unwrap();
    let e = refused(&other_anchor, "mimir-server");
    assert!(e.contains("does not verify"), "{e}");

    // MG-SEC-03: a directory without its signed revocation list does not load.
    std::fs::remove_file(other_anchor.join("mesh.crl")).unwrap();
    let e = refused(&other_anchor, "mimir-server");
    assert!(e.contains("mesh.crl"), "{e}");

    for dir in [missing, other_cert, other_key, other_anchor] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

// AMN-CRY-009 acceptance for a service ledger: once the service has started (its
// first-start marker gone), deleting the ledger and its checkpoint refuses the start;
// a ledger cut short with a re-made checkpoint not signed by the pinned key is refused;
// and a ledger signed by a key other than the pinned one is refused. [NFR-SEC-1]
// [MG-SEC-05]
#[test]
fn a_service_ledger_opens_only_under_its_pin_and_never_quietly_anew() {
    let idp = Idp::generate("midgard-idp", &mut OsRng).unwrap();
    let dir = scratch("pinned");
    issue(&idp, &dir, "mimir-server", &["inference-server"]);
    let identity = ServiceIdentity::load(
        &dir,
        "mimir-server",
        &RootWrap::Passphrase(&test_passphrase()),
    )
    .unwrap();
    let ledger = dir.join("mimir.ledger");
    let checkpoint = audit_writer::checkpoint_path(&ledger);
    {
        let writer = identity.audit_writer(&ledger, "mimir-inference").unwrap();
        let mut gov =
            Governance::with_audit(DefaultPdp::new(PolicySet::new(vec![]).unwrap()), writer);
        gov.record_event("test", "BOOT", "mimir", 1).unwrap();
        gov.record_event("test", "BOOT", "mimir", 2).unwrap();
    }
    // `mg-admin audit checkpoint --identity-dir` removes the marker once the ledger
    // exists.
    std::fs::remove_file(service_runtime::first_start_marker(&dir, "mimir-server")).unwrap();
    let whole = std::fs::read(&ledger).unwrap();
    let whole_cp = std::fs::read(&checkpoint).unwrap();

    // Cut to its first frame, under a checkpoint re-made for that length and signed by
    // a key that is not the pinned one.
    let first = 4 + u32::from_le_bytes(whole[..4].try_into().unwrap()) as usize;
    std::fs::write(&ledger, &whole[..first]).unwrap();
    let mut forged = audit_writer::LedgerCheckpoint::decode(&whole_cp).unwrap();
    forged.count = 1;
    let (_, attacker) = pqc_agility::SignatureScheme::keypair(
        &pqc_agility::backend::fips::FipsSig::new(IDP_SIG_ALG),
        &mut OsRng,
    )
    .unwrap();
    forged.signature = pqc_agility::SignatureScheme::sign(
        &pqc_agility::backend::fips::FipsSig::new(IDP_SIG_ALG),
        &attacker,
        b"x",
    )
    .unwrap();
    std::fs::write(&checkpoint, forged.encode()).unwrap();
    let e = identity
        .audit_writer(&ledger, "mimir-inference")
        .err()
        .expect("a re-made checkpoint is refused");
    assert!(e.contains("does not open or re-verify"), "{e}");

    // Deleted with its checkpoint: not a first start.
    std::fs::remove_file(&ledger).unwrap();
    std::fs::remove_file(&checkpoint).unwrap();
    let e = identity
        .audit_writer(&ledger, "mimir-inference")
        .err()
        .expect("a deleted ledger is refused");
    assert!(e.contains("not a first start"), "{e}");

    // Restored, it opens again; under another pin it does not.
    std::fs::write(&ledger, &whole).unwrap();
    std::fs::write(&checkpoint, &whole_cp).unwrap();
    assert!(identity.audit_writer(&ledger, "mimir-inference").is_ok());
    let other = Keystore::generate("other-audit", IDP_SIG_ALG, &mut OsRng).unwrap();
    std::fs::write(
        service_runtime::audit_pin_file(&dir, "mimir-server"),
        other.export_verifying_key(),
    )
    .unwrap();
    assert!(identity.audit_writer(&ledger, "mimir-inference").is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

// AMN-CRY-017 [MG-SEC-03]: a revocation list past its next-update time refuses the
// start, as does a list in the first format with none; a current list's age and the
// time left until it goes stale are exported as gauges.
#[test]
fn a_stale_revocation_list_refuses_the_start_and_its_age_is_exported() {
    let idp = Idp::generate("midgard-idp", &mut OsRng).unwrap();
    let dir = scratch("crl-fresh");
    issue(&idp, &dir, "mimir-server", &["inference-server"]);
    let now = service_runtime::unix_seconds();

    let stale = idp
        .sign_crl(2, now - 100, now - 10, Default::default())
        .unwrap();
    std::fs::write(dir.join("mesh.crl"), pq_mtls::encode_crl(&stale)).unwrap();
    let e = refused(&dir, "mimir-server");
    assert!(e.contains("stale"), "{e}");

    let current = idp
        .sign_crl(3, now - 100, now + 3_600, Default::default())
        .unwrap();
    std::fs::write(dir.join("mesh.crl"), pq_mtls::encode_crl(&current)).unwrap();
    let identity = ServiceIdentity::load(
        &dir,
        "mimir-server",
        &RootWrap::Passphrase(&test_passphrase()),
    )
    .unwrap();
    let metrics = telemetry::MetricsRegistry::new();
    let left = identity.export_crl_metrics(&metrics, now).unwrap();
    assert_eq!(left, 3_600);
    let text = metrics.render();
    assert!(text.contains("mesh_crl_age_seconds 100"), "{text}");
    assert!(text.contains("mesh_crl_seconds_until_stale 3600"), "{text}");
    assert!(text.contains("mesh_crl_version 3"), "{text}");
    // Past its next-update time the gauge goes negative and handshakes are refused.
    assert_eq!(
        identity.export_crl_metrics(&metrics, now + 3_700),
        Some(-100)
    );
    assert!(identity.anchor.check_crl_fresh(now + 3_600).is_err());
    let _ = std::fs::remove_dir_all(dir);
}
