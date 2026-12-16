//! Which trust bundle a verifier applies when it knows of more than one: the newest,
//! never an older one instead. [AC-RF-SC-8b] [RF-SC-8] [MG-SEC-14]
//!
//! A verifier may be given a bundle (beside a release, or inside an image), find an
//! **update** an operator placed on the machine, and **hold** one it applied before.
//! [`settle`] authenticates each, orders them by version and requires every later one to
//! be a proper successor of the one before ([`TrustBundle::check_successor`]): then it
//! applies the last. So:
//!
//! - an older bundle, replayed with an older release or left inside an older image, does
//!   not bring back a key revoked since;
//! - leaving a bundle out does not either, where one is held;
//! - two bundles that contradict each other are a refusal, never a choice.
//!
//! A [`HeldBundle`] is one file holding the bundle and its signature, replaced in one
//! rename, so a crash leaves the old pair or the new, never a mix. It is authenticated
//! each time it is read: the file grants nothing by being there. One that is there and
//! does not verify is a refusal. Whoever can delete the file can make the verifier
//! forget, so it belongs where only root writes.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::trust_bundle::{read_verified, TrustBundle};
use crate::TrustAnchors;

const MAGIC: &[u8] = b"MGHELDBUNDLE1\n";
/// The largest held file read, in bytes.
const MAX_HELD: u64 = 4 << 20;

/// A bundle with the exact bytes and signature it was authenticated from.
#[derive(Debug, Clone)]
pub struct Authenticated {
    /// The bundle.
    pub bundle: TrustBundle,
    bytes: Vec<u8>,
    sig: Vec<u8>,
}

impl Authenticated {
    /// Read and authenticate the bundle at `path`, with its `.sig` beside it.
    pub fn read(path: &Path, anchors: &TrustAnchors) -> Result<Self, String> {
        let (bundle, bytes, sig) = read_verified(path, anchors)?;
        Ok(Self { bundle, bytes, sig })
    }
}

/// The newest bundle this machine has applied, kept in one file.
#[derive(Debug, Clone)]
pub struct HeldBundle(PathBuf);

impl HeldBundle {
    /// The bundle held at `path`; there need not be one yet.
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }

    /// What is held, authenticated again, or `None` if nothing ever was.
    pub fn read(&self, anchors: &TrustAnchors) -> Result<Option<Authenticated>, String> {
        let shown = self.0.display();
        let len = match fs::metadata(&self.0) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("cannot read the held trust bundle {shown}: {e}")),
            Ok(m) => m.len(),
        };
        if len > MAX_HELD {
            return Err(format!("the held trust bundle {shown} is too large"));
        }
        let raw = fs::read(&self.0)
            .map_err(|e| format!("cannot read the held trust bundle {shown}: {e}"))?;
        let damaged = || format!("the held trust bundle {shown} is damaged");
        let rest = raw.strip_prefix(MAGIC).ok_or_else(damaged)?;
        let (len, rest) = rest.split_at_checked(4).ok_or_else(damaged)?;
        let len = u32::from_le_bytes([len[0], len[1], len[2], len[3]]) as usize;
        let (bytes, sig) = rest.split_at_checked(len).ok_or_else(damaged)?;
        let bundle = TrustBundle::verify(bytes, sig, anchors)
            .map_err(|e| format!("the held trust bundle {shown}: {e}"))?;
        Ok(Some(Authenticated {
            bundle,
            bytes: bytes.to_vec(),
            sig: sig.to_vec(),
        }))
    }

    fn write(&self, new: &Authenticated) -> Result<(), String> {
        let mut out = MAGIC.to_vec();
        let len = u32::try_from(new.bytes.len()).map_err(|_| "the trust bundle is too large")?;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&new.bytes);
        out.extend_from_slice(&new.sig);
        // A name of its own, so two writers never share a half-written file.
        let mut tmp = self.0.as_os_str().to_os_string();
        tmp.push(format!(".{}.tmp", std::process::id()));
        let tmp = PathBuf::from(tmp);
        let done = File::create(&tmp)
            .and_then(|mut f| f.write_all(&out).and_then(|()| f.sync_all()))
            .and_then(|()| fs::rename(&tmp, &self.0));
        if let Err(e) = done {
            let _ = fs::remove_file(&tmp);
            return Err(format!(
                "cannot keep the trust bundle at {}: {e}",
                self.0.display()
            ));
        }
        #[cfg(unix)]
        if let Some(dir) = self.0.parent().filter(|d| !d.as_os_str().is_empty()) {
            File::open(dir)
                .and_then(|d| d.sync_all())
                .map_err(|e| format!("cannot keep the trust bundle: {e}"))?;
        }
        Ok(())
    }
}

/// The bundle to apply, from every one in `given` and the one `held`; `None` if there is
/// none at all. If it is newer than what is held, it is held from now on, before this
/// returns: a verdict is never given under a bundle the machine could then forget.
pub fn settle(
    given: Vec<Authenticated>,
    held: Option<&HeldBundle>,
    anchors: &TrustAnchors,
) -> Result<Option<TrustBundle>, String> {
    let kept = match held {
        Some(h) => h.read(anchors)?,
        None => None,
    };
    let held_version = kept.as_ref().map(|k| k.bundle.version);
    let mut all = given;
    all.extend(kept);
    all.sort_by_key(|a| a.bundle.version);
    for pair in all.windows(2) {
        pair[1]
            .bundle
            .check_successor(&pair[0].bundle)
            .map_err(|e| {
                format!(
                    "the trust bundles known here contradict each other (versions {} and {}): {e}",
                    pair[0].bundle.version, pair[1].bundle.version
                )
            })?;
    }
    let Some(newest) = all.pop() else {
        return Ok(None);
    };
    if let Some(h) = held {
        if held_version.map_or(true, |v| newest.bundle.version > v) {
            h.write(&newest)?;
        }
    }
    Ok(Some(newest.bundle))
}
