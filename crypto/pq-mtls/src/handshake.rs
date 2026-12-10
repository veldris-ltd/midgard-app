//! The KEM-based mutual-authentication handshake, modelled as typed messages and
//! two step-driven state machines. Every message folds into a running transcript
//! hash; the identity signatures cover that transcript, so an on-path downgrade
//! or tamper breaks verification. The only path into an established [`Session`]
//! is one where every zero-trust check passed. [NFR-SEC-1] [AC-M-1] [AC-M-3]
//!
//! Protocol version 2 [MG-SEC-09] [MG-SEC-12]:
//! - the initiator names the service it means to reach and refuses any other, before
//!   it sends its key exchange [MG-SEC-01];
//! - certificates are checked against their validity window on every handshake
//!   [MG-SEC-02] and against the live revocation state [MG-SEC-03];
//! - the responder authorises a peer at the lower of the clearance its certificate
//!   grants and the posture it requests [MG-SEC-04]: the lower level and only the
//!   compartments in both, so a posture above the certificate yields the
//!   certificate's clearance, never more;
//! - a certificate that binds purposes (version 3) admits only a channel declared for
//!   one of them: the subject's purposes are the certificate's intersected with the
//!   declared one, and an empty intersection is refused before the policy is asked.
//!   A version 2 certificate binds none, and any purpose the policy allows is accepted
//!   [VLD-ANB-MIDGARD-0063];
//! - both sides require a hybrid (ML-KEM + X25519, X-Wing combined) suite unless a
//!   caller explicitly opts out [MG-SEC-12].
//!
//! Protocol version 3 [AMN-CRY-008] changes the transcript and the key schedule, not
//! the messages:
//! - the transcript ([`crate::transcript`]) is a sequence of framed items, each the
//!   exact wire encoding of a message or of its signed prefix, in which every list
//!   carries a count and every variable field a length, so it is injective;
//! - each signature covers its message's algorithm field, and both signatures and
//!   their algorithms are in the transcript before key confirmation;
//! - the finished MACs are keyed by their own HKDF outputs (not the traffic secret)
//!   and cover the transcript hash; the server's covers the client's.
//!
//! The specification, with the state machines and the encodings, is
//! `docs/security/PQ_MTLS_SPEC.md`.

use std::collections::BTreeSet;
use std::time::{SystemTime, UNIX_EPOCH};

use policy::{
    AccessRequest, Action, Clearance, PolicyDecisionPoint, Purpose, Resource, Subject, SubjectId,
};
use pqc_agility::hash::{ct_eq, hkdf_sha256_32, hmac_sha256};
use pqc_agility::{
    negotiate_kem, Capabilities, Ciphertext, CryptoProvider, KemPublicKey, KemSecretKey,
    KemSuiteId, Rng, SecretArray, SigId, Signature, SigningKey,
};

use crate::error::{AuthzError, MtlsError};
use crate::identity::{
    effective_clearance, verify_cert, IdentityCert, ServiceId, WorkloadIdentity,
};
use crate::posture::Posture;
use crate::session::{Authorization, PeerCert, Session};
use crate::transcript::{
    Transcript, L_CLIENT_FINISHED, L_CLIENT_HELLO, L_CLIENT_KEY_EXCHANGE, L_CLIENT_SIGNATURE,
    L_SERVER_HELLO, L_SERVER_SIGNATURE,
};
use crate::wire::{
    encode_cke_signed, encode_client_hello, encode_server_hello_signed, encode_signature,
};

/// The handshake protocol version this crate speaks. Version 2 carried certificate
/// terms, the X-Wing hybrid combiner and the hybrid requirement; version 3 keeps them
/// and adds the injective transcript and the key schedule above. A peer offering any
/// other version, version 2 included, is refused: an enclosure upgrades every service
/// together (docs/ops/UPGRADING.md), so there is no mixed-version window to serve and
/// no older version a pair of version 3 peers could be pushed down to. [MG-SEC-09]
/// [MG-SEC-12] [AMN-CRY-008]
pub const PROTOCOL_VERSION: u8 = 3;

/// Seconds since the Unix epoch by the system clock: the time certificates are
/// checked at unless a caller fixes it with `at_time`.
pub(crate) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The suites a side offers: all its post-quantum suites, or only the hybrid ones.
fn offered_suites(provider: &CryptoProvider, require_hybrid: bool) -> Vec<KemSuiteId> {
    provider
        .capabilities()
        .kem_suites
        .into_iter()
        .filter(|s| s.is_post_quantum() && (!require_hybrid || s.is_hybrid()))
        .collect()
}

// ---- Messages -------------------------------------------------------------

/// First flight: protocol version, client capabilities, declared purpose, and
/// requested posture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientHello {
    /// Handshake protocol version ([`PROTOCOL_VERSION`]).
    pub version: u8,
    /// Client nonce.
    pub nonce_c: [u8; 32],
    /// Offered capabilities.
    pub capabilities: Capabilities,
    /// Declared purpose of the connection.
    pub purpose: Purpose,
    /// Requested posture. The responder authorises at most what the client's
    /// certificate grants, whatever is asked for here. [MG-SEC-04]
    pub posture: Posture,
}

/// Server response: chosen suite, ephemeral KEM key, cert, transcript signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerHello {
    /// Server nonce.
    pub nonce_s: [u8; 32],
    /// Negotiated suite.
    pub suite: KemSuiteId,
    /// Ephemeral KEM public key.
    pub kem_pk: KemPublicKey,
    /// Server certificate.
    pub cert: IdentityCert,
    /// Algorithm of `sig_r`.
    pub sig_alg: SigId,
    /// Server signature over the transcript so far.
    pub sig_r: Signature,
}

/// Client key exchange: encapsulation, cert, transcript signature, key confirm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientKeyExchange {
    /// KEM ciphertext.
    pub ct: Ciphertext,
    /// Client certificate (mandatory for mutual auth; `None` is rejected).
    pub cert: Option<IdentityCert>,
    /// Algorithm of `sig_i`.
    pub sig_alg: SigId,
    /// Client signature over the transcript so far.
    pub sig_i: Signature,
    /// Client key-confirmation MAC.
    pub finished_i: [u8; 32],
}

/// Final flight: server key-confirmation MAC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finished {
    /// Server key-confirmation MAC.
    pub finished_r: [u8; 32],
}

/// A tagged handshake message, for transport over a [`crate::channel::Channel`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandshakeMessage {
    /// `ClientHello`.
    ClientHello(ClientHello),
    /// `ServerHello`.
    ServerHello(ServerHello),
    /// `ClientKeyExchange`.
    ClientKeyExchange(ClientKeyExchange),
    /// `Finished`.
    Finished(Finished),
}

// ---- Transcript and key schedule (version 3) ------------------------------

/// Signature contexts: what each side signs is its label followed by the transcript
/// hash through its own message's signed prefix.
const SERVER_AUTH: &[u8] = b"midgard-pqmtls-v3 server-auth";
const CLIENT_AUTH: &[u8] = b"midgard-pqmtls-v3 client-auth";

/// HKDF info labels of the three secrets drawn from the KEM shared secret.
const TRAFFIC_INFO: &[u8] = b"midgard-pqmtls-traffic-v3";
const CLIENT_FINISHED_INFO: &[u8] = b"midgard-pqmtls-client-finished-v3";
const SERVER_FINISHED_INFO: &[u8] = b"midgard-pqmtls-server-finished-v3";

fn sign_context(label: &[u8], td: &[u8; 32]) -> Vec<u8> {
    let mut v = Vec::with_capacity(label.len() + 32);
    v.extend_from_slice(label);
    v.extend_from_slice(td);
    v
}

/// The secrets of a completed key exchange: the traffic secret and the two finished
/// keys, each HKDF-SHA256 with the transcript hash through the client's signature as
/// the salt and the KEM shared secret as the input keying material, under its own
/// label. The finished keys are never the traffic secret. [AMN-CRY-008]
struct KeySchedule {
    traffic: SecretArray<32>,
    client_finished: SecretArray<32>,
    server_finished: SecretArray<32>,
}

impl KeySchedule {
    fn derive(ss: &[u8], td_auth: &[u8; 32]) -> Self {
        let k = |info: &[u8]| SecretArray::new(hkdf_sha256_32(td_auth, ss, info));
        Self {
            traffic: k(TRAFFIC_INFO),
            client_finished: k(CLIENT_FINISHED_INFO),
            server_finished: k(SERVER_FINISHED_INFO),
        }
    }

    /// The client's finished MAC: over the transcript hash through its signature.
    fn client_mac(&self, td_auth: &[u8; 32]) -> [u8; 32] {
        hmac_sha256(self.client_finished.expose(), td_auth)
    }

    /// The server's finished MAC: over the transcript hash through the client's
    /// finished MAC.
    fn server_mac(&self, td_fin: &[u8; 32]) -> [u8; 32] {
        hmac_sha256(self.server_finished.expose(), td_fin)
    }
}

/// Authorise `peer` to open a channel to `resource` for `purpose`, at `posture` (the
/// effective clearance already computed from its certificate). `certified` is the set
/// of purposes the peer's certificate binds, if it binds any: the subject's purposes
/// are those intersected with the declared one, so a purpose outside the certificate
/// is refused whatever the policy says. [MG-SEC-04] [VLD-ANB-MIDGARD-0063]
pub(crate) fn authorize(
    pdp: &dyn PolicyDecisionPoint,
    peer: &WorkloadIdentity,
    purpose: &Purpose,
    certified: Option<&BTreeSet<Purpose>>,
    posture: &Posture,
    resource: &Resource,
) -> Result<(), MtlsError> {
    let purposes: BTreeSet<Purpose> = match certified {
        Some(bound) => bound.iter().filter(|p| *p == purpose).cloned().collect(),
        None => [purpose.clone()].into_iter().collect(),
    };
    if purposes.is_empty() {
        return Err(MtlsError::Authz(AuthzError::PurposeNotCertified));
    }
    let subject = Subject {
        id: SubjectId(peer.id.0.clone()),
        roles: peer.roles.clone(),
        clearance: Clearance {
            level: posture.level,
            compartments: posture.compartments.clone(),
        },
        purposes,
    };
    let req = AccessRequest {
        subject: &subject,
        resource,
        action: Action("OpenChannel".into()),
        purpose: purpose.clone(),
    };
    if pdp.decide(&req).is_permit() {
        Ok(())
    } else {
        Err(MtlsError::Authz(AuthzError::Denied))
    }
}

// ---- Initiator (client) ---------------------------------------------------

/// The connecting side of the handshake.
pub struct Initiator<'a> {
    provider: &'a CryptoProvider,
    cert: IdentityCert,
    signing_key: &'a SigningKey,
    trust_anchor: crate::identity::TrustAnchor,
    expected_peer: ServiceId,
    purpose: Purpose,
    posture: Posture,
    rng: &'a mut dyn Rng,
    require_hybrid: bool,
    now: Option<u64>,
    transcript: Transcript,
    keys: Option<KeySchedule>,
    peer: Option<(WorkloadIdentity, PeerCert)>,
    suite: Option<KemSuiteId>,
}

impl<'a> Initiator<'a> {
    /// Build an initiator that will only complete a handshake with `expected_peer`:
    /// a responder holding a valid certificate for any other service is refused before
    /// the initiator sends its key exchange. [MG-SEC-01]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        provider: &'a CryptoProvider,
        cert: IdentityCert,
        signing_key: &'a SigningKey,
        trust_anchor: crate::identity::TrustAnchor,
        expected_peer: ServiceId,
        purpose: Purpose,
        posture: Posture,
        rng: &'a mut dyn Rng,
    ) -> Self {
        Self {
            provider,
            cert,
            signing_key,
            trust_anchor,
            expected_peer,
            purpose,
            posture,
            rng,
            require_hybrid: true,
            now: None,
            transcript: Transcript::new(),
            keys: None,
            peer: None,
            suite: None,
        }
    }

    /// Accept a pure ML-KEM suite as well as the hybrid ones. Hybrid is required by
    /// default; only interop tests and explicitly configured deployments turn it off.
    /// [MG-SEC-12]
    pub fn allow_non_hybrid(mut self) -> Self {
        self.require_hybrid = false;
        self
    }

    /// Check certificates at `now` (Unix seconds) instead of the system clock.
    pub fn at_time(mut self, now: u64) -> Self {
        self.now = Some(now);
        self
    }

    /// Produce the first flight.
    pub fn start(&mut self) -> ClientHello {
        let mut nonce_c = [0u8; 32];
        self.rng.fill(&mut nonce_c);
        let mut capabilities = self.provider.capabilities();
        capabilities.kem_suites = offered_suites(self.provider, self.require_hybrid);
        let m = ClientHello {
            version: PROTOCOL_VERSION,
            nonce_c,
            capabilities,
            purpose: self.purpose.clone(),
            posture: self.posture.clone(),
        };
        self.transcript
            .absorb(L_CLIENT_HELLO, &encode_client_hello(&m));
        m
    }

    /// Process the server hello and produce the client key exchange.
    pub fn on_server_hello(&mut self, sh: ServerHello) -> Result<ClientKeyExchange, MtlsError> {
        let now = self.now.unwrap_or_else(unix_now);
        verify_cert(&sh.cert, &self.trust_anchor, self.provider, now)?;
        // A valid mesh certificate is not enough: it must be the service we meant to
        // call. Checked before anything else is sent. [MG-SEC-01]
        if sh.cert.identity.id != self.expected_peer {
            return Err(MtlsError::PeerIdentityMismatch {
                expected: self.expected_peer.0.clone(),
                got: sh.cert.identity.id.0.clone(),
            });
        }
        // The signature algorithm is the certificate's, and is covered by the
        // signature it names. [AMN-CRY-008]
        if sh.sig_alg != sh.cert.identity.sig_alg || sh.sig_r.alg() != sh.sig_alg {
            return Err(MtlsError::PeerSignatureInvalid);
        }
        self.transcript.absorb(
            L_SERVER_HELLO,
            &encode_server_hello_signed(&sh.nonce_s, sh.suite, &sh.kem_pk, &sh.cert, sh.sig_alg),
        );
        let td = self.transcript.hash();
        let scheme = self
            .provider
            .sig_for(sh.sig_alg)
            .map_err(|_| MtlsError::PeerSignatureInvalid)?;
        scheme
            .verify(
                &sh.cert.identity.verifying_key,
                &sign_context(SERVER_AUTH, &td),
                &sh.sig_r,
            )
            .map_err(|_| MtlsError::PeerSignatureInvalid)?;
        self.transcript
            .absorb(L_SERVER_SIGNATURE, &encode_signature(&sh.sig_r));

        if !offered_suites(self.provider, self.require_hybrid).contains(&sh.suite)
            || !sh.suite.is_post_quantum()
        {
            return Err(if self.require_hybrid && !sh.suite.is_hybrid() {
                MtlsError::HybridRequired
            } else {
                MtlsError::DowngradeDetected
            });
        }

        let kem = self
            .provider
            .kem_for(sh.suite)
            .map_err(|_| MtlsError::BackendUnavailable)?;
        let (ct, ss) = kem
            .encapsulate(&sh.kem_pk, &mut *self.rng)
            .map_err(MtlsError::Crypto)?;

        let sig_alg = self.cert.identity.sig_alg;
        self.transcript.absorb(
            L_CLIENT_KEY_EXCHANGE,
            &encode_cke_signed(&ct, Some(&self.cert), sig_alg),
        );
        let td2 = self.transcript.hash();

        let my_scheme = self
            .provider
            .sig_for(sig_alg)
            .map_err(|_| MtlsError::BackendUnavailable)?;
        let sig_i = my_scheme
            .sign(self.signing_key, &sign_context(CLIENT_AUTH, &td2))
            .map_err(MtlsError::Crypto)?;
        self.transcript
            .absorb(L_CLIENT_SIGNATURE, &encode_signature(&sig_i));
        let td_auth = self.transcript.hash();

        let keys = KeySchedule::derive(ss.expose(), &td_auth);
        let finished_i = keys.client_mac(&td_auth);
        self.transcript.absorb(L_CLIENT_FINISHED, &finished_i);

        self.keys = Some(keys);
        self.peer = Some((
            sh.cert.identity.clone(),
            PeerCert {
                fingerprint: sh.cert.fingerprint(),
                not_after: sh.cert.terms.not_after,
            },
        ));
        self.suite = Some(sh.suite);

        Ok(ClientKeyExchange {
            ct,
            cert: Some(self.cert.clone()),
            sig_alg,
            sig_i,
            finished_i,
        })
    }

    /// Process the final flight and produce the session.
    pub fn on_finished(&mut self, fin: Finished) -> Result<Session, MtlsError> {
        let keys = self
            .keys
            .take()
            .ok_or_else(|| MtlsError::Protocol("no traffic secret".into()))?;
        let expected = keys.server_mac(&self.transcript.hash());
        if !ct_eq(&expected, &fin.finished_r) {
            return Err(MtlsError::KeyConfirmationFailed);
        }
        let (peer, peer_cert) = self
            .peer
            .take()
            .ok_or_else(|| MtlsError::Protocol("no peer".into()))?;
        let suite = self
            .suite
            .ok_or_else(|| MtlsError::Protocol("no suite".into()))?;
        Ok(Session::new(peer, peer_cert, None, suite, keys.traffic))
    }
}

// ---- Responder (server) ---------------------------------------------------

/// The accepting side of the handshake.
pub struct Responder<'a> {
    provider: &'a CryptoProvider,
    cert: IdentityCert,
    signing_key: &'a SigningKey,
    trust_anchor: crate::identity::TrustAnchor,
    pdp: &'a dyn PolicyDecisionPoint,
    channel_resource: Resource,
    rng: &'a mut dyn Rng,
    require_hybrid: bool,
    now: Option<u64>,
    transcript: Transcript,
    kem_sk: Option<KemSecretKey>,
    suite: Option<KemSuiteId>,
    client_purpose: Option<Purpose>,
    client_posture: Option<Posture>,
}

impl<'a> Responder<'a> {
    /// Build a responder.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        provider: &'a CryptoProvider,
        cert: IdentityCert,
        signing_key: &'a SigningKey,
        trust_anchor: crate::identity::TrustAnchor,
        pdp: &'a dyn PolicyDecisionPoint,
        channel_resource: Resource,
        rng: &'a mut dyn Rng,
    ) -> Self {
        Self {
            provider,
            cert,
            signing_key,
            trust_anchor,
            pdp,
            channel_resource,
            rng,
            require_hybrid: true,
            now: None,
            transcript: Transcript::new(),
            kem_sk: None,
            suite: None,
            client_purpose: None,
            client_posture: None,
        }
    }

    /// Accept a pure ML-KEM suite as well as the hybrid ones (see
    /// [`Initiator::allow_non_hybrid`]). [MG-SEC-12]
    pub fn allow_non_hybrid(mut self) -> Self {
        self.require_hybrid = false;
        self
    }

    /// Check certificates at `now` (Unix seconds) instead of the system clock.
    pub fn at_time(mut self, now: u64) -> Self {
        self.now = Some(now);
        self
    }

    /// Process the client hello and produce the server hello.
    pub fn on_client_hello(&mut self, ch: ClientHello) -> Result<ServerHello, MtlsError> {
        if ch.version != PROTOCOL_VERSION {
            return Err(MtlsError::UnsupportedVersion(ch.version));
        }
        self.transcript
            .absorb(L_CLIENT_HELLO, &encode_client_hello(&ch));
        let local = offered_suites(self.provider, self.require_hybrid);
        let suite = negotiate_kem(&local, &ch.capabilities.kem_suites).map_err(|e| {
            let offered = &ch.capabilities.kem_suites;
            if self.require_hybrid && !offered.is_empty() && !offered.iter().any(|s| s.is_hybrid())
            {
                MtlsError::HybridRequired
            } else {
                MtlsError::Negotiation(e)
            }
        })?;
        let kem = self
            .provider
            .kem_for(suite)
            .map_err(|_| MtlsError::BackendUnavailable)?;
        let (kem_pk, kem_sk) = kem.keypair(&mut *self.rng).map_err(MtlsError::Crypto)?;
        let mut nonce_s = [0u8; 32];
        self.rng.fill(&mut nonce_s);

        let sig_alg = self.cert.identity.sig_alg;
        self.transcript.absorb(
            L_SERVER_HELLO,
            &encode_server_hello_signed(&nonce_s, suite, &kem_pk, &self.cert, sig_alg),
        );
        let td = self.transcript.hash();
        let my_scheme = self
            .provider
            .sig_for(sig_alg)
            .map_err(|_| MtlsError::BackendUnavailable)?;
        let sig_r = my_scheme
            .sign(self.signing_key, &sign_context(SERVER_AUTH, &td))
            .map_err(MtlsError::Crypto)?;
        self.transcript
            .absorb(L_SERVER_SIGNATURE, &encode_signature(&sig_r));

        self.kem_sk = Some(kem_sk);
        self.suite = Some(suite);
        self.client_purpose = Some(ch.purpose);
        self.client_posture = Some(ch.posture);

        Ok(ServerHello {
            nonce_s,
            suite,
            kem_pk,
            cert: self.cert.clone(),
            sig_alg,
            sig_r,
        })
    }

    /// Process the client key exchange, authorize, and produce the final flight
    /// plus the established session.
    pub fn on_client_key_exchange(
        &mut self,
        cke: ClientKeyExchange,
    ) -> Result<(Finished, Session), MtlsError> {
        let cert = cke.cert.clone().ok_or(MtlsError::MissingPeerCredential)?;
        let now = self.now.unwrap_or_else(unix_now);
        verify_cert(&cert, &self.trust_anchor, self.provider, now)?;

        if cke.sig_alg != cert.identity.sig_alg || cke.sig_i.alg() != cke.sig_alg {
            return Err(MtlsError::PeerSignatureInvalid);
        }
        self.transcript.absorb(
            L_CLIENT_KEY_EXCHANGE,
            &encode_cke_signed(&cke.ct, Some(&cert), cke.sig_alg),
        );
        let td2 = self.transcript.hash();
        let scheme = self
            .provider
            .sig_for(cke.sig_alg)
            .map_err(|_| MtlsError::PeerSignatureInvalid)?;
        scheme
            .verify(
                &cert.identity.verifying_key,
                &sign_context(CLIENT_AUTH, &td2),
                &cke.sig_i,
            )
            .map_err(|_| MtlsError::PeerSignatureInvalid)?;
        self.transcript
            .absorb(L_CLIENT_SIGNATURE, &encode_signature(&cke.sig_i));
        let td_auth = self.transcript.hash();

        let suite = self
            .suite
            .ok_or_else(|| MtlsError::Protocol("no suite".into()))?;
        let kem_sk = self
            .kem_sk
            .take()
            .ok_or_else(|| MtlsError::Protocol("no kem secret".into()))?;
        let kem = self
            .provider
            .kem_for(suite)
            .map_err(|_| MtlsError::BackendUnavailable)?;
        let ss = kem
            .decapsulate(&kem_sk, &cke.ct)
            .map_err(MtlsError::Crypto)?;
        let keys = KeySchedule::derive(ss.expose(), &td_auth);

        if !ct_eq(&keys.client_mac(&td_auth), &cke.finished_i) {
            return Err(MtlsError::KeyConfirmationFailed);
        }
        self.transcript.absorb(L_CLIENT_FINISHED, &cke.finished_i);

        let purpose = self
            .client_purpose
            .clone()
            .ok_or_else(|| MtlsError::Protocol("no purpose".into()))?;
        let requested = self
            .client_posture
            .clone()
            .ok_or_else(|| MtlsError::Protocol("no posture".into()))?;
        // The peer is authorised at what its certificate grants, capped by what it
        // asked for — never at a level it merely claims. [MG-SEC-04]
        let clearance = effective_clearance(&cert.terms.clearance, &requested);
        // And for a purpose its certificate binds, if it binds any.
        // [VLD-ANB-MIDGARD-0063]
        authorize(
            self.pdp,
            &cert.identity,
            &purpose,
            cert.terms.purposes.as_ref(),
            &clearance,
            &self.channel_resource,
        )?;

        let finished_r = keys.server_mac(&self.transcript.hash());
        let peer_cert = PeerCert {
            fingerprint: cert.fingerprint(),
            not_after: cert.terms.not_after,
        };
        let session = Session::new(
            cert.identity.clone(),
            peer_cert,
            Some(Authorization {
                clearance,
                purpose,
                purposes: cert.terms.purposes.clone(),
            }),
            suite,
            keys.traffic,
        )
        .with_peer_certificate(cert);
        Ok((Finished { finished_r }, session))
    }
}

/// Drive a full handshake between two parties in-process (the loopback driver).
/// Returns `(client_session, server_session)`.
pub fn mutual_handshake(
    init: &mut Initiator,
    resp: &mut Responder,
) -> Result<(Session, Session), MtlsError> {
    let ch = init.start();
    let sh = resp.on_client_hello(ch)?;
    let cke = init.on_server_hello(sh)?;
    let (fin, resp_session) = resp.on_client_key_exchange(cke)?;
    let init_session = init.on_finished(fin)?;
    Ok((init_session, resp_session))
}

/// The version 3 schedule over fixed inputs, for the golden vectors in
/// `src/vectors.rs`. [AMN-CRY-047]
#[cfg(test)]
pub(crate) mod vectors {
    use super::*;

    pub(crate) fn schedule(
        ch: &ClientHello,
        sh: &ServerHello,
        cke: &ClientKeyExchange,
        ss: &[u8; 32],
    ) -> Vec<(&'static str, Vec<u8>)> {
        let mut t = Transcript::new();
        t.absorb(L_CLIENT_HELLO, &encode_client_hello(ch));
        t.absorb(
            L_SERVER_HELLO,
            &encode_server_hello_signed(&sh.nonce_s, sh.suite, &sh.kem_pk, &sh.cert, sh.sig_alg),
        );
        let td_sh = t.hash();
        t.absorb(L_SERVER_SIGNATURE, &encode_signature(&sh.sig_r));
        t.absorb(
            L_CLIENT_KEY_EXCHANGE,
            &encode_cke_signed(&cke.ct, cke.cert.as_ref(), cke.sig_alg),
        );
        let td_cke = t.hash();
        t.absorb(L_CLIENT_SIGNATURE, &encode_signature(&cke.sig_i));
        let td_auth = t.hash();
        let keys = KeySchedule::derive(ss, &td_auth);
        let finished_i = keys.client_mac(&td_auth);
        t.absorb(L_CLIENT_FINISHED, &finished_i);
        let td_fin = t.hash();
        let finished_r = keys.server_mac(&td_fin);
        vec![
            ("server_signs", sign_context(SERVER_AUTH, &td_sh)),
            ("client_signs", sign_context(CLIENT_AUTH, &td_cke)),
            ("transcript_hash_auth", td_auth.to_vec()),
            ("traffic_secret", keys.traffic.expose().to_vec()),
            (
                "client_finished_key",
                keys.client_finished.expose().to_vec(),
            ),
            (
                "server_finished_key",
                keys.server_finished.expose().to_vec(),
            ),
            ("finished_i", finished_i.to_vec()),
            ("transcript_hash_fin", td_fin.to_vec()),
            ("finished_r", finished_r.to_vec()),
        ]
    }
}
