//! Where the governance ledger's tamper evidence is anchored, as a deliberate choice
//! (AMN-CRY-039). [MG-SEC-05] [AC-M-4]
//!
//! The ledger is checked at boot under a pinned audit key, and its checkpoints can be
//! mirrored to another mount. A pin inside the state directory can be replaced along
//! with the keystore and ledger it vouches for, and without a mirror an older ledger
//! and checkpoint pair restores cleanly. So:
//!
//! - under `--profile production` the gateway **refuses to start** without
//!   `--audit-pin` naming a file outside the state directory, and without either
//!   `--checkpoint-mirror DIR` or the explicit waiver `--no-checkpoint-mirror`;
//! - under the default profile it starts, but each weaker choice is printed at boot and
//!   recorded in the governance ledger as `CONFIG ...`, so it is never silent.

use std::path::{Component, Path, PathBuf};

use fabric::{LedgerStore, ObjectStore};

use crate::SecuredGateway;

/// How strictly the ledger's anchors are required. (AMN-CRY-039)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LedgerProfile {
    /// Weaker anchors are allowed, and logged and recorded.
    #[default]
    Standard,
    /// An external pin, and a mirror or its explicit waiver, are required.
    Production,
}

impl LedgerProfile {
    /// The profile `--profile` names.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "standard" => Some(Self::Standard),
            "production" => Some(Self::Production),
            _ => None,
        }
    }
}

/// `path` made absolute and free of `.` and `..`, without touching the filesystem
/// beyond the current directory.
fn normalised(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut out = PathBuf::new();
    for part in absolute.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    // Resolve links where the path exists, so a symlink cannot hide where it points.
    std::fs::canonicalize(&out).unwrap_or(out)
}

/// Whether `pin` lies inside `state_dir`.
pub fn inside(state_dir: &Path, pin: &Path) -> bool {
    normalised(pin).starts_with(normalised(state_dir))
}

/// Check the ledger's anchors against `profile`: the audit pin given (`None`: the copy
/// inside the state directory), and whether a checkpoint mirror is given or explicitly
/// waived. `Err` refuses to start; `Ok` carries the weaker choices to print and record.
/// (AMN-CRY-039)
pub fn check(
    profile: LedgerProfile,
    state_dir: &Path,
    audit_pin: Option<&Path>,
    mirror: Option<&Path>,
    mirror_waived: bool,
) -> Result<Vec<String>, String> {
    let mut weaker = Vec::new();
    match audit_pin {
        None => weaker.push(
            "the audit key is pinned by the copy inside the state directory (no --audit-pin)"
                .to_string(),
        ),
        Some(pin) if inside(state_dir, pin) => weaker.push(format!(
            "the audit pin {} is inside the state directory",
            pin.display()
        )),
        Some(_) => {}
    }
    match (mirror, mirror_waived) {
        (Some(_), true) => {
            return Err("--checkpoint-mirror and --no-checkpoint-mirror contradict".into())
        }
        (Some(_), false) => {}
        (None, true) => weaker.push(
            "no checkpoint mirror: waived with --no-checkpoint-mirror; a rollback to an older \
             ledger and checkpoint pair would not be detected"
                .into(),
        ),
        (None, false) => weaker.push(
            "no checkpoint mirror (neither --checkpoint-mirror nor --no-checkpoint-mirror); a \
             rollback to an older ledger and checkpoint pair would not be detected"
                .into(),
        ),
    }
    if profile == LedgerProfile::Production {
        let refused: Vec<&String> = weaker
            .iter()
            .filter(|w| !w.contains("waived with --no-checkpoint-mirror"))
            .collect();
        if !refused.is_empty() {
            return Err(format!(
                "--profile production refuses: {}. Give --audit-pin FILE outside the state \
                 directory, and --checkpoint-mirror DIR or --no-checkpoint-mirror",
                refused
                    .iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join("; ")
            ));
        }
    }
    Ok(weaker)
}

impl<S: ObjectStore, L: LedgerStore> SecuredGateway<S, L> {
    /// Record a configuration choice in the governance ledger as `CONFIG <choice>`,
    /// by `http-gateway`. (AMN-CRY-039)
    pub fn record_configuration(&self, choice: &str, now: u64) -> Result<(), String> {
        self.lock()
            .governance_mut()
            .record_event(
                "http-gateway",
                &format!("CONFIG {choice}"),
                "governance-ledger",
                now,
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (AMN-CRY-039) [MG-SEC-05] Production refuses a missing or internal pin and a
    /// mirror neither given nor waived; the standard profile starts and names each.
    #[test]
    fn production_refuses_weak_ledger_anchors() {
        let state = std::env::temp_dir().join(format!("ledger-policy-{}", std::process::id()));
        std::fs::create_dir_all(state.join("trust")).unwrap();
        let internal = state.join("trust/audit.pub");
        let external = std::env::temp_dir().join("elsewhere/audit.pub");
        let mirror = std::env::temp_dir().join("mirror");
        let p = LedgerProfile::Production;

        assert!(check(p, &state, None, Some(&mirror), false).is_err());
        assert!(check(p, &state, Some(&internal), Some(&mirror), false).is_err());
        assert!(check(
            p,
            &state,
            Some(&state.join("x/../trust/audit.pub")),
            Some(&mirror),
            false
        )
        .is_err());
        assert!(check(p, &state, Some(&external), None, false).is_err());
        assert_eq!(
            check(p, &state, Some(&external), Some(&mirror), false),
            Ok(vec![])
        );
        let waived = check(p, &state, Some(&external), None, true).unwrap();
        assert_eq!(waived.len(), 1);
        assert!(waived[0].contains("waived"));
        assert!(check(p, &state, Some(&external), Some(&mirror), true).is_err());

        let standard = check(LedgerProfile::Standard, &state, None, None, false).unwrap();
        assert_eq!(standard.len(), 2, "{standard:?}");
        let _ = std::fs::remove_dir_all(&state);
    }
}
