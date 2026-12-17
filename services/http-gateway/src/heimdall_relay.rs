//! The browser's way to Heimdall: the gateway relays a signed-in user's picture
//! reads, option requests and workflow steps to `heimdall-feed` over PQ-mTLS, naming
//! the user, their roles and their clearance. [RF-CA-10] [RF-H-4] [NFR-SEC-1]
//!
//! `heimdall-feed` trusts the user it is told of only from a peer its policy permits to
//! `Relay`, and reads at the meet of the user's clearance and the clearance it
//! certified for the gateway, so the gateway's certificate bounds what any user reads
//! through it. It authorises and audits each request as `user:<subject>` under its own
//! policy, by the user's roles. The gateway has already authenticated the user and
//! admitted the request at the edge, and before it relays a decision it checks the
//! user's one-time code like an approval's ([`crate::SecuredGateway`]'s step-up),
//! telling `heimdall-feed` how they stepped up.
//!
//! | Route | Relayed as | Edge action |
//! |---|---|---|
//! | `GET /api/v1/heimdall/picture?offset&limit&includeHidden` | `ReadPicture` | `Read` |
//! | `POST /api/v1/heimdall/options` `{decisionPoint}` | `RequestOptions` | `Apply` |
//! | `GET /api/v1/heimdall/workflows` | `ListWorkflows` | `Read` |
//! | `POST /api/v1/heimdall/workflows` (a proposal) | `ProposeAction` | `Apply` |
//! | `POST /api/v1/heimdall/workflows/{id}/authorise` `{totp}` | `DecideAction` | `Approve` |
//! | `POST /api/v1/heimdall/workflows/{id}/deny` `{totp}` | `DecideAction` | `Approve` |
//! | `POST /api/v1/heimdall/workflows/{id}/execute` | `ExecuteAction` | `Apply` |
//! | `POST /api/v1/heimdall/workflows/{id}/execute` `{totp}` | `ExecuteAction` | `Approve` |
//! | `POST /api/v1/heimdall/orders/hold` | `HoldOrders` | `Read` |
//! | `POST /api/v1/heimdall/orders/release` `{totp}` | `HoldOrders` | `Approve` |
//!
//! `heimdall-feed`'s answer becomes the HTTP status: accepted 200 with its JSON,
//! denied 403, malformed 400, refused by the workflow 409, failed 502; and 503 when the
//! gateway is not connected to Heimdall or cannot reach it.

use std::sync::Arc;

use crate::http::Response;
use crate::json::Json;

/// The method `heimdall-feed` serves relayed requests on.
pub const RELAY_METHOD: &str = "Relay";

/// The outcome bytes `heimdall-feed` answers with (its `outcome` module).
mod feed_outcome {
    pub const ACCEPTED: u8 = 0;
    pub const DENIED: u8 = 1;
    pub const MALFORMED: u8 = 2;
    pub const REFUSED: u8 = 4;
}

/// The route that holds every outgoing order.
pub const HOLD_PATH: &str = "/api/v1/heimdall/orders/hold";
/// The route that releases them.
pub const RELEASE_PATH: &str = "/api/v1/heimdall/orders/release";

/// Whether a request body offers a one-time code.
pub fn carries_code(body: &str) -> bool {
    crate::json::parse(body).is_ok_and(|b| b.get("totp").is_some())
}

/// One relayed call to `heimdall-feed`: the [`RELAY_METHOD`] payload in, its response
/// (outcome byte, then the body) out, or why it could not be made.
pub trait HeimdallTransport: Send + Sync {
    /// Send `envelope` as a [`RELAY_METHOD`] request.
    fn relay(&self, envelope: &[u8]) -> Result<Vec<u8>, String>;
}

/// The transport over the mesh: a PQ-mTLS call to `heimdall-feed` as the gateway's
/// own mesh identity, at the full clearance its certificate grants.
pub struct MeshHeimdall {
    identity: service_runtime::ServiceIdentity,
    addr: String,
    server: String,
    purpose: String,
}

impl MeshHeimdall {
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

impl HeimdallTransport for MeshHeimdall {
    fn relay(&self, envelope: &[u8]) -> Result<Vec<u8>, String> {
        service_runtime::client::call_cleared(
            &self.identity,
            &self.addr,
            &self.server,
            &self.purpose,
            RELAY_METHOD,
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

/// Relay `method` with `payload` for `user` through `transport`, saying how they
/// stepped up if they did, and turn the answer into a response.
pub fn relay(
    transport: &Arc<dyn HeimdallTransport>,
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
        Ok(response) => answer(&response),
        Err(_) => unavailable("Heimdall could not be reached"),
    }
}

/// `heimdall-feed`'s answer as an HTTP response.
fn answer(response: &[u8]) -> Response {
    let Some((&code, body)) = response.split_first() else {
        return error(502, "Heimdall sent an empty answer");
    };
    let body = String::from_utf8_lossy(body).into_owned();
    match code {
        feed_outcome::ACCEPTED => Response::ok(body),
        feed_outcome::DENIED => error(403, &body),
        feed_outcome::MALFORMED => error(400, &body),
        feed_outcome::REFUSED => error(409, &body),
        _ => error(502, &body),
    }
}

/// The answer when the gateway has no way to Heimdall.
pub fn unavailable(message: &str) -> Response {
    error(503, message)
}

fn error(status: u16, message: &str) -> Response {
    Response::json(
        status,
        Json::obj(vec![("error", Json::s(message))]).encode(),
    )
}

/// A Heimdall workflow step's path: the workflow id and the step (`authorise`,
/// `deny` or `execute`), or `("orders", "release")` for [`RELEASE_PATH`].
pub fn workflow_step(path: &str) -> Option<(&str, &str)> {
    if path == RELEASE_PATH {
        return Some(("orders", "release"));
    }
    let rest = path.strip_prefix("/api/v1/heimdall/workflows/")?;
    let (id, step) = rest.split_once('/')?;
    if id.is_empty() || id.contains('/') || !matches!(step, "authorise" | "deny" | "execute") {
        return None;
    }
    Some((id, step))
}

/// The page request a picture route's query asks for, as `heimdall-feed` takes it.
pub fn page_payload(
    offset: Option<String>,
    limit: Option<String>,
    hidden: Option<String>,
) -> String {
    let mut fields = Vec::new();
    if let Some(n) = offset.and_then(|v| v.parse::<i64>().ok()) {
        fields.push(("offset", Json::Int(n)));
    }
    if let Some(n) = limit.and_then(|v| v.parse::<i64>().ok()) {
        fields.push(("limit", Json::Int(n)));
    }
    if let Some(h) = hidden {
        fields.push(("includeHidden", Json::Bool(h == "true")));
    }
    if fields.is_empty() {
        String::new()
    } else {
        Json::obj(fields).encode()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_steps_are_recognised_exactly() {
        assert_eq!(
            workflow_step("/api/v1/heimdall/workflows/wf-1/authorise"),
            Some(("wf-1", "authorise"))
        );
        assert_eq!(
            workflow_step("/api/v1/heimdall/workflows/wf-1/execute"),
            Some(("wf-1", "execute"))
        );
        for bad in [
            "/api/v1/heimdall/workflows/wf-1",
            "/api/v1/heimdall/workflows//deny",
            "/api/v1/heimdall/workflows/a/b/deny",
            "/api/v1/heimdall/workflows/wf-1/delete",
        ] {
            assert_eq!(workflow_step(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_page_query_becomes_a_page_request() {
        assert_eq!(page_payload(None, None, None), "");
        assert_eq!(
            page_payload(Some("10".into()), Some("5".into()), Some("true".into())),
            r#"{"offset":10,"limit":5,"includeHidden":true}"#
        );
    }
}
