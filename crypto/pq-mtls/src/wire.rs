//! Byte framing for the handshake: a compact, canonical, length-prefixed binary
//! encoding of every [`HandshakeMessage`], a [`TcpChannel`] that carries frames
//! over a real socket, and step drivers that run each side of the handshake over
//! any [`Channel`]. No serde — hand-rolled to keep the dependency surface minimal
//! (the sovereign/air-gap posture). Decoding fails closed on any malformed input.

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::TcpStream;

use policy::{Compartment, Purpose, Role};
use pqc_agility::{
    Capabilities, Ciphertext, KemPublicKey, KemSuiteId, SigId, Signature, VerifyingKey,
};

use crate::channel::Channel;
use crate::error::{MtlsError, TransportError};
use crate::handshake::{
    ClientHello, ClientKeyExchange, Finished, HandshakeMessage, Initiator, Responder, ServerHello,
};
use crate::identity::{CertTerms, IdentityCert, ServiceId, TrustAnchor, WorkloadIdentity};
use crate::posture::Posture;
use crate::session::Session;
use policy::ClassificationLevel;

/// Upper bound on a handshake or resumption frame — everything a peer can send before
/// it is authenticated. The largest flight (a ServerHello with an ML-DSA-87 or
/// SLH-DSA certificate and an ML-KEM-1024 key) is under 20 KiB. [MG-SEC-13]
pub const MAX_HANDSHAKE_FRAME: usize = 64 << 10;

/// Upper bound on a post-handshake record frame.
pub const MAX_RECORD_FRAME: usize = 1 << 20;

// ---- encoding primitives --------------------------------------------------

fn put_u32(o: &mut Vec<u8>, v: u32) {
    o.extend_from_slice(&v.to_le_bytes());
}
fn put_bytes(o: &mut Vec<u8>, b: &[u8]) {
    put_u32(o, b.len() as u32);
    o.extend_from_slice(b);
}
fn put_str(o: &mut Vec<u8>, s: &str) {
    put_bytes(o, s.as_bytes());
}

/// A cursor over a frame body; every read is bounds-checked and fails closed.
struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(b: &'a [u8]) -> Self {
        Self { b, pos: 0 }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], TransportError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| TransportError::Malformed("length overflow".into()))?;
        if end > self.b.len() {
            return Err(TransportError::Malformed("unexpected end of frame".into()));
        }
        let s = &self.b[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, TransportError> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, TransportError> {
        let s = self.take(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn bytes(&mut self) -> Result<Vec<u8>, TransportError> {
        let n = self.u32()? as usize;
        Ok(self.take(n)?.to_vec())
    }
    fn u64(&mut self) -> Result<u64, TransportError> {
        let s = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(s);
        Ok(u64::from_le_bytes(a))
    }
    fn arr32(&mut self) -> Result<[u8; 32], TransportError> {
        let s = self.take(32)?;
        let mut a = [0u8; 32];
        a.copy_from_slice(s);
        Ok(a)
    }
    /// A count read from the wire, refused if the frame cannot possibly hold that many
    /// items of at least `min_item` bytes — so a hostile count never sizes an
    /// allocation. [MG-SEC-13]
    fn count(&mut self, min_item: usize) -> Result<usize, TransportError> {
        let n = self.u32()? as usize;
        let left = self.b.len() - self.pos;
        if n.saturating_mul(min_item.max(1)) > left {
            return Err(TransportError::Malformed("count exceeds frame".into()));
        }
        Ok(n)
    }
    fn string(&mut self) -> Result<String, TransportError> {
        let b = self.bytes()?;
        String::from_utf8(b).map_err(|_| TransportError::Malformed("invalid utf-8".into()))
    }
    fn finish(self) -> Result<(), TransportError> {
        if self.pos == self.b.len() {
            Ok(())
        } else {
            Err(TransportError::Malformed("trailing bytes".into()))
        }
    }
}

fn dec_sig_id(r: &mut Reader) -> Result<SigId, TransportError> {
    SigId::from_u8(r.u8()?).ok_or_else(|| TransportError::Malformed("unknown sig id".into()))
}
fn dec_suite(r: &mut Reader) -> Result<KemSuiteId, TransportError> {
    KemSuiteId::from_u8(r.u8()?)
        .ok_or_else(|| TransportError::Malformed("unknown kem suite".into()))
}

// ---- type codecs ----------------------------------------------------------

fn enc_sig(o: &mut Vec<u8>, s: &Signature) {
    o.push(s.alg().as_u8());
    put_bytes(o, s.as_bytes());
}
fn dec_sig(r: &mut Reader) -> Result<Signature, TransportError> {
    let alg = dec_sig_id(r)?;
    Ok(Signature::new(alg, r.bytes()?))
}

fn enc_vk(o: &mut Vec<u8>, vk: &VerifyingKey) {
    o.push(vk.alg().as_u8());
    put_bytes(o, vk.as_bytes());
}
fn dec_vk(r: &mut Reader) -> Result<VerifyingKey, TransportError> {
    let alg = dec_sig_id(r)?;
    Ok(VerifyingKey::new(alg, r.bytes()?))
}

fn enc_kem_pk(o: &mut Vec<u8>, pk: &KemPublicKey) {
    o.push(pk.suite().as_u8());
    put_bytes(o, pk.as_bytes());
}
fn dec_kem_pk(r: &mut Reader) -> Result<KemPublicKey, TransportError> {
    let suite = dec_suite(r)?;
    Ok(KemPublicKey::new(suite, r.bytes()?))
}

fn enc_ct(o: &mut Vec<u8>, ct: &Ciphertext) {
    o.push(ct.suite().as_u8());
    put_bytes(o, ct.as_bytes());
}
fn dec_ct(r: &mut Reader) -> Result<Ciphertext, TransportError> {
    let suite = dec_suite(r)?;
    Ok(Ciphertext::new(suite, r.bytes()?))
}

fn enc_identity(o: &mut Vec<u8>, id: &WorkloadIdentity) {
    put_str(o, &id.id.0);
    put_u32(o, id.roles.len() as u32);
    for r in &id.roles {
        put_str(o, &r.0);
    }
    o.push(id.sig_alg.as_u8());
    enc_vk(o, &id.verifying_key);
}
/// Decode a counted set of strings, refusing a non-canonical encoding: the members
/// must arrive in strictly increasing order, as [`BTreeSet`] iteration writes them, so
/// a duplicate or reordered list is refused and every set has exactly one encoding.
/// [AMN-CRY-008]
fn dec_string_set<T: Ord>(
    r: &mut Reader,
    wrap: impl Fn(String) -> T,
) -> Result<BTreeSet<T>, TransportError> {
    let n = r.count(4)?;
    let mut out = BTreeSet::new();
    let mut prev: Option<String> = None;
    for _ in 0..n {
        let s = r.string()?;
        if prev.as_ref().is_some_and(|p| *p >= s) {
            return Err(TransportError::Malformed(
                "set members not in canonical order".into(),
            ));
        }
        prev = Some(s.clone());
        out.insert(wrap(s));
    }
    Ok(out)
}

fn dec_identity(r: &mut Reader) -> Result<WorkloadIdentity, TransportError> {
    let id = ServiceId(r.string()?);
    let roles = dec_string_set(r, Role)?;
    let sig_alg = dec_sig_id(r)?;
    let verifying_key = dec_vk(r)?;
    Ok(WorkloadIdentity {
        id,
        roles,
        sig_alg,
        verifying_key,
    })
}

fn enc_cert(o: &mut Vec<u8>, c: &IdentityCert) {
    enc_identity(o, &c.identity);
    o.extend_from_slice(&c.terms.serial.to_le_bytes());
    o.extend_from_slice(&c.terms.not_before.to_le_bytes());
    o.extend_from_slice(&c.terms.not_after.to_le_bytes());
    enc_posture(o, &c.terms.clearance);
    o.push(c.ca_sig_alg.as_u8());
    enc_sig(o, &c.ca_signature);
}
fn dec_cert(r: &mut Reader) -> Result<IdentityCert, TransportError> {
    let identity = dec_identity(r)?;
    let serial = r.u64()?;
    let not_before = r.u64()?;
    let not_after = r.u64()?;
    let clearance = dec_posture(r)?;
    let ca_sig_alg = dec_sig_id(r)?;
    let ca_signature = dec_sig(r)?;
    Ok(IdentityCert {
        identity,
        terms: CertTerms {
            serial,
            not_before,
            not_after,
            clearance,
            purposes: None,
        },
        ca_sig_alg,
        ca_signature,
    })
}

/// The purposes a version 3 certificate binds, written after the version 2 encoding.
/// [VLD-ANB-MIDGARD-0063]
fn enc_purposes(o: &mut Vec<u8>, purposes: &BTreeSet<Purpose>) {
    put_u32(o, purposes.len() as u32);
    for p in purposes {
        put_str(o, &p.0);
    }
}
fn dec_purposes(r: &mut Reader) -> Result<BTreeSet<Purpose>, TransportError> {
    dec_string_set(r, Purpose)
}

/// A certificate of either version: the version 2 encoding, then the purposes if it
/// binds any. Whether they follow is said by the caller's framing (the file magic, the
/// message tag or the certificate presence byte), never guessed from what remains.
fn enc_cert_any(o: &mut Vec<u8>, c: &IdentityCert) {
    enc_cert(o, c);
    if let Some(p) = &c.terms.purposes {
        enc_purposes(o, p);
    }
}
fn dec_cert_v3(r: &mut Reader) -> Result<IdentityCert, TransportError> {
    let mut cert = dec_cert(r)?;
    cert.terms.purposes = Some(dec_purposes(r)?);
    Ok(cert)
}

// ---- identity files -------------------------------------------------------

/// File magic of a stored [`IdentityCert`]. Version 2 carries the certificate terms
/// (serial, validity, clearance); version-1 files are refused and must be reissued.
/// A certificate that binds purposes is written under [`CERT3_MAGIC`] instead.
/// [MG-SEC-02] [MG-SEC-04]
pub const CERT_MAGIC: &[u8; 7] = b"MGCERT2";
/// File magic of a stored version 3 [`IdentityCert`]: version 2 plus the purposes the
/// holder may declare. A release before version 3 refuses these files; a certificate
/// without purposes is still written as version 2. [VLD-ANB-MIDGARD-0063]
pub const CERT3_MAGIC: &[u8; 7] = b"MGCERT3";
/// File magic of a stored [`TrustAnchor`]. Version 2 is the CA key alone: revocations
/// travel separately in a CA-signed list ([`crate::revocation`]), never unsigned
/// beside the key as version 1 carried them. [MG-SEC-03]
pub const ANCHOR_MAGIC: &[u8; 9] = b"MGANCHOR2";

/// Encode a workload certificate for storage: the magic, then the same canonical
/// encoding the handshake carries, so a service loads exactly what it will present.
/// [NFR-SEC-1]
pub fn encode_cert(cert: &IdentityCert) -> Vec<u8> {
    let magic = if cert.terms.purposes.is_some() {
        CERT3_MAGIC
    } else {
        CERT_MAGIC
    };
    let mut o = magic.to_vec();
    enc_cert_any(&mut o, cert);
    o
}

/// Decode a stored workload certificate. A wrong magic, truncated or trailing input,
/// or a verifying key whose algorithm is not the one the identity declares is refused.
pub fn decode_cert(bytes: &[u8]) -> Result<IdentityCert, TransportError> {
    let (body, v3) = if let Some(body) = bytes.strip_prefix(CERT3_MAGIC.as_slice()) {
        (body, true)
    } else if let Some(body) = bytes.strip_prefix(CERT_MAGIC.as_slice()) {
        (body, false)
    } else {
        return Err(TransportError::Malformed("not a certificate file".into()));
    };
    let mut r = Reader::new(body);
    let cert = if v3 {
        dec_cert_v3(&mut r)?
    } else {
        dec_cert(&mut r)?
    };
    r.finish()?;
    if cert.identity.verifying_key.alg() != cert.identity.sig_alg {
        return Err(TransportError::Malformed(
            "certificate key algorithm does not match its identity".into(),
        ));
    }
    Ok(cert)
}

/// Encode a trust anchor for storage: the magic, the CA algorithm and key. Its
/// revocation state is not written: that is the signed list's job. [MG-SEC-03]
pub fn encode_anchor(anchor: &TrustAnchor) -> Vec<u8> {
    let mut o = ANCHOR_MAGIC.to_vec();
    o.push(anchor.ca_alg.as_u8());
    enc_vk(&mut o, &anchor.ca_key);
    o
}

/// Decode a stored trust anchor. A wrong magic (including a version-1 anchor with an
/// unsigned revocation list), truncated or trailing input, or a CA key whose algorithm
/// is not the declared one is refused.
pub fn decode_anchor(bytes: &[u8]) -> Result<TrustAnchor, TransportError> {
    let body = bytes
        .strip_prefix(ANCHOR_MAGIC.as_slice())
        .ok_or_else(|| TransportError::Malformed("not a trust anchor file".into()))?;
    let mut r = Reader::new(body);
    let ca_alg = dec_sig_id(&mut r)?;
    let ca_key = dec_vk(&mut r)?;
    if ca_key.alg() != ca_alg {
        return Err(TransportError::Malformed(
            "trust anchor key algorithm does not match its declared algorithm".into(),
        ));
    }
    r.finish()?;
    Ok(TrustAnchor::new(ca_alg, ca_key))
}

fn enc_caps(o: &mut Vec<u8>, c: &Capabilities) {
    put_u32(o, c.kem_suites.len() as u32);
    for s in &c.kem_suites {
        o.push(s.as_u8());
    }
    put_u32(o, c.sig_algs.len() as u32);
    for a in &c.sig_algs {
        o.push(a.as_u8());
    }
}
/// The most KEM suites or signature algorithms a peer may advertise. pqc-agility
/// defines four suites and four signature algorithms, so a longer list can only be
/// hostile; it is refused before anything is reserved for it. [VLD-ANB-MIDGARD-0010]
const MAX_CAPABILITY_ENTRIES: usize = 16;

/// A capability list's length: bounded by the frame (one byte per entry) and by
/// [`MAX_CAPABILITY_ENTRIES`].
fn capability_count(r: &mut Reader) -> Result<usize, TransportError> {
    let n = r.count(1)?;
    if n > MAX_CAPABILITY_ENTRIES {
        return Err(TransportError::Malformed(
            "too many capability entries".into(),
        ));
    }
    Ok(n)
}

fn dec_caps(r: &mut Reader) -> Result<Capabilities, TransportError> {
    let nk = capability_count(r)?;
    let mut kem_suites = Vec::with_capacity(nk);
    for _ in 0..nk {
        kem_suites.push(dec_suite(r)?);
    }
    let ns = capability_count(r)?;
    let mut sig_algs = Vec::with_capacity(ns);
    for _ in 0..ns {
        sig_algs.push(dec_sig_id(r)?);
    }
    Ok(Capabilities {
        kem_suites,
        sig_algs,
    })
}

fn enc_posture(o: &mut Vec<u8>, p: &Posture) {
    o.push(p.level.0);
    put_u32(o, p.compartments.len() as u32);
    for c in &p.compartments {
        put_str(o, &c.0);
    }
}
fn dec_posture(r: &mut Reader) -> Result<Posture, TransportError> {
    let level = ClassificationLevel(r.u8()?);
    let compartments = dec_string_set(r, Compartment)?;
    Ok(Posture {
        level,
        compartments,
    })
}

// ---- message codec --------------------------------------------------------

const TAG_CLIENT_HELLO: u8 = 1;
const TAG_SERVER_HELLO: u8 = 2;
const TAG_CKE: u8 = 3;
const TAG_FINISHED: u8 = 4;
/// A `ServerHello` whose certificate binds purposes (version 3). A certificate that
/// binds none travels under [`TAG_SERVER_HELLO`], byte for byte as before.
/// [VLD-ANB-MIDGARD-0063]
const TAG_SERVER_HELLO_CERT3: u8 = 5;
/// Certificate presence bytes in a `ClientKeyExchange`: none, version 2, version 3.
const CKE_NO_CERT: u8 = 0;
const CKE_CERT2: u8 = 1;
const CKE_CERT3: u8 = 2;

/// The `ClientHello` encoding: tag, version, nonce, capabilities, purpose, posture.
/// Folded into the transcript whole. [AMN-CRY-008]
pub(crate) fn encode_client_hello(m: &ClientHello) -> Vec<u8> {
    let mut o = vec![TAG_CLIENT_HELLO, m.version];
    o.extend_from_slice(&m.nonce_c);
    enc_caps(&mut o, &m.capabilities);
    put_str(&mut o, &m.purpose.0);
    enc_posture(&mut o, &m.posture);
    o
}

/// The part of a `ServerHello` its signature covers, as the transcript folds it: the
/// message's encoding up to the signature, the signature algorithm included.
/// [AMN-CRY-008]
pub(crate) fn encode_server_hello_signed(
    nonce_s: &[u8; 32],
    suite: KemSuiteId,
    kem_pk: &KemPublicKey,
    cert: &IdentityCert,
    sig_alg: SigId,
) -> Vec<u8> {
    let mut o = vec![if cert.terms.purposes.is_some() {
        TAG_SERVER_HELLO_CERT3
    } else {
        TAG_SERVER_HELLO
    }];
    o.extend_from_slice(nonce_s);
    o.push(suite.as_u8());
    enc_kem_pk(&mut o, kem_pk);
    enc_cert_any(&mut o, cert);
    o.push(sig_alg.as_u8());
    o
}

/// The part of a `ClientKeyExchange` its signature covers: the message's encoding up
/// to the signature, the signature algorithm included. [AMN-CRY-008]
pub(crate) fn encode_cke_signed(
    ct: &Ciphertext,
    cert: Option<&IdentityCert>,
    sig_alg: SigId,
) -> Vec<u8> {
    let mut o = vec![TAG_CKE];
    enc_ct(&mut o, ct);
    match cert {
        Some(c) => {
            o.push(if c.terms.purposes.is_some() {
                CKE_CERT3
            } else {
                CKE_CERT2
            });
            enc_cert_any(&mut o, c);
        }
        None => o.push(CKE_NO_CERT),
    }
    o.push(sig_alg.as_u8());
    o
}

/// A signature as it travels: its algorithm byte, then the length-prefixed bytes.
pub(crate) fn encode_signature(sig: &Signature) -> Vec<u8> {
    let mut o = Vec::new();
    enc_sig(&mut o, sig);
    o
}

/// Encode a handshake message to its canonical byte body (no length prefix). Each
/// message is the concatenation of the parts the transcript folds, so what is signed
/// and confirmed is exactly what travels. [AMN-CRY-008]
pub fn encode_message(m: &HandshakeMessage) -> Vec<u8> {
    match m {
        HandshakeMessage::ClientHello(m) => encode_client_hello(m),
        HandshakeMessage::ServerHello(m) => {
            let mut o =
                encode_server_hello_signed(&m.nonce_s, m.suite, &m.kem_pk, &m.cert, m.sig_alg);
            enc_sig(&mut o, &m.sig_r);
            o
        }
        HandshakeMessage::ClientKeyExchange(m) => {
            let mut o = encode_cke_signed(&m.ct, m.cert.as_ref(), m.sig_alg);
            enc_sig(&mut o, &m.sig_i);
            o.extend_from_slice(&m.finished_i);
            o
        }
        HandshakeMessage::Finished(m) => {
            let mut o = vec![TAG_FINISHED];
            o.extend_from_slice(&m.finished_r);
            o
        }
    }
}

/// Decode a handshake message from a frame body. Fails closed on any defect.
pub fn decode_message(body: &[u8]) -> Result<HandshakeMessage, TransportError> {
    let mut r = Reader::new(body);
    let tag = r.u8()?;
    let msg = match tag {
        TAG_CLIENT_HELLO => {
            let version = r.u8()?;
            let nonce_c = r.arr32()?;
            let capabilities = dec_caps(&mut r)?;
            let purpose = Purpose(r.string()?);
            let posture = dec_posture(&mut r)?;
            HandshakeMessage::ClientHello(ClientHello {
                version,
                nonce_c,
                capabilities,
                purpose,
                posture,
            })
        }
        TAG_SERVER_HELLO | TAG_SERVER_HELLO_CERT3 => {
            let nonce_s = r.arr32()?;
            let suite = dec_suite(&mut r)?;
            let kem_pk = dec_kem_pk(&mut r)?;
            let cert = if tag == TAG_SERVER_HELLO_CERT3 {
                dec_cert_v3(&mut r)?
            } else {
                dec_cert(&mut r)?
            };
            let sig_alg = dec_sig_id(&mut r)?;
            let sig_r = dec_sig(&mut r)?;
            HandshakeMessage::ServerHello(ServerHello {
                nonce_s,
                suite,
                kem_pk,
                cert,
                sig_alg,
                sig_r,
            })
        }
        TAG_CKE => {
            let ct = dec_ct(&mut r)?;
            let cert = match r.u8()? {
                CKE_NO_CERT => None,
                CKE_CERT2 => Some(dec_cert(&mut r)?),
                CKE_CERT3 => Some(dec_cert_v3(&mut r)?),
                _ => return Err(TransportError::Malformed("bad cert presence".into())),
            };
            let sig_alg = dec_sig_id(&mut r)?;
            let sig_i = dec_sig(&mut r)?;
            let finished_i = r.arr32()?;
            HandshakeMessage::ClientKeyExchange(ClientKeyExchange {
                ct,
                cert,
                sig_alg,
                sig_i,
                finished_i,
            })
        }
        TAG_FINISHED => {
            let finished_r = r.arr32()?;
            HandshakeMessage::Finished(Finished { finished_r })
        }
        _ => return Err(TransportError::Malformed("unknown message tag".into())),
    };
    r.finish()?;
    Ok(msg)
}

// ---- TCP channel ----------------------------------------------------------

/// A [`Channel`] that frames handshake messages over a [`TcpStream`]
/// (u32-LE length prefix + canonical body).
pub struct TcpChannel {
    stream: TcpStream,
}

impl TcpChannel {
    /// Wrap a connected stream.
    pub fn new(stream: TcpStream) -> Self {
        Self { stream }
    }
    /// Borrow the underlying stream (e.g. to hand records to the same socket).
    pub fn stream_mut(&mut self) -> &mut TcpStream {
        &mut self.stream
    }
    /// Consume and return the underlying stream after the handshake.
    pub fn into_stream(self) -> TcpStream {
        self.stream
    }
}

fn io(e: std::io::Error) -> TransportError {
    TransportError::Io(e.to_string())
}

/// Write a length-prefixed frame (`u32-LE len ‖ body`). The framing used for both
/// handshake messages and, post-handshake, sealed records.
pub fn write_frame(w: &mut impl Write, body: &[u8]) -> Result<(), TransportError> {
    w.write_all(&(body.len() as u32).to_le_bytes())
        .map_err(io)?;
    w.write_all(body).map_err(io)?;
    w.flush().map_err(io)?;
    Ok(())
}

/// Read one length-prefixed frame of at most `max` bytes. The length prefix is
/// checked against `max` before anything is read, and the body buffer grows only as
/// bytes actually arrive — a peer that announces a large frame and sends nothing gets
/// no memory reserved for it. [MG-SEC-13]
pub fn read_frame_limited(r: &mut impl Read, max: usize) -> Result<Vec<u8>, TransportError> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).map_err(io)?;
    let n = u32::from_le_bytes(len) as usize;
    if n > max {
        return Err(TransportError::Malformed("frame too large".into()));
    }
    let mut body = Vec::new();
    r.take(n as u64).read_to_end(&mut body).map_err(io)?;
    if body.len() != n {
        return Err(TransportError::Io("connection closed mid-frame".into()));
    }
    Ok(body)
}

/// Read one record frame (at most [`MAX_RECORD_FRAME`] bytes).
pub fn read_frame(r: &mut impl Read) -> Result<Vec<u8>, TransportError> {
    read_frame_limited(r, MAX_RECORD_FRAME)
}

/// Read one handshake or resumption frame (at most [`MAX_HANDSHAKE_FRAME`] bytes).
pub fn read_handshake_frame(r: &mut impl Read) -> Result<Vec<u8>, TransportError> {
    read_frame_limited(r, MAX_HANDSHAKE_FRAME)
}

impl Channel for TcpChannel {
    fn send(&mut self, msg: HandshakeMessage) -> Result<(), TransportError> {
        write_frame(&mut self.stream, &encode_message(&msg))
    }
    fn recv(&mut self) -> Result<HandshakeMessage, TransportError> {
        decode_message(&read_handshake_frame(&mut self.stream)?)
    }
}

// ---- channel-driven handshake drivers -------------------------------------

fn expect_transport<T>(r: Result<T, TransportError>) -> Result<T, MtlsError> {
    r.map_err(MtlsError::Transport)
}

/// Drive the initiator (client) side of the handshake over a channel.
pub fn run_initiator(mut init: Initiator, ch: &mut dyn Channel) -> Result<Session, MtlsError> {
    let hello = init.start();
    expect_transport(ch.send(HandshakeMessage::ClientHello(hello)))?;
    let sh = match expect_transport(ch.recv())? {
        HandshakeMessage::ServerHello(sh) => sh,
        _ => return Err(MtlsError::Protocol("expected ServerHello".into())),
    };
    let cke = init.on_server_hello(sh)?;
    expect_transport(ch.send(HandshakeMessage::ClientKeyExchange(cke)))?;
    let fin = match expect_transport(ch.recv())? {
        HandshakeMessage::Finished(f) => f,
        _ => return Err(MtlsError::Protocol("expected Finished".into())),
    };
    init.on_finished(fin)
}

/// Drive the responder (server) side of the handshake over a channel.
pub fn run_responder(mut resp: Responder, ch: &mut dyn Channel) -> Result<Session, MtlsError> {
    let hello = match expect_transport(ch.recv())? {
        HandshakeMessage::ClientHello(c) => c,
        _ => return Err(MtlsError::Protocol("expected ClientHello".into())),
    };
    let sh = resp.on_client_hello(hello)?;
    expect_transport(ch.send(HandshakeMessage::ServerHello(sh)))?;
    let cke = match expect_transport(ch.recv())? {
        HandshakeMessage::ClientKeyExchange(c) => c,
        _ => return Err(MtlsError::Protocol("expected ClientKeyExchange".into())),
    };
    let (fin, session) = resp.on_client_key_exchange(cke)?;
    expect_transport(ch.send(HandshakeMessage::Finished(fin)))?;
    Ok(session)
}
