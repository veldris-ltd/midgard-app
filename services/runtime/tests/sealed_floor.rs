//! A service's release floor is sealed and anchored in its audit ledger (AMN-CRY-030):
//! a floor made from public material, edited, deleted while the ledger records one, or
//! put back to an earlier copy refuses to open; a plain floor from an earlier build is
//! sealed only on the upgrading start. [MG-SEC-14] [AC-MS-2]
#![cfg(feature = "backend-fips")]

use std::path::{Path, PathBuf};

use audit_writer::{head_path, Sealer};
use kms::{Kms, KmsSealer, SoftwareTrustRoot};
use pqc_agility::backend::fips::provider as fips_provider;
use pqc_agility::Rng;
use service_runtime::{open_sealed_floor, SealedFloor, FLOOR_RECORDED};

struct SeedRng(u64);
impl Rng for SeedRng {
    fn fill(&mut self, buf: &mut [u8]) {
        for chunk in buf.chunks_mut(8) {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let z = self.0 ^ (self.0 >> 31);
            chunk.copy_from_slice(&z.to_le_bytes()[..chunk.len()]);
        }
    }
}

fn scratch(tag: &str) -> PathBuf {
    let ptr = Box::into_raw(Box::new(0u8)) as usize;
    let dir =
        std::env::temp_dir().join(format!("runtime-floor-{tag}-{}-{ptr}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn root(seed: u64) -> SoftwareTrustRoot {
    SoftwareTrustRoot::generate(&fips_provider(), "data-root", &mut SeedRng(seed)).unwrap()
}

fn sealer() -> Box<dyn Sealer> {
    Box::new(KmsSealer::new(Kms::new(fips_provider(), root(7))))
}

fn upgrading() -> Box<dyn Sealer> {
    Box::new(KmsSealer::upgrading(Kms::new(fips_provider(), root(7))))
}

/// What the ledger would record for the floor's current generation.
fn record(sealed: &mut SealedFloor) -> u64 {
    let (action, resource) = sealed.unrecorded().expect("a generation to record");
    assert_eq!(action, FLOOR_RECORDED);
    resource.rsplit(':').next().unwrap().parse().unwrap()
}

fn open(
    path: &Path,
    legacy: Option<&Path>,
    recorded: Option<u64>,
) -> Result<(attest::ReleaseFloor, SealedFloor), String> {
    open_sealed_floor(path, "model-release", sealer(), legacy, recorded)
}

#[test]
fn a_sealed_floor_rises_and_survives_a_restart() {
    let dir = scratch("rise");
    let path = dir.join("floor.sealed");
    let (mut floor, mut sealed) = open(&path, None, None).unwrap();
    let mut ledger = record(&mut sealed);
    assert_eq!(ledger, 1, "a new floor is written at once");
    floor.admit("granite", "3.3", &[7; 32]).unwrap();
    ledger = record(&mut sealed);
    assert_eq!(ledger, 2);
    assert!(sealed.unrecorded().is_none(), "recorded once");

    let (floor, _) = open(&path, None, Some(ledger)).unwrap();
    assert_eq!(floor.get("granite"), Some(("3.3", &[7; 32])));
    assert!(floor.check("granite", "3.2", &[7; 32]).is_err());
    // A crash between the cell's write and its record: one generation ahead opens.
    assert!(open(&path, None, Some(ledger - 1)).is_ok());
    let _ = std::fs::remove_dir_all(dir);
}

// AMN-CRY-030 acceptance: replacing the floor with an earlier copy, or deleting it on
// an initialised store, refuses the open; so does a floor sealed from public material.
#[test]
fn a_deleted_rolled_back_or_forged_floor_is_refused() {
    let dir = scratch("refused");
    let path = dir.join("floor.sealed");
    let (mut floor, mut sealed) = open(&path, None, None).unwrap();
    record(&mut sealed);
    floor.admit("granite", "3.2", &[1; 32]).unwrap();
    record(&mut sealed);
    let earlier = (
        std::fs::read(&path).unwrap(),
        std::fs::read(head_path(&path)).unwrap(),
    );
    floor.admit("granite", "3.3", &[2; 32]).unwrap();
    let ledger = record(&mut sealed);
    drop((floor, sealed));

    // Put back, with its head, to the copy before 3.3: behind the ledger.
    std::fs::write(&path, &earlier.0).unwrap();
    std::fs::write(head_path(&path), &earlier.1).unwrap();
    let e = open(&path, None, Some(ledger)).err().unwrap();
    assert!(e.contains("rolled back"), "{e}");

    // Deleted, head and all, while the ledger records one.
    std::fs::remove_file(&path).unwrap();
    std::fs::remove_file(head_path(&path)).unwrap();
    let e = open(&path, None, Some(ledger)).err().unwrap();
    assert!(e.contains("missing"), "{e}");

    // Sealed by another root (what anyone holding only public material can make).
    let other = dir.join("other.sealed");
    let foreign = Box::new(KmsSealer::new(Kms::new(fips_provider(), root(9))));
    let (mut f, _) = open_sealed_floor(&other, "model-release", foreign, None, None).unwrap();
    f.admit("granite", "9.9", &[9; 32]).unwrap();
    std::fs::rename(&other, &path).unwrap();
    std::fs::rename(head_path(&other), head_path(&path)).unwrap();
    assert!(open(&path, None, Some(2)).is_err());

    // Edited in place.
    let mut bytes = std::fs::read(&path).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    std::fs::write(&path, bytes).unwrap();
    assert!(open(&path, None, Some(2)).is_err());
    let _ = std::fs::remove_dir_all(dir);
}

// AMN-CRY-030: the plain floor an earlier build kept is sealed on the upgrading start,
// and refused on any other.
#[test]
fn a_plain_floor_is_sealed_only_on_the_upgrading_start() {
    let dir = scratch("legacy");
    let path = dir.join("floor.sealed");
    let plain = dir.join("model-release.floor");
    let mut old = attest::ReleaseFloor::open(&plain).unwrap();
    old.admit("granite", "3.3", &[3; 32]).unwrap();

    let e = open(&path, Some(&plain), None).err().unwrap();
    assert!(e.contains("earlier build"), "{e}");
    assert!(plain.exists());

    let (floor, mut sealed) =
        open_sealed_floor(&path, "model-release", upgrading(), Some(&plain), None).unwrap();
    assert_eq!(floor.get("granite"), Some(("3.3", &[3; 32])));
    assert!(!plain.exists(), "the plain floor is gone");
    let ledger = record(&mut sealed);
    let (floor, _) = open(&path, None, Some(ledger)).unwrap();
    assert_eq!(floor.get("granite"), Some(("3.3", &[3; 32])));

    // A plain floor planted beside the sealed one is refused.
    std::fs::write(&plain, "midgard-release-floor 1\n").unwrap();
    assert!(open(&path, Some(&plain), Some(ledger)).is_err());
    let _ = std::fs::remove_dir_all(dir);
}
