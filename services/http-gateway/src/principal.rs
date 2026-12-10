//! The rest of a principal's life at the edge (AMN-CRY-004): the directory changes an
//! approved lifecycle request makes, the self-service password change, and what a
//! token must satisfy to open a session. [AC-RF-IAM-1c] [RC-29] [NFR-SEC-1]
//!
//! ## Password change
//! `POST /api/v1/password {"currentPassword", "newPassword", "totp"}` with the bearer.
//! The bearer names the principal; the current password and a fresh one-time code are
//! checked exactly as at login, on a snapshot outside the directory lock, and the
//! attempt counts towards the name's lockout like one. The new password must pass
//! [`iam::check_new_password`], deny list included (AMN-CRY-026). It is committed only
//! while the enrollment is still the one checked: the new hash replaces the old one,
//! the code's step is spent, and the session generation is raised, so every token
//! issued before, the one presented included, is refused from the next request on.
//! Every outcome is in the audit ledger.
//!
//! ## Tokens
//! A token verifies under the current token key or one rotated out but still trusted
//! ([`SecuredGateway::with_previous_token_keys`]), names this edge as its audience and,
//! where the issuer is known, that issuer (AMN-CRY-020).

use std::net::SocketAddr;
use std::path::Path;

use fabric::{LedgerStore, ObjectStore};
use iam::{
    check_new_password, Authenticator, Credentials, DenyList, Directory, InMemoryDirectory,
    MfaProof, PasswordHasher, TokenClaims, TokenError,
};
use pqc_agility::{CryptoProvider, VerifyingKey};

use crate::admin_api::PrincipalChange;
use crate::http::{Request, Response};
use crate::json::{parse, Json};
use crate::login_throttle::{Outcome, Refusal, MAX_PASSWORD_BYTES, MAX_TOTP_CHARS};
use crate::strict_json::{object, only_keys, text};
use crate::{error_json, source_refused, Attempt, Logins, RequestContext, SecuredGateway};

impl Logins {
    /// Whether this is the in-memory development directory, the one place a
    /// password-only principal may log in. (AMN-CRY-005)
    pub(crate) fn is_development(&self) -> bool {
        matches!(self, Logins::InMemory(_))
    }

    /// Apply an approved lifecycle change to `subject`. `Ok(false)` if they are not
    /// enrolled. Re-activation keeps the attributes, replaces the credentials with the
    /// fresh ones given, lifts a disablement and raises the session generation.
    /// (AMN-CRY-004) [AC-RF-IAM-1c]
    pub(crate) fn apply_change(
        &mut self,
        subject: &str,
        change: PrincipalChange,
    ) -> Result<bool, String> {
        let Some(entry) = self.enrollment(subject) else {
            return Ok(false);
        };
        let generation = entry.credentials.generation.saturating_add(1);
        match (self, change) {
            (Logins::Durable(d), PrincipalChange::Disable) => {
                d.set_disabled(subject, true).map_err(|e| e.to_string())
            }
            (Logins::Durable(d), PrincipalChange::Remove) => {
                d.remove(subject).map_err(|e| e.to_string())
            }
            // Removal shreds the principal's data key; erasure is the same change,
            // recorded under the subject's pseudonym. (AMN-SOC-009)
            (Logins::Durable(d), PrincipalChange::Erase) => d
                .erase(subject)
                .map(|p| p.is_some())
                .map_err(|e| e.to_string()),
            (Logins::Durable(d), PrincipalChange::RevokeSessions) => d
                .revoke_sessions(subject)
                .map(|g| g.is_some())
                .map_err(|e| e.to_string()),
            (Logins::Durable(d), PrincipalChange::Reactivate(credentials)) => d
                .update_credentials(subject, reactivated(credentials, generation))
                .map_err(|e| e.to_string()),
            (Logins::InMemory(d), PrincipalChange::Disable) => Ok(d.set_disabled(subject, true)),
            (Logins::InMemory(d), PrincipalChange::Remove | PrincipalChange::Erase) => {
                Ok(d.remove(subject).is_some())
            }
            (Logins::InMemory(d), PrincipalChange::RevokeSessions) => {
                Ok(d.revoke_sessions(subject).is_some())
            }
            (Logins::InMemory(d), PrincipalChange::Reactivate(credentials)) => {
                Ok(d.update_credentials(subject, reactivated(credentials, generation)))
            }
        }
    }
}

/// The header that marks a response as sample data. (AMN-CRY-040)
pub const SAMPLE_HEADER: &str = "X-Sample-Data";

/// Each row of `rows` with `"sample": true`. (AMN-CRY-040)
fn labelled(rows: Json) -> Json {
    match rows {
        Json::Arr(items) => Json::Arr(
            items
                .into_iter()
                .map(|item| match item {
                    Json::Obj(mut fields) => {
                        fields.push(("sample".to_string(), Json::Bool(true)));
                        Json::Obj(fields)
                    }
                    other => other,
                })
                .collect(),
        ),
        other => other,
    }
}

/// Fresh credentials for a re-activation, at `generation` and enabled.
fn reactivated(credentials: Credentials, generation: u64) -> Credentials {
    Credentials {
        generation,
        disabled: false,
        ..credentials
    }
}

/// Verify a token under `keys` without an issuer to compare against: a verify-only
/// edge built without one. The audience is still checked. (AMN-CRY-020)
pub(crate) fn verify_any_issuer(
    provider: &CryptoProvider,
    keys: &[VerifyingKey],
    bytes: &[u8],
    now: u64,
) -> Result<TokenClaims, TokenError> {
    let claims = keys
        .iter()
        .find_map(|vk| iam::verify_token(provider, vk, bytes, now).ok())
        .ok_or_else(|| {
            keys.first()
                .map(|vk| iam::verify_token(provider, vk, bytes, now))
                .and_then(Result::err)
                .unwrap_or(TokenError::BadSignature)
        })?;
    if claims.audience != iam::GATEWAY_AUDIENCE {
        return Err(TokenError::WrongAudience);
    }
    Ok(claims)
}

impl<S: ObjectStore, L: LedgerStore> SecuredGateway<S, L> {
    /// Keep accepting tokens signed by `keys`, token keys rotated out, beside the
    /// current one, until the last token each signed has expired (at most the token
    /// lifetime after the rotation); then drop them. (AMN-CRY-020)
    pub fn with_previous_token_keys(
        mut self,
        keys: impl IntoIterator<Item = VerifyingKey>,
    ) -> Self {
        self.previous_token_keys = keys.into_iter().collect();
        self
    }

    /// Require tokens to name `issuer`, for a verify-only edge that mints none: one
    /// that mints requires its own IdP's id already. (AMN-CRY-020)
    pub fn with_token_issuer(mut self, issuer: &str) -> Self {
        self.token_issuer = Some(issuer.to_string());
        self
    }

    /// Refuse the passwords in `list`, beside the built-in ones, at activation and at
    /// a password change. (AMN-CRY-026)
    pub fn with_password_denylist(mut self, list: DenyList) -> Self {
        self.deny_list = list;
        self
    }

    /// Load the deny list from `path` if it exists; the built-in one otherwise.
    /// (AMN-CRY-026)
    pub fn with_password_denylist_file(self, path: &Path) -> Result<Self, String> {
        if !path.exists() {
            return Ok(self);
        }
        Ok(self.with_password_denylist(DenyList::from_file(path)?))
    }

    /// Keep name locks in the sealed journal at `path`, restoring the live ones now,
    /// so a restart does not clear an active lock. (AMN-CRY-024) [NFR-SEC-1]
    pub fn with_login_lock_journal(
        mut self,
        path: &Path,
        sealer: Box<dyn audit_writer::Sealer>,
    ) -> Result<Self, String> {
        let throttle =
            crate::login_throttle::LoginThrottle::open_persisted(path, sealer, crate::now_secs())?;
        self.login_throttle = std::sync::Mutex::new(throttle);
        Ok(self)
    }

    /// Serve `GET /api/v1/keys` from `inventory`, the keys the state directory holds
    /// ([`crate::credentials::key_inventory`]). (AMN-CRY-040)
    pub fn with_key_inventory(mut self, inventory: Json) -> Self {
        self.key_inventory = Some(inventory);
        self
    }

    /// Serve the fixed key read model, each row and the response labelled as sample
    /// data, where no inventory is wired: for the development gateway. (AMN-CRY-040)
    pub fn with_sample_read_models(mut self) -> Self {
        self.sample_read_models = true;
        self
    }

    /// `GET /api/v1/keys`: the state directory's keys, the labelled sample on the
    /// development gateway, and 404 anywhere else. (AMN-CRY-040) [AC-M-4]
    pub(crate) fn keys_view(&self) -> Response {
        match (&self.key_inventory, self.sample_read_models) {
            (Some(inventory), _) => Response::ok(inventory.encode()),
            (None, true) => Response::ok(labelled(self.state.keys()).encode())
                .with_header(SAMPLE_HEADER, "true"),
            (None, false) => Response::json(
                404,
                error_json("no key inventory is served by this gateway").encode(),
            ),
        }
    }

    /// `GET /api/v1/identities`: the principals the login directory enrols, with their
    /// roles, clearance and state; never fixed data. (AMN-CRY-040) [AC-M-4]
    pub(crate) fn identities_view(&self) -> Response {
        let directory = self.recover(&self.directory, "directory");
        let subjects: Vec<String> = match &*directory {
            Logins::InMemory(d) => d.subjects().map(str::to_string).collect(),
            Logins::Durable(d) => d.subjects().map(str::to_string).collect(),
        };
        let rows = subjects
            .iter()
            .filter_map(|subject| {
                let entry = directory.enrollment(subject)?;
                let c = &entry.credentials;
                let status = if c.disabled {
                    "disabled"
                } else if c.activation.is_some() {
                    "waiting to activate"
                } else if !c.has_mfa() && !directory.is_development() {
                    "no second factor"
                } else {
                    "active"
                };
                let roles: Vec<&str> = entry.user.roles.iter().map(|r| r.0.as_str()).collect();
                let purposes: Vec<&str> =
                    entry.user.purposes.iter().map(|p| p.0.as_str()).collect();
                Some(Json::obj(vec![
                    ("subject", Json::s(subject)),
                    ("kind", Json::s("user")),
                    (
                        "clearance",
                        Json::s(crate::enclosure::band(entry.user.clearance.level)),
                    ),
                    ("roles", Json::Arr(roles.into_iter().map(Json::s).collect())),
                    (
                        "groups",
                        Json::Arr(purposes.into_iter().map(Json::s).collect()),
                    ),
                    ("status", Json::s(status)),
                    ("lastSeen", Json::s("")),
                ]))
            })
            .collect();
        Response::ok(Json::Arr(rows).encode())
    }

    /// Let password-only principals log in against a durable directory too. For tests
    /// whose subject is the state directory or the ledger, not authentication; nothing
    /// in a deployment calls it, and it exists only with the `test-hooks` feature,
    /// which a release build cannot carry. (AMN-CRY-005) (AMN-CRY-044) [NFR-SEC-1]
    #[cfg(any(test, feature = "test-hooks"))]
    #[doc(hidden)]
    pub fn allow_password_only_logins_for_tests(&self) {
        self.password_only_for_tests
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Whether a password-only principal may log in: in the development directory of a
    /// `dev-demo` build, or where a test has allowed it in a `test-hooks` build. A
    /// release build has neither feature, so there the second factor is always
    /// required. (AMN-CRY-005) (AMN-CRY-044) [NFR-SEC-1]
    pub(crate) fn password_only_allowed(&self, development: bool) -> bool {
        let development_allowed = cfg!(any(test, feature = "dev-demo")) && development;
        let tests_allowed = cfg!(any(test, feature = "test-hooks"))
            && self
                .password_only_for_tests
                .load(std::sync::atomic::Ordering::SeqCst);
        development_allowed || tests_allowed
    }

    /// Whether `password` may be chosen by `account`. (AMN-CRY-026)
    pub(crate) fn acceptable_password(&self, password: &str, account: &str) -> Result<(), String> {
        check_new_password(password, account, &self.deny_list)
    }

    /// `POST /api/v1/password`: see the module docs. (AMN-CRY-004) [AC-RF-IAM-1c]
    pub(crate) fn handle_password_change(
        &self,
        req: &Request,
        peer: Option<SocketAddr>,
        rc: &RequestContext,
        now: u64,
    ) -> Response {
        let Some(idp) = &self.idp else {
            return Response::json(
                501,
                error_json("passwords are not managed on this edge").encode(),
            );
        };
        let claims = match self.authenticate(req, rc, now) {
            Ok(claims) => claims,
            Err(resp) => return resp,
        };
        let subject = claims.subject.clone();
        let at = "the password change";
        let fields = parse(&req.body)
            .map_err(|_| "malformed password change body".to_string())
            .and_then(|body| {
                only_keys(
                    object(&body, at)?,
                    at,
                    &["currentPassword", "newPassword", "totp"],
                )?;
                Ok((
                    text(&body, at, "currentPassword")?.to_string(),
                    text(&body, at, "newPassword")?.to_string(),
                    text(&body, at, "totp")?.to_string(),
                ))
            });
        let (current, new, code) = match fields {
            Ok(fields) => fields,
            Err(e) => return Response::json(400, error_json(&e).encode()),
        };
        if current.len() > MAX_PASSWORD_BYTES
            || new.len() > MAX_PASSWORD_BYTES
            || code.chars().count() > MAX_TOTP_CHARS
        {
            return Response::json(
                400,
                error_json("password change fields exceed their limits").encode(),
            );
        }
        if self.over_source_allowance(req, peer).is_some() {
            return source_refused();
        }
        if let Err(why) = self.acceptable_password(&new, &subject) {
            return Response::json(400, error_json(&why).encode());
        }
        if new == current {
            return Response::json(
                400,
                error_json("the new password must differ from the current one").encode(),
            );
        }

        let begun = self.throttle().begin_attempt(&subject, now);
        match begun {
            Ok(()) => {}
            Err(Refusal::Locked { retry_after }) | Err(Refusal::Busy { retry_after }) => {
                return Response::json(
                    429,
                    error_json("too many attempts for this name: try again later").encode(),
                )
                .with_retry_after(retry_after);
            }
        }
        let mut attempt = Attempt {
            throttle: &self.login_throttle,
            username: &subject,
            now,
            finished: false,
        };

        // Checked on a snapshot, outside the directory lock, as a login is.
        let checked = self
            .recover(&self.directory, "directory")
            .enrollment(&subject)
            .cloned();
        let mut snapshot = InMemoryDirectory::new();
        if let Some(entry) = &checked {
            snapshot.enroll(&subject, entry.clone());
        }
        let development =
            self.password_only_allowed(self.recover(&self.directory, "directory").is_development());
        let verified = Authenticator::new(idp, &snapshot, &self.hasher)
            .allow_password_only_for_development(development)
            .verify_factors(&subject, current.as_bytes(), MfaProof::Totp(code), now);
        let new_hash = verified.is_ok().then(|| self.hasher.hash(new.as_bytes()));
        self.between_check_and_commit();

        let outcome: Result<(), Option<String>> = match (verified, checked, new_hash) {
            (Ok(verified), Some(checked), Some(new_hash)) => {
                let mut directory = self.recover(&self.directory, "directory");
                if directory.enrollment(&subject) != Some(&checked) {
                    Err(None)
                } else {
                    let step = verified.totp_step;
                    let spent = match step {
                        Some(step) => directory.record_totp_step(&subject, step),
                        None => Ok(true),
                    };
                    match spent {
                        Ok(true) => {
                            let mut credentials = checked.credentials.clone();
                            if let Some(step) = step {
                                credentials.totp_last_step = Some(step);
                            }
                            credentials.password_hash = new_hash;
                            credentials.generation = credentials.generation.saturating_add(1);
                            match directory.update_credentials(&subject, credentials) {
                                Ok(true) => Ok(()),
                                Ok(false) => Err(None),
                                Err(e) => Err(Some(e)),
                            }
                        }
                        Ok(false) => Err(None),
                        Err(e) => Err(Some(e)),
                    }
                }
            }
            _ => Err(None),
        };

        let (event, response) = match outcome {
            Ok(()) => {
                attempt.finish_attempt(Outcome::Success);
                (
                    "PASSWORD changed, sessions ended",
                    Response::json(
                        200,
                        Json::obj(vec![
                            ("changed", Json::s(&subject)),
                            ("signInAgain", Json::Bool(true)),
                        ])
                        .encode(),
                    ),
                )
            }
            Err(Some(e)) => {
                attempt.finish_attempt(Outcome::Error);
                (
                    "PASSWORD change failed",
                    Response::internal(format!("the password change was not recorded: {e}")),
                )
            }
            Err(None) => match attempt.finish_attempt(Outcome::Failure) {
                Some(seconds) => (
                    "PASSWORD change refused, locked",
                    Response::json(
                        429,
                        error_json("too many attempts for this name: try again later").encode(),
                    )
                    .with_retry_after(seconds),
                ),
                None => (
                    "PASSWORD change refused",
                    Response::json(401, error_json("invalid credentials").encode()),
                ),
            },
        };
        self.record_login(&subject, event, response, now)
    }
}
