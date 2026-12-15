//! Orders and receipts: what is signed, and how each is accepted. [RF-H-4] [FR-H-5]
//! [NFR-PQ-3]
//!
//! An [`Order`] is accepted only if its signer's certificate chains to the receiver's
//! mesh anchor and names the Heimdall the receiver was told to trust, its signature
//! holds over the canonical body in [`attest::accept::HEIMDALL_ORDER`], and it names
//! this receiver. A [`Receipt`] is accepted only if the receiver the order went to
//! signed it, in [`attest::accept::HEIMDALL_RECEIPT`], over the digest of that exact
//! order. Expiry and limits are the receiver's checks, made when it is about to act.

use std::collections::BTreeMap;

use attest::accept::{accept, sign_in_domain, Domain, HEIMDALL_ORDER, HEIMDALL_RECEIPT};
use pq_mtls::{decode_cert, encode_cert, verify_cert, IdentityCert, TrustAnchor};
use pqc_agility::{CryptoProvider, SigId, Signature, SigningKey};

use crate::config::{Mode, MAX_PARAMS};

/// The algorithms an order or a receipt may be signed with: a mesh identity's.
pub const APPROVED: [SigId; 2] = [SigId::MlDsa65, SigId::MlDsa87];
/// The largest signed order or receipt accepted, in bytes.
pub const MAX_SIGNED: usize = 128 << 10;
const ORDER_MAGIC: &[u8] = b"MGORDER1\n";
const RECEIPT_MAGIC: &[u8] = b"MGRECEIPT1\n";
/// The longest text field, in bytes.
const MAX_FIELD: usize = 16 << 10;

/// One authorised action, for one receiver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Order {
    /// The workflow ticket. A receiver acts on a ticket at most once.
    pub ticket: String,
    /// The receiver it is for.
    pub receiver: String,
    /// The action type.
    pub action_type: String,
    /// Whether it is handed over or carried out at once.
    pub mode: Mode,
    /// The action's parameters.
    pub params: BTreeMap<String, String>,
    /// Why it was proposed.
    pub rationale: String,
    /// Its marking, as `BAND[:COMPARTMENT,...]`.
    pub marking: String,
    /// Who authorised it.
    pub authorised_by: String,
    /// Who executed it.
    pub executed_by: String,
    /// When it was authorised (Unix seconds).
    pub authorised_at: u64,
    /// When it may no longer be acted on (exclusive).
    pub expires_at: u64,
}

/// What a receiver did with an order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptStatus {
    /// Handed over: the receiving system has it. It does not say anything was done.
    Accepted,
    /// Refused: nothing was done.
    Declined,
    /// Carried out.
    Completed,
    /// Tried, and it failed or its result is not known.
    Failed,
}

impl ReceiptStatus {
    /// A short label for answers and logs.
    pub fn label(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Declined => "declined",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }
}

/// A receiver's final answer to one order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    /// The ticket it answers.
    pub ticket: String,
    /// The digest of the order it answers ([`Order::digest`]).
    pub order: [u8; 32],
    /// What came of it.
    pub status: ReceiptStatus,
    /// What was done, or why not.
    pub detail: String,
    /// When (the receiver's clock, Unix seconds).
    pub at: u64,
}

/// Why an order or receipt was not accepted. Nothing is acted on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrderError {
    /// It does not decode.
    Malformed(&'static str),
    /// The signer's certificate does not verify under the mesh anchor.
    UntrustedSigner(String),
    /// A mesh identity other than the expected one signed it.
    WrongSigner(String),
    /// The signature does not hold.
    BadSignature,
    /// The order is for another receiver.
    WrongReceiver(String),
    /// The receipt answers another order.
    WrongOrder,
}

impl std::fmt::Display for OrderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Malformed(m) => write!(f, "malformed: {m}"),
            Self::UntrustedSigner(e) => write!(f, "the signer is not trusted: {e}"),
            Self::WrongSigner(got) => write!(f, "it is signed by {got}, not who was expected"),
            Self::BadSignature => write!(f, "the signature does not verify"),
            Self::WrongReceiver(got) => write!(f, "the order is for {got}"),
            Self::WrongOrder => write!(f, "the receipt answers another order"),
        }
    }
}
impl std::error::Error for OrderError {}

impl Order {
    /// The canonical body the signature covers.
    pub fn body(&self) -> Vec<u8> {
        let mut o = Vec::new();
        for s in [&self.ticket, &self.receiver, &self.action_type] {
            put(&mut o, s.as_bytes());
        }
        o.push(match self.mode {
            Mode::Note => 0,
            Mode::Handoff => 1,
            Mode::Direct => 2,
        });
        o.extend_from_slice(&(self.params.len() as u32).to_le_bytes());
        for (k, v) in &self.params {
            put(&mut o, k.as_bytes());
            put(&mut o, v.as_bytes());
        }
        for s in [
            &self.rationale,
            &self.marking,
            &self.authorised_by,
            &self.executed_by,
        ] {
            put(&mut o, s.as_bytes());
        }
        o.extend_from_slice(&self.authorised_at.to_le_bytes());
        o.extend_from_slice(&self.expires_at.to_le_bytes());
        o
    }

    /// SHA-256 of the body: what a receipt answers, and what makes a repeated ticket
    /// the same order.
    pub fn digest(&self) -> [u8; 32] {
        pqc_agility::sha256(&self.body())
    }

    fn decode(b: &[u8]) -> Result<Self, OrderError> {
        let mut r = Reader { b, p: 0 };
        let (ticket, receiver, action_type) = (r.string()?, r.string()?, r.string()?);
        let mode = match r.u8()? {
            1 => Mode::Handoff,
            2 => Mode::Direct,
            _ => return Err(OrderError::Malformed("unknown mode")),
        };
        let n = r.u32()? as usize;
        if n > MAX_PARAMS {
            return Err(OrderError::Malformed("too many parameters"));
        }
        let mut params = BTreeMap::new();
        for _ in 0..n {
            let (k, v) = (r.string()?, r.string()?);
            if params.insert(k, v).is_some() {
                return Err(OrderError::Malformed("a repeated parameter"));
            }
        }
        let order = Self {
            ticket,
            receiver,
            action_type,
            mode,
            params,
            rationale: r.string()?,
            marking: r.string()?,
            authorised_by: r.string()?,
            executed_by: r.string()?,
            authorised_at: r.u64()?,
            expires_at: r.u64()?,
        };
        r.finish()?;
        Ok(order)
    }

    /// Sign the order as the mesh identity `cert`, whose key is `key`.
    pub fn sign(&self, cert: &IdentityCert, key: &SigningKey) -> Result<Vec<u8>, String> {
        seal(ORDER_MAGIC, &HEIMDALL_ORDER, &self.body(), cert, key)
    }

    /// Accept a signed order the mesh identity `from` sent to `receiver`.
    pub fn verify(
        bytes: &[u8],
        anchor: &TrustAnchor,
        from: &str,
        receiver: &str,
        provider: &CryptoProvider,
        now: u64,
    ) -> Result<Self, OrderError> {
        let envelope = Envelope::read(bytes, ORDER_MAGIC)?;
        let order = Self::decode(envelope.accept(&HEIMDALL_ORDER, anchor, from, provider, now)?)?;
        if order.receiver != receiver {
            return Err(OrderError::WrongReceiver(order.receiver));
        }
        Ok(order)
    }
}

impl Receipt {
    fn body(&self) -> Vec<u8> {
        let mut o = Vec::new();
        put(&mut o, self.ticket.as_bytes());
        o.extend_from_slice(&self.order);
        o.push(match self.status {
            ReceiptStatus::Accepted => 0,
            ReceiptStatus::Declined => 1,
            ReceiptStatus::Completed => 2,
            ReceiptStatus::Failed => 3,
        });
        put(&mut o, self.detail.as_bytes());
        o.extend_from_slice(&self.at.to_le_bytes());
        o
    }

    fn decode(b: &[u8]) -> Result<Self, OrderError> {
        let mut r = Reader { b, p: 0 };
        let ticket = r.string()?;
        let mut order = [0u8; 32];
        order.copy_from_slice(r.take(32)?);
        let status = match r.u8()? {
            0 => ReceiptStatus::Accepted,
            1 => ReceiptStatus::Declined,
            2 => ReceiptStatus::Completed,
            3 => ReceiptStatus::Failed,
            _ => return Err(OrderError::Malformed("unknown status")),
        };
        let receipt = Self {
            ticket,
            order,
            status,
            detail: r.string()?,
            at: r.u64()?,
        };
        r.finish()?;
        Ok(receipt)
    }

    /// Sign the receipt as the receiver's mesh identity `cert`, whose key is `key`.
    pub fn sign(&self, cert: &IdentityCert, key: &SigningKey) -> Result<Vec<u8>, String> {
        seal(RECEIPT_MAGIC, &HEIMDALL_RECEIPT, &self.body(), cert, key)
    }

    /// Accept a signed receipt for `order` from the receiver it was sent to. A status
    /// that does not fit the order's mode is refused: a hand-off cannot claim to have
    /// been carried out, nor direct control merely to have been taken.
    pub fn verify(
        bytes: &[u8],
        anchor: &TrustAnchor,
        order: &Order,
        provider: &CryptoProvider,
        now: u64,
    ) -> Result<Self, OrderError> {
        let envelope = Envelope::read(bytes, RECEIPT_MAGIC)?;
        let receipt = Self::decode(envelope.accept(
            &HEIMDALL_RECEIPT,
            anchor,
            &order.receiver,
            provider,
            now,
        )?)?;
        if receipt.ticket != order.ticket || receipt.order != order.digest() {
            return Err(OrderError::WrongOrder);
        }
        let fits = match receipt.status {
            ReceiptStatus::Accepted => order.mode == Mode::Handoff,
            ReceiptStatus::Completed => order.mode == Mode::Direct,
            ReceiptStatus::Declined | ReceiptStatus::Failed => true,
        };
        if !fits {
            return Err(OrderError::Malformed("the status does not fit the order"));
        }
        Ok(receipt)
    }
}

/// `magic ‖ body ‖ certificate ‖ algorithm ‖ signature`.
fn seal(
    magic: &[u8],
    domain: &Domain,
    body: &[u8],
    cert: &IdentityCert,
    key: &SigningKey,
) -> Result<Vec<u8>, String> {
    if key.alg() != cert.identity.sig_alg {
        return Err("the key is not the certificate's".into());
    }
    let signature = sign_in_domain(domain, body, key).map_err(|e| format!("cannot sign: {e}"))?;
    let mut o = magic.to_vec();
    put(&mut o, body);
    put(&mut o, &encode_cert(cert));
    o.push(signature.alg().as_u8());
    put(&mut o, signature.as_bytes());
    Ok(o)
}

/// What [`seal`] wrote, read but not yet believed: the body is reached only through
/// [`Envelope::accept`].
struct Envelope<'a> {
    body: &'a [u8],
    cert: IdentityCert,
    signature: Signature,
}

impl<'a> Envelope<'a> {
    fn read(bytes: &'a [u8], magic: &[u8]) -> Result<Self, OrderError> {
        if bytes.len() > MAX_SIGNED {
            return Err(OrderError::Malformed("too large"));
        }
        let rest = bytes
            .strip_prefix(magic)
            .ok_or(OrderError::Malformed("not the expected kind of message"))?;
        let mut r = Reader { b: rest, p: 0 };
        let body = r.bytes()?;
        let cert = decode_cert(r.bytes()?)
            .map_err(|_| OrderError::Malformed("the signer's certificate does not decode"))?;
        let alg = SigId::from_u8(r.u8()?).ok_or(OrderError::Malformed("unknown algorithm"))?;
        let signature = Signature::new(alg, r.bytes()?.to_vec());
        r.finish()?;
        Ok(Self {
            body,
            cert,
            signature,
        })
    }

    /// The body, once the mesh identity `signer` is shown to have signed it.
    fn accept(
        &self,
        domain: &Domain,
        anchor: &TrustAnchor,
        signer: &str,
        provider: &CryptoProvider,
        now: u64,
    ) -> Result<&'a [u8], OrderError> {
        verify_cert(&self.cert, anchor, provider, now)
            .map_err(|e| OrderError::UntrustedSigner(format!("{e:?}")))?;
        if self.cert.identity.id.0 != signer {
            return Err(OrderError::WrongSigner(self.cert.identity.id.0.clone()));
        }
        accept(
            domain,
            self.body,
            &self.cert.identity.verifying_key,
            &self.signature,
            &APPROVED,
        )
        .map_err(|_| OrderError::BadSignature)?;
        Ok(self.body)
    }
}

pub(crate) fn put(o: &mut Vec<u8>, b: &[u8]) {
    o.extend_from_slice(&(b.len() as u32).to_le_bytes());
    o.extend_from_slice(b);
}

pub(crate) struct Reader<'a> {
    pub(crate) b: &'a [u8],
    pub(crate) p: usize,
}
impl<'a> Reader<'a> {
    pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8], OrderError> {
        let e = self
            .p
            .checked_add(n)
            .filter(|&e| e <= self.b.len())
            .ok_or(OrderError::Malformed("truncated"))?;
        let s = &self.b[self.p..e];
        self.p = e;
        Ok(s)
    }
    pub(crate) fn u8(&mut self) -> Result<u8, OrderError> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, OrderError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn u64(&mut self) -> Result<u64, OrderError> {
        let mut a = [0u8; 8];
        a.copy_from_slice(self.take(8)?);
        Ok(u64::from_le_bytes(a))
    }
    pub(crate) fn bytes(&mut self) -> Result<&'a [u8], OrderError> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    pub(crate) fn string(&mut self) -> Result<String, OrderError> {
        let b = self.bytes()?;
        if b.is_empty() || b.len() > MAX_FIELD {
            return Err(OrderError::Malformed("a field is empty or too long"));
        }
        String::from_utf8(b.to_vec()).map_err(|_| OrderError::Malformed("a field is not UTF-8"))
    }
    pub(crate) fn finish(&self) -> Result<(), OrderError> {
        if self.p == self.b.len() {
            Ok(())
        } else {
            Err(OrderError::Malformed("trailing bytes"))
        }
    }
}
