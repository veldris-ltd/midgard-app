//! Signed, non-replayable assignments: what the fleet manager tells one installation
//! to do. [RF-B-2]
//!
//! An [`Assignment`] names the fleet, the installation, the rollout it serves, a
//! sequence number, a [`Directive`] and a validity window. The fleet manager signs it
//! with the key of its mesh identity and sends its certificate along
//! ([`sign`]). The agent accepts it ([`verify`]) only if:
//!
//! - the certificate chains to the agent's own mesh trust anchor, is inside its window
//!   and is not revoked, and names the fleet manager the agent was configured to trust;
//! - the signature, over [`ASSIGNMENT_DS`] and the canonical body, holds under that
//!   certificate's key;
//! - it names this installation, and the current time is inside its window.
//!
//! Replay is the installer's check ([`crate::install::Installer`]): it acts on a
//! sequence number only if it is above the last one it acted on, and records the
//! number before it acts. A captured assignment is therefore worth nothing once its
//! installation has acted on it or on a later one, and nothing at all after it expires.

use pq_mtls::{decode_cert, encode_cert, verify_cert, IdentityCert, TrustAnchor};
use pqc_agility::{CryptoProvider, SigId, Signature, SigningKey};

use crate::agent::{MAX_INSTALL_ID, MAX_VERSION};
use crate::campaign::{plain_file_name, Directive, MAX_ARTEFACT};

/// The domain an assignment signature is made in; no other Midgard signature is.
pub const ASSIGNMENT_DS: &[u8] = b"midgard-fleet-assignment-v1";
/// The magic that opens a signed assignment.
const MAGIC: &[u8] = b"MGASSIGN1\n";
/// The longest fleet id an assignment may carry, in bytes.
const MAX_FLEET: usize = 64;
/// The largest signed assignment accepted, in bytes.
pub const MAX_SIGNED: usize = 64 << 10;
/// How far an assignment's issue time may be ahead of the agent's clock, in seconds.
pub const CLOCK_SKEW: u64 = 300;

/// One instruction to one installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assignment {
    /// The fleet that issued it.
    pub fleet: String,
    /// The installation it is for.
    pub install_id: String,
    /// The rollout it serves.
    pub rollout: u64,
    /// Its sequence number: strictly increasing per installation.
    pub seq: u64,
    /// What to do.
    pub directive: Directive,
    /// When it was issued (the manager's clock, Unix seconds).
    pub issued: u64,
    /// When it stops being valid (exclusive).
    pub expires: u64,
}

/// Why an assignment was refused. Nothing is acted on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssignmentError {
    /// It does not decode.
    Malformed(&'static str),
    /// The signer's certificate does not verify under the agent's mesh anchor, is
    /// outside its window or is revoked.
    UntrustedSigner(String),
    /// The signer is a mesh identity, but not the fleet manager the agent trusts.
    WrongSigner {
        /// Who signed.
        got: String,
    },
    /// The signature does not hold.
    BadSignature,
    /// It is for another installation.
    WrongInstallation {
        /// The installation it names.
        got: String,
    },
    /// It is for another fleet.
    WrongFleet {
        /// The fleet it names.
        got: String,
    },
    /// The current time is outside its window.
    OutsideWindow {
        /// When it was issued.
        issued: u64,
        /// When it expires.
        expires: u64,
        /// The agent's time.
        now: u64,
    },
}

impl std::fmt::Display for AssignmentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Malformed(m) => write!(f, "malformed assignment: {m}"),
            Self::UntrustedSigner(e) => write!(f, "the assignment's signer is not trusted: {e}"),
            Self::WrongSigner { got } => {
                write!(
                    f,
                    "the assignment is signed by {got}, not the fleet manager"
                )
            }
            Self::BadSignature => write!(f, "the assignment's signature does not verify"),
            Self::WrongInstallation { got } => {
                write!(f, "the assignment is for installation {got}")
            }
            Self::WrongFleet { got } => write!(f, "the assignment is for fleet {got}"),
            Self::OutsideWindow {
                issued,
                expires,
                now,
            } => write!(
                f,
                "the assignment is valid from {issued} to {expires}, and it is now {now}"
            ),
        }
    }
}
impl std::error::Error for AssignmentError {}

impl Assignment {
    /// The canonical body the signature covers (without the domain).
    pub fn body(&self) -> Vec<u8> {
        let mut o = Vec::new();
        put(&mut o, self.fleet.as_bytes());
        put(&mut o, self.install_id.as_bytes());
        o.extend_from_slice(&self.rollout.to_le_bytes());
        o.extend_from_slice(&self.seq.to_le_bytes());
        match &self.directive {
            Directive::Install {
                version,
                artefact,
                sha256,
            } => {
                o.push(0);
                put(&mut o, version.0.as_bytes());
                put(&mut o, artefact.as_bytes());
                o.extend_from_slice(sha256);
            }
            Directive::Revert { version } => {
                o.push(1);
                put(&mut o, version.0.as_bytes());
            }
        }
        o.extend_from_slice(&self.issued.to_le_bytes());
        o.extend_from_slice(&self.expires.to_le_bytes());
        o
    }

    fn decode_body(b: &[u8]) -> Result<Self, AssignmentError> {
        let mut r = Reader { b, p: 0 };
        let fleet = r.string(MAX_FLEET)?;
        let install_id = r.string(MAX_INSTALL_ID)?;
        let rollout = r.u64()?;
        let seq = r.u64()?;
        let directive = match r.u8()? {
            0 => {
                let version = bifrost_rollout::VersionId(r.string(MAX_VERSION)?);
                let artefact = r.string(MAX_ARTEFACT)?;
                if !plain_file_name(&artefact) {
                    return Err(AssignmentError::Malformed(
                        "the artefact is not a plain file name",
                    ));
                }
                let sha256 = r
                    .take(32)?
                    .try_into()
                    .map_err(|_| AssignmentError::Malformed("truncated"))?;
                Directive::Install {
                    version,
                    artefact,
                    sha256,
                }
            }
            1 => Directive::Revert {
                version: bifrost_rollout::VersionId(r.string(MAX_VERSION)?),
            },
            _ => return Err(AssignmentError::Malformed("unknown directive")),
        };
        let issued = r.u64()?;
        let expires = r.u64()?;
        r.finish()?;
        Ok(Self {
            fleet,
            install_id,
            rollout,
            seq,
            directive,
            issued,
            expires,
        })
    }
}

fn signed_message(body: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(ASSIGNMENT_DS.len() + body.len());
    m.extend_from_slice(ASSIGNMENT_DS);
    m.extend_from_slice(body);
    m
}

/// Sign `assignment` as the mesh identity `cert`, whose key is `key`: the bytes the
/// fleet manager sends.
pub fn sign(
    assignment: &Assignment,
    cert: &IdentityCert,
    key: &SigningKey,
    provider: &CryptoProvider,
) -> Result<Vec<u8>, String> {
    let body = assignment.body();
    let alg = cert.identity.sig_alg;
    let signature = provider
        .sig_for(alg)
        .and_then(|s| s.sign(key, &signed_message(&body)))
        .map_err(|e| format!("cannot sign the assignment: {e:?}"))?;
    let mut o = MAGIC.to_vec();
    put(&mut o, &body);
    put(&mut o, &encode_cert(cert));
    o.push(signature.alg().as_u8());
    put(&mut o, signature.as_bytes());
    Ok(o)
}

/// Accept a signed assignment for `install_id` in `fleet` from the fleet manager
/// `server`, under the mesh trust `anchor`, at `now`; see the module documentation for
/// every check. Fails closed.
pub fn verify(
    bytes: &[u8],
    anchor: &TrustAnchor,
    server: &str,
    fleet: &str,
    install_id: &str,
    provider: &CryptoProvider,
    now: u64,
) -> Result<Assignment, AssignmentError> {
    if bytes.len() > MAX_SIGNED {
        return Err(AssignmentError::Malformed("too large"));
    }
    let rest = bytes
        .strip_prefix(MAGIC)
        .ok_or(AssignmentError::Malformed("not a signed assignment"))?;
    let mut r = Reader { b: rest, p: 0 };
    let body = r.bytes()?.to_vec();
    let cert = decode_cert(r.bytes()?)
        .map_err(|_| AssignmentError::Malformed("the signer's certificate does not decode"))?;
    let alg = SigId::from_u8(r.u8()?).ok_or(AssignmentError::Malformed("unknown algorithm"))?;
    let signature = Signature::new(alg, r.bytes()?.to_vec());
    r.finish()?;

    verify_cert(&cert, anchor, provider, now)
        .map_err(|e| AssignmentError::UntrustedSigner(format!("{e:?}")))?;
    if cert.identity.id.0 != server {
        return Err(AssignmentError::WrongSigner {
            got: cert.identity.id.0.clone(),
        });
    }
    if alg != cert.identity.sig_alg {
        return Err(AssignmentError::BadSignature);
    }
    provider
        .sig_for(alg)
        .map_err(|_| AssignmentError::BadSignature)?
        .verify(
            &cert.identity.verifying_key,
            &signed_message(&body),
            &signature,
        )
        .map_err(|_| AssignmentError::BadSignature)?;

    // Only now, with its bytes authenticated, is the body parsed.
    let assignment = Assignment::decode_body(&body)?;
    if assignment.fleet != fleet {
        return Err(AssignmentError::WrongFleet {
            got: assignment.fleet,
        });
    }
    if assignment.install_id != install_id {
        return Err(AssignmentError::WrongInstallation {
            got: assignment.install_id,
        });
    }
    if now.saturating_add(CLOCK_SKEW) < assignment.issued || now >= assignment.expires {
        return Err(AssignmentError::OutsideWindow {
            issued: assignment.issued,
            expires: assignment.expires,
            now,
        });
    }
    Ok(assignment)
}

fn put(o: &mut Vec<u8>, b: &[u8]) {
    o.extend_from_slice(&(b.len() as u32).to_le_bytes());
    o.extend_from_slice(b);
}

struct Reader<'a> {
    b: &'a [u8],
    p: usize,
}
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], AssignmentError> {
        let e = self
            .p
            .checked_add(n)
            .filter(|&e| e <= self.b.len())
            .ok_or(AssignmentError::Malformed("truncated"))?;
        let s = &self.b[self.p..e];
        self.p = e;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, AssignmentError> {
        Ok(self.take(1)?[0])
    }
    fn u64(&mut self) -> Result<u64, AssignmentError> {
        let mut a = [0u8; 8];
        a.copy_from_slice(self.take(8)?);
        Ok(u64::from_le_bytes(a))
    }
    fn bytes(&mut self) -> Result<&'a [u8], AssignmentError> {
        let b = self.take(4)?;
        let n = u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize;
        self.take(n)
    }
    fn string(&mut self, max: usize) -> Result<String, AssignmentError> {
        let b = self.bytes()?;
        if b.is_empty() || b.len() > max {
            return Err(AssignmentError::Malformed("a field is empty or too long"));
        }
        let s = String::from_utf8(b.to_vec())
            .map_err(|_| AssignmentError::Malformed("a field is not UTF-8"))?;
        if s.chars().any(char::is_control) {
            return Err(AssignmentError::Malformed("a field has control characters"));
        }
        Ok(s)
    }
    fn finish(&self) -> Result<(), AssignmentError> {
        if self.p == self.b.len() {
            Ok(())
        } else {
            Err(AssignmentError::Malformed("trailing bytes"))
        }
    }
}
