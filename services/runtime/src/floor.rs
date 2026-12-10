//! A service's anti-rollback release floor, sealed and anchored in its audit ledger.
//! (AMN-CRY-030) [MG-SEC-14] [AC-MS-2]
//!
//! A release floor kept as a plain file could be deleted, or put back to an earlier copy,
//! by anyone who could write the state directory, and a missing file read as no floor,
//! so an older signed model would load again. Here the floor's text is kept in a
//! [`SealedCell`] under the service's data sealer: sealed, tagged with the custody
//! root's origin key (so it cannot be made from the public key alone), and committed
//! by an authenticated head to its **generation**, which rises on every write. Every
//! generation is also recorded in the service's signed, pinned audit ledger
//! ([`FLOOR_RECORDED`]), and the cell must open at the generation the ledger last
//! recorded (or one past it, which a crash between the two writes leaves). So:
//!
//! - a floor edited, or made from public material, fails its origin tag;
//! - an earlier copy of the cell, with or without its head, is behind the ledger;
//! - a deleted cell (and head), once the ledger has recorded one, refuses the start.
//!
//! A floor an earlier build kept as a plain file is read once, during the one start
//! that reseals an earlier build's state (the data sealer
//! [`accepts_legacy`](Sealer::accepts_legacy)), sealed into the cell and deleted. Any
//! other start refuses it.

use std::path::Path;
use std::sync::{Arc, Mutex};

use attest::{FloorStore, ReleaseFloor};
use audit_writer::{SealedCell, SealedEntry, Sealer};

/// The audit action each generation of a sealed floor is recorded under. Its resource
/// is `floor:<name>:generation:<n>`. (AMN-CRY-030)
pub const FLOOR_RECORDED: &str = "STATE release floor sealed";

/// The empty floor's text, as [`ReleaseFloor::to_text`] writes it.
fn empty_floor_text() -> String {
    ReleaseFloor::in_memory().to_text()
}

fn resource_prefix(name: &str) -> String {
    format!("floor:{name}:generation:")
}

/// The highest generation of the floor `name` the ledger has recorded, if any.
pub fn recorded_floor_generation(entries: &[SealedEntry], name: &str) -> Option<u64> {
    let prefix = resource_prefix(name);
    entries
        .iter()
        .filter(|e| e.record.action.0 == FLOOR_RECORDED)
        .filter_map(|e| e.record.resource.0.strip_prefix(&prefix)?.parse().ok())
        .max()
}

/// The cell behind a [`ReleaseFloor`]: every rise is sealed as its next generation
/// before the rise returns.
struct CellStore(Arc<Mutex<SealedCell>>);

impl FloorStore for CellStore {
    fn save(&self, text: &str) -> Result<(), String> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .write(text.as_bytes())
            .map_err(|e| e.to_string())
    }
}

/// The ledger side of a sealed floor: which generation the ledger has recorded, so the
/// caller records each new one.
pub struct SealedFloor {
    cell: Arc<Mutex<SealedCell>>,
    name: String,
    recorded: Option<u64>,
}

impl SealedFloor {
    /// The cell's current generation.
    pub fn generation(&self) -> u64 {
        self.cell
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .generation()
    }

    /// The audit event (action, resource) that records the current generation, if the
    /// ledger has not recorded it yet. The caller appends it to the service's ledger;
    /// call it after opening and after anything that may have raised the floor.
    pub fn unrecorded(&mut self) -> Option<(String, String)> {
        let generation = self.generation();
        if self.recorded.is_some_and(|r| r >= generation) {
            return None;
        }
        self.recorded = Some(generation);
        Some((
            FLOOR_RECORDED.to_string(),
            format!("{}{generation}", resource_prefix(&self.name)),
        ))
    }
}

/// Open the sealed floor `name` at `path` under `sealer`, held to `recorded`, the
/// generation the service's ledger last recorded ([`recorded_floor_generation`]).
/// `legacy` is the plain floor file an earlier build kept. See the module
/// documentation for what is refused. (AMN-CRY-030)
pub fn open_sealed_floor(
    path: &Path,
    name: &str,
    sealer: Box<dyn Sealer>,
    legacy: Option<&Path>,
    recorded: Option<u64>,
) -> Result<(ReleaseFloor, SealedFloor), String> {
    let upgrading = sealer.accepts_legacy();
    let mut domain = b"midgard-release-floor/v1:".to_vec();
    domain.extend_from_slice(name.as_bytes());
    let (mut cell, value) = SealedCell::open(path, sealer, &domain, None)
        .map_err(|e| format!("the release floor {} does not open: {e}", path.display()))?;
    let legacy_text = match legacy {
        Some(p) => match std::fs::read_to_string(p) {
            Ok(text) => Some((p, text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("cannot read {}: {e}", p.display())),
        },
        None => None,
    };
    let text = match value {
        Some(bytes) => {
            let generation = cell.generation();
            match recorded {
                // The ledger's generation, or the one write past it a crash leaves.
                Some(r) if generation == r || generation == r + 1 => {}
                // A cell written once whose record a crash lost.
                None if generation == 1 => {}
                Some(r) => {
                    return Err(format!(
                        "the release floor {} is generation {generation}, but the audit \
                         ledger records generation {r}: it has been rolled back or replaced",
                        path.display()
                    ))
                }
                None => {
                    return Err(format!(
                        "the release floor {} is generation {generation}, but the audit \
                         ledger records none",
                        path.display()
                    ))
                }
            }
            if let Some((p, _)) = &legacy_text {
                return Err(format!(
                    "{} is a plain release floor beside the sealed one; remove it",
                    p.display()
                ));
            }
            String::from_utf8(bytes).map_err(|_| "the release floor is not text".to_string())?
        }
        None => {
            if let Some(r) = recorded {
                return Err(format!(
                    "the release floor {} is missing, but the audit ledger records \
                     generation {r}: it has been deleted (restore the state directory from \
                     backup)",
                    path.display()
                ));
            }
            let text = match legacy_text {
                Some((p, text)) if upgrading => {
                    // Read before it is trusted: it must parse.
                    ReleaseFloor::from_text(&text).map_err(|e| e.to_string())?;
                    cell.write(text.as_bytes()).map_err(|e| e.to_string())?;
                    std::fs::remove_file(p)
                        .map_err(|e| format!("cannot remove {}: {e}", p.display()))?;
                    text
                }
                Some((p, _)) => {
                    return Err(format!(
                        "{} is a release floor written by an earlier build, and this start \
                         does not upgrade state (its ledger already records sealed state): \
                         it may have been planted; remove it only if you know where it came \
                         from",
                        p.display()
                    ))
                }
                None => {
                    let text = empty_floor_text();
                    cell.write(text.as_bytes()).map_err(|e| e.to_string())?;
                    text
                }
            };
            text
        }
    };
    let cell = Arc::new(Mutex::new(cell));
    let floor = ReleaseFloor::with_store(Some(&text), Arc::new(CellStore(cell.clone())))
        .map_err(|e| format!("the release floor {}: {e}", path.display()))?;
    Ok((
        floor,
        SealedFloor {
            cell,
            name: name.to_string(),
            recorded,
        },
    ))
}
