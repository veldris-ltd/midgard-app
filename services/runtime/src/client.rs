//! A client for a mesh service: one PQ-mTLS session, one routed request, one response —
//! how an agent or an operator tool reaches a service that serves a
//! [`gateway::Router`]. [NFR-SEC-1]

use std::collections::BTreeSet;
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use gateway::{close_stream, decode_response, encode_request, status, RECORD_AAD};
use policy::{ClassificationLevel, Purpose};
use pq_mtls::{
    read_frame, run_initiator, write_frame, Initiator, Posture, Role, ServiceId, TcpChannel,
};
use pqc_agility::backend::fips::provider as fips_provider;
use pqc_agility::OsRng;

use crate::ServiceIdentity;

/// Why a call gave no response, and whether the service may have acted on it.
/// [RF-H-4]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallError {
    /// The request never left: no connection, or no channel.
    NotSent(String),
    /// The request left, or part of it did: the service may have acted on it.
    Unanswered(String),
}

impl From<CallError> for String {
    fn from(e: CallError) -> String {
        match e {
            CallError::NotSent(m) | CallError::Unanswered(m) => m,
        }
    }
}

/// How long a call waits for the service to answer.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);

/// Call `method` with `payload` on the service `server` at `addr`, authenticated as
/// `identity` and declaring `purpose`, and return the handler's response. Whoever
/// answers at `addr` must hold a certificate for `server`: any other mesh identity is
/// refused before the request is sent. [MG-SEC-01] A connection the service refuses —
/// an identity it does not trust, or a channel its policy does not open — an unknown
/// method and a malformed request are errors. The call ends with the record layer's
/// end-of-stream marker. [MG-SEC-12]
///
/// The channel is asked for at the open posture: unclassified, no compartments, the
/// least a caller can hold. [`call_cleared`] asks for the clearance the caller's
/// certificate grants, for a read whose answer depends on it.
pub fn call(
    identity: &ServiceIdentity,
    addr: &str,
    server: &str,
    purpose: &str,
    method: &str,
    payload: &[u8],
) -> Result<Vec<u8>, String> {
    let open = Posture {
        level: ClassificationLevel::UNCLASSIFIED,
        compartments: BTreeSet::new(),
    };
    call_at(
        identity,
        addr,
        server,
        purpose,
        method,
        payload,
        open,
        RESPONSE_TIMEOUT,
        &|| Ok(()),
    )
    .map_err(String::from)
}

/// [`call`], waiting `timeout` to connect and then for each read and write, and saying
/// on failure whether the request may have reached the service: what a caller that must
/// not repeat a request blindly needs to know. `still` is asked once the channel is open
/// and the request is about to be written; an error there means it was not sent.
/// [RF-H-4]
#[allow(clippy::too_many_arguments)]
pub fn call_tracked(
    identity: &ServiceIdentity,
    addr: &str,
    server: &str,
    purpose: &str,
    method: &str,
    payload: &[u8],
    timeout: Duration,
    still: &dyn Fn() -> Result<(), String>,
) -> Result<Vec<u8>, CallError> {
    let open = Posture {
        level: ClassificationLevel::UNCLASSIFIED,
        compartments: BTreeSet::new(),
    };
    call_at(
        identity, addr, server, purpose, method, payload, open, timeout, still,
    )
}

/// [`call`], asking for the channel at the full clearance `identity`'s certificate
/// grants, so a service that answers by the caller's clearance (a marked picture, for
/// one) answers with everything the caller is cleared for. The service authorises
/// the lower of what is asked and what the certificate grants, so this is never more
/// than the certificate says. [NFR-SEC-2]
pub fn call_cleared(
    identity: &ServiceIdentity,
    addr: &str,
    server: &str,
    purpose: &str,
    method: &str,
    payload: &[u8],
) -> Result<Vec<u8>, String> {
    let granted = identity.cert.terms.clearance.clone();
    call_at(
        identity,
        addr,
        server,
        purpose,
        method,
        payload,
        granted,
        RESPONSE_TIMEOUT,
        &|| Ok(()),
    )
    .map_err(String::from)
}

#[allow(clippy::too_many_arguments)]
fn call_at(
    identity: &ServiceIdentity,
    addr: &str,
    server: &str,
    purpose: &str,
    method: &str,
    payload: &[u8],
    posture: Posture,
    timeout: Duration,
    still: &dyn Fn() -> Result<(), String>,
) -> Result<Vec<u8>, CallError> {
    let not_sent = CallError::NotSent;
    let lost = CallError::Unanswered;
    let stream =
        connect(addr, timeout).map_err(|e| not_sent(format!("cannot connect to {addr}: {e}")))?;
    stream
        .set_read_timeout(Some(timeout))
        .and_then(|()| stream.set_write_timeout(Some(timeout)))
        .map_err(|e| not_sent(format!("cannot set a timeout on the connection: {e}")))?;
    let provider = fips_provider();
    let mut rng = OsRng;
    let initiator = Initiator::new(
        &provider,
        identity.cert.clone(),
        &identity.signing_key,
        identity.anchor.clone(),
        ServiceId(server.to_string()),
        Purpose(purpose.to_string()),
        posture,
        &mut rng,
    );
    let mut channel = TcpChannel::new(stream);
    let session = run_initiator(initiator, &mut channel)
        .map_err(|e| not_sent(format!("{addr} refused the PQ-mTLS channel: {e:?}")))?;
    let mut stream = channel.into_stream();
    let (mut seal, mut open) = session.records(Role::Initiator);

    let sealed = seal
        .seal(RECORD_AAD, &encode_request(method, payload))
        .map_err(|e| not_sent(format!("cannot seal the request: {e:?}")))?;
    still().map_err(not_sent)?;
    write_frame(&mut stream, &sealed)
        .map_err(|e| lost(format!("cannot send the request: {e:?}")))?;
    let frame =
        read_frame(&mut stream).map_err(|e| lost(format!("{addr} closed the channel: {e:?}")))?;
    let response = open
        .open(RECORD_AAD, &frame)
        .map_err(|_| lost(format!("the response from {addr} did not authenticate")))?;
    close_stream(&mut stream, &mut seal)
        .map_err(|e| lost(format!("cannot close the channel to {addr}: {e:?}")))?;

    match decode_response(&response) {
        Some((status::OK, body)) => Ok(body.to_vec()),
        Some((status::NO_ROUTE, _)) => Err(not_sent(format!("{addr} does not serve {method}"))),
        _ => Err(not_sent(format!("{addr} refused the request as malformed"))),
    }
}

/// Connect to `addr`, trying each address it resolves to for up to `timeout`.
fn connect(addr: &str, timeout: Duration) -> std::io::Result<TcpStream> {
    let mut last = std::io::Error::new(
        std::io::ErrorKind::NotFound,
        "the name resolves to no address",
    );
    for a in addr.to_socket_addrs()? {
        match TcpStream::connect_timeout(&a, timeout) {
            Ok(stream) => return Ok(stream),
            Err(e) => last = e,
        }
    }
    Err(last)
}
