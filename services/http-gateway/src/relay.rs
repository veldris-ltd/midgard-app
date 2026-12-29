//! Relaying a signed-in user's request to a product's service over PQ-mTLS, naming the
//! user, their roles and their clearance. [RF-CA-10] [NFR-SEC-1]
//!
//! The service trusts the user it is told of only from a peer its policy permits to
//! `Relay`, and reads at the meet of the user's clearance and the clearance it
//! certified for the gateway, so the gateway's certificate bounds what any user reads
//! through it. It authorises and audits each request as `user:<subject>` under its own
//! policy, by the user's roles. See [`service_runtime::relay`].
//!
//! The service's answer becomes the HTTP status: accepted 200 with its JSON, denied 403,
//! malformed 400, refused 409, failed 502; and 503 when the gateway is not connected to
//! the service or cannot reach it.

use std::sync::Arc;

use service_runtime::relay::RELAY;

use crate::http::Response;
use crate::json::Json;

/// The outcome bytes a service answers with.
mod outcome {
    pub const ACCEPTED: u8 = 0;
    pub const DENIED: u8 = 1;
    pub const MALFORMED: u8 = 2;
    pub const REFUSED: u8 = 4;
}

/// One relayed call to a service: the [`RELAY`] payload in, its response (outcome byte,
/// then the body) out, or why it could not be made.
pub trait Transport: Send + Sync {
    /// Send `envelope` as a [`RELAY`] request.
    fn relay(&self, envelope: &[u8]) -> Result<Vec<u8>, String>;
}

/// The transport over the mesh: a PQ-mTLS call to the service as the gateway's own mesh
/// identity, at the full clearance its certificate grants.
pub struct MeshRelay {
    identity: service_runtime::ServiceIdentity,
    addr: String,
    server: String,
    purpose: String,
}

impl MeshRelay {
    /// Relay to the service `server` at `addr` as `identity`, declaring `purpose`.
    pub fn new(
        identity: service_runtime::ServiceIdentity,
        addr: impl Into<String>,
        server: impl Into<String>,
        purpose: impl Into<String>,
    ) -> Self {
        Self {
            identity,
            addr: addr.into(),
            server: server.into(),
            purpose: purpose.into(),
        }
    }
}

impl Transport for MeshRelay {
    fn relay(&self, envelope: &[u8]) -> Result<Vec<u8>, String> {
        service_runtime::client::call_cleared(
            &self.identity,
            &self.addr,
            &self.server,
            &self.purpose,
            RELAY,
            envelope,
        )
    }
}

/// The user a request is relayed for.
pub struct RelayedUser<'a> {
    /// Their subject, as the token names it.
    pub subject: &'a str,
    /// Their roles.
    pub roles: Vec<&'a str>,
    /// Their clearance, as `BAND[:COMPARTMENT,...]`.
    pub clearance: String,
}

/// Relay `method` with `payload` for `user` to `product` through `transport`, saying how
/// they stepped up if they did, and turn the answer into a response.
pub fn relay(
    product: &str,
    transport: &Arc<dyn Transport>,
    user: &RelayedUser<'_>,
    method: &str,
    payload: &str,
    step_up: Option<&str>,
) -> Response {
    let mut fields = vec![
        (
            "user",
            Json::obj(vec![
                ("subject", Json::s(user.subject)),
                (
                    "roles",
                    Json::Arr(user.roles.iter().map(|r| Json::s(r)).collect()),
                ),
                ("clearance", Json::s(&user.clearance)),
            ]),
        ),
        ("method", Json::s(method)),
        ("payload", Json::s(payload)),
    ];
    if let Some(s) = step_up {
        fields.push(("stepUp", Json::s(s)));
    }
    let envelope = Json::obj(fields).encode();
    match transport.relay(envelope.as_bytes()) {
        Ok(response) => answer(product, &response),
        Err(_) => unavailable(&format!("{product} could not be reached")),
    }
}

/// The service's answer as an HTTP response.
fn answer(product: &str, response: &[u8]) -> Response {
    let Some((&code, body)) = response.split_first() else {
        return error(502, &format!("{product} sent an empty answer"));
    };
    let body = String::from_utf8_lossy(body).into_owned();
    match code {
        outcome::ACCEPTED => Response::ok(body),
        outcome::DENIED => error(403, &body),
        outcome::MALFORMED => error(400, &body),
        outcome::REFUSED => error(409, &body),
        _ => error(502, &body),
    }
}

/// The answer when the gateway has no way to the product.
pub fn unavailable(message: &str) -> Response {
    error(503, message)
}

fn error(status: u16, message: &str) -> Response {
    Response::json(
        status,
        Json::obj(vec![("error", Json::s(message))]).encode(),
    )
}
