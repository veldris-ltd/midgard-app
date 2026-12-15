//! The host side of an assignment: stage, verify, switch atomically, health-check, and
//! switch back on failure. [RF-B-2]
//!
//! The installer keeps everything under one root directory:
//!
//! ```text
//! ROOT/host.state            what the host runs, and the replay guard
//! ROOT/releases/VERSION/     one verified release: the artefact, its sidecars, .sha256
//! ```
//!
//! `host.state` names the current release, the one before it, the last assignment
//! sequence number acted on and that assignment's outcome. It is only ever replaced
//! whole: written to `host.state.tmp`, fsynced and renamed over. So a switch between
//! releases is a single rename, and a crash leaves the host on the old release or the
//! new one, never between. A supervisor runs `releases/<current>`.
//!
//! [`Installer::apply`] acts on an assignment the agent has already verified
//! ([`crate::assignment::verify`]):
//!
//! 1. It refuses a sequence number at or below the last one acted on (a replay), and
//!    records the new number **before** doing anything else, so no assignment is acted
//!    on twice, even one that failed half way.
//! 2. An install stages the artefact and its sidecars into a fresh staging directory,
//!    refuses it unless its bytes hash to the assignment's SHA-256 and the
//!    [`ReleaseCheck`] verifies it (the agent checks the release signature there),
//!    and only then renames the staging directory into `releases/`. A release already
//!    there is re-hashed and re-verified instead. A refused release is removed and
//!    nothing is switched: [`InstallResult::Failed`].
//! 3. It switches to the release, then asks the [`ReleaseCheck`] whether it is healthy.
//!    If not, it switches back to the release it was on: [`InstallResult::RolledBack`].
//!
//! While an assignment is being acted on, `host.state` also names its target and the
//! releases the host ran before it. If the host dies before the outcome is written,
//! [`Installer::resume`] finishes the assignment on the next round, before anything is
//! reported: a host found on the target is health-checked again and switched back if
//! it fails; a host still on its old release reports the assignment failed. So an
//! interrupted install is never reported healthy unchecked.
//!
//! [`Installer::health`] is what the agent reports on every round, not only after an
//! install: the running release re-hashed against its recorded digest, then the
//! [`ReleaseCheck`]'s health check, so a release that degrades after its install
//! check is reported unhealthy and holds or rolls back its rollout.
//!
//! A revert does the same with a release the host already holds, re-hashed against the
//! digest recorded when it was installed and verified again.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use bifrost_rollout::VersionId;

use crate::agent::{InstallResult, Outcome};
use crate::assignment::Assignment;
use crate::campaign::{plain_file_name, Directive};

const STATE: &str = "host.state";
const RELEASES: &str = "releases";
const DIGEST: &str = ".sha256";

/// What the installer asks of the outside world: whether a staged release verifies,
/// and whether the host is healthy once switched to it.
pub trait ReleaseCheck {
    /// Admit the release whose artefact is at `artefact` (its sidecars beside it): the
    /// agent checks its release signature here.
    fn admit(&self, artefact: &Path) -> Result<(), String>;
    /// Whether the host is healthy running the release in `release_dir`.
    fn healthy(&self, release_dir: &Path, version: &VersionId) -> Result<(), String>;
}

/// What the host runs, and the replay guard.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostState {
    /// The release the host runs.
    pub current: Option<VersionId>,
    /// The release it ran before.
    pub previous: Option<VersionId>,
    /// The last assignment sequence number acted on.
    pub last_seq: u64,
    /// What came of that assignment, once known.
    pub outcome: Option<Outcome>,
    /// The assignment being acted on, until its outcome is written.
    pub unfinished: Option<Unfinished>,
}

/// An assignment the installer has started on and not finished: what
/// [`Installer::resume`] needs to finish it after a crash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unfinished {
    /// The release the assignment switches to.
    pub target: VersionId,
    /// The release the host ran when the assignment began.
    pub from: Option<VersionId>,
    /// The release before that.
    pub from_previous: Option<VersionId>,
}

/// Why an assignment was not acted on at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallError {
    /// Its sequence number is at or below the last one acted on.
    Replayed {
        /// The assignment's number.
        seq: u64,
        /// The last number acted on.
        last: u64,
    },
    /// It is for another installation.
    WrongInstallation(String),
    /// The host state could not be read or written.
    Io(String),
}

impl std::fmt::Display for InstallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Replayed { seq, last } => write!(
                f,
                "assignment {seq} refused: assignment {last} has already been acted on"
            ),
            Self::WrongInstallation(id) => write!(f, "the assignment is for installation {id}"),
            Self::Io(e) => write!(f, "host state: {e}"),
        }
    }
}
impl std::error::Error for InstallError {}

/// What [`Installer::apply`] did: the outcome the agent reports, and why when it is
/// not [`InstallResult::Installed`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    /// The outcome.
    pub outcome: Outcome,
    /// Why the release was refused or switched back.
    pub reason: Option<String>,
}

/// The installer for one installation's root directory.
pub struct Installer {
    root: PathBuf,
    install_id: String,
    sidecars: Vec<String>,
}

impl Installer {
    /// The installer for `install_id` at `root`, creating `releases/` (`0700`) if
    /// absent. `sidecars` are the suffixes of the files staged with an artefact.
    pub fn open(
        root: impl AsRef<Path>,
        install_id: impl Into<String>,
        sidecars: &[&str],
    ) -> Result<Self, InstallError> {
        let root = root.as_ref().to_path_buf();
        create_private_dir(&root.join(RELEASES))?;
        Ok(Self {
            root,
            install_id: install_id.into(),
            sidecars: sidecars.iter().map(|s| s.to_string()).collect(),
        })
    }

    /// The directory of the release `version`.
    pub fn release_dir(&self, version: &VersionId) -> PathBuf {
        self.root.join(RELEASES).join(&version.0)
    }

    /// The host state; the default when nothing has been installed.
    pub fn state(&self) -> Result<HostState, InstallError> {
        let path = self.root.join(STATE);
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(HostState::default()),
            Err(e) => return Err(InstallError::Io(format!("{}: {e}", path.display()))),
        };
        parse_state(&text).map_err(|e| InstallError::Io(format!("{}: {e}", path.display())))
    }

    /// Act on a verified assignment; see the module documentation. An `Err` means it
    /// was not acted on at all; every outcome, including a refused release, is `Ok`.
    pub fn apply(
        &self,
        assignment: &Assignment,
        source: &Path,
        check: &dyn ReleaseCheck,
    ) -> Result<Applied, InstallError> {
        if assignment.install_id != self.install_id {
            return Err(InstallError::WrongInstallation(
                assignment.install_id.clone(),
            ));
        }
        let mut state = self.state()?;
        if assignment.seq <= state.last_seq {
            return Err(InstallError::Replayed {
                seq: assignment.seq,
                last: state.last_seq,
            });
        }
        let seq = assignment.seq;
        let version = assignment.directive.version().clone();
        let plain = plain_file_name(&version.0);
        // Consume the number first: whatever happens next, it is never acted on again.
        // Record what it switches to and from, so a crash can be finished by resume.
        state.last_seq = seq;
        state.outcome = None;
        state.unfinished = plain.then(|| Unfinished {
            target: version.clone(),
            from: state.current.clone(),
            from_previous: state.previous.clone(),
        });
        self.write_state(&state)?;

        let prepared = if !plain {
            Err(format!("version {:?} is not a plain name", version.0))
        } else {
            match &assignment.directive {
                Directive::Install {
                    artefact, sha256, ..
                } => {
                    if state.current.as_ref() == Some(&version) {
                        Ok(())
                    } else {
                        self.stage(&version, artefact, sha256, source, seq, check)
                    }
                }
                Directive::Revert { .. } => self.recheck(&version, check),
            }
        };
        let applied = match prepared {
            Err(reason) => Applied {
                outcome: Outcome {
                    seq,
                    result: InstallResult::Failed,
                },
                reason: Some(reason),
            },
            Ok(()) => self.switch_and_check(&mut state, &version, seq, check)?,
        };
        state.outcome = Some(applied.outcome);
        state.unfinished = None;
        self.write_state(&state)?;
        Ok(applied)
    }

    /// Finish an assignment the host died part way through, if there is one; see the
    /// module documentation. The agent calls it at the start of every round, before it
    /// reports. `None` when nothing was unfinished.
    pub fn resume(&self, check: &dyn ReleaseCheck) -> Result<Option<Applied>, InstallError> {
        let mut state = self.state()?;
        let Some(u) = state.unfinished.clone() else {
            return Ok(None);
        };
        let seq = state.last_seq;
        let _ = fs::remove_dir_all(self.root.join(RELEASES).join(format!(".staging-{seq}")));
        let applied = if state.current.as_ref() == Some(&u.target) {
            match check.healthy(&self.release_dir(&u.target), &u.target) {
                Ok(()) => Applied {
                    outcome: Outcome {
                        seq,
                        result: InstallResult::Installed,
                    },
                    reason: None,
                },
                Err(reason) => {
                    state.current = u.from.clone();
                    state.previous = u.from_previous.clone();
                    Applied {
                        outcome: Outcome {
                            seq,
                            result: InstallResult::RolledBack,
                        },
                        reason: Some(format!(
                            "unhealthy on {} after an interrupted install: {reason}",
                            u.target.0
                        )),
                    }
                }
            }
        } else {
            Applied {
                outcome: Outcome {
                    seq,
                    result: InstallResult::Failed,
                },
                reason: Some(format!(
                    "interrupted before the switch to {}; the host runs {}",
                    u.target.0,
                    state.current.as_ref().map_or("nothing", |v| v.0.as_str())
                )),
            }
        };
        state.outcome = Some(applied.outcome);
        state.unfinished = None;
        self.write_state(&state)?;
        Ok(Some(applied))
    }

    /// Why the host is unhealthy now, if it is: the running release has drifted from
    /// its recorded digest ([`Installer::drift`]), or the [`ReleaseCheck`]'s health
    /// check fails on it. `None` is healthy, or nothing installed. The agent reports
    /// this on every round. [AC-RF-B-2c] [AC-RF-B-2e]
    pub fn health(&self, check: &dyn ReleaseCheck) -> Result<Option<String>, InstallError> {
        if let Some(drift) = self.drift()? {
            return Ok(Some(format!("drift: {drift}")));
        }
        let Some(current) = self.state()?.current else {
            return Ok(None);
        };
        Ok(check
            .healthy(&self.release_dir(&current), &current)
            .err()
            .map(|e| format!("unhealthy on {}: {e}", current.0)))
    }

    fn switch_and_check(
        &self,
        state: &mut HostState,
        version: &VersionId,
        seq: u64,
        check: &dyn ReleaseCheck,
    ) -> Result<Applied, InstallError> {
        let before = (state.current.clone(), state.previous.clone());
        if state.current.as_ref() != Some(version) {
            state.previous = state.current.replace(version.clone());
            self.write_state(state)?;
        }
        match check.healthy(&self.release_dir(version), version) {
            Ok(()) => Ok(Applied {
                outcome: Outcome {
                    seq,
                    result: InstallResult::Installed,
                },
                reason: None,
            }),
            Err(reason) => {
                (state.current, state.previous) = before;
                self.write_state(state)?;
                Ok(Applied {
                    outcome: Outcome {
                        seq,
                        result: InstallResult::RolledBack,
                    },
                    reason: Some(format!("unhealthy on {}: {reason}", version.0)),
                })
            }
        }
    }

    /// Stage and verify a release into `releases/`, or re-check one already there.
    fn stage(
        &self,
        version: &VersionId,
        artefact: &str,
        sha256: &[u8; 32],
        source: &Path,
        seq: u64,
        check: &dyn ReleaseCheck,
    ) -> Result<(), String> {
        let dir = self.release_dir(version);
        if dir.exists() {
            return self.recheck_against(version, artefact, sha256, check);
        }
        let staging = self.root.join(RELEASES).join(format!(".staging-{seq}"));
        let _ = fs::remove_dir_all(&staging);
        let staged = (|| {
            create_private_dir(&staging).map_err(|e| e.to_string())?;
            let bytes = fs::read(source.join(artefact))
                .map_err(|e| format!("cannot read the artefact {artefact}: {e}"))?;
            if &pqc_agility::sha256(&bytes) != sha256 {
                return Err(format!(
                    "the artefact {artefact} does not have the assigned SHA-256"
                ));
            }
            write_synced(&staging.join(artefact), &bytes)?;
            for suffix in &self.sidecars {
                let name = format!("{artefact}{suffix}");
                let side = fs::read(source.join(&name))
                    .map_err(|e| format!("cannot read the sidecar {name}: {e}"))?;
                write_synced(&staging.join(&name), &side)?;
            }
            check
                .admit(&staging.join(artefact))
                .map_err(|e| format!("the artefact does not verify: {e}"))?;
            write_synced(
                &staging.join(DIGEST),
                format!("{} {artefact}\n", hex(sha256)).as_bytes(),
            )?;
            sync_dir(&staging)?;
            fs::rename(&staging, &dir).map_err(|e| format!("cannot place the release: {e}"))?;
            sync_dir(&self.root.join(RELEASES))
        })();
        if staged.is_err() {
            let _ = fs::remove_dir_all(&staging);
        }
        staged
    }

    /// Whether the release the host runs has been changed on disk since it was
    /// installed: its artefact re-hashed against the digest recorded then. `Some` names
    /// the drift; `None` is no drift, or nothing installed. The agent reports drift as
    /// unhealthy; it restores nothing itself. [AC-RF-B-2e]
    pub fn drift(&self) -> Result<Option<String>, InstallError> {
        let Some(current) = self.state()?.current else {
            return Ok(None);
        };
        let check = || -> Result<(), String> {
            let (artefact, sha) = self.recorded(&current)?;
            let path = self.release_dir(&current).join(&artefact);
            let bytes =
                fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            if pqc_agility::sha256(&bytes) != sha {
                return Err(format!(
                    "the running release {} does not match the digest recorded at install",
                    current.0
                ));
            }
            Ok(())
        };
        Ok(check().err())
    }

    /// The artefact name and digest recorded when `version` was installed.
    fn recorded(&self, version: &VersionId) -> Result<(String, [u8; 32]), String> {
        let recorded = fs::read_to_string(self.release_dir(version).join(DIGEST))
            .map_err(|e| format!("release {} is not held: {e}", version.0))?;
        let (digest, artefact) = recorded
            .trim_end()
            .split_once(' ')
            .ok_or_else(|| format!("release {} has a malformed digest record", version.0))?;
        let sha = unhex(digest)
            .ok_or_else(|| format!("release {} has a malformed digest record", version.0))?;
        if !plain_file_name(artefact) {
            return Err(format!("release {} names a bad artefact", version.0));
        }
        Ok((artefact.to_string(), sha))
    }

    /// Re-hash a held release against its recorded digest and verify it again.
    fn recheck(&self, version: &VersionId, check: &dyn ReleaseCheck) -> Result<(), String> {
        let (artefact, sha) = self.recorded(version)?;
        self.recheck_against(version, &artefact, &sha, check)
    }

    fn recheck_against(
        &self,
        version: &VersionId,
        artefact: &str,
        sha256: &[u8; 32],
        check: &dyn ReleaseCheck,
    ) -> Result<(), String> {
        let path = self.release_dir(version).join(artefact);
        let bytes = fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if &pqc_agility::sha256(&bytes) != sha256 {
            return Err(format!(
                "the held release {} has changed since it was installed",
                version.0
            ));
        }
        check
            .admit(&path)
            .map_err(|e| format!("the held release {} does not verify: {e}", version.0))
    }

    /// Replace `host.state` whole: write, fsync, rename, fsync the directory.
    fn write_state(&self, state: &HostState) -> Result<(), InstallError> {
        let tmp = self.root.join(format!("{STATE}.tmp"));
        write_synced(&tmp, render_state(state).as_bytes()).map_err(InstallError::Io)?;
        fs::rename(&tmp, self.root.join(STATE))
            .map_err(|e| InstallError::Io(format!("cannot replace the host state: {e}")))?;
        sync_dir(&self.root).map_err(InstallError::Io)
    }
}

fn render_state(s: &HostState) -> String {
    let mut o = String::from("midgard-host-state 1\n");
    o.push_str(&format!("seq {}\n", s.last_seq));
    if let Some(v) = &s.current {
        o.push_str(&format!("current {}\n", v.0));
    }
    if let Some(v) = &s.previous {
        o.push_str(&format!("previous {}\n", v.0));
    }
    if let Some(out) = s.outcome {
        o.push_str(&format!("outcome {} {}\n", out.seq, out.result.name()));
    }
    if let Some(u) = &s.unfinished {
        o.push_str(&format!("target {}\n", u.target.0));
        if let Some(v) = &u.from {
            o.push_str(&format!("from {}\n", v.0));
        }
        if let Some(v) = &u.from_previous {
            o.push_str(&format!("from-previous {}\n", v.0));
        }
    }
    o
}

fn parse_state(text: &str) -> Result<HostState, String> {
    let mut lines = text.lines();
    if lines.next() != Some("midgard-host-state 1") {
        return Err("not a host state file".into());
    }
    let mut s = HostState::default();
    let (mut target, mut from, mut from_previous) = (None, None, None);
    for line in lines {
        let (key, value) = line
            .split_once(' ')
            .ok_or_else(|| format!("bad line {line:?}"))?;
        match key {
            "seq" => s.last_seq = value.parse().map_err(|_| "bad seq".to_string())?,
            "current" => s.current = Some(VersionId::new(value)),
            "previous" => s.previous = Some(VersionId::new(value)),
            "outcome" => {
                let (seq, result) = value
                    .split_once(' ')
                    .ok_or_else(|| "bad outcome".to_string())?;
                let result = match result {
                    "installed" => InstallResult::Installed,
                    "rolled-back" => InstallResult::RolledBack,
                    "failed" => InstallResult::Failed,
                    _ => return Err("bad outcome".into()),
                };
                s.outcome = Some(Outcome {
                    seq: seq.parse().map_err(|_| "bad outcome".to_string())?,
                    result,
                });
            }
            "target" => target = Some(VersionId::new(value)),
            "from" => from = Some(VersionId::new(value)),
            "from-previous" => from_previous = Some(VersionId::new(value)),
            _ => return Err(format!("unknown key {key:?}")),
        }
    }
    match target {
        Some(target) => {
            s.unfinished = Some(Unfinished {
                target,
                from,
                from_previous,
            })
        }
        None if from.is_some() || from_previous.is_some() => {
            return Err("an unfinished assignment with no target".into())
        }
        None => {}
    }
    Ok(s)
}

fn create_private_dir(dir: &Path) -> Result<(), InstallError> {
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
        .map_err(|e| InstallError::Io(format!("cannot create {}: {e}", dir.display())))
}

fn write_synced(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut opts = OpenOptions::new();
    opts.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(path)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    f.write_all(bytes)
        .and_then(|_| f.sync_all())
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// Fsync a directory, so a rename in it survives a crash. Windows has no directory
/// handle to sync; there the rename is what is durable.
fn sync_dir(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    std::fs::File::open(dir)
        .and_then(|d| d.sync_all())
        .map_err(|e| format!("cannot sync {}: {e}", dir.display()))?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

fn hex(b: &[u8]) -> String {
    use std::fmt::Write as _;
    b.iter()
        .fold(String::with_capacity(b.len() * 2), |mut o, x| {
            let _ = write!(o, "{x:02x}");
            o
        })
}

fn unhex(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 {
        return None;
    }
    let mut o = [0u8; 32];
    for (i, chunk) in s.as_bytes().chunks(2).enumerate() {
        o[i] = u8::from_str_radix(std::str::from_utf8(chunk).ok()?, 16).ok()?;
    }
    Some(o)
}
