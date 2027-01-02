//! The browser's way to Heimdall: the gateway relays a signed-in user's picture
//! reads, option requests and workflow steps to `heimdall-feed` over PQ-mTLS, naming
//! the user, their roles and their clearance. [RF-CA-10] [RF-H-4] [NFR-SEC-1]
//!
//! How a request is relayed, and what the answer becomes, is [`crate::relay`]'s. The
//! gateway has already authenticated the user and admitted the request at the edge, and
//! before it relays a decision it checks the user's one-time code like an approval's
//! ([`crate::SecuredGateway`]'s step-up), telling `heimdall-feed` how they stepped up.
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

use crate::json::Json;

/// The route that holds every outgoing order.
pub const HOLD_PATH: &str = "/api/v1/heimdall/orders/hold";
/// The route that releases them.
pub const RELEASE_PATH: &str = "/api/v1/heimdall/orders/release";

/// Whether a request body offers a one-time code.
pub fn carries_code(body: &str) -> bool {
    crate::json::parse(body).is_ok_and(|b| b.get("totp").is_some())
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
