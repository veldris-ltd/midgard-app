//! RF-B-2 and RF-B-3: the fleet manager drives a ringed rollout and the agent's
//! installer carries it out. Assignments are signed by the fleet manager's mesh
//! identity, bound to one installation and fleet, expire, and are never acted on twice;
//! a release is staged, verified by the host itself and switched to with one rename; a
//! failed health check switches back without the manager; drift from the installed
//! digest is reported; a failure in any reached ring rolls every reached ring back;
//! a ring is promoted only after it has stayed healthy for its soak, and no more
//! installs are in flight than the rollout allows; and the kill switch, engaged and
//! cleared under dual control, halts everything.
//! [RF-B-2] [RF-B-3] [AC-RF-B-2a] [AC-RF-B-2b] [AC-RF-B-2c] [AC-RF-B-2d]
//! [AC-RF-B-2e] [AC-RF-B-2f] [AC-RF-B-3a] [AC-RF-B-3b] [AC-RF-B-3c] [AC-RF-B-3d]

use std::cell::Cell;
use std::path::{Path, PathBuf};

use bifrost_fleet::assignment::{self, Assignment, AssignmentError};
use bifrost_fleet::campaign::REQUEST_TTL;
use bifrost_fleet::install::{InstallError, Installer, ReleaseCheck};
use bifrost_fleet::{
    AgentReport, ControlError, Directive, DurableFleet, DurableFleetError, InstallResult, Outcome,
    RolloutSpec, RolloutState, SwitchAction, SwitchOutcome,
};
use bifrost_rollout::VersionId;
use kms::{Kms, KmsSealer, SoftwareTrustRoot};
use policy::{ClassificationLevel, Role};
use pq_mtls::{CertTerms, IdentityCert, Posture, ServiceId, TrustAnchor, WorkloadIdentity};
use pqc_agility::backend::fips::provider as fips_provider;
use pqc_agility::{CryptoProvider, Rng, SigId, SigningKey};

const ALG: SigId = SigId::MlDsa65;
const FLEET: &str = "bifrost-fleet";
/// When the manager hands work out, in tests where time does not matter.
const NOW: u64 = 100;
/// How long an assignment is valid.
const TTL: u64 = 900;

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

fn scratch(tag: &str) -> PathBuf {
    let uniq = Box::into_raw(Box::new(0u8)) as usize;
    let dir = std::env::temp_dir().join(format!(
        "bifrost-rollout-{tag}-{}-{uniq}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

// --- mesh identities ------------------------------------------------------------

struct Ca {
    anchor: TrustAnchor,
    key: SigningKey,
}

fn ca(p: &CryptoProvider, seed: u64) -> Ca {
    let (vk, key) = p.sig_for(ALG).unwrap().keypair(&mut SeedRng(seed)).unwrap();
    Ca {
        anchor: TrustAnchor::new(ALG, vk),
        key,
    }
}

fn party(p: &CryptoProvider, ca: &Ca, id: &str, seed: u64) -> (IdentityCert, SigningKey) {
    let (vk, sk) = p.sig_for(ALG).unwrap().keypair(&mut SeedRng(seed)).unwrap();
    let identity = WorkloadIdentity {
        id: ServiceId(id.into()),
        roles: [Role("fleet".into())].into_iter().collect(),
        sig_alg: ALG,
        verifying_key: vk,
    };
    let cert = pq_mtls::certify(
        p,
        ALG,
        &ca.key,
        &identity,
        CertTerms::new(1, 0, u64::MAX, Posture::at(ClassificationLevel::SECRET)),
    )
    .unwrap();
    (cert, sk)
}

fn install(version: &str, artefact: &str, bytes: &[u8]) -> Directive {
    Directive::Install {
        version: VersionId::new(version),
        artefact: artefact.into(),
        sha256: pqc_agility::sha256(bytes),
    }
}

fn assignment(install_id: &str, seq: u64, directive: Directive) -> Assignment {
    Assignment {
        fleet: FLEET.into(),
        install_id: install_id.into(),
        rollout: 0,
        seq,
        directive,
        issued: 1_000,
        expires: 2_000,
    }
}

// --- the host ---------------------------------------------------------------------

/// A release check: the artefact verifies unless it holds `BAD`, and the host is
/// healthy unless `sick` is set.
struct Check {
    sick: Cell<bool>,
}

impl Check {
    fn healthy() -> Self {
        Self {
            sick: Cell::new(false),
        }
    }
}

impl ReleaseCheck for Check {
    fn admit(&self, artefact: &Path) -> Result<(), String> {
        let bytes = std::fs::read(artefact).map_err(|e| e.to_string())?;
        let sig =
            std::fs::read(format!("{}.sig", artefact.display())).map_err(|e| e.to_string())?;
        if bytes.windows(3).any(|w| w == b"BAD") || sig != b"signed" {
            return Err("signature does not hold".into());
        }
        Ok(())
    }
    fn healthy(&self, release_dir: &Path, _: &VersionId) -> Result<(), String> {
        assert!(
            release_dir.is_dir(),
            "the release is in place before the check"
        );
        if self.sick.get() {
            Err("the service does not answer".into())
        } else {
            Ok(())
        }
    }
}

/// An artefact source holding `name` with `bytes` and its signature sidecar.
fn source(dir: &Path, name: &str, bytes: &[u8]) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(name), bytes).unwrap();
    std::fs::write(dir.join(format!("{name}.sig")), b"signed").unwrap();
}

fn host(root: &Path) -> Installer {
    Installer::open(root, "host-a", &[".sig"]).unwrap()
}

#[test]
fn assignments_are_signed_bound_to_one_installation_and_expire() {
    // [AC-RF-B-2f]
    let p = fips_provider();
    let mesh = ca(&p, 1);
    let (server, server_key) = party(&p, &mesh, FLEET, 2);
    let (agent, agent_key) = party(&p, &mesh, "host-a", 3);
    let a = assignment("host-a", 1, install("1.1.0", "app.tar", b"v1.1"));
    let signed = assignment::sign(&a, &server, &server_key).unwrap();
    let ok = |bytes: &[u8], install: &str, now: u64| {
        assignment::verify(bytes, &mesh.anchor, FLEET, FLEET, install, &p, now)
    };

    assert_eq!(ok(&signed, "host-a", 1_500).unwrap(), a);

    // Any changed byte of what was signed.
    for i in [20, signed.len() / 3, signed.len() - 10] {
        let mut t = signed.clone();
        t[i] ^= 1;
        assert!(ok(&t, "host-a", 1_500).is_err(), "byte {i}");
    }
    // Unsigned: the body alone, or the envelope with no signature.
    assert!(matches!(
        ok(&a.body(), "host-a", 1_500),
        Err(AssignmentError::Malformed(_))
    ));
    // Signed by a mesh identity that is not the fleet manager.
    let forged = assignment::sign(&a, &agent, &agent_key).unwrap();
    assert!(matches!(
        ok(&forged, "host-a", 1_500),
        Err(AssignmentError::WrongSigner { got }) if got == "host-a"
    ));
    // Signed by a "fleet manager" from another mesh.
    let other = ca(&p, 9);
    let (imposter, imposter_key) = party(&p, &other, FLEET, 10);
    let foreign = assignment::sign(&a, &imposter, &imposter_key).unwrap();
    assert!(matches!(
        ok(&foreign, "host-a", 1_500),
        Err(AssignmentError::UntrustedSigner(_))
    ));
    // For another installation or another fleet.
    assert!(matches!(
        ok(&signed, "host-b", 1_500),
        Err(AssignmentError::WrongInstallation { .. })
    ));
    assert!(matches!(
        assignment::verify(
            &signed,
            &mesh.anchor,
            FLEET,
            "other-fleet",
            "host-a",
            &p,
            1_500
        ),
        Err(AssignmentError::WrongFleet { .. })
    ));
    // Expired, or issued well ahead of the agent's clock.
    assert!(matches!(
        ok(&signed, "host-a", 2_000),
        Err(AssignmentError::OutsideWindow { .. })
    ));
    assert!(matches!(
        ok(&signed, "host-a", 1_000 - assignment::CLOCK_SKEW - 1),
        Err(AssignmentError::OutsideWindow { .. })
    ));
}

#[test]
fn a_replayed_assignment_is_never_acted_on_twice() {
    // [AC-RF-B-2f]
    let root = scratch("replay");
    let src = root.join("source");
    source(&src, "app-1.1.tar", b"v1.1");
    let installer = host(&root.join("host"));
    let check = Check::healthy();
    let first = assignment("host-a", 5, install("1.1.0", "app-1.1.tar", b"v1.1"));
    installer.apply(&first, &src, &check).unwrap();

    for seq in [5, 4, 1] {
        let again = Assignment {
            seq,
            ..first.clone()
        };
        assert_eq!(
            installer.apply(&again, &src, &check),
            Err(InstallError::Replayed { seq, last: 5 })
        );
    }
    // One that failed half way is not acted on again either: the number is consumed
    // before anything is done.
    let failing = assignment("host-a", 6, install("1.2.0", "missing.tar", b"v1.2"));
    let applied = installer.apply(&failing, &src, &check).unwrap();
    assert_eq!(applied.outcome.result, InstallResult::Failed);
    assert!(matches!(
        installer.apply(&failing, &src, &check),
        Err(InstallError::Replayed { seq: 6, last: 6 })
    ));
    // Nor one for another installation.
    let elsewhere = assignment("host-b", 9, install("1.1.0", "app-1.1.tar", b"v1.1"));
    assert!(matches!(
        installer.apply(&elsewhere, &src, &check),
        Err(InstallError::WrongInstallation(_))
    ));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_release_is_staged_verified_and_switched_with_one_rename() {
    // [AC-RF-B-2a] [AC-RF-B-2d]
    let root = scratch("atomic");
    let src = root.join("source");
    source(&src, "app-1.0.tar", b"v1.0");
    source(&src, "app-1.1.tar", b"v1.1");
    let installer = host(&root.join("host"));
    let check = Check::healthy();

    let a1 = assignment("host-a", 1, install("1.0.0", "app-1.0.tar", b"v1.0"));
    let a2 = assignment("host-a", 2, install("1.1.0", "app-1.1.tar", b"v1.1"));
    assert_eq!(
        installer.apply(&a1, &src, &check).unwrap().outcome.result,
        InstallResult::Installed
    );
    let applied = installer.apply(&a2, &src, &check).unwrap();
    assert_eq!(applied.outcome.result, InstallResult::Installed);
    let state = installer.state().unwrap();
    assert_eq!(state.current, Some(VersionId::new("1.1.0")));
    assert_eq!(state.previous, Some(VersionId::new("1.0.0")));
    assert_eq!(
        state.outcome,
        Some(Outcome {
            seq: 2,
            result: InstallResult::Installed
        })
    );
    let installed = installer.release_dir(&VersionId::new("1.1.0"));
    assert_eq!(
        std::fs::read(installed.join("app-1.1.tar")).unwrap(),
        b"v1.1"
    );

    // Power lost mid-install: a half-staged release and a half-written state file are
    // left behind. The host is still on the release the last rename put it on, and the
    // next install proceeds over the debris.
    let releases = root.join("host").join("releases");
    std::fs::create_dir_all(releases.join(".staging-3")).unwrap();
    std::fs::write(releases.join(".staging-3").join("app-1.2.tar"), b"v1.").unwrap();
    std::fs::write(root.join("host").join("host.state.tmp"), b"midgard-host-st").unwrap();
    let after = host(&root.join("host")).state().unwrap();
    assert_eq!(after.current, Some(VersionId::new("1.1.0")));

    source(&src, "app-1.2.tar", b"v1.2");
    let a3 = assignment("host-a", 3, install("1.2.0", "app-1.2.tar", b"v1.2"));
    assert_eq!(
        installer.apply(&a3, &src, &check).unwrap().outcome.result,
        InstallResult::Installed
    );
    assert!(!releases.join(".staging-3").exists());
    assert_eq!(
        installer.state().unwrap().current,
        Some(VersionId::new("1.2.0"))
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_host_refuses_a_tampered_artefact_whatever_the_manager_says() {
    // [AC-RF-B-2b]
    let root = scratch("tamper");
    let src = root.join("source");
    source(&src, "app-1.0.tar", b"v1.0");
    let installer = host(&root.join("host"));
    let check = Check::healthy();
    installer
        .apply(
            &assignment("host-a", 1, install("1.0.0", "app-1.0.tar", b"v1.0")),
            &src,
            &check,
        )
        .unwrap();

    // The bytes do not hash to what was assigned.
    source(&src, "app-1.1.tar", b"v1.1 with a payload");
    let applied = installer
        .apply(
            &assignment("host-a", 2, install("1.1.0", "app-1.1.tar", b"v1.1")),
            &src,
            &check,
        )
        .unwrap();
    assert_eq!(applied.outcome.result, InstallResult::Failed);
    assert!(applied.reason.unwrap().contains("SHA-256"));

    // The manager assigned the tampered bytes' own digest: the host's own signature
    // check still refuses them.
    source(&src, "app-1.1.tar", b"v1.1 BAD");
    let applied = installer
        .apply(
            &assignment("host-a", 3, install("1.1.0", "app-1.1.tar", b"v1.1 BAD")),
            &src,
            &check,
        )
        .unwrap();
    assert_eq!(applied.outcome.result, InstallResult::Failed);
    assert!(applied.reason.unwrap().contains("does not verify"));

    // Nothing was placed or switched.
    assert!(!installer.release_dir(&VersionId::new("1.1.0")).exists());
    assert_eq!(
        installer.state().unwrap().current,
        Some(VersionId::new("1.0.0"))
    );
    let leftovers: Vec<_> = std::fs::read_dir(root.join("host").join("releases"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(leftovers, ["1.0.0"]);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_failed_health_check_switches_back_without_the_manager() {
    // [AC-RF-B-2c]
    let root = scratch("health");
    let src = root.join("source");
    source(&src, "app-1.0.tar", b"v1.0");
    source(&src, "app-1.1.tar", b"v1.1");
    let installer = host(&root.join("host"));
    let check = Check::healthy();
    installer
        .apply(
            &assignment("host-a", 1, install("1.0.0", "app-1.0.tar", b"v1.0")),
            &src,
            &check,
        )
        .unwrap();

    // No manager is involved from here: the installer decides and switches back.
    check.sick.set(true);
    let applied = installer
        .apply(
            &assignment("host-a", 2, install("1.1.0", "app-1.1.tar", b"v1.1")),
            &src,
            &check,
        )
        .unwrap();
    assert_eq!(applied.outcome.result, InstallResult::RolledBack);
    let state = installer.state().unwrap();
    assert_eq!(state.current, Some(VersionId::new("1.0.0")));
    // The outcome waits in the host state for the next check-in to report it.
    assert_eq!(
        state.outcome,
        Some(Outcome {
            seq: 2,
            result: InstallResult::RolledBack
        })
    );
    // The release stays held, verified, so a later attempt or a revert can use it.
    assert!(installer.release_dir(&VersionId::new("1.1.0")).is_dir());
    let _ = std::fs::remove_dir_all(&root);
}

/// A release check whose health check panics, as a host that dies part way through.
struct Dies<'a>(&'a Check, &'static str);

impl ReleaseCheck for Dies<'_> {
    fn admit(&self, artefact: &Path) -> Result<(), String> {
        if self.1 == "admit" {
            panic!("the host died while staging");
        }
        self.0.admit(artefact)
    }
    fn healthy(&self, release_dir: &Path, version: &VersionId) -> Result<(), String> {
        if self.1 == "healthy" {
            panic!("the host died between the switch and the health result");
        }
        self.0.healthy(release_dir, version)
    }
}

/// `apply` on a host that dies at `when`: the host state is what the crash left.
fn crash(installer: &Installer, a: &Assignment, src: &Path, check: &Check, when: &'static str) {
    let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        installer.apply(a, src, &Dies(check, when))
    }));
    assert!(died.is_err(), "the host was meant to die");
}

#[test]
fn an_install_interrupted_after_the_switch_is_health_checked_again_not_reported_healthy() {
    // [AC-RF-B-2c] [AC-RF-B-2d]
    let root = scratch("resume");
    let src = root.join("source");
    source(&src, "app-1.0.tar", b"v1.0");
    source(&src, "app-1.1.tar", b"v1.1");
    let check = Check::healthy();
    let v10 = VersionId::new("1.0.0");
    let v11 = VersionId::new("1.1.0");

    for (sick, expect) in [
        (true, InstallResult::RolledBack),
        (false, InstallResult::Installed),
    ] {
        let host_root = root.join(format!("host-{sick}"));
        let installer = host(&host_root);
        check.sick.set(false);
        installer
            .apply(
                &assignment("host-a", 1, install("1.0.0", "app-1.0.tar", b"v1.0")),
                &src,
                &check,
            )
            .unwrap();
        crash(
            &installer,
            &assignment("host-a", 2, install("1.1.0", "app-1.1.tar", b"v1.1")),
            &src,
            &check,
            "healthy",
        );
        // The crash left the host switched, with no outcome: not something to report.
        let left = installer.state().unwrap();
        assert_eq!(left.current, Some(v11.clone()));
        assert_eq!(left.outcome, None);
        assert_eq!(left.unfinished.as_ref().map(|u| &u.target), Some(&v11));

        // On restart the assignment is finished first: checked again, kept or switched back.
        check.sick.set(sick);
        let resumed = installer
            .resume(&check)
            .unwrap()
            .expect("it was unfinished");
        assert_eq!(
            resumed.outcome,
            Outcome {
                seq: 2,
                result: expect
            }
        );
        let after = installer.state().unwrap();
        assert_eq!(after.outcome, Some(resumed.outcome));
        assert_eq!(after.unfinished, None);
        if sick {
            assert_eq!(
                after.current,
                Some(v10.clone()),
                "switched back to the old release"
            );
            assert_eq!(after.previous, None);
        } else {
            assert_eq!(after.current, Some(v11.clone()));
            assert_eq!(after.previous, Some(v10.clone()));
        }
        // Finished once: nothing left for the next round.
        assert_eq!(installer.resume(&check).unwrap(), None);
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn an_install_interrupted_before_the_switch_is_reported_failed_on_the_old_release() {
    // [AC-RF-B-2d]
    let root = scratch("resume-early");
    let src = root.join("source");
    source(&src, "app-1.0.tar", b"v1.0");
    source(&src, "app-1.1.tar", b"v1.1");
    let check = Check::healthy();
    let installer = host(&root.join("host"));
    installer
        .apply(
            &assignment("host-a", 1, install("1.0.0", "app-1.0.tar", b"v1.0")),
            &src,
            &check,
        )
        .unwrap();
    crash(
        &installer,
        &assignment("host-a", 2, install("1.1.0", "app-1.1.tar", b"v1.1")),
        &src,
        &check,
        "admit",
    );
    let resumed = installer
        .resume(&check)
        .unwrap()
        .expect("it was unfinished");
    assert_eq!(
        resumed.outcome,
        Outcome {
            seq: 2,
            result: InstallResult::Failed
        }
    );
    assert!(resumed.reason.unwrap().contains("before the switch"));
    let after = installer.state().unwrap();
    assert_eq!(after.current, Some(VersionId::new("1.0.0")));
    assert!(
        !root.join("host/releases/.staging-2").exists(),
        "the half-staged release is removed"
    );
    // The number stays consumed: the interrupted assignment is never acted on again.
    assert!(matches!(
        installer.apply(
            &assignment("host-a", 2, install("1.1.0", "app-1.1.tar", b"v1.1")),
            &src,
            &check,
        ),
        Err(InstallError::Replayed { seq: 2, last: 2 })
    ));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn health_is_checked_on_every_round_not_only_at_install() {
    // [AC-RF-B-2c] [AC-RF-B-3a] A release that degrades after its install check is
    // reported unhealthy on the next round.
    let root = scratch("every-round");
    let src = root.join("source");
    source(&src, "app-1.0.tar", b"v1.0");
    let check = Check::healthy();
    let installer = host(&root.join("host"));
    assert_eq!(installer.health(&check).unwrap(), None, "nothing installed");
    installer
        .apply(
            &assignment("host-a", 1, install("1.0.0", "app-1.0.tar", b"v1.0")),
            &src,
            &check,
        )
        .unwrap();
    assert_eq!(installer.health(&check).unwrap(), None);

    check.sick.set(true);
    let problem = installer
        .health(&check)
        .unwrap()
        .expect("reported unhealthy");
    assert!(
        problem.contains("1.0.0") && problem.contains("does not answer"),
        "{problem}"
    );

    // Drift is reported first, whatever the health check says.
    check.sick.set(false);
    std::fs::write(
        installer
            .release_dir(&VersionId::new("1.0.0"))
            .join("app-1.0.tar"),
        b"patched",
    )
    .unwrap();
    assert!(installer
        .health(&check)
        .unwrap()
        .unwrap()
        .starts_with("drift: "));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_changed_running_release_is_reported_as_drift() {
    // [AC-RF-B-2e]
    let root = scratch("drift");
    let src = root.join("source");
    source(&src, "app-1.0.tar", b"v1.0");
    let installer = host(&root.join("host"));
    assert_eq!(installer.drift().unwrap(), None);
    installer
        .apply(
            &assignment("host-a", 1, install("1.0.0", "app-1.0.tar", b"v1.0")),
            &src,
            &Check::healthy(),
        )
        .unwrap();
    assert_eq!(installer.drift().unwrap(), None);

    let running = installer
        .release_dir(&VersionId::new("1.0.0"))
        .join("app-1.0.tar");
    std::fs::write(&running, b"v1.0 patched by hand").unwrap();
    let drift = installer.drift().unwrap().expect("drift is reported");
    assert!(drift.contains("1.0.0"), "{drift}");

    // A revert to a changed release is refused, not run.
    source(&src, "app-1.1.tar", b"v1.1");
    installer
        .apply(
            &assignment("host-a", 2, install("1.1.0", "app-1.1.tar", b"v1.1")),
            &src,
            &Check::healthy(),
        )
        .unwrap();
    let revert = assignment(
        "host-a",
        3,
        Directive::Revert {
            version: VersionId::new("1.0.0"),
        },
    );
    let applied = installer.apply(&revert, &src, &Check::healthy()).unwrap();
    assert_eq!(applied.outcome.result, InstallResult::Failed);
    assert_eq!(
        installer.state().unwrap().current,
        Some(VersionId::new("1.1.0"))
    );
    let _ = std::fs::remove_dir_all(&root);
}

// --- the manager ------------------------------------------------------------------

fn fleet(path: &Path) -> DurableFleet {
    let provider = fips_provider();
    let root = SoftwareTrustRoot::generate(&provider, "fleet-root", &mut SeedRng(77)).unwrap();
    DurableFleet::open(
        path,
        Box::new(KmsSealer::new(Kms::new(provider, root))),
        FLEET,
    )
    .unwrap()
}

fn report(id: &str, channel: &str, version: &str, healthy: bool) -> AgentReport {
    AgentReport::new(id, channel, VersionId::new(version), healthy)
}

fn spec(channel: &str, version: &str, rings: &[u32]) -> RolloutSpec {
    RolloutSpec {
        channel: channel.into(),
        version: VersionId::new(version),
        artefact: format!("app-{version}.tar"),
        sha256: pqc_agility::sha256(version.as_bytes()),
        rings: rings.to_vec(),
        soak: 0,
        max_in_flight: 0,
    }
}

/// A fleet of `hosts` on `stable` at 1.0.0, declared to want 1.1.0.
fn seeded(path: &Path, hosts: &[&str]) -> DurableFleet {
    let mut f = fleet(path);
    f.set_channel("stable", VersionId::new("1.0.0")).unwrap();
    for h in hosts {
        f.check_in(report(h, "stable", "1.0.0", true), 10).unwrap();
    }
    f.set_channel("stable", VersionId::new("1.1.0")).unwrap();
    f
}

/// Hand `host` its assignment, act on it as the agent would, and check in.
fn agent_round(
    f: &mut DurableFleet,
    host: &str,
    channel: &str,
    result: InstallResult,
    now: u64,
) -> Option<Directive> {
    let (_, seq, directive) = f.issue(host, NOW, TTL).unwrap()?;
    let running = match result {
        InstallResult::Installed => directive.version().0.clone(),
        _ => f.fleet().checkin(host).unwrap().version.0.clone(),
    };
    f.check_in(
        report(host, channel, &running, true).with_outcome(Outcome { seq, result }),
        now,
    )
    .unwrap();
    Some(directive)
}

fn state(f: &DurableFleet, id: u64) -> RolloutState {
    f.fleet().control().rollouts[&id].state.clone()
}

#[test]
fn a_rollout_reaches_each_ring_only_after_the_one_before_is_healthy() {
    // [AC-RF-B-2a] [RF-B-3]
    let dir = scratch("rings");
    let mut f = seeded(&dir.join("fleet.journal"), &["a", "b", "c", "d"]);

    // Only the declared version may be rolled out.
    assert!(matches!(
        f.start_rollout(&spec("stable", "1.2.0", &[1]), "ops-1", 20),
        Err(DurableFleetError::Control(ControlError::NotDesired { .. }))
    ));
    let id = f
        .start_rollout(&spec("stable", "1.1.0", &[1, 1]), "ops-1", 20)
        .unwrap();
    let rollout = &f.fleet().control().rollouts[&id];
    let rings: Vec<Vec<&str>> = rollout
        .rings
        .iter()
        .map(|r| r.iter().map(|m| m.install_id.as_str()).collect())
        .collect();
    assert_eq!(rings, [vec!["a"], vec!["b"], vec!["c", "d"]]);
    assert!(matches!(
        f.start_rollout(&spec("stable", "1.1.0", &[1]), "ops-1", 21),
        Err(DurableFleetError::Control(ControlError::AlreadyRolling(_)))
    ));

    // Only the canary is handed anything until it checks in healthy on the target.
    assert_eq!(f.issue("b", NOW, TTL).unwrap(), None);
    assert_eq!(f.issue("c", NOW, TTL).unwrap(), None);
    let directive = agent_round(&mut f, "a", "stable", InstallResult::Installed, 30).unwrap();
    assert_eq!(directive, {
        let s = spec("stable", "1.1.0", &[]);
        Directive::Install {
            version: s.version,
            artefact: s.artefact,
            sha256: s.sha256,
        }
    });
    assert_eq!(f.fleet().control().rollouts[&id].ring, 1);
    assert_eq!(f.issue("c", NOW, TTL).unwrap(), None);
    agent_round(&mut f, "b", "stable", InstallResult::Installed, 31).unwrap();
    agent_round(&mut f, "c", "stable", InstallResult::Installed, 32).unwrap();
    assert_eq!(state(&f, id), RolloutState::Active, "d has not reported");
    agent_round(&mut f, "d", "stable", InstallResult::Installed, 33).unwrap();
    assert_eq!(state(&f, id), RolloutState::Completed);
    assert!(f.fleet().is_converged());
    assert_eq!(f.issue("a", NOW, TTL).unwrap(), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_failure_in_a_reached_ring_rolls_every_reached_ring_back() {
    // [AC-RF-B-3b]
    let dir = scratch("abort");
    let mut f = seeded(&dir.join("fleet.journal"), &["a", "b", "c"]);
    let id = f
        .start_rollout(&spec("stable", "1.1.0", &[1, 1]), "ops-1", 20)
        .unwrap();
    agent_round(&mut f, "a", "stable", InstallResult::Installed, 30).unwrap();
    // b's health check fails; its installer switched back to 1.0.0 on its own.
    agent_round(&mut f, "b", "stable", InstallResult::RolledBack, 31).unwrap();
    match state(&f, id) {
        RolloutState::RolledBack { install, reason } => {
            assert_eq!(install, "b");
            assert!(reason.contains("rolled-back"), "{reason}");
        }
        other => panic!("{other:?}"),
    }
    // a, already promoted, is told to go back; b is back already; c was never reached.
    assert_eq!(
        agent_round(&mut f, "a", "stable", InstallResult::Installed, 40),
        Some(Directive::Revert {
            version: VersionId::new("1.0.0")
        })
    );
    assert_eq!(f.issue("a", NOW, TTL).unwrap(), None, "a runs 1.0.0 again");
    assert_eq!(f.issue("b", NOW, TTL).unwrap(), None);
    assert_eq!(f.issue("c", NOW, TTL).unwrap(), None);

    // Checking in unhealthy on the target aborts a rollout just the same, even after
    // the node's ring was promoted: a regression in a canary is caught late or early.
    let mut g = seeded(&dir.join("g.journal"), &["x", "y", "z"]);
    let id = g
        .start_rollout(&spec("stable", "1.1.0", &[1]), "ops-1", 20)
        .unwrap();
    agent_round(&mut g, "x", "stable", InstallResult::Installed, 30).unwrap();
    assert_eq!(g.fleet().control().rollouts[&id].ring, 1);
    g.check_in(report("x", "stable", "1.1.0", false), 31)
        .unwrap();
    match state(&g, id) {
        RolloutState::RolledBack { install, reason } => {
            assert_eq!(install, "x");
            assert_eq!(reason, "unhealthy on the target");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        g.issue("x", NOW, TTL).unwrap().map(|(_, _, d)| d),
        Some(Directive::Revert {
            version: VersionId::new("1.0.0")
        })
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_kill_switch_halts_every_rollout_and_moves_only_under_dual_control() {
    // [AC-RF-B-3d]
    let dir = scratch("kill");
    let mut f = seeded(&dir.join("fleet.journal"), &["a", "b"]);
    f.set_channel("edge", VersionId::new("2.0.0")).unwrap();
    f.check_in(report("e", "edge", "1.9.0", true), 11).unwrap();
    let stable = f
        .start_rollout(&spec("stable", "1.1.0", &[1]), "ops-1", 20)
        .unwrap();
    f.start_rollout(&spec("edge", "2.0.0", &[]), "ops-1", 20)
        .unwrap();

    // One operator asks: nothing is halted yet, and they cannot approve it themselves.
    assert_eq!(
        f.kill_switch(SwitchAction::Engage, "ops-1", "bad canary", 50)
            .unwrap(),
        SwitchOutcome::Requested
    );
    assert!(f.fleet().control().kill.engaged.is_none());
    assert!(matches!(
        f.kill_switch(SwitchAction::Engage, "ops-1", "bad canary", 51),
        Err(DurableFleetError::Control(ControlError::SameOperator))
    ));
    // A second operator approves: everything halts.
    assert_eq!(
        f.kill_switch(SwitchAction::Engage, "ops-2", "", 52)
            .unwrap(),
        SwitchOutcome::Done {
            requested_by: "ops-1".into()
        }
    );
    let engaged = f.fleet().control().kill.engaged.clone().unwrap();
    assert_eq!(
        (
            engaged.by.as_str(),
            engaged.approved_by.as_str(),
            engaged.reason.as_str()
        ),
        ("ops-1", "ops-2", "bad canary")
    );
    for host in ["a", "b", "e"] {
        assert_eq!(
            f.issue(host, NOW, TTL).unwrap(),
            None,
            "{host} is handed nothing"
        );
    }
    assert!(matches!(
        f.start_rollout(&spec("stable", "1.1.0", &[1]), "ops-3", 53),
        Err(DurableFleetError::Control(ControlError::Halted))
    ));
    // A ring that finishes while halted does not advance.
    f.check_in(report("a", "stable", "1.1.0", true), 54)
        .unwrap();
    assert_eq!(f.fleet().control().rollouts[&stable].ring, 0);

    // Clearing takes two as well; a request left unapproved lapses.
    assert_eq!(
        f.kill_switch(SwitchAction::Clear, "ops-2", "fixed", 60)
            .unwrap(),
        SwitchOutcome::Requested
    );
    assert_eq!(
        f.kill_switch(SwitchAction::Clear, "ops-1", "", 61 + REQUEST_TTL)
            .unwrap(),
        SwitchOutcome::Requested,
        "the lapsed request is replaced, not approved"
    );
    assert!(f.fleet().control().kill.engaged.is_some());
    // a is still checking in healthy an hour on: a ring advances only on recent news.
    f.check_in(report("a", "stable", "1.1.0", true), 61 + REQUEST_TTL)
        .unwrap();
    assert_eq!(
        f.fleet().control().rollouts[&stable].ring,
        0,
        "still halted"
    );
    assert_eq!(
        f.kill_switch(SwitchAction::Clear, "ops-3", "", 62 + REQUEST_TTL)
            .unwrap(),
        SwitchOutcome::Done {
            requested_by: "ops-1".into()
        }
    );
    // Cleared: the ring that finished advances, and work is handed out again.
    assert_eq!(f.fleet().control().rollouts[&stable].ring, 1);
    assert!(f.issue("b", NOW, TTL).unwrap().is_some());
    assert!(f.issue("e", NOW, TTL).unwrap().is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rollouts_the_kill_switch_and_sequence_numbers_survive_a_restart() {
    // [RF-B-2] [RF-B-3] [AC-RF-B-2f]
    let dir = scratch("restart");
    let path = dir.join("fleet.journal");
    let (id, seq) = {
        let mut f = seeded(&path, &["a", "b"]);
        let id = f
            .start_rollout(&spec("stable", "1.1.0", &[1]), "ops-1", 20)
            .unwrap();
        let (_, seq, _) = f.issue("a", NOW, TTL).unwrap().unwrap();
        f.kill_switch(SwitchAction::Engage, "ops-1", "pause", 30)
            .unwrap();
        (id, seq)
    };
    let mut f = fleet(&path);
    let control = f.fleet().control().clone();
    assert_eq!(control.rollouts[&id].state, RolloutState::Active);
    assert_eq!(control.issued["a"], seq);
    assert_eq!(control.kill.request.as_ref().unwrap().by, "ops-1");

    // A compaction keeps it all.
    f.compact().unwrap();
    assert_eq!(f.frames(), 2);
    drop(f);
    let mut f = fleet(&path);
    assert_eq!(f.fleet().control(), &control);
    // And a number is never issued twice.
    let (_, next, _) = f.issue("a", NOW, TTL).unwrap().unwrap();
    assert!(next > seq);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_ring_is_promoted_only_after_it_has_soaked_healthy() {
    // [AC-RF-B-3a]
    let dir = scratch("soak");
    let mut f = seeded(&dir.join("fleet.journal"), &["a", "b"]);
    let id = f
        .start_rollout(
            &RolloutSpec {
                soak: 600,
                ..spec("stable", "1.1.0", &[1])
            },
            "ops-1",
            20,
        )
        .unwrap();
    let waiting = |f: &DurableFleet, now: u64| {
        let r = &f.fleet().control().rollouts[&id];
        f.fleet().waiting(r, now).unwrap()
    };
    assert_eq!(waiting(&f, 20), "ring 0: not yet healthy on 1.1.0: a");

    // a installs and checks in healthy at 1,000: the soak starts.
    let (_, seq, _) = f.issue("a", 1_000, TTL).unwrap().unwrap();
    f.check_in(
        report("a", "stable", "1.1.0", true).with_outcome(Outcome {
            seq,
            result: InstallResult::Installed,
        }),
        1_000,
    )
    .unwrap();
    assert_eq!(waiting(&f, 1_200), "ring 0: soaking, 400 s left");
    assert_eq!(
        f.issue("b", 1_200, TTL).unwrap(),
        None,
        "not promoted mid-soak"
    );

    // a goes unhealthy and recovers: the soak starts again from its recovery. (It is
    // a regression of the target, so the rollout is rolled back; a soak only ever
    // promotes a ring that stayed healthy.)
    let mut g = seeded(&dir.join("g.journal"), &["a", "b"]);
    let gid = g
        .start_rollout(
            &RolloutSpec {
                soak: 600,
                ..spec("stable", "1.1.0", &[1])
            },
            "ops-1",
            20,
        )
        .unwrap();
    let (_, seq, _) = g.issue("a", 1_000, TTL).unwrap().unwrap();
    g.check_in(
        report("a", "stable", "1.1.0", true).with_outcome(Outcome {
            seq,
            result: InstallResult::Installed,
        }),
        1_000,
    )
    .unwrap();
    g.check_in(report("a", "stable", "1.1.0", false), 1_500)
        .unwrap();
    assert!(matches!(
        g.fleet().control().rollouts[&gid].state,
        RolloutState::RolledBack { .. }
    ));

    // Back on f: a keeps checking in healthy, and once the soak has passed the next
    // fetch promotes the ring.
    f.check_in(report("a", "stable", "1.1.0", true), 1_500)
        .unwrap();
    assert!(f.issue("b", 1_600, TTL).unwrap().is_some());
    assert_eq!(f.fleet().control().rollouts[&id].ring, 1);

    // The soak survives a restart.
    drop(f);
    let f = fleet(&dir.join("fleet.journal"));
    assert_eq!(f.fleet().control().rollouts[&id].soak, 600);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_canary_that_falls_silent_after_one_healthy_check_in_holds_its_ring() {
    // [AC-RF-B-3a] A member counts towards the soak only while its healthy check-ins
    // are recent: one healthy report followed by silence must not reach the next ring.
    let dir = scratch("silent");
    let mut f = seeded(&dir.join("fleet.journal"), &["a", "b"]).with_fresh_within(300);
    let id = f
        .start_rollout(
            &RolloutSpec {
                soak: 600,
                ..spec("stable", "1.1.0", &[1])
            },
            "ops-1",
            20,
        )
        .unwrap();
    let (_, seq, _) = f.issue("a", 1_000, TTL).unwrap().unwrap();
    f.check_in(
        report("a", "stable", "1.1.0", true).with_outcome(Outcome {
            seq,
            result: InstallResult::Installed,
        }),
        1_000,
    )
    .unwrap();

    // a is never heard from again. Long after the soak would have ended, b fetches.
    assert_eq!(
        f.issue("b", 5_000, TTL).unwrap(),
        None,
        "a silent canary promoted its ring"
    );
    let r = &f.fleet().control().rollouts[&id];
    assert_eq!(r.ring, 0);
    assert_eq!(r.state, RolloutState::Active);
    assert_eq!(
        f.fleet().waiting(r, 5_000).unwrap(),
        "ring 0: not checked in for over 300 s: a"
    );

    // a comes back healthy: the soak starts again from then, not from 1,000.
    f.check_in(report("a", "stable", "1.1.0", true), 5_100)
        .unwrap();
    assert_eq!(
        f.issue("b", 5_200, TTL).unwrap(),
        None,
        "promoted before a new soak"
    );
    f.check_in(report("a", "stable", "1.1.0", true), 5_400)
        .unwrap();
    f.check_in(report("a", "stable", "1.1.0", true), 5_650)
        .unwrap();
    assert!(f.issue("b", 5_700, TTL).unwrap().is_some());
    assert_eq!(f.fleet().control().rollouts[&id].ring, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn no_more_installs_are_in_flight_than_the_rollout_allows() {
    // [AC-RF-B-3c]
    let dir = scratch("flight");
    let hosts = ["a", "b", "c", "d", "e"];
    let mut f = seeded(&dir.join("fleet.journal"), &hosts);
    let id = f
        .start_rollout(
            &RolloutSpec {
                max_in_flight: 2,
                ..spec("stable", "1.1.0", &[])
            },
            "ops-1",
            20,
        )
        .unwrap();

    // Two are handed installs; the rest wait.
    assert!(f.issue("a", 1_000, TTL).unwrap().is_some());
    let (_, b_seq, _) = f.issue("b", 1_000, TTL).unwrap().unwrap();
    assert_eq!(f.issue("c", 1_000, TTL).unwrap(), None);
    assert_eq!(f.fleet().in_flight(id, 1_000, None), 2);
    // Fetching again does not take a second slot.
    assert!(f.issue("a", 1_001, TTL).unwrap().is_some());
    assert_eq!(f.fleet().in_flight(id, 1_001, None), 2);

    // An answered assignment frees its slot.
    f.check_in(
        report("b", "stable", "1.1.0", true).with_outcome(Outcome {
            seq: b_seq,
            result: InstallResult::Installed,
        }),
        1_010,
    )
    .unwrap();
    assert!(f.issue("c", 1_010, TTL).unwrap().is_some());
    assert_eq!(f.issue("d", 1_010, TTL).unwrap(), None);

    // So does one that expired unanswered (its agent went away).
    assert!(f.issue("d", 1_001 + TTL, TTL).unwrap().is_some());
    assert!(f.fleet().in_flight(id, 1_001 + TTL, None) <= 2);
    let _ = std::fs::remove_dir_all(&dir);
}
