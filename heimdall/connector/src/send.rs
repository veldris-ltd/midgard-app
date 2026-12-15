//! The sending side: an authorised execution becomes a signed order, and its receipt
//! the execution's outcome. [RF-H-4] [FR-H-5]

use std::sync::Arc;
use std::time::Duration;

use heimdall_workflow::{EffectError, Execution};
use policy::{dominates, Clearance};
use pqc_agility::backend::fips::provider as fips_provider;
use service_runtime::client::{call_tracked, CallError};
use service_runtime::marking::parse_marking;
use service_runtime::{unix_seconds, ServiceIdentity};

use crate::config::{Connector, Route};
use crate::order::{Order, Receipt, ReceiptStatus};
use crate::receiver::{reply, SUBMIT_ORDER};

/// Sends orders as one mesh identity.
#[derive(Clone)]
pub struct Sender(Arc<ServiceIdentity>);

impl Sender {
    /// Send as `identity`.
    pub fn new(identity: Arc<ServiceIdentity>) -> Self {
        Self(identity)
    }

    /// Send `execution` through `connector`, marked `marking`
    /// (`BAND[:COMPARTMENT,...]`), and wait for the receipt. Parameters named with a
    /// leading `_` are Heimdall's own and are not sent.
    ///
    /// The parameters are checked again here, and an order marked above what the
    /// receiver may be sent never leaves. `still` is asked at the last moment, once the
    /// channel is open and the order is about to be written: an error there stops it.
    pub fn send(
        &self,
        connector: &Connector,
        execution: &Execution,
        marking: &str,
        still: &dyn Fn() -> Result<(), String>,
    ) -> Result<String, EffectError> {
        let not_sent = EffectError::NotSent;
        let route = connector
            .route
            .as_ref()
            .ok_or_else(|| not_sent("this action type has no receiver".into()))?;
        let action = &execution.action;
        let order = Order {
            ticket: action.id.clone(),
            receiver: route.server.clone(),
            action_type: action.action_type.clone(),
            mode: connector.mode,
            params: action
                .params
                .iter()
                .filter(|(k, _)| !k.starts_with('_'))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            rationale: action.rationale.clone(),
            marking: marking.to_string(),
            authorised_by: execution.authorised_by.clone(),
            executed_by: execution.executed_by.clone(),
            authorised_at: execution.authorised_at,
            expires_at: execution.expires_at,
        };
        connector.params.check(&order.params).map_err(not_sent)?;
        may_be_sent(route, marking).map_err(not_sent)?;
        let signed = order
            .sign(&self.0.cert, &self.0.signing_key)
            .map_err(not_sent)?;

        let answer = call_tracked(
            &self.0,
            &route.addr,
            &route.server,
            &route.purpose,
            SUBMIT_ORDER,
            &signed,
            Duration::from_secs(route.timeout),
            still,
        )
        .map_err(|e| match e {
            CallError::NotSent(m) => EffectError::NotSent(m),
            CallError::Unanswered(m) => EffectError::Unconfirmed(m),
        })?;
        let (code, body) = answer
            .split_first()
            .ok_or_else(|| EffectError::Unconfirmed("an empty answer".into()))?;
        let said = || -> String { String::from_utf8_lossy(body).chars().take(256).collect() };
        match *code {
            reply::RECEIPT => {}
            // Refused before the order was considered.
            reply::DENIED | reply::MALFORMED => return Err(not_sent(said())),
            _ => return Err(EffectError::Unconfirmed(said())),
        }
        let receipt = Receipt::verify(
            body,
            &self.0.anchor,
            &order,
            &fips_provider(),
            unix_seconds(),
        )
        .map_err(|e| EffectError::Unconfirmed(format!("the receipt was not accepted: {e}")))?;
        let line = format!(
            "{} by {}: {}",
            receipt.status.label(),
            route.server,
            receipt.detail
        );
        match receipt.status {
            ReceiptStatus::Accepted | ReceiptStatus::Completed => Ok(line),
            ReceiptStatus::Declined | ReceiptStatus::Failed => Err(EffectError::Rejected(line)),
        }
    }
}

fn may_be_sent(route: &Route, marking: &str) -> Result<(), String> {
    let marking = parse_marking(marking)?;
    let ceiling = Clearance {
        level: route.max_marking.level,
        compartments: route.max_marking.compartments.clone(),
    };
    if dominates(&ceiling, &marking) {
        Ok(())
    } else {
        Err(format!(
            "the action is marked above what {} may be sent",
            route.server
        ))
    }
}
