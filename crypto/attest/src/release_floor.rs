//! Anti-rollback: the **release floor**. [MG-SEC-14] [AC-B-1] [AC-MS-2]
//!
//! A valid signature proves a release came from the release key; it does not prove
//! the release is current. An older release, signed in its day and vulnerable since,
//! verifies exactly as well as the latest one, so every place that accepts signed
//! software also refuses to go backwards. For each artefact id the floor keeps the
//! highest release accepted so far — its version and the digest of what was signed —
//! and a candidate is admitted only if it is:
//!
//! - **newer** than the floor (the floor rises to it), or
//! - **the same release again**: the same version with the same signed digest (a
//!   restart reloading what it already runs).
//!
//! An older version is refused ([`RollbackError::Older`]), and so is the same version
//! with different signed content ([`RollbackError::Conflict`]): two different things
//! both claiming to be `1.4.0` is equivocation, not an upgrade. A version label that
//! cannot be ordered is refused too ([`RollbackError::Unversioned`]) — fail closed,
//! never "cannot tell, so accept".
//!
//! The floor is decided **after** the signature holds: an unverified version label
//! is attacker-chosen and must not move the floor. A floor opened over a file
//! ([`ReleaseFloor::open`]) persists every rise before [`ReleaseFloor::admit`] returns
//! (temp file, `fsync`, rename), so a restart cannot be used to forget it.
//!
//! A plain floor file can be deleted or put back to an earlier copy by anyone who can
//! write the directory. A service therefore keeps its floor behind a [`FloorStore`]
//! ([`ReleaseFloor::with_store`]): sealed with an origin tag and anchored in its audit
//! ledger (`service_runtime::open_sealed_floor`), or signed by the registry's admission
//! key (the Bifrost artefact registry), so a forged, deleted or rolled-back floor is
//! refused. (AMN-CRY-030) [MG-SEC-14]
//!
//! Versions order as release versions: dot-separated numbers compared numerically
//! (`1.10` > `1.9`, and a missing component counts as 0, so `1.0` = `1.0.0`), then an
//! optional `-pre-release`, which sorts below the release itself with SemVer's rules
//! (`1.0.0-rc.1` < `1.0.0-rc.2` < `1.0.0`). `+build` metadata is ignored for ordering.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::hex::{hex, unhex};

/// The first line of a floor file.
const FILE_HEADER: &str = "midgard-release-floor 1";

/// The longest version label accepted.
const MAX_VERSION: usize = 128;

/// A release version that can be ordered. See the module docs for the rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseVersion {
    numbers: Vec<u64>,
    pre: Vec<PreId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PreId {
    Number(u64),
    Text(String),
}

impl ReleaseVersion {
    /// Parse a version label, or say why it cannot be ordered.
    pub fn parse(label: &str) -> Result<Self, String> {
        if label.is_empty() || label.len() > MAX_VERSION {
            return Err(format!("{label:?} is not a release version"));
        }
        let without_build = match label.split_once('+') {
            None => label,
            Some((v, build))
                if !build.is_empty()
                    && build
                        .split('.')
                        .all(|id| !id.is_empty() && id.bytes().all(is_identifier_byte)) =>
            {
                v
            }
            Some(_) => return Err(format!("{label:?} has malformed build metadata")),
        };
        let (core, pre) = match without_build.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (without_build, None),
        };
        let numbers = core
            .split('.')
            .map(|n| {
                if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                n.parse::<u64>().ok()
            })
            .collect::<Option<Vec<u64>>>()
            .ok_or_else(|| {
                format!("{label:?} is not a release version (expected numbers such as 1.4.0)")
            })?;
        let pre = match pre {
            None => Vec::new(),
            Some(pre) => pre
                .split('.')
                .map(|id| {
                    if id.is_empty() || !id.bytes().all(is_identifier_byte) {
                        None
                    } else if id.bytes().all(|b| b.is_ascii_digit()) {
                        id.parse().ok().map(PreId::Number)
                    } else {
                        Some(PreId::Text(id.to_string()))
                    }
                })
                .collect::<Option<Vec<PreId>>>()
                .ok_or_else(|| format!("{label:?} has a malformed pre-release part"))?,
        };
        Ok(Self { numbers, pre })
    }
}

/// A byte of a pre-release or build identifier: `[0-9A-Za-z-]`.
fn is_identifier_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-'
}

impl Ord for ReleaseVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        let width = self.numbers.len().max(other.numbers.len());
        for i in 0..width {
            let a = self.numbers.get(i).copied().unwrap_or(0);
            let b = other.numbers.get(i).copied().unwrap_or(0);
            match a.cmp(&b) {
                Ordering::Equal => {}
                unequal => return unequal,
            }
        }
        // A pre-release sorts below the release it precedes.
        match (self.pre.is_empty(), other.pre.is_empty()) {
            (true, true) => return Ordering::Equal,
            (true, false) => return Ordering::Greater,
            (false, true) => return Ordering::Less,
            (false, false) => {}
        }
        for (a, b) in self.pre.iter().zip(&other.pre) {
            let order = match (a, b) {
                (PreId::Number(a), PreId::Number(b)) => a.cmp(b),
                (PreId::Number(_), PreId::Text(_)) => Ordering::Less,
                (PreId::Text(_), PreId::Number(_)) => Ordering::Greater,
                (PreId::Text(a), PreId::Text(b)) => a.cmp(b),
            };
            if order != Ordering::Equal {
                return order;
            }
        }
        self.pre.len().cmp(&other.pre.len())
    }
}

impl PartialOrd for ReleaseVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Why a release was refused, or the floor could not be kept. Every variant is a
/// refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RollbackError {
    /// The version label cannot be ordered, so whether it goes backwards cannot be
    /// decided.
    Unversioned {
        /// The artefact id.
        id: String,
        /// Why the label does not parse.
        reason: String,
    },
    /// The release is older than one already accepted.
    Older {
        /// The artefact id.
        id: String,
        /// The refused version.
        version: String,
        /// The highest version accepted so far.
        floor: String,
    },
    /// The release claims the accepted version but its signed content differs.
    Conflict {
        /// The artefact id.
        id: String,
        /// The version both claim.
        version: String,
    },
    /// The floor file could not be read or written; nothing is admitted.
    Io(String),
}

impl fmt::Display for RollbackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RollbackError::Unversioned { id, reason } => {
                write!(f, "{id}: refused, the version cannot be ordered: {reason}")
            }
            RollbackError::Older { id, version, floor } => write!(
                f,
                "{id}: refused, version {version} is older than {floor}, already accepted \
                 (anti-rollback)"
            ),
            RollbackError::Conflict { id, version } => write!(
                f,
                "{id}: refused, version {version} was already accepted with different signed \
                 content"
            ),
            RollbackError::Io(m) => write!(f, "release floor: {m}"),
        }
    }
}

impl std::error::Error for RollbackError {}

/// How a release relates to the floor when it is admitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    /// The first release seen for this id, or a newer one: the floor rose.
    Raised,
    /// The release the floor already holds, again.
    Same,
}

/// Where a floor kept outside a plain file is persisted: every rise is handed to
/// [`FloorStore::save`] as the floor's text form before [`ReleaseFloor::admit`]
/// returns, and a store that cannot keep it refuses the rise. (AMN-CRY-030)
pub trait FloorStore: Send + Sync {
    /// Persist `text` ([`ReleaseFloor::to_text`]) durably, or say why not.
    fn save(&self, text: &str) -> Result<(), String>;
}

/// Where a floor persists.
#[derive(Clone, Default)]
enum Backing {
    /// Nowhere: it lasts as long as the process.
    #[default]
    Memory,
    /// A plain text file.
    File(PathBuf),
    /// A caller's store: sealed, or signed. (AMN-CRY-030)
    Store(Arc<dyn FloorStore>),
}

impl fmt::Debug for Backing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Backing::Memory => f.write_str("Memory"),
            Backing::File(p) => f.debug_tuple("File").field(p).finish(),
            Backing::Store(_) => f.write_str("Store"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Mark {
    version: String,
    parsed: ReleaseVersion,
    digest: [u8; 32],
}

/// The highest release accepted per artefact id, optionally persisted to a file.
#[derive(Debug, Clone, Default)]
pub struct ReleaseFloor {
    backing: Backing,
    marks: BTreeMap<String, Mark>,
}

impl ReleaseFloor {
    /// A floor held in memory only: it lasts as long as the process.
    pub fn in_memory() -> Self {
        Self::default()
    }

    /// The floor persisted at `path`, read if the file exists and empty otherwise. A
    /// file that exists but does not read back exactly is refused rather than treated
    /// as empty: an unreadable floor must not become no floor.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, RollbackError> {
        let path = path.as_ref().to_path_buf();
        let mut floor = Self {
            backing: Backing::File(path.clone()),
            marks: BTreeMap::new(),
        };
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(floor),
            Err(e) => {
                return Err(RollbackError::Io(format!(
                    "cannot read {}: {e}",
                    path.display()
                )))
            }
        };
        floor.marks = Self::parse_marks(&text, &path.display().to_string())?;
        Ok(floor)
    }

    /// A floor held in memory, read from the text [`to_text`](Self::to_text) wrote: for
    /// a caller that keeps the floor somewhere other than a plain file, such as a client
    /// that seals it into its encrypted store. Refused, never treated as empty, if it
    /// does not read back exactly. (AMN-CRY-007)
    pub fn from_text(text: &str) -> Result<Self, RollbackError> {
        Ok(Self {
            backing: Backing::Memory,
            marks: Self::parse_marks(text, "release floor")?,
        })
    }

    /// A floor kept in `store`: read from `text` ([`to_text`](Self::to_text)) when the
    /// store holds one, empty otherwise, and handed back to the store on every rise.
    /// Whether an absent text may mean "no floor yet" is the store's owner's decision,
    /// made before this is called. (AMN-CRY-030)
    pub fn with_store(
        text: Option<&str>,
        store: Arc<dyn FloorStore>,
    ) -> Result<Self, RollbackError> {
        let marks = match text {
            Some(text) => Self::parse_marks(text, "release floor")?,
            None => BTreeMap::new(),
        };
        Ok(Self {
            backing: Backing::Store(store),
            marks,
        })
    }

    /// The floor's text form, as [`open`](Self::open) and [`from_text`](Self::from_text)
    /// read it. (AMN-CRY-007)
    pub fn to_text(&self) -> String {
        let mut text = String::from(FILE_HEADER);
        text.push('\n');
        for (id, mark) in &self.marks {
            text.push_str(&format!(
                "{} {} {}\n",
                hex(id.as_bytes()),
                mark.version,
                hex(&mark.digest)
            ));
        }
        text
    }

    fn parse_marks(text: &str, origin: &str) -> Result<BTreeMap<String, Mark>, RollbackError> {
        let mut marks = BTreeMap::new();
        let corrupt = |what: &str| RollbackError::Io(format!("{origin}: {what}"));
        let mut lines = text.lines();
        if lines.next() != Some(FILE_HEADER) {
            return Err(corrupt("not a release floor file"));
        }
        for line in lines.filter(|l| !l.is_empty()) {
            let parts: Vec<&str> = line.split(' ').collect();
            let [id, version, digest] = parts.as_slice() else {
                return Err(corrupt("malformed line"));
            };
            let id = unhex(id)
                .and_then(|b| String::from_utf8(b).ok())
                .ok_or_else(|| corrupt("malformed id"))?;
            let parsed = ReleaseVersion::parse(version).map_err(|e| corrupt(&e))?;
            let digest = unhex(digest)
                .and_then(|b| <[u8; 32]>::try_from(b).ok())
                .ok_or_else(|| corrupt("malformed digest"))?;
            let mark = Mark {
                version: (*version).to_string(),
                parsed,
                digest,
            };
            if marks.insert(id, mark).is_some() {
                return Err(corrupt("an id appears twice"));
            }
        }
        Ok(marks)
    }

    /// A copy held in memory only: admitting to it persists nothing, so a caller can
    /// try a series of admissions and keep them only if all pass. (AMN-CRY-007)
    pub fn clone_in_memory(&self) -> Self {
        Self {
            backing: Backing::Memory,
            marks: self.marks.clone(),
        }
    }

    /// Whether the floor file exists yet (always `false` in memory; always `true` for a
    /// floor kept in a [`FloorStore`], whose owner decides what an absent one means).
    pub fn is_persisted(&self) -> bool {
        match &self.backing {
            Backing::Memory => false,
            Backing::File(p) => p.exists(),
            Backing::Store(_) => true,
        }
    }

    /// The highest version accepted for `id`, and the digest of its signed content.
    pub fn get(&self, id: &str) -> Option<(&str, &[u8; 32])> {
        self.marks.get(id).map(|m| (m.version.as_str(), &m.digest))
    }

    /// Whether `version` of `id`, whose signed content hashes to `digest`, would be
    /// admitted. Nothing changes. Call it only once the signature has verified.
    pub fn check(
        &self,
        id: &str,
        version: &str,
        digest: &[u8; 32],
    ) -> Result<Admission, RollbackError> {
        let parsed =
            ReleaseVersion::parse(version).map_err(|reason| RollbackError::Unversioned {
                id: id.to_string(),
                reason,
            })?;
        let Some(mark) = self.marks.get(id) else {
            return Ok(Admission::Raised);
        };
        match parsed.cmp(&mark.parsed) {
            Ordering::Greater => Ok(Admission::Raised),
            Ordering::Equal if pqc_agility::hash::ct_eq(digest, &mark.digest) => {
                Ok(Admission::Same)
            }
            Ordering::Equal => Err(RollbackError::Conflict {
                id: id.to_string(),
                version: version.to_string(),
            }),
            Ordering::Less => Err(RollbackError::Older {
                id: id.to_string(),
                version: version.to_string(),
                floor: mark.version.clone(),
            }),
        }
    }

    /// Whether an artefact accepted earlier is consistent with the floor: at or below
    /// it, and — at the floor's own version — the very content the floor recorded.
    /// For re-checking what a store already holds (its history may hold older
    /// releases); new releases go through [`admit`](Self::admit).
    pub fn covers(&self, id: &str, version: &str, digest: &[u8; 32]) -> Result<(), RollbackError> {
        let parsed =
            ReleaseVersion::parse(version).map_err(|reason| RollbackError::Unversioned {
                id: id.to_string(),
                reason,
            })?;
        let Some(mark) = self.marks.get(id) else {
            return Err(RollbackError::Io(format!(
                "{id}@{version} is stored but the release floor has no record of {id}"
            )));
        };
        match parsed.cmp(&mark.parsed) {
            Ordering::Less => Ok(()),
            Ordering::Equal if pqc_agility::hash::ct_eq(digest, &mark.digest) => Ok(()),
            Ordering::Equal => Err(RollbackError::Conflict {
                id: id.to_string(),
                version: version.to_string(),
            }),
            Ordering::Greater => Err(RollbackError::Io(format!(
                "{id}@{version} is stored above the release floor ({})",
                mark.version
            ))),
        }
    }

    /// Admit `version` of `id`, whose signed content hashes to `digest`: refuse it if
    /// it goes backwards or conflicts, otherwise raise the floor to it — persisted
    /// before this returns, for a floor opened over a file. Call it only once the
    /// signature has verified.
    pub fn admit(
        &mut self,
        id: &str,
        version: &str,
        digest: &[u8; 32],
    ) -> Result<Admission, RollbackError> {
        let admission = self.check(id, version, digest)?;
        if admission == Admission::Raised {
            let mark = Mark {
                version: version.to_string(),
                parsed: ReleaseVersion::parse(version).expect("checked above"),
                digest: *digest,
            };
            let previous = self.marks.insert(id.to_string(), mark);
            if let Err(e) = self.persist() {
                // Not on disk, so not raised: put the floor back as it was.
                match previous {
                    Some(previous) => self.marks.insert(id.to_string(), previous),
                    None => self.marks.remove(id),
                };
                return Err(e);
            }
        }
        Ok(admission)
    }

    /// Raise the floor for releases a store already held before it kept a floor,
    /// without the anti-rollback check (they were accepted then). Persisted.
    pub fn adopt<'a>(
        &mut self,
        accepted: impl IntoIterator<Item = (&'a str, &'a str, [u8; 32])>,
    ) -> Result<(), RollbackError> {
        for (id, version, digest) in accepted {
            let parsed =
                ReleaseVersion::parse(version).map_err(|reason| RollbackError::Unversioned {
                    id: id.to_string(),
                    reason,
                })?;
            let higher = self.marks.get(id).is_none_or(|m| parsed > m.parsed);
            if higher {
                self.marks.insert(
                    id.to_string(),
                    Mark {
                        version: version.to_string(),
                        parsed,
                        digest,
                    },
                );
            }
        }
        self.persist()
    }

    /// Write the floor to its file (temp, `fsync`, rename), or hand it to its store. A
    /// no-op in memory.
    fn persist(&self) -> Result<(), RollbackError> {
        let path = match &self.backing {
            Backing::Memory => return Ok(()),
            Backing::Store(store) => {
                return store
                    .save(&self.to_text())
                    .map_err(|e| RollbackError::Io(format!("release floor: {e}")))
            }
            Backing::File(path) => path,
        };
        let text = self.to_text();
        let io = |e: std::io::Error| RollbackError::Io(format!("{}: {e}", path.display()));
        let tmp = path.with_extension("tmp");
        {
            let mut opts = OpenOptions::new();
            opts.create(true).write(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut file = opts.open(&tmp).map_err(io)?;
            file.write_all(text.as_bytes()).map_err(io)?;
            file.sync_all().map_err(io)?;
        }
        fs::rename(&tmp, path).map_err(io)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> ReleaseVersion {
        ReleaseVersion::parse(s).unwrap()
    }

    #[test]
    fn versions_order_as_releases() {
        assert!(v("1.10.0") > v("1.9.9"));
        assert!(v("2") > v("1.99"));
        assert_eq!(v("1.0"), v("1.0").clone());
        assert_eq!(v("1.0").cmp(&v("1.0.0")), Ordering::Equal);
        assert!(v("1.0.0-rc.1") < v("1.0.0-rc.2"));
        assert!(v("1.0.0-rc.2") < v("1.0.0"));
        assert!(v("1.0.0-alpha") < v("1.0.0-alpha.1"));
        assert!(v("1.0.0-1") < v("1.0.0-alpha"));
        assert_eq!(v("1.4.0+build.7").cmp(&v("1.4.0")), Ordering::Equal);
    }

    #[test]
    fn labels_that_cannot_be_ordered_are_refused() {
        for bad in [
            "",
            "latest",
            "v1.0",
            "1..0",
            "1.0-",
            "1.0-rc..1",
            "1.0+",
            "1.x",
        ] {
            assert!(ReleaseVersion::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_floor_rises_and_never_goes_back() {
        let mut floor = ReleaseFloor::in_memory();
        let (a, b) = ([1u8; 32], [2u8; 32]);
        assert_eq!(floor.admit("svc", "1.4.0", &a), Ok(Admission::Raised));
        assert_eq!(floor.admit("svc", "1.4.0", &a), Ok(Admission::Same));
        assert!(matches!(
            floor.admit("svc", "1.4.0", &b),
            Err(RollbackError::Conflict { .. })
        ));
        assert!(matches!(
            floor.admit("svc", "1.3.9", &b),
            Err(RollbackError::Older { .. })
        ));
        assert_eq!(floor.admit("svc", "1.5.0", &b), Ok(Admission::Raised));
        assert!(matches!(
            floor.admit("svc", "1.4.0", &a),
            Err(RollbackError::Older { .. })
        ));
        // Another id has its own floor.
        assert_eq!(floor.admit("other", "0.1.0", &a), Ok(Admission::Raised));
        assert!(matches!(
            floor.admit("svc", "next", &a),
            Err(RollbackError::Unversioned { .. })
        ));
    }

    #[test]
    fn a_persisted_floor_survives_a_restart_and_refuses_a_corrupt_file() {
        let dir = std::env::temp_dir().join(format!("attest-floor-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("release.floor");
        let mut floor = ReleaseFloor::open(&path).unwrap();
        assert!(!floor.is_persisted());
        floor.admit("model a", "3.3", &[7u8; 32]).unwrap();
        assert!(floor.is_persisted());

        let reopened = ReleaseFloor::open(&path).unwrap();
        assert_eq!(reopened.get("model a"), Some(("3.3", &[7u8; 32])));
        assert!(matches!(
            reopened.check("model a", "3.2", &[7u8; 32]),
            Err(RollbackError::Older { .. })
        ));

        fs::write(&path, "garbage\n").unwrap();
        assert!(matches!(
            ReleaseFloor::open(&path),
            Err(RollbackError::Io(_))
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    // (AMN-CRY-030) [MG-SEC-14]: a floor kept in a store hands every rise to it before
    // the rise returns, and a store that cannot keep it refuses the rise.
    #[test]
    fn a_floor_in_a_store_persists_every_rise_or_refuses_it() {
        use std::sync::Mutex;
        struct Kept(Mutex<Vec<String>>, bool);
        impl FloorStore for Kept {
            fn save(&self, text: &str) -> Result<(), String> {
                if self.1 {
                    return Err("full".into());
                }
                self.0.lock().unwrap().push(text.to_string());
                Ok(())
            }
        }
        let kept = Arc::new(Kept(Mutex::new(Vec::new()), false));
        let mut floor = ReleaseFloor::with_store(None, kept.clone()).unwrap();
        assert!(floor.is_persisted());
        floor.admit("m", "1.0", &[1u8; 32]).unwrap();
        let saved = kept.0.lock().unwrap().last().cloned().unwrap();
        let back = ReleaseFloor::with_store(Some(&saved), kept.clone()).unwrap();
        assert_eq!(back.get("m"), Some(("1.0", &[1u8; 32])));

        let refusing = Arc::new(Kept(Mutex::new(Vec::new()), true));
        let mut floor = ReleaseFloor::with_store(Some(&saved), refusing).unwrap();
        assert!(matches!(
            floor.admit("m", "2.0", &[2u8; 32]),
            Err(RollbackError::Io(_))
        ));
        assert_eq!(floor.get("m"), Some(("1.0", &[1u8; 32])), "not raised");
        assert!(ReleaseFloor::with_store(Some("garbage"), kept).is_err());
    }

    // (AMN-CRY-007) [AC-C-7]: a floor kept outside a plain file round-trips through its
    // text form, and a damaged text is refused rather than read as no floor.
    #[test]
    fn a_floor_round_trips_through_its_text() {
        let mut floor = ReleaseFloor::in_memory();
        floor.admit("client", "1.2.0", &[3u8; 32]).unwrap();
        let back = ReleaseFloor::from_text(&floor.to_text()).unwrap();
        assert_eq!(back.get("client"), Some(("1.2.0", &[3u8; 32])));
        assert!(ReleaseFloor::from_text("").is_err());
        assert!(ReleaseFloor::from_text("midgard-release-floor 1\nzz 1 00\n").is_err());
    }
}
