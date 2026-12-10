//! The established secure session. Holds the negotiated suite, the authenticated
//! peer identity and certificate facts, what the responder authorised the peer for,
//! and the (zeroizing) traffic secret. Bulk AEAD record protection is provided by the
//! [`crate::record`] module ([`crate::record::RecordSealer`] /
//! [`crate::record::RecordOpener`]); a completed session hands out a sealer/opener
//! pair via [`Session::records`]. [NFR-SEC-1]

use std::collections::BTreeSet;

use policy::Purpose;
use pqc_agility::{KemSuiteId, SecretArray};

use crate::identity::{IdentityCert, WorkloadIdentity};
use crate::posture::Posture;

/// HKDF salt of [`Session::channel_binding`].
const CHANNEL_BINDING_SALT: &[u8] = b"midgard-pqmtls-channel-binding-v3";

/// What the responder authorised the peer for: the effective clearance (the lower of
/// what its certificate grants and what it asked for), the declared purpose, and the
/// purposes its certificate binds. A resumption ticket carries exactly this, so a
/// resumed connection is re-authorised as the full handshake was. [MG-SEC-04]
/// [VLD-ANB-MIDGARD-0063]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Authorization {
    /// The clearance the peer was authorised at.
    pub clearance: Posture,
    /// The purpose the peer declared: one its certificate binds, if it binds any.
    pub purpose: Purpose,
    /// The purposes the peer's certificate binds; `None` for a certificate that binds
    /// none (version 2). Services use it to tell a certificate issued with attributes
    /// from one issued before them.
    pub purposes: Option<BTreeSet<Purpose>>,
}

/// The peer certificate facts a session keeps so resumption can re-check them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PeerCert {
    pub(crate) fingerprint: [u8; 32],
    pub(crate) not_after: u64,
}

/// A completed, mutually-authenticated session. `Debug` is derived (the traffic
/// secret redacts itself via `SecretArray`) so handshake results are usable with
/// `Result::unwrap`/`unwrap_err` in tests and callers.
#[derive(Debug)]
pub struct Session {
    peer: WorkloadIdentity,
    peer_cert: PeerCert,
    authorization: Option<Authorization>,
    /// The peer's full certificate, kept by the responder so a resumption ticket can
    /// carry it and resumption can re-verify it. [VLD-ANB-MIDGARD-0046]
    peer_certificate: Option<IdentityCert>,
    suite: KemSuiteId,
    traffic_secret: SecretArray<32>,
}

impl Session {
    pub(crate) fn new(
        peer: WorkloadIdentity,
        peer_cert: PeerCert,
        authorization: Option<Authorization>,
        suite: KemSuiteId,
        traffic: SecretArray<32>,
    ) -> Self {
        Self {
            peer,
            peer_cert,
            authorization,
            peer_certificate: None,
            suite,
            traffic_secret: traffic,
        }
    }

    /// Keep the peer's full certificate on the session (the responder does, so it can
    /// issue resumption tickets that re-verify it). [VLD-ANB-MIDGARD-0046]
    pub(crate) fn with_peer_certificate(mut self, cert: IdentityCert) -> Self {
        self.peer_certificate = Some(cert);
        self
    }

    /// The authenticated peer identity.
    pub fn peer(&self) -> &WorkloadIdentity {
        &self.peer
    }

    /// The fingerprint of the certificate the peer presented (its CRL identity).
    pub fn peer_fingerprint(&self) -> [u8; 32] {
        self.peer_cert.fingerprint
    }

    /// When the peer's certificate stops being valid (Unix seconds, exclusive).
    pub fn peer_not_after(&self) -> u64 {
        self.peer_cert.not_after
    }

    #[cfg_attr(not(feature = "backend-fips"), allow(dead_code))]
    pub(crate) fn peer_cert(&self) -> PeerCert {
        self.peer_cert
    }

    /// What the responder authorised the peer for. `Some` on the responder's session,
    /// `None` on the initiator's (the initiator authorises nothing).
    pub fn authorization(&self) -> Option<&Authorization> {
        self.authorization.as_ref()
    }

    /// The certificate the peer presented, as the responder verified it. `Some` on the
    /// responder's session, `None` on the initiator's.
    pub fn peer_certificate(&self) -> Option<&IdentityCert> {
        self.peer_certificate.as_ref()
    }

    /// The negotiated KEM suite.
    pub fn suite(&self) -> KemSuiteId {
        self.suite
    }

    /// The 32-byte traffic secret, for the record layer and ticket issuance inside
    /// this crate only. No public function returns traffic or resumption key bytes;
    /// a caller that needs to tie something to the session uses
    /// [`Session::channel_binding`]. [AMN-CRY-018]
    #[cfg_attr(not(feature = "backend-fips"), allow(dead_code))]
    pub(crate) fn traffic_secret(&self) -> &[u8; 32] {
        self.traffic_secret.expose()
    }

    /// The resumption master secret (RMS) for this session: a one-way derivation
    /// of the traffic secret. A future abbreviated handshake resumes from this
    /// pre-shared secret instead of re-running KEM + signatures. Compromising the
    /// RMS does not reveal the traffic secret (HKDF is one-way). It never leaves the
    /// crate: [`crate::resumption::issue_ticket`] seals it into the ticket and
    /// [`crate::resumption::ClientTicket::new`] keeps it on the initiator. [RT-25]
    /// [AMN-CRY-018]
    #[cfg_attr(not(feature = "backend-fips"), allow(dead_code))]
    pub(crate) fn resumption_secret(&self) -> SecretArray<32> {
        SecretArray::new(pqc_agility::hash::hkdf_sha256_32(
            b"midgard-pqmtls-resumption-master-v2",
            self.traffic_secret.expose(),
            b"resumption-master",
        ))
    }

    /// A public value both ends of the session compute alike and nobody else can: an
    /// HKDF output of the traffic secret under its own label, like a TLS exporter.
    /// It binds an application-level token or a log line to this session, and lets
    /// tests confirm both peers agree, without revealing any key: the traffic secret
    /// cannot be recovered from it. [AMN-CRY-018]
    pub fn channel_binding(&self) -> [u8; 32] {
        pqc_agility::hash::hkdf_sha256_32(
            CHANNEL_BINDING_SALT,
            self.traffic_secret.expose(),
            b"channel-binding",
        )
    }
}
