//! A request the gateway relays for a user it signed in: who the user is, and what they
//! ask. A service takes one only from a peer whose roles its policy permits to
//! [`RELAY`], then authorises and audits the request as the user, by their roles, at the
//! meet of their clearance and the clearance the channel certified for the relaying peer,
//! so relaying never raises what may be read. [RF-CA-10] [NFR-SEC-1] [NFR-SEC-2]

use std::collections::BTreeSet;

use governance::{AuditContext, GovContext};
use policy::{meet, Clearance, Purpose, Role};

use crate::json::Json;
use crate::marking::parse_marking;

/// The method a relayed request is sent with, and the policy action the relaying peer
/// must be permitted.
pub const RELAY: &str = "Relay";

/// A relayed request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relayed {
    /// The principal audited and recorded: `user:<subject>`.
    pub subject: String,
    /// The user's roles, which policy is checked against.
    pub roles: BTreeSet<Role>,
    /// The clearance the user reads at: never above the relaying peer's.
    pub clearance: Clearance,
    /// The method asked for.
    pub method: String,
    /// Its payload.
    pub payload: String,
    /// How the user stepped up at the gateway, if they did.
    pub step_up: Option<String>,
}

impl Relayed {
    /// Read an envelope relayed by a peer cleared to `relay`:
    /// `{"user": {"subject", "roles": [...], "clearance": "BAND[:C,...]"}, "method",
    /// "payload", "stepUp"?}`.
    pub fn read(body: &Json, relay: &Clearance) -> Result<Self, String> {
        let user = body.get("user").ok_or("'user' is required")?;
        let subject = user
            .str_field("subject")
            .ok_or("'user.subject' is required")?;
        if subject.is_empty()
            || subject.chars().count() > 128
            || subject.chars().any(char::is_control)
        {
            return Err("'user.subject' must be 1 to 128 printable characters".into());
        }
        let roles: BTreeSet<Role> = match user.get("roles") {
            Some(Json::Arr(items)) => items
                .iter()
                .map(|r| r.as_str().map(|r| Role(r.to_string())))
                .collect::<Option<_>>()
                .ok_or("'user.roles' must be strings")?,
            _ => return Err("'user.roles' is required".into()),
        };
        let marking = parse_marking(
            user.str_field("clearance")
                .ok_or("'user.clearance' is required")?,
        )
        .map_err(|e| format!("'user.clearance': {e}"))?;
        let clearance = meet(
            &Clearance {
                level: marking.level,
                compartments: marking.compartments,
            },
            relay,
        );
        let method = body
            .str_field("method")
            .ok_or("'method' is required")?
            .to_string();
        let payload = match body.get("payload") {
            None | Some(Json::Null) => String::new(),
            Some(Json::Str(s)) => s.clone(),
            Some(_) => return Err("'payload' must be a string".into()),
        };
        let step_up = match body.get("stepUp") {
            None | Some(Json::Null) => None,
            Some(Json::Str(s)) if !s.is_empty() && s.len() <= 32 => Some(s.clone()),
            Some(_) => return Err("'stepUp' must be a short string".into()),
        };
        Ok(Self {
            subject: format!("user:{subject}"),
            roles,
            clearance,
            method,
            payload,
            step_up,
        })
    }

    /// The context the request is authorised and audited under, for `purpose`.
    pub fn context(&self, purpose: &Purpose) -> GovContext {
        GovContext {
            subject: self.subject.clone(),
            roles: self.roles.clone(),
            clearance: self.clearance.clone(),
            purpose: purpose.clone(),
        }
    }
}

/// What a relayed request's ledger entry says of the peer that relayed it.
pub fn relayed_by(peer: &str) -> AuditContext {
    AuditContext {
        source: Some(format!("relay:{peer}")),
        ..AuditContext::default()
    }
}

#[cfg(test)]
mod tests {
    use policy::{ClassificationLevel, Compartment};

    use super::*;
    use crate::json::parse;

    const ENVELOPE: &str = r#"{"user":{"subject":"olive","roles":["operator"],"clearance":"restricted:A,B"},"method":"M","payload":"p","stepUp":"totp"}"#;

    #[test]
    fn a_relayed_user_reads_at_no_more_than_the_relay_is_cleared_for() {
        let relay = Clearance {
            level: ClassificationLevel(1),
            compartments: [Compartment("B".into()), Compartment("C".into())]
                .into_iter()
                .collect(),
        };
        let r = Relayed::read(&parse(ENVELOPE).unwrap(), &relay).unwrap();
        assert_eq!(r.subject, "user:olive");
        assert_eq!(r.clearance.level, ClassificationLevel(1));
        assert_eq!(
            r.clearance.compartments,
            [Compartment("B".into())].into_iter().collect()
        );
        assert_eq!((r.method.as_str(), r.payload.as_str()), ("M", "p"));
        assert_eq!(r.step_up.as_deref(), Some("totp"));
    }

    #[test]
    fn an_envelope_that_does_not_name_its_user_is_refused() {
        let relay = Clearance {
            level: ClassificationLevel(3),
            compartments: BTreeSet::new(),
        };
        for (from, to) in [
            (r#""subject":"olive","#, ""),
            ("olive", ""),
            ("olive", r"ol\nive"),
            (r#"["operator"]"#, "[1]"),
            (r#""roles":["operator"],"#, ""),
            ("restricted:A,B", "secret"),
            (r#""method":"M","#, ""),
            (r#""payload":"p""#, r#""payload":1"#),
            (r#""stepUp":"totp""#, r#""stepUp":"""#),
        ] {
            let bad = ENVELOPE.replacen(from, to, 1);
            assert_ne!(bad, ENVELOPE);
            assert!(
                Relayed::read(&parse(&bad).unwrap(), &relay).is_err(),
                "{bad}"
            );
        }
    }
}
