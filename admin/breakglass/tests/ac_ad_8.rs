//! AC-AD-8 — break-glass elevation is time-boxed, justified, alerted in real time,
//! and forces a post-hoc review. `[FR-AD-8]`

mod common;

use admin_breakglass::{
    AlertKind, BreakGlassError, BreakGlassService, BreakGlassState, GrantRequest, RecordingAlerter,
    MAX_TTL_SECS,
};
use admin_identity::{AdminSession, IdentityDirectory, ROLE_IAM_ADMIN, ROLE_SECURITY_OFFICER};
use common::{directory, Admins, APPROVAL_MAX_AGE};

fn req(id: &str, justification: &str, ttl: u64) -> GrantRequest {
    GrantRequest {
        id: id.into(),
        principal: "mallory".into(),
        scope: "kms".into(),
        capability: "kms.key.rotate".into(),
        justification: justification.into(),
        ttl_secs: ttl,
    }
}

/// The requester and a distinct approver, both signed in with their passkeys.
fn sessions() -> (AdminSession, AdminSession) {
    let mut admins = Admins::new(&["mallory", "secoff"]);
    (
        admins.sign_in("mallory", 1000),
        admins.sign_in("secoff", 1000),
    )
}

/// `mallory` may request break-glass; `secoff` is the security officer who approves.
fn roles() -> IdentityDirectory {
    directory(&[
        ("mallory", ROLE_IAM_ADMIN),
        ("secoff", ROLE_SECURITY_OFFICER),
    ])
}

#[test]
fn ac_ad_8_grant_is_time_boxed_justified_and_alerted() {
    let mut svc = BreakGlassService::new(RecordingAlerter::new());
    let (mallory, secoff) = sessions();
    let dir = roles();

    // A justification is mandatory.
    assert_eq!(
        svc.grant(
            &dir,
            req("g0", "  ", 60),
            &mallory,
            &secoff,
            1000,
            APPROVAL_MAX_AGE
        )
        .unwrap_err(),
        BreakGlassError::JustificationRequired
    );
    // The time-box must be non-zero.
    assert_eq!(
        svc.grant(
            &dir,
            req("g0", "prod incident", 0),
            &mallory,
            &secoff,
            1000,
            APPROVAL_MAX_AGE
        )
        .unwrap_err(),
        BreakGlassError::InvalidTtl
    );

    // A valid grant: active within its box, and a real-time alert was raised.
    svc.grant(
        &dir,
        req("g1", "prod incident #42", 60),
        &mallory,
        &secoff,
        1000,
        APPROVAL_MAX_AGE,
    )
    .unwrap();
    assert!(svc.is_active("g1", 1000));
    assert!(svc.is_active("g1", 1059));
    assert_eq!(svc.state("g1", 1000), Some(BreakGlassState::Active));
    assert_eq!(svc.alerter().count(AlertKind::Granted), 1);

    // Past the time-box it no longer confers access.
    assert!(!svc.is_active("g1", 1060));
    assert_eq!(svc.state("g1", 1060), Some(BreakGlassState::Expired));
}

#[test]
fn ac_ad_8_expiry_forces_a_reviewed_post_hoc() {
    let mut svc = BreakGlassService::new(RecordingAlerter::new());
    let (mallory, secoff) = sessions();
    let dir = roles();
    svc.grant(
        &dir,
        req("g1", "prod incident #42", 60),
        &mallory,
        &secoff,
        1000,
        APPROVAL_MAX_AGE,
    )
    .unwrap();

    // Before expiry there is nothing to review.
    assert!(svc.pending_reviews(1030).is_empty());
    assert!(svc.all_reviewed(1030));

    // After expiry, a sweep raises a one-time alert and the grant enters the review
    // backlog — review cannot be skipped.
    let need = svc.sweep(1100).unwrap();
    assert_eq!(need, vec!["g1".to_string()]);
    assert_eq!(svc.alerter().count(AlertKind::ExpiredUnreviewed), 1);
    assert_eq!(svc.pending_reviews(1100).len(), 1);
    assert!(!svc.all_reviewed(1100));

    // Sweeping again does not re-alert (idempotent).
    assert!(svc.sweep(1200).unwrap().is_empty());
    assert_eq!(svc.alerter().count(AlertKind::ExpiredUnreviewed), 1);

    // The mandatory review clears the backlog.
    svc.review("g1", "auditor", "justified; scope appropriate", 1300)
        .unwrap();
    assert_eq!(svc.state("g1", 1300), Some(BreakGlassState::Reviewed));
    assert!(svc.pending_reviews(1300).is_empty());
    assert!(svc.all_reviewed(1300));

    // It cannot be reviewed twice.
    assert_eq!(
        svc.review("g1", "auditor", "again", 1400).unwrap_err(),
        BreakGlassError::AlreadyReviewed("g1".into())
    );
}

#[test]
fn ac_ad_8_break_glass_is_never_unilateral() {
    let mut svc = BreakGlassService::new(RecordingAlerter::new());
    let (mallory, _) = sessions();
    let dir = roles();
    assert_eq!(
        svc.grant(
            &dir,
            req("g1", "prod incident", 60),
            &mallory,
            &mallory,
            1000,
            APPROVAL_MAX_AGE
        )
        .unwrap_err(),
        BreakGlassError::SelfApprovalDenied
    );
    assert_eq!(svc.alerter().count(AlertKind::Granted), 0);
}

/// The time-box has a ceiling: u64::MAX (which would never expire) and one second
/// over [`MAX_TTL_SECS`] are refused with no grant and no alert; the ceiling itself is
/// accepted. `[FR-AD-8]` `[AC-AD-8]` `[VLD-ANB-MIDGARD-0055]`
#[test]
fn a_ttl_above_the_ceiling_is_refused() {
    let mut svc = BreakGlassService::new(RecordingAlerter::new());
    let (mallory, secoff) = sessions();
    let dir = roles();

    for ttl in [u64::MAX, MAX_TTL_SECS + 1] {
        assert_eq!(
            svc.grant(
                &dir,
                req("g1", "prod incident", ttl),
                &mallory,
                &secoff,
                1000,
                APPROVAL_MAX_AGE
            )
            .unwrap_err(),
            BreakGlassError::TtlTooLong { max: MAX_TTL_SECS }
        );
    }
    assert!(svc.get("g1").is_none());
    assert_eq!(svc.alerter().count(AlertKind::Granted), 0);

    let g = svc
        .grant(
            &dir,
            req("g1", "prod incident", MAX_TTL_SECS),
            &mallory,
            &secoff,
            1000,
            APPROVAL_MAX_AGE,
        )
        .expect("a grant at the ceiling opens");
    assert_eq!(g.expires_at, 1000 + 4 * 3600);
    assert!(!svc.is_active("g1", 1000 + MAX_TTL_SECS));
}
