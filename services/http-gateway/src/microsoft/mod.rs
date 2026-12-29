//! Sign in with Microsoft 365. [RF-IAM-4] [RC-29]
//!
//! Off unless the deployment gives the gateway a way to Microsoft (`--microsoft-via`)
//! and the address people open Midgard at (`--microsoft-origin`), and two administrators
//! have added an organisation. Password sign-in is always there beside it.
//!
//! The browser is sent to Microsoft and back (OAuth 2.0 authorization code with PKCE).
//! The gateway keeps the state, the nonce and the PKCE verifier, and redeems the code
//! itself with the organisation's secret; the browser holds one random `HttpOnly`,
//! `SameSite=Lax` cookie that names the attempt, and no address ever carries a token.
//! Back on the page, `POST /api/v1/auth/microsoft/finish` exchanges the attempt, once,
//! for the same kind of session a password gives.
//!
//! Microsoft says who someone is; Midgard decides what they may do. A person is matched
//! by the identifiers in [`token::Identity`], and one nobody has approved is put on the
//! asking list and gets nothing. A session never exceeds the organisation's ceiling.
//!
//! No lock is held while Microsoft is being asked.

mod client;
mod rs256;
pub(crate) mod store;
pub(crate) mod token;

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Mutex;

use iam::enc::b64url;
use iam::{Directory, Enrollment};
use policy::{ClassificationLevel, Purpose};
use pqc_agility::hash::{ct_eq, sha256};
use pqc_agility::{OsRng, Rng};

use self::store::{who, Store};
use self::token::{Identity, Key};
use crate::http::{Request, Response};
use crate::json::{parse, Json};
use crate::login_throttle::Outcome;
use crate::{error_json, hex_encode, SecuredGateway, LOGIN_PURPOSE, TOKEN_TTL};
use fabric::{LedgerStore, ObjectStore};

/// The browser's half of an attempt. `__Host-` keeps other hosts from setting it.
const COOKIE: &str = "__Host-midgard-microsoft";
/// How long an attempt may take, in seconds: time to sign in at Microsoft.
const ATTEMPT_TTL: u64 = 600;
/// The most attempts under way at once; past it, the oldest is dropped.
const MAX_ATTEMPTS: usize = 2_048;
/// Wrong one-time codes one attempt may give.
const MAX_WRONG_CODES: u8 = 5;
/// How long an organisation's keys are kept before they are fetched again, in seconds.
const KEYS_TTL: u64 = 24 * 60 * 60;
/// Where Microsoft sends the browser back to, under the origin.
const CALLBACK: &str = "/api/v1/auth/microsoft/callback";

/// Microsoft sign-in as this gateway serves it.
pub struct Microsoft {
    /// The outbound broker and the origin people use, when the deployment has them.
    way: Option<(String, String)>,
    pub(crate) store: Mutex<Store>,
    attempts: Mutex<BTreeMap<String, Attempt>>,
    keys: Mutex<BTreeMap<String, (Vec<Key>, u64)>>,
}

struct Attempt {
    organisation: String,
    state: String,
    nonce: String,
    verifier: String,
    expires: u64,
    wrong_codes: u8,
    stage: Stage,
}

#[derive(Clone)]
enum Stage {
    /// Sent to Microsoft.
    Started,
    /// Back, and being checked.
    Checking,
    /// Microsoft vouched for them, and they are known here.
    Known {
        tenant: String,
        object: String,
        /// Whether Microsoft said multi-factor authentication was passed.
        mfa: bool,
    },
    /// They are asking for access.
    Asking,
    /// It ended, and why.
    Refused(&'static str),
}

impl Microsoft {
    /// Over the sealed records in `store`, with no way to Microsoft yet.
    pub fn new(store: Store) -> Self {
        Self {
            way: None,
            store: Mutex::new(store),
            attempts: Mutex::new(BTreeMap::new()),
            keys: Mutex::new(BTreeMap::new()),
        }
    }

    /// Whether the deployment gave a way to Microsoft.
    pub(crate) fn has_way(&self) -> bool {
        self.way.is_some()
    }

    fn keys_for(&self, via: &str, tenant: &str, id: &str, now: u64) -> Result<Vec<Key>, String> {
        let lock = || self.keys.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((keys, at)) = lock().get(tenant) {
            if now < at.saturating_add(KEYS_TTL) && keys.iter().any(|k| k.is(id)) {
                return Ok(keys.clone());
            }
        }
        let text = client::get(via, &format!("/{tenant}/discovery/v2.0/keys"))?;
        let keys = token::read_keys(&text)?;
        lock().insert(tenant.to_string(), (keys.clone(), now));
        Ok(keys)
    }
}

fn random() -> [u8; 32] {
    let mut bytes = [0u8; 32];
    OsRng.fill(&mut bytes);
    bytes
}

/// Whether `origin` is one Microsoft sends people back to: https, or http on localhost.
pub fn check_origin(origin: &str) -> Result<(), String> {
    let host = origin.strip_prefix("https://").or_else(|| {
        origin
            .strip_prefix("http://")
            .filter(|h| h.split(':').next() == Some("localhost"))
    });
    match host {
        Some(h)
            if !h.is_empty()
                && h.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':')) =>
        {
            Ok(())
        }
        _ => Err(format!(
            "--microsoft-origin is the address people open Midgard at, such as \
             https://midgard.example.org with no path, not \"{origin}\""
        )),
    }
}

impl<S: ObjectStore, L: LedgerStore> SecuredGateway<S, L> {
    /// Keep Microsoft sign-in's records in `store`. Without a way to Microsoft nobody
    /// signs in through it, but the sessions its administrators ended stay ended.
    pub(crate) fn with_microsoft(mut self, store: Store) -> Self {
        self.microsoft = Some(Microsoft::new(store));
        self
    }

    /// Reach Microsoft through the broker at `via`, for people who open Midgard at
    /// `origin`.
    pub fn with_microsoft_way(mut self, via: String, origin: String) -> Self {
        if let Some(m) = &mut self.microsoft {
            m.way = Some((via, origin));
        }
        self
    }

    /// Whether anyone can sign in with Microsoft now, so this server reaches outside.
    pub(crate) fn microsoft_is_on(&self) -> bool {
        self.microsoft.as_ref().is_some_and(|m| {
            m.has_way()
                && self
                    .recover(&m.store, "microsoft")
                    .organisations()
                    .next()
                    .is_some()
        })
    }

    /// `GET /api/v1/auth/options`: the ways to sign in, for the sign-in page.
    pub(crate) fn sign_in_options(&self) -> Response {
        let mut fields = vec![("password", Json::Bool(self.idp.is_some()))];
        if let Some((m, (_, origin))) = self
            .microsoft
            .as_ref()
            .and_then(|m| m.way.as_ref().map(|way| (m, way)))
        {
            let organisations = self
                .recover(&m.store, "microsoft")
                .organisations()
                .map(|o| Json::obj(vec![("id", Json::s(&o.id)), ("name", Json::s(&o.name))]))
                .collect();
            fields.push(("microsoft", Json::Arr(organisations)));
            // Microsoft sends people back here alone, so a page opened at any other
            // address offers no button.
            fields.push(("origin", Json::s(origin)));
        }
        Response::ok(Json::obj(fields).encode())
    }

    /// `/api/v1/auth/microsoft/...`: start, callback and finish.
    pub(crate) fn handle_microsoft(
        &self,
        req: &Request,
        peer: Option<SocketAddr>,
        now: u64,
    ) -> Response {
        let Some((m, via, origin)) = self
            .microsoft
            .as_ref()
            .and_then(|m| m.way.as_ref().map(|(via, origin)| (m, via, origin)))
        else {
            return Response::json(
                404,
                error_json("Microsoft sign-in is not served by this gateway").encode(),
            );
        };
        if self.over_source_allowance(req, peer).is_some() {
            self.count_login("source_throttled");
            return match req.method.as_str() {
                "GET" => back(origin, "busy"),
                _ => crate::source_refused(),
            };
        }
        match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/api/v1/auth/microsoft/start") => self.microsoft_start(m, origin, req, now),
            ("GET", CALLBACK) => self.microsoft_callback(m, via, origin, req, now),
            ("POST", "/api/v1/auth/microsoft/finish") => {
                // The cookie is never sent across sites; this says so again.
                if req.origin.as_deref().is_some_and(|o| o != origin) {
                    return Response::json(403, error_json("wrong origin").encode());
                }
                self.microsoft_finish(m, req, now)
            }
            _ => Response::json(404, error_json("no such route").encode()),
        }
    }

    fn microsoft_start(&self, m: &Microsoft, origin: &str, req: &Request, now: u64) -> Response {
        let chosen = {
            let store = self.recover(&m.store, "microsoft");
            match req.query_param("organisation") {
                Some(id) => store.organisation(&id).cloned(),
                // One organisation needs no naming.
                None => {
                    let mut all = store.organisations();
                    all.next().filter(|_| all.next().is_none()).cloned()
                }
            }
        };
        let Some(org) = chosen else {
            return back(origin, "off");
        };
        let (cookie, state) = (hex_encode(&random()), b64url(&random()));
        let (nonce, verifier) = (b64url(&random()), b64url(&random()));
        let query = [
            ("client_id", org.client.as_str()),
            ("response_type", "code"),
            ("redirect_uri", &format!("{origin}{CALLBACK}")),
            ("response_mode", "query"),
            ("scope", "openid profile"),
            ("state", &state),
            ("nonce", &nonce),
            ("code_challenge", &b64url(&sha256(verifier.as_bytes()))),
            ("code_challenge_method", "S256"),
            // On a shared computer, say who is signing in rather than assume.
            ("prompt", "select_account"),
        ]
        .map(|(k, v)| format!("{k}={}", client::encode(v)))
        .join("&");
        let to = format!(
            "https://{}/{}/oauth2/v2.0/authorize?{query}",
            token::HOST,
            org.tenant
        );
        let mut attempts = self.recover(&m.attempts, "microsoft-attempts");
        attempts.retain(|_, a| a.expires > now);
        if attempts.len() >= MAX_ATTEMPTS {
            let oldest = attempts
                .iter()
                .min_by_key(|(_, a)| a.expires)
                .map(|(k, _)| k.clone());
            oldest.and_then(|k| attempts.remove(&k));
        }
        attempts.insert(
            cookie.clone(),
            Attempt {
                organisation: org.id,
                state,
                nonce,
                verifier,
                expires: now + ATTEMPT_TTL,
                wrong_codes: 0,
                stage: Stage::Started,
            },
        );
        Response::redirect(&to).with_header(
            "Set-Cookie",
            &format!(
                "{COOKIE}={cookie}; Path=/; Max-Age={ATTEMPT_TTL}; HttpOnly; Secure; SameSite=Lax"
            ),
        )
    }

    /// Microsoft sent the browser back. Only the browser that started, answering the
    /// state it was given, gets further, and once.
    fn microsoft_callback(
        &self,
        m: &Microsoft,
        via: &str,
        origin: &str,
        req: &Request,
        now: u64,
    ) -> Response {
        let param = |key: &str| req.query_param(key).and_then(|v| client::decode(&v));
        let Some(cookie) = req.cookie(COOKIE) else {
            return back(origin, "expired");
        };
        let begun = {
            let mut attempts = self.recover(&m.attempts, "microsoft-attempts");
            attempts
                .get_mut(cookie)
                .filter(|a| a.expires > now && matches!(a.stage, Stage::Started))
                .filter(|a| {
                    ct_eq(
                        a.state.as_bytes(),
                        param("state").unwrap_or_default().as_bytes(),
                    )
                })
                .map(|a| {
                    a.stage = Stage::Checking;
                    (a.organisation.clone(), a.nonce.clone(), a.verifier.clone())
                })
        };
        let Some((organisation, nonce, verifier)) = begun else {
            return back(origin, "expired");
        };
        let stage = match (param("code"), param("error")) {
            (Some(code), None) => {
                self.microsoft_check(m, via, origin, &organisation, &code, &nonce, &verifier, now)
            }
            (_, Some(error)) if error == "access_denied" => Stage::Refused("cancelled"),
            _ => Stage::Refused("failed"),
        };
        if let Some(a) = self
            .recover(&m.attempts, "microsoft-attempts")
            .get_mut(cookie)
        {
            a.stage = stage;
        }
        Response::redirect(&format!("{origin}/?microsoft"))
    }

    /// Redeem the code, check the token, and find who it is.
    #[allow(clippy::too_many_arguments)]
    fn microsoft_check(
        &self,
        m: &Microsoft,
        via: &str,
        origin: &str,
        organisation: &str,
        code: &str,
        nonce: &str,
        verifier: &str,
        now: u64,
    ) -> Stage {
        let org = self
            .recover(&m.store, "microsoft")
            .organisation(organisation)
            .cloned();
        let Some(org) = org else {
            return Stage::Refused("off");
        };
        let identity = client::post(
            via,
            &format!("/{}/oauth2/v2.0/token", org.tenant),
            &[
                ("client_id", &org.client),
                ("client_secret", &org.secret),
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", &format!("{origin}{CALLBACK}")),
                ("code_verifier", verifier),
                ("scope", "openid profile"),
            ],
        )
        .and_then(|answer| {
            let answer = parse(&answer).map_err(|_| "Microsoft's answer is not JSON")?;
            let id_token = answer
                .str_field("id_token")
                .ok_or("Microsoft sent no identity token")?
                .to_string();
            let key = token::key_id(&id_token).ok_or("the token names no key")?;
            let keys = m.keys_for(via, &org.tenant, &key, now)?;
            token::verify(&id_token, &keys, &org.tenant, &org.client, nonce, now)
        });
        let who_is = match identity {
            Ok(identity) => identity,
            Err(reason) => {
                self.logger().warn(
                    "Microsoft sign-in failed",
                    &[("organisation", organisation), ("reason", &reason)],
                );
                self.count_login("failed");
                let resource = format!("organisation:{organisation}");
                return self.noted("(microsoft)", "MICROSOFT failed", &resource, now, "failed");
            }
        };
        let name = who(&who_is.tenant, &who_is.object);
        if org.require_mfa && !who_is.mfa {
            self.count_login("refused");
            return self.noted(&name, "MICROSOFT refused, no MFA", "session", now, "mfa");
        }
        self.microsoft_place(m, &who_is, org.requests, &name, now)
    }

    /// Known here, or asking to be.
    fn microsoft_place(
        &self,
        m: &Microsoft,
        person: &Identity,
        may_ask: bool,
        name: &str,
        now: u64,
    ) -> Stage {
        let asked = {
            let mut store = self.recover(&m.store, "microsoft");
            if store.person(&person.tenant, &person.object).is_some() {
                return Stage::Known {
                    tenant: person.tenant.clone(),
                    object: person.object.clone(),
                    mfa: person.mfa,
                };
            }
            if may_ask {
                store.ask(person, now)
            } else {
                Ok(None)
            }
        };
        self.count_login("refused");
        match asked {
            Ok(Some(new)) => {
                if new {
                    let noted = self.noted(name, "MICROSOFT access requested", "session", now, "");
                    if matches!(noted, Stage::Refused("failed")) {
                        return noted;
                    }
                }
                Stage::Asking
            }
            Ok(None) => self.noted(
                name,
                "MICROSOFT refused, not known",
                "session",
                now,
                "unknown",
            ),
            Err(e) => {
                self.logger()
                    .error("access request not recorded", &[("reason", &e)]);
                Stage::Refused("failed")
            }
        }
    }

    /// Record `event`, then end the attempt with `reason`; "failed" if it cannot be.
    fn noted(
        &self,
        actor: &str,
        event: &str,
        resource: &str,
        now: u64,
        reason: &'static str,
    ) -> Stage {
        match self
            .lock()
            .governance_mut()
            .record_event(actor, event, resource, now)
        {
            Ok(_) => Stage::Refused(reason),
            Err(e) => {
                self.logger().error(
                    "Microsoft sign-in not audited",
                    &[("reason", &e.to_string())],
                );
                Stage::Refused("failed")
            }
        }
    }

    /// `POST /api/v1/auth/microsoft/finish`, by the page once the browser is back:
    /// `{"state": ...}` with "signed-in" and the session, "code" or "set-code" when
    /// Midgard's own one-time code is wanted (sent as `{"code": ...}`), "asking", or
    /// "refused" and a reason.
    fn microsoft_finish(&self, m: &Microsoft, req: &Request, now: u64) -> Response {
        let code = match parse(&req.body) {
            Ok(body) => body.str_field("code").map(str::to_string),
            Err(_) if req.body.is_empty() => None,
            Err(_) => return Response::json(400, error_json("malformed body").encode()),
        };
        let cookie = req.cookie(COOKIE).unwrap_or_default();
        let stage = {
            let mut attempts = self.recover(&m.attempts, "microsoft-attempts");
            attempts.retain(|_, a| a.expires > now);
            match attempts.get(cookie).map(|a| a.stage.clone()) {
                Some(Stage::Known {
                    tenant,
                    object,
                    mfa,
                }) => Ok((tenant, object, mfa)),
                Some(Stage::Started | Stage::Checking) | None => Err(refused("expired")),
                Some(Stage::Asking) => Err(state("asking", vec![])),
                Some(Stage::Refused(reason)) => Err(refused(reason)),
            }
        };
        let end = |answer: Json| {
            self.recover(&m.attempts, "microsoft-attempts")
                .remove(cookie);
            Response::ok(answer.encode()).with_header(
                "Set-Cookie",
                &format!("{COOKIE}=; Path=/; Max-Age=0; HttpOnly; Secure; SameSite=Lax"),
            )
        };
        let (tenant, object, mfa) = match stage {
            Ok(known) => known,
            Err(answer) => return end(answer),
        };

        // Looked up afresh: an administrator may have acted since Microsoft answered.
        let found = {
            let store = self.recover(&m.store, "microsoft");
            store
                .person(&tenant, &object)
                .cloned()
                .zip(store.of_tenant(&tenant).cloned())
        };
        let Some((person, org)) = found else {
            return end(refused("unknown"));
        };
        let subject = person.subject.as_str();
        let entry = self
            .recover(&self.directory, "directory")
            .enrollment(subject)
            .filter(|e| e.credentials.activation.is_none())
            .cloned();
        let (Some(idp), Some(entry)) = (&self.idp, entry) else {
            return end(refused("unknown"));
        };

        // It may have become required since Microsoft answered.
        if org.require_mfa && !mfa {
            self.count_login("refused");
            self.noted(subject, "MICROSOFT refused, no MFA", "session", now, "mfa");
            return end(refused("mfa"));
        }
        if org.midgard_code {
            match self.microsoft_code(m, cookie, &entry, &person, code.as_deref(), now) {
                Ok(()) => {}
                Err(CodeAnswer::Ask(answer)) => return Response::ok(answer.encode()),
                Err(CodeAnswer::End(reason)) => return end(refused(reason)),
                Err(CodeAnswer::Error(e)) => return Response::internal(e),
            }
        }

        let mut user = entry.user.clone();
        user.clearance.level = user.clearance.level.min(ClassificationLevel(org.ceiling));
        let minted = idp.mint_token(
            subject,
            &user,
            Purpose(LOGIN_PURPOSE.into()),
            now,
            TOKEN_TTL,
        );
        let Ok(session) = minted else {
            self.count_login("refused");
            self.noted(subject, "LOGIN refused, no purpose", "session", now, "");
            return end(refused("unknown"));
        };
        self.count_login("succeeded");
        let answer = state(
            "signed-in",
            vec![
                ("token", Json::s(&hex_encode(&session))),
                ("subject", Json::s(subject)),
                (
                    "expiresAt",
                    Json::s(&now.saturating_add(TOKEN_TTL).to_string()),
                ),
            ],
        );
        self.record_login_at(
            subject,
            "LOGIN succeeded, Microsoft",
            &who(&tenant, &object),
            end(answer),
            now,
        )
    }

    /// Check Midgard's own one-time code, setting it up the first time. The same
    /// throttle counts wrong codes as counts wrong passwords.
    fn microsoft_code(
        &self,
        m: &Microsoft,
        cookie: &str,
        entry: &Enrollment,
        person: &store::Person,
        code: Option<&str>,
        now: u64,
    ) -> Result<(), CodeAnswer> {
        let subject = person.subject.as_str();
        let Some(secret) = &entry.credentials.totp else {
            return Err(CodeAnswer::End("no-code"));
        };
        let ask = |wrong: bool| {
            let mut fields = vec![("wrong", Json::Bool(wrong))];
            if person.code_set {
                return CodeAnswer::Ask(state("code", fields));
            }
            fields.push(("subject", Json::s(subject)));
            fields.push((
                "totpUri",
                Json::s(&secret.provisioning_uri("Midgard", subject)),
            ));
            CodeAnswer::Ask(state("set-code", fields))
        };
        let Some(code) = code else {
            return Err(ask(false));
        };
        let begun = self.throttle().begin_attempt(subject, now);
        if begun.is_err() {
            return Err(CodeAnswer::End("busy"));
        }
        let mut attempt = crate::Attempt {
            throttle: &self.login_throttle,
            username: subject,
            now,
            finished: false,
        };
        let step = secret.verify_step(code, now, entry.credentials.totp_last_step);
        // Recorded under the lock, and only if no other sign-in spent a code meanwhile.
        let accepted = step.map(|step| {
            let mut directory = self.recover(&self.directory, "directory");
            if directory.enrollment(subject) != Some(entry) {
                return Ok(false);
            }
            directory.record_totp_step(subject, step)
        });
        let outcome = match &accepted {
            Some(Ok(true)) => Outcome::Success,
            Some(Err(_)) => Outcome::Error,
            _ => Outcome::Failure,
        };
        attempt.finish_attempt(outcome);
        match accepted {
            Some(Ok(true)) => {
                if !person.code_set {
                    self.recover(&m.store, "microsoft")
                        .code_is_set(subject)
                        .map_err(|e| CodeAnswer::Error(format!("the code is not recorded: {e}")))?;
                }
                Ok(())
            }
            Some(Err(e)) => Err(CodeAnswer::Error(format!("the code is not recorded: {e}"))),
            _ => {
                self.count_login("refused");
                self.noted(subject, "LOGIN refused, wrong code", "session", now, "");
                let mut attempts = self.recover(&m.attempts, "microsoft-attempts");
                let spent = attempts.get_mut(cookie).is_none_or(|a| {
                    a.wrong_codes += 1;
                    a.wrong_codes >= MAX_WRONG_CODES
                });
                Err(if spent {
                    CodeAnswer::End("codes")
                } else {
                    ask(true)
                })
            }
        }
    }
}

/// What came of asking for a one-time code, when it was not accepted.
enum CodeAnswer {
    /// Ask the person for it, or again.
    Ask(Json),
    /// The attempt is over.
    End(&'static str),
    /// It could not be recorded.
    Error(String),
}

/// `{"state": name, ...}`.
fn state(name: &str, mut fields: Vec<(&str, Json)>) -> Json {
    fields.insert(0, ("state", Json::s(name)));
    Json::obj(fields)
}

fn refused(reason: &str) -> Json {
    state("refused", vec![("reason", Json::s(reason))])
}

/// Back to the page when there is no attempt to answer for: why, in the fragment.
fn back(origin: &str, reason: &'static str) -> Response {
    Response::redirect(&format!("{origin}/?microsoft={reason}"))
}
