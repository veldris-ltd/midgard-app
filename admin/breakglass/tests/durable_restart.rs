//! RC-14 (break-glass): grants + reviews survive a restart, recovered intact —
//! including the authenticated approver. [MG-SEC-07]
//!
//! So does a window still within its time-box, which elevates again until its original
//! end, ending a grant early, through the store or the controller, and the one-time
//! expiry alert. No window opens unless its alert is on disk. [RF-AD-2] [RF-CA-11] A journal record whose time-box is longer than the
//! four-hour cap is refused on boot rather than restored. A close or review whose
//! journal write fails still ends the grant's elevation, and can be retried.
//! [FR-AD-8] [VLD-ANB-MIDGARD-0055]

mod common;

use std::path::PathBuf;

use admin_breakglass::{
    AlertKind, AlertStore, BreakGlassController, BreakGlassError, BreakGlassState,
    DurableBreakGlass, GrantRequest, RecordingAlerter, MAX_TTL_SECS,
};
use admin_identity::{AdminSession, IdentityDirectory, ROLE_IAM_ADMIN, ROLE_SECURITY_OFFICER};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use audit_writer::{AuditError, AuditWriter, InMemoryLedger, LedgerId, SealedJournal, Sealer};
use common::{directory, Admins, APPROVAL_MAX_AGE};
use kms::{Kms, KmsSealer, SoftwareTrustRoot};
use pqc_agility::backend::fips::{provider as fips_provider, FipsSig};
use pqc_agility::{Rng, SigId, SignatureScheme};

struct SeedRng(u64);
impl Rng for SeedRng {
    fn fill(&mut self, buf: &mut [u8]) {
        let mut i = 0;
        while i < buf.len() {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^= z >> 31;
            let b = z.to_le_bytes();
            let take = (buf.len() - i).min(8);
            buf[i..i + take].copy_from_slice(&b[..take]);
            i += take;
        }
    }
}

fn scratch() -> PathBuf {
    let uniq = Box::into_raw(Box::new(0u8)) as usize;
    let d = std::env::temp_dir().join(format!("admin-bg-{}-{}", std::process::id(), uniq));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn sealer() -> KmsSealer<SoftwareTrustRoot> {
    let p = fips_provider();
    let root = SoftwareTrustRoot::generate(&p, "bg-root", &mut SeedRng(9)).unwrap();
    KmsSealer::new(Kms::new(p, root))
}

fn open(path: &PathBuf) -> DurableBreakGlass<RecordingAlerter> {
    DurableBreakGlass::open(path, Box::new(sealer()), RecordingAlerter::new()).unwrap()
}

fn req(id: &str, ttl: u64) -> GrantRequest {
    GrantRequest {
        id: id.into(),
        principal: "responder".into(),
        scope: "kms".into(),
        capability: "kms.key.rotate".into(),
        justification: "sev-1 incident".into(),
        ttl_secs: ttl,
    }
}

#[test]
fn breakglass_grants_survive_restart() {
    let dir = scratch();
    let path = dir.join("breakglass.journal");

    let mut admins = Admins::new(&["responder", "duty-officer"]);
    let responder = admins.sign_in("responder", 1_000);
    let officer = admins.sign_in("duty-officer", 1_000);
    let roles = directory(&[
        ("responder", ROLE_IAM_ADMIN),
        ("duty-officer", ROLE_SECURITY_OFFICER),
    ]);
    {
        let mut store = open(&path);
        store
            .grant(
                &roles,
                req("bg-1", 3600),
                &responder,
                &officer,
                1_000,
                APPROVAL_MAX_AGE,
            )
            .unwrap();
        store
            .grant(
                &roles,
                req("bg-2", 60),
                &responder,
                &officer,
                1_000,
                APPROVAL_MAX_AGE,
            )
            .unwrap();
        // bg-2 gets its mandatory post-hoc review.
        store
            .review("bg-2", "security-officer", "justified", 2_000)
            .unwrap();
        assert!(store.service().is_active("bg-1", 1_500));
    }

    let on_disk = std::fs::read(&path).unwrap();
    for n in [b"sev-1 incident".as_slice(), b"responder"] {
        assert!(
            !on_disk.windows(n.len()).any(|w| w == n),
            "plaintext leak: {:?}",
            String::from_utf8_lossy(n)
        );
    }

    // Restart: grants + review recovered, states recomputed identically.
    let store = open(&path);
    let s = store.service();
    assert!(s.is_active("bg-1", 1_500), "active grant recovered");
    assert_eq!(
        s.state("bg-1", 5_000),
        Some(BreakGlassState::Expired),
        "time-box recovered"
    );
    assert_eq!(
        s.state("bg-2", 5_000),
        Some(BreakGlassState::Reviewed),
        "review recovered"
    );
    assert_eq!(
        s.get("bg-2").unwrap().review.as_ref().unwrap().reviewer,
        "security-officer"
    );
    assert_eq!(
        s.get("bg-1").unwrap().approver,
        "duty-officer",
        "the authenticated approver is recovered"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// A responder and a security officer, signed in at 1 000, with their roles.
fn people() -> (AdminSession, AdminSession, IdentityDirectory) {
    let mut admins = Admins::new(&["responder", "duty-officer"]);
    let responder = admins.sign_in("responder", 1_000);
    let officer = admins.sign_in("duty-officer", 1_000);
    let roles = directory(&[
        ("responder", ROLE_IAM_ADMIN),
        ("duty-officer", ROLE_SECURITY_OFFICER),
    ]);
    (responder, officer, roles)
}

#[test]
fn a_closed_grant_is_still_closed_after_restart() {
    let dir = scratch();
    let path = dir.join("breakglass.journal");
    let (responder, officer, roles) = people();
    {
        let mut store = open(&path);
        store
            .grant(
                &roles,
                req("bg-1", 3600),
                &responder,
                &officer,
                1_000,
                APPROVAL_MAX_AGE,
            )
            .unwrap();
        store.close("bg-1", 1_200).unwrap();
        assert!(!store.service().is_active("bg-1", 1_500));
    }

    // Restart: the cut time-box comes back, not the original hour.
    let store = open(&path);
    let s = store.service();
    assert!(!s.is_active("bg-1", 1_500), "the close is recovered");
    assert_eq!(s.get("bg-1").unwrap().expires_at, 1_200);
    assert_eq!(
        s.state("bg-1", 1_500),
        Some(BreakGlassState::Expired),
        "a closed grant still owes its review"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_expiry_alert_is_not_raised_again_after_restart() {
    let dir = scratch();
    let path = dir.join("breakglass.journal");
    let (responder, officer, roles) = people();
    {
        let mut store = open(&path);
        store
            .grant(
                &roles,
                req("bg-1", 60),
                &responder,
                &officer,
                1_000,
                APPROVAL_MAX_AGE,
            )
            .unwrap();
        assert_eq!(store.sweep(2_000).unwrap(), vec!["bg-1".to_string()]);
    }

    let mut store = open(&path);
    assert!(
        store.sweep(3_000).unwrap().is_empty(),
        "the one-time alert was recorded"
    );
    assert_eq!(
        store
            .service()
            .alerter()
            .count(AlertKind::ExpiredUnreviewed),
        0
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Write one grant record, granted at 1 000 with a time-box `ttl` long, in the
/// store's own format and sealed as the store seals it: what an old or tampered
/// journal would hold.
fn write_record(path: &PathBuf, ttl: u64) {
    fn put(o: &mut Vec<u8>, s: &str) {
        o.extend_from_slice(&(s.len() as u32).to_le_bytes());
        o.extend_from_slice(s.as_bytes());
    }
    let mut o = Vec::new();
    for s in [
        "bg-1",
        "responder",
        "duty-officer",
        "kms",
        "kms.key.rotate",
        "sev-1 incident",
    ] {
        put(&mut o, s);
    }
    o.extend_from_slice(&1_000u64.to_le_bytes());
    o.extend_from_slice(&(1_000 + ttl).to_le_bytes());
    o.push(0); // not reviewed
    o.push(0); // no expiry alert yet
    let (mut journal, _) =
        SealedJournal::open(path, Box::new(sealer()), b"midgard-admin-breakglass-v2").unwrap();
    journal.append(&o).unwrap();
}

#[test]
fn a_journal_record_past_the_four_hour_cap_is_refused() {
    let dir = scratch();

    // At the cap exactly, the record is restored as written.
    let at_cap = dir.join("at-cap.journal");
    write_record(&at_cap, MAX_TTL_SECS);
    let store = open(&at_cap);
    assert_eq!(
        store.service().get("bg-1").unwrap().expires_at,
        1_000 + MAX_TTL_SECS
    );

    // One second past it, the store will not open, as for any other invalid
    // record, rather than restore a grant the service could never have issued.
    let past_cap = dir.join("past-cap.journal");
    write_record(&past_cap, MAX_TTL_SECS + 1);
    match DurableBreakGlass::open(&past_cap, Box::new(sealer()), RecordingAlerter::new()) {
        Err(e) => assert_eq!(e, BreakGlassError::TtlTooLong { max: MAX_TTL_SECS }),
        Ok(_) => panic!("a grant longer than the cap was restored"),
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_controllers_close_survives_a_restart() {
    let dir = scratch();
    let path = dir.join("breakglass.journal");
    let (responder, officer, roles) = people();
    let controller = |store| {
        let alg = SigId::MlDsa65;
        let (vk, sk) = FipsSig::new(alg).keypair(&mut SeedRng(5)).unwrap();
        let audit = AuditWriter::new(
            InMemoryLedger::new(),
            Box::new(FipsSig::new(alg)),
            sk,
            vk,
            LedgerId("admin-breakglass".into()),
        );
        BreakGlassController::new(store, audit)
    };
    {
        let mut c = controller(open(&path));
        for id in ["bg-1", "bg-2"] {
            c.grant(
                &roles,
                req(id, 3600),
                &responder,
                &officer,
                APPROVAL_MAX_AGE,
                1_000,
                "t0",
            )
            .unwrap();
        }
        c.close("bg-1", "duty-officer", 1_200, "t1").unwrap();
        assert!(c.elevates("responder", "kms", "kms.key.rotate", 1_100));
    }

    // Restart: the controller's close was journalled, so bg-1 stays closed.
    let mut c = controller(open(&path));
    assert!(
        !c.service().is_active("bg-1", 1_500),
        "the close is recovered"
    );
    assert_eq!(
        c.service().state("bg-1", 1_500),
        Some(BreakGlassState::Expired)
    );
    // bg-2 is still within its time-box, so it elevates again, ending when it was
    // always due to end: a restart neither drops the window nor extends it.
    // [RF-AD-2]
    assert!(c.elevates("responder", "kms", "kms.key.rotate", 1_500));
    assert!(c.elevates("responder", "kms", "kms.key.rotate", 4_599));
    assert!(!c.elevates("responder", "kms", "kms.key.rotate", 4_600));
    assert!(!c.elevates("responder", "kms", "kms.key.delete", 1_500));
    c.close("bg-2", "duty-officer", 1_600, "t2").unwrap();
    assert!(!c.elevates("responder", "kms", "kms.key.rotate", 1_700));

    let _ = std::fs::remove_dir_all(&dir);
}

/// A sealer that seals as [`sealer`] does until `fail` is set, then refuses: the
/// journal's append fails as it would on a full or failing disk.
struct FailingSealer {
    inner: KmsSealer<SoftwareTrustRoot>,
    fail: Arc<AtomicBool>,
}

impl Sealer for FailingSealer {
    fn seal(&self, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, AuditError> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(AuditError::Store("no space left on device".into()));
        }
        self.inner.seal(aad, plaintext)
    }
    fn unseal(&self, aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>, AuditError> {
        self.inner.unseal(aad, sealed)
    }
}

type FailingController =
    BreakGlassController<RecordingAlerter, InMemoryLedger, DurableBreakGlass<RecordingAlerter>>;

/// A controller over a journal at `path` whose writes fail while `fail` is set.
fn failing_controller(path: &PathBuf, fail: &Arc<AtomicBool>) -> FailingController {
    let sealer = FailingSealer {
        inner: sealer(),
        fail: fail.clone(),
    };
    let store = DurableBreakGlass::open(path, Box::new(sealer), RecordingAlerter::new()).unwrap();
    let alg = SigId::MlDsa65;
    let (vk, sk) = FipsSig::new(alg).keypair(&mut SeedRng(5)).unwrap();
    let audit = AuditWriter::new(
        InMemoryLedger::new(),
        Box::new(FipsSig::new(alg)),
        sk,
        vk,
        LedgerId("admin-breakglass".into()),
    );
    BreakGlassController::new(store, audit)
}

fn grant_one(c: &mut FailingController, id: &str) {
    let (responder, officer, roles) = people();
    c.grant(
        &roles,
        req(id, 3600),
        &responder,
        &officer,
        APPROVAL_MAX_AGE,
        1_000,
        "t0",
    )
    .unwrap();
}

#[test]
fn a_close_whose_journal_write_fails_still_ends_elevation() {
    // [VLD-ANB-MIDGARD-0055] [RC-32]
    let dir = scratch();
    let path = dir.join("breakglass.journal");
    let fail = Arc::new(AtomicBool::new(false));
    let mut c = failing_controller(&path, &fail);
    grant_one(&mut c, "bg-1");
    assert!(c.elevates("responder", "kms", "kms.key.rotate", 1_100));

    fail.store(true, Ordering::SeqCst);
    let refused = c.close("bg-1", "duty-officer", 1_200, "t1");
    assert!(
        matches!(refused, Err(BreakGlassError::Io(_))),
        "the close was not recorded, and says so: {refused:?}"
    );
    assert!(
        !c.elevates("responder", "kms", "kms.key.rotate", 1_300),
        "the access is off although the close was not recorded"
    );

    // Closing again, once the disk is back, records it: a close is idempotent.
    fail.store(false, Ordering::SeqCst);
    c.close("bg-1", "duty-officer", 1_400, "t2").unwrap();
    assert_eq!(
        c.service().get("bg-1").unwrap().expires_at,
        1_200,
        "the retry keeps the first close's time"
    );
    drop(c);
    let reopened = open(&path);
    assert_eq!(
        reopened.service().state("bg-1", 1_500),
        Some(BreakGlassState::Expired),
        "the retried close is recovered"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_review_whose_journal_write_fails_still_ends_elevation_and_can_be_retried() {
    // [VLD-ANB-MIDGARD-0055] [RC-32]
    let dir = scratch();
    let path = dir.join("breakglass.journal");
    let fail = Arc::new(AtomicBool::new(false));
    let mut c = failing_controller(&path, &fail);
    grant_one(&mut c, "bg-1");

    fail.store(true, Ordering::SeqCst);
    let refused = c.review("bg-1", "security-officer", "justified", 1_200, "t1");
    assert!(
        matches!(refused, Err(BreakGlassError::Io(_))),
        "{refused:?}"
    );
    assert!(
        !c.elevates("responder", "kms", "kms.key.rotate", 1_300),
        "the access is off although the review was not recorded"
    );
    assert!(
        c.service().get("bg-1").unwrap().review.is_none(),
        "an unrecorded review is not kept"
    );

    // The retry is accepted, not refused as already reviewed, and is recovered.
    fail.store(false, Ordering::SeqCst);
    c.review("bg-1", "security-officer", "justified", 1_400, "t2")
        .unwrap();
    drop(c);
    let reopened = open(&path);
    assert_eq!(
        reopened.service().state("bg-1", 5_000),
        Some(BreakGlassState::Reviewed)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// A controller whose grants are at `grants` and whose alerts are in the sealed store
/// at `alerts`, each refusing writes while its flag is set.
fn alerting_controller(
    grants: &PathBuf,
    alerts: &PathBuf,
    fail_grants: &Arc<AtomicBool>,
    fail_alerts: &Arc<AtomicBool>,
) -> BreakGlassController<AlertStore, InMemoryLedger> {
    let failing = |fail: &Arc<AtomicBool>| {
        Box::new(FailingSealer {
            inner: sealer(),
            fail: fail.clone(),
        })
    };
    let store = AlertStore::open(alerts, failing(fail_alerts)).unwrap();
    let store = DurableBreakGlass::open(grants, failing(fail_grants), store).unwrap();
    let alg = SigId::MlDsa65;
    let (vk, sk) = FipsSig::new(alg).keypair(&mut SeedRng(5)).unwrap();
    let audit = AuditWriter::new(
        InMemoryLedger::new(),
        Box::new(FipsSig::new(alg)),
        sk,
        vk,
        LedgerId("admin-breakglass".into()),
    );
    BreakGlassController::new(store, audit)
}

/// No window opens unless its alert, and then the grant itself, are on disk; an alert
/// survives a restart unacknowledged, and acknowledging it records who and when and
/// removes nothing. [RF-CA-11] [RF-AD-2]
#[test]
fn no_window_opens_unrecorded_and_alerts_wait_for_a_person_across_restarts() {
    let dir = scratch();
    let (grants, alerts) = (dir.join("breakglass.journal"), dir.join("alerts.journal"));
    let (no_grants, no_alerts) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let (responder, officer, roles) = people();
    let open_window = |c: &mut BreakGlassController<AlertStore, InMemoryLedger>, id: &str| {
        c.grant(
            &roles,
            req(id, 3600),
            &responder,
            &officer,
            APPROVAL_MAX_AGE,
            1_000,
            "t0",
        )
    };
    {
        let mut c = alerting_controller(&grants, &alerts, &no_grants, &no_alerts);
        for (fail, id) in [(&no_alerts, "bg-1"), (&no_grants, "bg-2")] {
            fail.store(true, Ordering::SeqCst);
            assert!(open_window(&mut c, id).is_err());
            fail.store(false, Ordering::SeqCst);
            assert!(c.service().get(id).is_none(), "{id} did not open");
            assert!(!c.elevates("responder", "kms", "kms.key.rotate", 1_100));
            assert!(c.audit_entries().is_empty(), "nothing sealed");
        }
        // Only the refused grant was announced: the alert comes first.
        assert_eq!(c.service().alerter().alerts().len(), 1);
        open_window(&mut c, "bg-3").unwrap();
        // An expiry whose alert cannot be recorded is announced by a later sweep.
        no_alerts.store(true, Ordering::SeqCst);
        assert!(matches!(
            c.sweep(5_000, "t1"),
            Err(BreakGlassError::AlertNotRecorded(_))
        ));
        no_alerts.store(false, Ordering::SeqCst);
        assert_eq!(c.sweep(5_000, "t1").unwrap(), vec!["bg-3".to_string()]);
    }

    let mut c = alerting_controller(&grants, &alerts, &no_grants, &no_alerts);
    let kept = c.service().alerter().alerts().to_vec();
    let kinds: Vec<_> = kept
        .iter()
        .map(|a| (a.id.as_str(), a.alert.grant_id.as_str(), a.alert.kind))
        .collect();
    assert_eq!(
        kinds,
        [
            ("alert-1", "bg-2", AlertKind::Granted),
            ("alert-2", "bg-3", AlertKind::Granted),
            ("alert-3", "bg-3", AlertKind::ExpiredUnreviewed),
        ]
    );
    assert!(kept.iter().all(|a| a.acknowledged.is_none()));
    assert_eq!(kept[2].alert.at, 5_000);

    c.alerter_mut()
        .acknowledge("alert-2", "duty-officer", 6_000)
        .unwrap();
    assert_eq!(
        c.alerter_mut().acknowledge("alert-2", "someone", 6_100),
        Err(BreakGlassError::AlreadyAcknowledged("alert-2".into()))
    );
    assert_eq!(
        c.alerter_mut().acknowledge("alert-9", "someone", 6_100),
        Err(BreakGlassError::UnknownAlert("alert-9".into()))
    );
    drop(c);
    let c = alerting_controller(&grants, &alerts, &no_grants, &no_alerts);
    let kept = c.service().alerter().alerts();
    assert_eq!(kept.len(), 3, "acknowledging deletes nothing");
    let seen = kept[1].acknowledged.as_ref().unwrap();
    assert_eq!((seen.by.as_str(), seen.at), ("duty-officer", 6_000));

    let _ = std::fs::remove_dir_all(&dir);
}
