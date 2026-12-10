//! `POST /api/v1/activate` — an approved principal activates their account.
//! [RC-29] [NFR-SEC-1] [AC-15.3]
//!
//! Dual-control approval mints a principal's credentials on the gateway and hands the
//! approver a single-use activation code, which they pass to the principal out of
//! band. The principal presents it here with the password they choose: the code is
//! checked in constant time against its stored hash and before its expiry, the
//! password is hashed and stored, the code is spent, and the reply carries the TOTP
//! provisioning URI, so the principal and nobody else holds the second factor. Every
//! failure is one uniform 401 that counts towards the name's lockout, exactly like a
//! login, and every attempt is in the audit ledger. [VLD-ANB-MIDGARD-0002]
//!
//! It is bounded and throttled as a login is: every field is capped before anything
//! keeps or hashes it, each source address draws on the same allowance as its logins,
//! and an attempt is reserved under the throttle's lock before its code is checked.
//! [VLD-ANB-MIDGARD-0005] [VLD-ANB-MIDGARD-0019]
//!
//! The code is checked and the password hashed on a snapshot of the pending
//! activation, without the directory lock, so that work never holds up logins or
//! enrolments; the lock is taken again to commit, and only while the same activation
//! is still pending and unexpired. [NFR-SEC-1]
//!
//! ## Two steps: the factor, then its confirmation (AMN-CRY-045)
//! A request with no `totp` field, and a valid code and acceptable password, is
//! answered `202` with the TOTP provisioning URI and changes nothing. The principal
//! adds it to their authenticator and sends the same request again with `totp`, a code
//! from it: only if that code verifies is the password stored, the activation code
//! spent and the code's step recorded. So an activation never completes with a second
//! factor its owner's authenticator cannot produce (one that computes SHA-1 whatever
//! the URI says, for example).
//!
//! ## Uniform work (AMN-CRY-023)
//! Every request that reaches the check costs exactly one key derivation for the code:
//! the code's verification when an unexpired activation is pending, and the same work
//! spent on nothing otherwise, so an unknown name, an expired activation and a wrong
//! code take the same time. Only a request that completes also hashes the password.
//!
//! ## The password (AMN-CRY-026)
//! The password must pass [`iam::check_new_password`]: length, not one repeated
//! character, not the name, and not on the deny list of known-compromised passwords.

use std::net::SocketAddr;

use fabric::{LedgerStore, ObjectStore};
use iam::{Activation, Directory, PasswordHasher};

use crate::http::{Request, Response};
use crate::json::{parse, Json};
use crate::login_throttle::{
    Outcome, Refusal, MAX_PASSWORD_BYTES, MAX_TOTP_CHARS, MAX_USERNAME_BYTES,
};
use crate::strict_json::{object, only_keys, text};
use crate::{error_json, source_refused, Attempt, SecuredGateway};

/// The issuer named in the TOTP provisioning URI, as `mg-admin` names it.
const TOTP_ISSUER: &str = "Midgard";
/// The longest activation code accepted, in bytes: twice the 32 hex characters an
/// approval mints. [VLD-ANB-MIDGARD-0005]
pub const MAX_ACTIVATION_CODE_BYTES: usize = 64;

impl<S: ObjectStore, L: LedgerStore> SecuredGateway<S, L> {
    pub(crate) fn handle_activate(
        &self,
        req: &Request,
        peer: Option<SocketAddr>,
        now: u64,
    ) -> Response {
        let at = "the activation";
        let fields = parse(&req.body)
            .map_err(|_| "malformed activation body".to_string())
            .and_then(|body| {
                only_keys(
                    object(&body, at)?,
                    at,
                    &["username", "activationCode", "password", "totp"],
                )?;
                let totp = match body.get("totp") {
                    None => None,
                    Some(_) => Some(text(&body, at, "totp")?.to_string()),
                };
                Ok((
                    text(&body, at, "username")?.to_string(),
                    text(&body, at, "activationCode")?.to_string(),
                    text(&body, at, "password")?.to_string(),
                    totp,
                ))
            });
        let (username, code, password, totp) = match fields {
            Ok(fields) => fields,
            Err(e) => return Response::json(400, error_json(&e).encode()),
        };
        // Every field is bounded before the throttle, the directory or the ledger sees
        // it, as a login's are. [VLD-ANB-MIDGARD-0005]
        if username.len() > MAX_USERNAME_BYTES
            || username.chars().any(char::is_control)
            || code.len() > MAX_ACTIVATION_CODE_BYTES
            || password.len() > MAX_PASSWORD_BYTES
            || totp
                .as_ref()
                .is_some_and(|t| t.chars().count() > MAX_TOTP_CHARS)
        {
            return Response::json(
                400,
                error_json("activation fields exceed their limits").encode(),
            );
        }
        // A source past its allowance is refused before any code is checked; it draws
        // on the same allowance as the address's logins. [VLD-ANB-MIDGARD-0005]
        if self.over_source_allowance(req, peer).is_some() {
            return source_refused();
        }
        // A password that may not be kept is refused before any work is spent on it:
        // too short, or on the deny list. It depends on nothing enrolled, so the
        // refusal says nothing about the name. (AMN-CRY-026)
        if let Err(why) = self.acceptable_password(&password, &username) {
            return Response::json(400, error_json(&why).encode());
        }

        let throttled = |seconds: u64| {
            Response::json(
                429,
                error_json(&format!(
                    "too many failed attempts: try again in {seconds} seconds"
                ))
                .encode(),
            )
            .with_retry_after(seconds)
        };
        // The attempt is reserved under the throttle's lock before its code is checked,
        // so attempts arriving together cannot all pass a check made before any of them
        // is recorded. A locked name is refused before its code is checked.
        // [NFR-SEC-1] [VLD-ANB-MIDGARD-0019]
        let begun = self.throttle().begin_attempt(&username, now);
        match begun {
            Ok(()) => {}
            Err(Refusal::Locked { retry_after }) => {
                return self.record_login(
                    &username,
                    "ACTIVATE throttled",
                    throttled(retry_after),
                    now,
                );
            }
            Err(Refusal::Busy { retry_after }) => {
                return Response::json(
                    429,
                    error_json("an activation for this name is already being checked").encode(),
                )
                .with_retry_after(retry_after);
            }
        }
        // Released however the check ends, a panic included, so a slot cannot leak.
        let mut attempt = Attempt {
            throttle: &self.login_throttle,
            username: &username,
            now,
            finished: false,
        };

        // The pending activation as it stands, taken under the directory lock; the code
        // is checked and the password hashed after it is released.
        let pending = self
            .directory
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .enrollment(&username)
            .and_then(|entry| {
                let activation = entry.credentials.activation.clone()?;
                Some((entry.credentials.clone(), activation))
            });
        // Exactly one key derivation for the code, whatever the case. (AMN-CRY-023)
        let code_ok = check_code(
            &self.hasher,
            pending.as_ref().map(|(_, activation)| activation),
            &code,
            now,
        );
        // The first code from the principal's authenticator, if they sent one: it
        // confirms the factor before the activation completes. (AMN-CRY-045)
        let confirmed = match (&pending, code_ok, &totp) {
            (Some((credentials, _)), true, Some(first)) => credentials
                .totp
                .as_ref()
                .and_then(|secret| secret.verify_step(first, now, credentials.totp_last_step))
                .map(Some)
                .ok_or(()),
            _ => Ok(None),
        };
        let checked = match (pending, code_ok, totp.is_some(), confirmed) {
            (Some((credentials, activation)), true, true, Ok(Some(step))) => {
                let mut credentials = credentials;
                credentials.password_hash = self.hasher.hash(password.as_bytes());
                credentials.activation = None; // single use
                credentials.totp_last_step = Some(step);
                Step::Complete(credentials, activation.code_hash)
            }
            (Some((credentials, _)), true, false, _) => Step::Provision(
                credentials
                    .totp
                    .as_ref()
                    .map(|secret| secret.provisioning_uri(TOTP_ISSUER, &username)),
            ),
            _ => Step::Refused,
        };
        self.between_check_and_commit();
        let outcome = match checked {
            Step::Refused => Err(None),
            Step::Provision(uri) => {
                attempt.finish_attempt(Outcome::Error);
                let mut reply = vec![
                    ("state", Json::s("confirm the second factor")),
                    (
                        "next",
                        Json::s(
                            "add the otpauth URI to your authenticator, then send this request \
                             again with \"totp\": a code from it",
                        ),
                    ),
                ];
                if let Some(uri) = &uri {
                    reply.push(("otpauth", Json::s(uri)));
                }
                return self.record_login(
                    &username,
                    "ACTIVATE second factor provisioned",
                    Response::json(202, Json::obj(reply).encode()),
                    now,
                );
            }
            Step::Complete(credentials, code_hash) => {
                let mut directory = self
                    .directory
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                // Committed only while the activation checked is still the one pending
                // and unexpired; one spent or replaced meanwhile is the uniform 401.
                let still_pending = directory
                    .enrollment(&username)
                    .and_then(|entry| entry.credentials.activation.as_ref())
                    .is_some_and(|activation| {
                        activation.code_hash == code_hash && now < activation.expires_at
                    });
                if still_pending {
                    match directory.update_credentials(&username, credentials) {
                        Ok(true) => Ok(()),
                        Ok(false) => Err(None),
                        Err(e) => Err(Some(e)),
                    }
                } else {
                    Err(None)
                }
            }
        };

        let (event, response) = match outcome {
            Ok(()) => {
                attempt.finish_attempt(Outcome::Success);
                (
                    "ACTIVATE succeeded",
                    Response::json(
                        200,
                        Json::obj(vec![
                            ("activated", Json::s(&username)),
                            ("secondFactor", Json::s("totp confirmed")),
                        ])
                        .encode(),
                    ),
                )
            }
            Err(Some(e)) => {
                attempt.finish_attempt(Outcome::Error);
                (
                    "ACTIVATE failed",
                    Response::json(
                        500,
                        error_json(&format!("the activation was not recorded: {e}")).encode(),
                    ),
                )
            }
            Err(None) => match attempt.finish_attempt(Outcome::Failure) {
                Some(seconds) => ("ACTIVATE refused, locked", throttled(seconds)),
                None => (
                    "ACTIVATE refused",
                    Response::json(401, error_json("invalid activation").encode()),
                ),
            },
        };
        self.record_login(&username, event, response, now)
    }
}

/// Where an activation request got to.
enum Step {
    /// Refused: unknown name, no or expired activation, wrong code, or a first code
    /// that does not verify.
    Refused,
    /// The code verified and no first code was sent: the provisioning URI, nothing
    /// changed. (AMN-CRY-045)
    Provision(Option<String>),
    /// The code and the first code verified: the credentials to commit and the hash of
    /// the activation code checked.
    Complete(iam::Credentials, String),
}

/// Whether `code` activates `pending` at `now`, at the cost of exactly one key
/// derivation whatever the answer: the verification when an unexpired activation is
/// pending, the same work spent on nothing otherwise. (AMN-CRY-023) [NFR-SEC-1]
fn check_code(
    hasher: &dyn PasswordHasher,
    pending: Option<&Activation>,
    code: &str,
    now: u64,
) -> bool {
    match pending {
        Some(activation) if now < activation.expires_at => {
            hasher.verify(code.as_bytes(), &activation.code_hash)
        }
        _ => {
            hasher.spend_verification(code.as_bytes());
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// A hasher that counts its key derivations. Its "hash" is the password itself.
    #[derive(Default)]
    struct Counting {
        kdfs: Cell<u32>,
    }

    impl PasswordHasher for Counting {
        fn hash(&self, password: &[u8]) -> String {
            self.kdfs.set(self.kdfs.get() + 1);
            String::from_utf8_lossy(password).into_owned()
        }
        fn verify(&self, password: &[u8], encoded: &str) -> bool {
            self.kdfs.set(self.kdfs.get() + 1);
            password == encoded.as_bytes()
        }
        fn spend_verification(&self, _password: &[u8]) {
            self.kdfs.set(self.kdfs.get() + 1);
        }
    }

    /// (AMN-CRY-023) [NFR-SEC-1] An unknown name, an expired activation, a wrong code
    /// and the right code each cost exactly one key derivation.
    #[test]
    fn every_activation_check_costs_one_key_derivation() {
        let live = Activation {
            code_hash: "right".into(),
            expires_at: 2_000,
            totp_confirmed: false,
        };
        let expired = Activation {
            expires_at: 500,
            ..live.clone()
        };
        let cases: [(&str, Option<&Activation>, &str, bool); 4] = [
            ("unknown name", None, "right", false),
            ("expired", Some(&expired), "right", false),
            ("wrong code", Some(&live), "wrong", false),
            ("right code", Some(&live), "right", true),
        ];
        for (label, pending, code, expected) in cases {
            let hasher = Counting::default();
            assert_eq!(
                check_code(&hasher, pending, code, 1_000),
                expected,
                "{label}"
            );
            assert_eq!(hasher.kdfs.get(), 1, "{label}");
        }
    }
}
