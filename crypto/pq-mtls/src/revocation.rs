//! Signed, versioned certificate revocation lists, and live reloading. [RC-35]
//! [MG-SEC-03]
//!
//! A [`RevocationList`] is signed by the mesh CA and carries a version that only ever
//! goes up. A verifier installs it into its [`TrustAnchor`] with
//! [`TrustAnchor::install_crl`], which refuses a list the CA did not sign and a list
//! older than the one already installed. Because a trust anchor's revocation state is
//! shared by all its clones, [`spawn_crl_reloader`] can poll the list file and a newer
//! list takes effect on the next handshake or resumption, without a restart.
//!
//! `mg-admin mesh revoke` writes the list; services read it from `mesh.crl` beside
//! their certificate.
//!
//! ## Freshness (AMN-CRY-017)
//! A list also says when the next one is due (`next_update`, signed with the rest, as
//! RFC 5280 section 5.1.2.5 asks). A verifier refuses to install a list that is already
//! past it, and once it holds a list it refuses every handshake and resumption after
//! that list's `next_update` until a newer one arrives ([`MtlsError::CrlStale`]): an
//! attacker who withholds the next list, or a broken distribution job, stops the mesh
//! rather than keeping a revoked certificate alive. The issuer re-signs the list well
//! before then (`mg-admin mesh refresh-crl` on a timer, and every other `mg-admin
//! mesh` command). A list of version zero, and a list in the first format
//! ([`CRL_MAGIC_V1`], which has no `next_update`), are refused: `mg-admin mesh upgrade`
//! rewrites the latter. [MG-SEC-03]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use pqc_agility::{CryptoError, CryptoProvider, SigId, Signature, SigningKey};

use crate::error::{MtlsError, TransportError};
use crate::identity::TrustAnchor;

/// File magic of a stored [`RevocationList`] (version 2: with `next_update`).
pub const CRL_MAGIC: &[u8; 6] = b"MGCRL2";

/// File magic of the first format, which carries no `next_update`. It still decodes,
/// so tools can say what it is, but no verifier installs it. (AMN-CRY-017)
pub const CRL_MAGIC_V1: &[u8; 6] = b"MGCRL1";

/// Domain separation for the signed list body (first format).
const CRL_BODY_TAG_V1: &[u8] = b"midgard-pqmtls-crl-v1";
/// Domain separation for the signed list body (version 2: with `next_update`).
const CRL_BODY_TAG: &[u8] = b"midgard-pqmtls-crl-v2";

/// How long a list the issuer signs stays current by default: a week. The issuer
/// re-signs it daily, so a week is six missed refreshes. (AMN-CRY-017)
pub const DEFAULT_CRL_LIFETIME_SECS: u64 = 7 * 86_400;

/// A CA-signed list of revoked certificate fingerprints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevocationList {
    /// Monotonic version; a verifier never goes back to a lower one.
    pub version: u64,
    /// When the CA signed it (Unix seconds).
    pub issued_at: u64,
    /// When the next list is due (Unix seconds, exclusive): from then on this list is
    /// stale and a verifier holding it refuses every peer. `None` only for a list in
    /// the first format ([`CRL_MAGIC_V1`]), which no verifier installs. (AMN-CRY-017)
    pub next_update: Option<u64>,
    /// Revoked verifying-key fingerprints (see [`crate::cert_fingerprint`]).
    pub revoked: BTreeSet<[u8; 32]>,
    /// Algorithm of `signature`.
    pub sig_alg: SigId,
    /// CA signature over [`canonical_crl_body`].
    pub signature: Signature,
}

/// The bytes the CA signs: a tag, the version, the issue time, the next-update time
/// and the sorted fingerprints. A list without a next-update time signs under the first
/// format's tag, exactly as before, so the two can never stand for each other.
pub fn canonical_crl_body(
    version: u64,
    issued_at: u64,
    next_update: Option<u64>,
    revoked: &BTreeSet<[u8; 32]>,
) -> Vec<u8> {
    let mut o = match next_update {
        Some(_) => CRL_BODY_TAG.to_vec(),
        None => CRL_BODY_TAG_V1.to_vec(),
    };
    o.extend_from_slice(&version.to_le_bytes());
    o.extend_from_slice(&issued_at.to_le_bytes());
    if let Some(next_update) = next_update {
        o.extend_from_slice(&next_update.to_le_bytes());
    }
    o.extend_from_slice(&(revoked.len() as u32).to_le_bytes());
    for fp in revoked {
        o.extend_from_slice(fp);
    }
    o
}

impl RevocationList {
    /// Sign a list with the CA key, current over `[issued_at, next_update)`. A version
    /// of zero, or a `next_update` not after `issued_at`, is refused. (AMN-CRY-017)
    pub fn sign(
        provider: &CryptoProvider,
        ca_alg: SigId,
        ca_key: &SigningKey,
        version: u64,
        issued_at: u64,
        next_update: u64,
        revoked: BTreeSet<[u8; 32]>,
    ) -> Result<Self, CryptoError> {
        if version == 0 || next_update <= issued_at {
            return Err(CryptoError::InvalidKey);
        }
        let signature = provider.sig_for(ca_alg)?.sign(
            ca_key,
            &canonical_crl_body(version, issued_at, Some(next_update), &revoked),
        )?;
        Ok(Self {
            version,
            issued_at,
            next_update: Some(next_update),
            revoked,
            sig_alg: ca_alg,
            signature,
        })
    }

    /// Check the CA signature under `anchor`. Fails closed.
    pub fn verify(&self, anchor: &TrustAnchor, provider: &CryptoProvider) -> Result<(), MtlsError> {
        if self.sig_alg != anchor.ca_alg {
            return Err(MtlsError::CrlUntrusted);
        }
        provider
            .sig_for(self.sig_alg)
            .map_err(|_| MtlsError::CrlUntrusted)?
            .verify(
                &anchor.ca_key,
                &canonical_crl_body(
                    self.version,
                    self.issued_at,
                    self.next_update,
                    &self.revoked,
                ),
                &self.signature,
            )
            .map_err(|_| MtlsError::CrlUntrusted)
    }

    /// How long ago, at `now`, the list was signed (0 if it claims a later time).
    pub fn age_at(&self, now: u64) -> u64 {
        now.saturating_sub(self.issued_at)
    }

    /// Whether the list is past its next-update time at `now`. A list with no
    /// next-update time is always stale. (AMN-CRY-017)
    pub fn is_stale_at(&self, now: u64) -> bool {
        self.next_update.is_none_or(|next| now >= next)
    }
}

/// Encode a list for storage.
/// A list in the first format (no `next_update`) is written in that format.
pub fn encode_crl(crl: &RevocationList) -> Vec<u8> {
    let mut o = match crl.next_update {
        Some(_) => CRL_MAGIC.to_vec(),
        None => CRL_MAGIC_V1.to_vec(),
    };
    o.extend_from_slice(&crl.version.to_le_bytes());
    o.extend_from_slice(&crl.issued_at.to_le_bytes());
    if let Some(next_update) = crl.next_update {
        o.extend_from_slice(&next_update.to_le_bytes());
    }
    o.extend_from_slice(&(crl.revoked.len() as u32).to_le_bytes());
    for fp in &crl.revoked {
        o.extend_from_slice(fp);
    }
    o.push(crl.sig_alg.as_u8());
    o.push(crl.signature.alg().as_u8());
    o.extend_from_slice(&(crl.signature.as_bytes().len() as u32).to_le_bytes());
    o.extend_from_slice(crl.signature.as_bytes());
    o
}

/// Decode a stored list. Structure only: the signature, and whether it is current,
/// are checked when it is installed. A wrong magic, truncated or trailing input is
/// refused. A list in the first format decodes with no `next_update`.
pub fn decode_crl(bytes: &[u8]) -> Result<RevocationList, TransportError> {
    let malformed = |s: &str| TransportError::Malformed(s.into());
    let (mut b, has_next_update) = if let Some(rest) = bytes.strip_prefix(CRL_MAGIC.as_slice()) {
        (rest, true)
    } else if let Some(rest) = bytes.strip_prefix(CRL_MAGIC_V1.as_slice()) {
        (rest, false)
    } else {
        return Err(malformed("not a revocation list file"));
    };
    let mut take = |n: usize| -> Result<&[u8], TransportError> {
        if b.len() < n {
            return Err(malformed("revocation list truncated"));
        }
        let (head, rest) = b.split_at(n);
        b = rest;
        Ok(head)
    };
    let u64_at = |s: &[u8]| u64::from_le_bytes(s.try_into().expect("8 bytes"));
    let version = u64_at(take(8)?);
    let issued_at = u64_at(take(8)?);
    let next_update = if has_next_update {
        Some(u64_at(take(8)?))
    } else {
        None
    };
    let n = u32::from_le_bytes(take(4)?.try_into().expect("4 bytes")) as usize;
    let mut revoked = BTreeSet::new();
    for _ in 0..n {
        revoked.insert(<[u8; 32]>::try_from(take(32)?).expect("32 bytes"));
    }
    let sig_alg = SigId::from_u8(take(1)?[0]).ok_or_else(|| malformed("unknown sig id"))?;
    let inner_alg = SigId::from_u8(take(1)?[0]).ok_or_else(|| malformed("unknown sig id"))?;
    if inner_alg != sig_alg {
        return Err(malformed("revocation list signature algorithm mismatch"));
    }
    let len = u32::from_le_bytes(take(4)?.try_into().expect("4 bytes")) as usize;
    let sig = take(len)?.to_vec();
    if !b.is_empty() {
        return Err(malformed("trailing bytes after revocation list"));
    }
    Ok(RevocationList {
        version,
        issued_at,
        next_update,
        revoked,
        sig_alg,
        signature: Signature::new(sig_alg, sig),
    })
}

/// Read the list at `path` and install it into `anchor`. Returns whether the anchor's
/// state changed. A missing, unreadable, unsigned, forged, older or stale list is an
/// error and leaves the installed state as it was.
pub fn reload_crl_file(
    anchor: &TrustAnchor,
    path: &Path,
    provider: &CryptoProvider,
) -> Result<bool, MtlsError> {
    reload_crl_file_at(anchor, path, provider, unix_now())
}

/// [`reload_crl_file`] at `now` (Unix seconds). (AMN-CRY-017)
pub fn reload_crl_file_at(
    anchor: &TrustAnchor,
    path: &Path,
    provider: &CryptoProvider,
    now: u64,
) -> Result<bool, MtlsError> {
    let bytes = std::fs::read(path).map_err(|e| {
        MtlsError::Transport(TransportError::Io(format!(
            "cannot read {}: {e}",
            path.display()
        )))
    })?;
    let crl = decode_crl(&bytes).map_err(MtlsError::Transport)?;
    anchor.install_crl_at(&crl, provider, now)
}

/// The system clock in Unix seconds (0 if it is before the epoch).
pub(crate) fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Poll `path` every `interval` and install any newer list into `anchor` (and so into
/// every clone of it). `on_event` hears each outcome that is not "unchanged": a newer
/// list installed (`Ok(true)`) or a refusal (`Err`), which a service logs. A file
/// that has not changed is not re-read, but while the list in force is stale every poll
/// reports [`MtlsError::CrlStale`], so the refusal keeps being logged until a newer list
/// arrives. The thread runs for the life of the process.
pub fn spawn_crl_reloader(
    anchor: TrustAnchor,
    path: PathBuf,
    interval: Duration,
    provider: CryptoProvider,
    on_event: impl Fn(Result<bool, MtlsError>) + Send + 'static,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut last_mtime = None;
        loop {
            std::thread::sleep(interval);
            let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
            if mtime.is_some() && mtime == last_mtime {
                if let Err(e) = anchor.check_crl_fresh(unix_now()) {
                    on_event(Err(e));
                }
                continue;
            }
            last_mtime = mtime;
            match reload_crl_file(&anchor, &path, &provider) {
                Ok(false) => {}
                outcome => on_event(outcome),
            }
        }
    })
}
