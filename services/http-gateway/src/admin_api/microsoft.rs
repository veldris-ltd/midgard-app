//! Administration of Microsoft sign-in: organisations, the people from them, and who is
//! asking for access. [RF-IAM-4] [FR-AD-5]
//!
//! Giving access takes two administrators; taking it away takes one, at once:
//!
//! - an organisation, or a change to its settings, is a privilege escalation, and
//!   enrolling someone who is asking, or letting them sign in as a principal already
//!   enrolled, is a principal enrolment. Each is parked until a second, qualified
//!   administrator approves it, exactly as an enrolment is;
//! - removing an organisation or a person, or dismissing a request for access, is done
//!   by one administrator with a reason, ends the sessions it covers, and is recorded,
//!   reason and all, with the other administration actions. Dismissing a request also
//!   drops any change waiting to grant it.
//!
//! An organisation's secret is written and never read back: a listing says only that
//! there is one, and when it stops working.

use admin_identity::{AdminId, ResourceScope};
use admin_orchestrator::OrchestratorError;
use admin_privilege::{ActionClass, ActionState, AdminActionRequest, Disposition};
use iam::{Directory, PasswordHasher};
use policy::{ClassificationLevel, PolicySet};

use super::users::reason;
use super::{
    orchestrator_refusal, parse_principal, refuse, require_enrolment_capability, within_catalogue,
    AdminActor, AdminControl, AdminError, AdminPurpose, RoleCatalogue, IAM_SCOPE, REAUTH_MAX_AGE,
    STEP_UP_MAX_AGE,
};
use crate::enclosure::{band, level_of};
use crate::json::Json;
use crate::microsoft::store::{asking_id, Asking, Change, Organisation, Store};
use crate::microsoft::token::is_guid;
use crate::strict_json::{identifier, object, only_keys, optional_bool, text};
use crate::Logins;

/// The longest name an organisation may show.
const MAX_NAME: usize = 64;
/// The longest secret kept; Microsoft's are 40 characters.
const MAX_SECRET: usize = 256;

type Done = Result<(Json, AdminActor, String), AdminError>;

fn bad(message: String) -> AdminError {
    refuse(400, message)
}

fn not_kept(e: String) -> AdminError {
    refuse(500, format!("cannot record the change: {e}"))
}

impl AdminControl {
    /// `POST /api/v1/admin/microsoft` — ask for one change: `organisation`, to add one
    /// or replace its settings; `person`, to enrol someone who is asking as a new
    /// principal; or `link`, to let them sign in as one already enrolled. Parked for a
    /// second administrator.
    pub(crate) fn request_microsoft(
        &mut self,
        body: &Json,
        store: &mut Store,
        directory: &Logins,
        catalogue: &RoleCatalogue,
        policies: &PolicySet,
        now: u64,
    ) -> Done {
        let at = "the request";
        only_keys(
            object(body, at).map_err(bad)?,
            at,
            &[
                "admin",
                "challenge",
                "assertion",
                "totp",
                "justification",
                "organisation",
                "person",
                "link",
            ],
        )
        .map_err(bad)?;
        let justification = text(body, at, "justification").map_err(bad)?.to_string();

        let scope = ResourceScope::all(IAM_SCOPE);
        let (admin, challenge, assertion) = self.proof(body, AdminPurpose::Microsoft, now)?;
        let mut session = self.sign_in(body, &admin, &challenge, &assertion, now)?;
        self.passkeys
            .authenticator()
            .step_up(&mut session, scope.clone(), &challenge, &assertion, now)
            .map_err(|e| refuse(401, e.to_string()))?;

        // Nothing the enclosure holds is consulted until they have proved themselves.
        let change = match (
            body.get("organisation"),
            body.get("person"),
            body.get("link"),
        ) {
            (Some(o), None, None) => Change::Organisation(read_organisation(o, store)?),
            (None, Some(p), None) => {
                let at = "the person";
                only_keys(object(p, at).map_err(bad)?, at, &["asking", "principal"])
                    .map_err(bad)?;
                let asking = someone_asking(p, at, store)?;
                let principal = parse_principal(p.get("principal"))?;
                within_catalogue(&principal, catalogue)?;
                Change::Enrol(asking, principal)
            }
            (None, None, Some(l)) => {
                let at = "the link";
                only_keys(object(l, at).map_err(bad)?, at, &["asking", "subject"]).map_err(bad)?;
                let asking = someone_asking(l, at, store)?;
                Change::Link(asking, text(l, at, "subject").map_err(bad)?.to_string())
            }
            _ => {
                return Err(refuse(
                    400,
                    "ask for one of \"organisation\", \"person\" or \"link\"",
                ))
            }
        };
        self.still_fits(&change, store, directory)?;
        let clash = store
            .parked()
            .values()
            .any(|waiting| match (waiting, &change) {
                (Change::Organisation(a), Change::Organisation(b)) => {
                    a.id == b.id || a.tenant == b.tenant
                }
                (Change::Organisation(_), _) | (_, Change::Organisation(_)) => false,
                (a, b) => a.subject() == b.subject() || person_of(a) == person_of(b),
            });
        if clash {
            return Err(refuse(409, "a change to the same thing is already waiting"));
        }

        let base = format!("microsoft-{}-{now}", change.subject());
        let id = (1..)
            .map(|n| match n {
                1 => base.clone(),
                n => format!("{base}-{n}"),
            })
            .find(|id| self.orchestrator.privilege().service().record(id).is_none())
            .expect("an unused id");
        let probes = match &change {
            Change::Enrol(_, principal) => principal.probes(policies),
            _ => Vec::new(),
        };
        let submission = self
            .orchestrator
            .submit(
                self.roles.directory(),
                &session,
                AdminActionRequest {
                    id: id.clone(),
                    requester: admin,
                    action_class: class_of(&change),
                    scope,
                    justification,
                },
                policies,
                policies,
                &probes,
                now,
                STEP_UP_MAX_AGE,
                &now.to_string(),
            )
            .map_err(orchestrator_refusal)?;
        if submission.disposition != Disposition::NeedsApproval {
            return Err(refuse(500, "the change was not parked for approval"));
        }
        store.park(&id, &change).map_err(not_kept)?;
        Ok((
            Json::obj(vec![
                ("id", Json::s(&id)),
                ("change", change_json(&change)),
                ("state", Json::s("waiting for a second administrator")),
            ]),
            AdminActor::of(&session),
            change.describe(),
        ))
    }

    /// `POST /api/v1/admin/microsoft/approve` — a second administrator approves the
    /// change parked under `id`, naming what it is about in `subject`.
    pub(crate) fn approve_microsoft(
        &mut self,
        body: &Json,
        store: &mut Store,
        directory: &mut Logins,
        policies: &PolicySet,
        hasher: &dyn PasswordHasher,
        now: u64,
    ) -> Done {
        let at = "the approval";
        only_keys(
            object(body, at).map_err(bad)?,
            at,
            &["admin", "challenge", "assertion", "totp", "id", "subject"],
        )
        .map_err(bad)?;
        let id = text(body, at, "id").map_err(bad)?.to_string();
        let named = text(body, at, "subject").map_err(bad)?.to_string();

        let (admin, session) = self.reauthenticated(body, AdminPurpose::MicrosoftApprove, now)?;
        require_enrolment_capability(self.roles.directory(), &admin, now)?;
        let change = waiting(store, &id)?;
        if named != change.subject() {
            return Err(refuse(
                409,
                format!("{id} is about {}, not {named}", change.subject()),
            ));
        }
        if self.orchestrator.simulation(&id).is_none() {
            let probes = match &change {
                Change::Enrol(_, principal) => principal.probes(policies),
                _ => Vec::new(),
            };
            self.orchestrator
                .resimulate(&id, policies, policies, &probes)
                .map_err(orchestrator_refusal)?;
        }
        let token = match self.orchestrator.privilege().service().state_of(&id) {
            // Approved before, but not written: only the administrator who approved it
            // may complete it. Their enrolment may be half done, so it is not checked
            // against the directory again.
            Some(ActionState::Authorised {
                approver: Some(original),
            }) => {
                if *original != admin {
                    return Err(refuse(
                        403,
                        format!(
                            "{id} was approved by {}; only they may complete it",
                            original.0
                        ),
                    ));
                }
                self.orchestrator
                    .reissue(&id, now)
                    .map_err(orchestrator_refusal)?
            }
            _ => {
                // Checked again now: things may have changed while it waited.
                self.still_fits(&change, store, directory)?;
                self.orchestrator
                    .approve(
                        self.roles.directory(),
                        &session,
                        &id,
                        now,
                        REAUTH_MAX_AGE,
                        &now.to_string(),
                    )
                    .map_err(orchestrator_refusal)?
            }
        };

        let what = change.describe();
        self.orchestrator
            .commit_with(
                &token,
                &format!("microsoft:{what}"),
                || commit(&change, store, directory, hasher, now),
                now,
                &now.to_string(),
            )
            .map_err(|e| match e {
                OrchestratorError::Apply(e) => refuse(
                    500,
                    format!(
                        "approved, but the change was not written: {e}; {} may approve it again",
                        admin.0
                    ),
                ),
                other => orchestrator_refusal(other),
            })?;
        store
            .settle(&id)
            .map_err(|e| refuse(500, format!("done, but not marked settled: {e}")))?;
        Ok((
            Json::obj(vec![
                ("id", Json::s(&id)),
                ("approved", change_json(&change)),
                ("approvedBy", Json::s(&admin.0)),
            ]),
            AdminActor::of(&session),
            what,
        ))
    }

    /// `POST /api/v1/admin/microsoft/reject` — a qualified administrator other than the
    /// requester rejects the change parked under `id`, with a reason.
    pub(crate) fn reject_microsoft(&mut self, body: &Json, store: &mut Store, now: u64) -> Done {
        let at = "the rejection";
        only_keys(
            object(body, at).map_err(bad)?,
            at,
            &["admin", "challenge", "assertion", "totp", "id", "reason"],
        )
        .map_err(bad)?;
        let id = text(body, at, "id").map_err(bad)?.to_string();
        let reason = reason(body, at)?;
        let (admin, session) = self.reauthenticated(body, AdminPurpose::MicrosoftReject, now)?;
        require_enrolment_capability(self.roles.directory(), &admin, now)?;
        let change = waiting(store, &id)?;
        match self.orchestrator.privilege().service().state_of(&id) {
            Some(ActionState::Rejected { .. }) => {}
            _ => self
                .orchestrator
                .privilege_mut()
                .reject(&session, &id, &reason, &now.to_string())
                .map_err(|e| refuse(403, format!("{e:?}")))?,
        }
        store
            .settle(&id)
            .map_err(|e| refuse(500, format!("rejected, but not marked settled: {e}")))?;
        Ok((
            Json::obj(vec![
                ("id", Json::s(&id)),
                ("rejected", Json::s(change.subject())),
                ("rejectedBy", Json::s(&admin.0)),
                ("reason", Json::s(&reason)),
            ]),
            AdminActor::of(&session),
            change.describe(),
        ))
    }

    /// `POST /api/v1/admin/microsoft/remove` — one qualified administrator takes access
    /// away, at once: from an `organisation` and everyone in it, from the `person` who
    /// signs in as that principal, or from someone `asking`. The reason is kept with the
    /// action's sealed record, as a user's removal keeps its own.
    pub(crate) fn remove_microsoft(
        &mut self,
        body: &Json,
        store: &mut Store,
        policies: &PolicySet,
        now: u64,
    ) -> Done {
        let at = "the removal";
        only_keys(
            object(body, at).map_err(bad)?,
            at,
            &[
                "admin",
                "challenge",
                "assertion",
                "totp",
                "reason",
                "organisation",
                "person",
                "asking",
            ],
        )
        .map_err(bad)?;
        let reason = reason(body, at)?;
        let (admin, session) = self.stepped_up(body, AdminPurpose::MicrosoftRemove, now)?;
        require_enrolment_capability(self.roles.directory(), &admin, now)?;
        let named = |key: &str| body.str_field(key).map(str::to_string);
        let none = |what: &str| refuse(404, format!("no such {what}"));
        let (what, gone) = match (named("organisation"), named("person"), named("asking")) {
            (Some(id), None, None) => {
                store
                    .organisation(&id)
                    .ok_or_else(|| none("organisation"))?;
                (format!("organisation:{id}"), Gone::Organisation(id))
            }
            (None, Some(subject), None) => {
                if !store.is_linked(&subject) {
                    return Err(none("person"));
                }
                (format!("person:{subject}"), Gone::Person(subject))
            }
            (None, None, Some(id)) => {
                store.asking().get(&id).ok_or_else(|| none("request"))?;
                (format!("asking:{id}"), Gone::Asking(id))
            }
            _ => {
                return Err(refuse(
                    400,
                    "remove one of \"organisation\", \"person\" or \"asking\"",
                ))
            }
        };
        let action = self.unused_id(&format!("microsoft-remove-{now}"));
        let token = self
            .orchestrator
            .submit(
                self.roles.directory(),
                &session,
                AdminActionRequest {
                    id: action,
                    requester: admin.clone(),
                    action_class: ActionClass::PrincipalRemove,
                    scope: ResourceScope::all(IAM_SCOPE),
                    justification: reason.clone(),
                },
                policies,
                policies,
                &[],
                now,
                STEP_UP_MAX_AGE,
                &now.to_string(),
            )
            .map_err(orchestrator_refusal)?
            .token
            .ok_or_else(|| refuse(500, "the removal was not authorised"))?;
        self.orchestrator
            .commit_with(
                &token,
                &format!("microsoft:remove {what}"),
                || match &gone {
                    Gone::Organisation(id) => store.remove_organisation(id, now),
                    Gone::Person(subject) => store.unlink(subject, now),
                    Gone::Asking(id) => store.dismiss(id),
                },
                now,
                &now.to_string(),
            )
            .map_err(orchestrator_refusal)?;
        Ok((
            Json::obj(vec![
                ("removed", Json::s(&what)),
                ("removedBy", Json::s(&admin.0)),
                ("reason", Json::s(&reason)),
            ]),
            AdminActor::of(&session),
            what,
        ))
    }

    /// `POST /api/v1/admin/microsoft/list` — organisations, people, who is asking and
    /// what is waiting, for any administrator who signs a challenge. `served` says
    /// whether the deployment gave the gateway a way to Microsoft.
    pub(crate) fn list_microsoft(
        &mut self,
        body: &Json,
        store: &Store,
        served: bool,
        now: u64,
    ) -> Result<Json, AdminError> {
        let at = "the listing";
        only_keys(
            object(body, at).map_err(bad)?,
            at,
            &["admin", "challenge", "assertion", "totp"],
        )
        .map_err(bad)?;
        let (admin, challenge, assertion) = self.proof(body, AdminPurpose::MicrosoftList, now)?;
        self.sign_in(body, &admin, &challenge, &assertion, now)?;
        let of = |tenant: &str| {
            let id = store.of_tenant(tenant).map_or("", |o| o.id.as_str());
            ("organisation", Json::s(id))
        };
        let organisations = store.organisations().map(organisation_json).collect();
        let people = store
            .people()
            .map(|((tenant, object), p)| {
                Json::obj(vec![
                    ("subject", Json::s(&p.subject)),
                    ("name", Json::s(&p.name)),
                    ("account", Json::s(&p.account)),
                    of(tenant),
                    ("object", Json::s(object)),
                ])
            })
            .collect();
        let asking = store
            .asking()
            .iter()
            .map(|(id, a)| {
                Json::obj(vec![
                    ("id", Json::s(id)),
                    ("name", Json::s(&a.name)),
                    ("account", Json::s(&a.account)),
                    of(&a.tenant),
                    ("object", Json::s(&a.object)),
                    ("since", Json::Int(a.since as i64)),
                ])
            })
            .collect();
        let waiting = store
            .parked()
            .iter()
            .map(|(id, change)| {
                let record = self.orchestrator.privilege().service().record(id);
                let (requester, justification) = record
                    .map(|r| {
                        (
                            r.request.requester.0.clone(),
                            r.request.justification.clone(),
                        )
                    })
                    .unwrap_or_default();
                let state = match record.map(|r| &r.state) {
                    Some(ActionState::Authorised {
                        approver: Some(AdminId(approver)),
                    }) => format!(
                        "approved by {approver} but not written; {approver} may approve it again"
                    ),
                    Some(ActionState::Rejected { .. }) => "rejected".to_string(),
                    _ => "waiting for a second administrator".to_string(),
                };
                Json::obj(vec![
                    ("id", Json::s(id)),
                    ("subject", Json::s(change.subject())),
                    ("change", change_json(change)),
                    ("requestedBy", Json::s(&requester)),
                    ("justification", Json::s(&justification)),
                    ("state", Json::s(&state)),
                ])
            })
            .collect();
        Ok(Json::obj(vec![
            ("served", Json::Bool(served)),
            ("organisations", Json::Arr(organisations)),
            ("people", Json::Arr(people)),
            ("asking", Json::Arr(asking)),
            ("waiting", Json::Arr(waiting)),
        ]))
    }

    /// Refuse a change that no longer, or never, fits what the enclosure holds.
    fn still_fits(
        &self,
        change: &Change,
        store: &Store,
        directory: &Logins,
    ) -> Result<(), AdminError> {
        let conflict = |message: String| Err(refuse(409, message));
        let (asking, subject) = match change {
            Change::Organisation(o) => {
                return match store.of_tenant(&o.tenant) {
                    Some(other) if other.id != o.id => {
                        conflict(format!("that tenant is already organisation {}", other.id))
                    }
                    _ => Ok(()),
                }
            }
            Change::Enrol(a, p) => (a, p.subject.as_str()),
            Change::Link(a, s) => (a, s.as_str()),
        };
        let Some(organisation) = store.of_tenant(&asking.tenant) else {
            return conflict("their organisation is no longer allowed".into());
        };
        if store.person(&asking.tenant, &asking.object).is_some() {
            return conflict("they already have access".into());
        }
        if !store
            .asking()
            .contains_key(&asking_id(&asking.tenant, &asking.object))
        {
            return conflict("they are no longer asking for access".into());
        }
        if store.is_linked(subject) {
            return conflict(format!(
                "someone already signs in as {subject} with Microsoft"
            ));
        }
        // Held for a reset is still enrolled: the name is not free. [FR-AD-5]
        if directory.is_enrolled(subject) && directory.enrollment(subject).is_none() {
            return conflict(format!("a reset of {subject} is waiting for approval"));
        }
        match (change, directory.enrollment(subject)) {
            (Change::Enrol(_, p), None) => {
                if p.level > organisation.ceiling {
                    return conflict(format!(
                        "people from {} may hold {} at most",
                        organisation.id,
                        band(ClassificationLevel(organisation.ceiling))
                    ));
                }
                if self.parked.values().any(|e| e.subject == subject) {
                    return conflict(format!(
                        "an enrolment of {subject} is already waiting for approval"
                    ));
                }
                Ok(())
            }
            (Change::Enrol(..), Some(_)) => conflict(format!(
                "{subject} is already enrolled; link them to that principal instead"
            )),
            (_, None) => Err(refuse(404, format!("{subject} is not enrolled"))),
            (_, Some(e)) if e.credentials.activation.is_some() => {
                conflict(format!("{subject} has not activated their account yet"))
            }
            _ => Ok(()),
        }
    }
}

/// What one administrator takes away.
enum Gone {
    Organisation(String),
    Person(String),
    Asking(String),
}

/// Write an approved change.
fn commit(
    change: &Change,
    store: &mut Store,
    directory: &mut Logins,
    hasher: &dyn PasswordHasher,
    now: u64,
) -> Result<(), String> {
    match change {
        Change::Organisation(o) => {
            let mut o = o.clone();
            if o.secret.is_empty() {
                // Kept from the settings it replaces.
                o.secret = store
                    .organisation(&o.id)
                    .map(|old| old.secret.clone())
                    .ok_or("the organisation it changes is gone, and its secret with it")?;
            }
            store.set_organisation(&o, now)
        }
        Change::Enrol(asking, principal) => {
            // No password and no activation: Microsoft is the only way in. The one-time
            // code's secret is kept for when Midgard asks for one.
            let (mut enrollment, _) = principal.clone().mint(hasher, now);
            enrollment.credentials.activation = None;
            match directory {
                Logins::Durable(d) => d
                    .enroll(&principal.subject, enrollment)
                    .map_err(|e| e.to_string())?,
                Logins::InMemory(_) => {
                    return Err("this gateway serves no durable identity directory".into())
                }
            }
            store.link(asking, &principal.subject, false)
        }
        Change::Link(asking, subject) => {
            // Someone with a password was shown their one-time code when they activated.
            // Someone enrolled through Microsoft was not, unless they have used one.
            let code_set = directory.enrollment(subject).is_some_and(|e| {
                let c = &e.credentials;
                c.totp.is_some() && (!c.password_hash.is_empty() || c.totp_last_step.is_some())
            });
            store.link(asking, subject, code_set)
        }
    }
}

fn class_of(change: &Change) -> ActionClass {
    match change {
        Change::Organisation(_) => ActionClass::PrivilegeEscalation,
        _ => ActionClass::PrincipalEnroll,
    }
}

fn person_of(change: &Change) -> Option<(&str, &str)> {
    match change {
        Change::Organisation(_) => None,
        Change::Enrol(a, _) | Change::Link(a, _) => Some((&a.tenant, &a.object)),
    }
}

fn waiting(store: &Store, id: &str) -> Result<Change, AdminError> {
    store
        .parked()
        .get(id)
        .cloned()
        .ok_or_else(|| refuse(404, format!("no change {id} is waiting")))
}

fn someone_asking(item: &Json, at: &str, store: &Store) -> Result<Asking, AdminError> {
    let id = text(item, at, "asking").map_err(bad)?;
    store
        .asking()
        .get(id)
        .cloned()
        .ok_or_else(|| refuse(404, format!("nobody is asking under {id}")))
}

/// The organisation a request describes. A `secret` left out keeps the one there is.
fn read_organisation(item: &Json, store: &Store) -> Result<Organisation, AdminError> {
    let at = "the organisation";
    only_keys(
        object(item, at).map_err(bad)?,
        at,
        &[
            "id",
            "name",
            "tenant",
            "client",
            "secret",
            "secretExpires",
            "ceiling",
            "requireMfa",
            "midgardCode",
            "requests",
        ],
    )
    .map_err(bad)?;
    let id = identifier(item, at, "id").map_err(bad)?;
    let name = text(item, at, "name").map_err(bad)?.trim();
    if id.len() > MAX_NAME || name.chars().count() > MAX_NAME || name.chars().any(char::is_control)
    {
        return Err(bad(format!(
            "{at}: \"id\" and \"name\" have at most {MAX_NAME} characters"
        )));
    }
    let guid = |key: &str| {
        let value = text(item, at, key).map_err(bad)?.to_ascii_lowercase();
        if is_guid(&value) {
            Ok(value)
        } else {
            Err(bad(format!(
                "{at}: \"{key}\" must be the identifier Microsoft Entra shows, like \
                 00000000-0000-0000-0000-000000000000"
            )))
        }
    };
    let (tenant, client) = (guid("tenant")?, guid("client")?);
    let before = store.organisation(id);
    let secret = match item.get("secret") {
        Some(_) => {
            let secret = text(item, at, "secret").map_err(bad)?;
            if secret.len() > MAX_SECRET || !secret.bytes().all(|b| b.is_ascii_graphic()) {
                return Err(bad(format!("{at}: \"secret\" is not a client secret")));
            }
            secret.to_string()
        }
        // A secret belongs to one application: it is not carried to another.
        None if before.is_some_and(|o| o.tenant == tenant && o.client == client) => String::new(),
        None => return Err(bad(format!("{at}: missing \"secret\""))),
    };
    let ceiling = text(item, at, "ceiling").map_err(bad)?;
    let flag = |key: &str, default: bool| optional_bool(item, at, key, default).map_err(bad);
    Ok(Organisation {
        id: id.to_string(),
        name: name.to_string(),
        tenant,
        client,
        secret_expires: match item.get("secretExpires") {
            // Said again with a new secret; otherwise what is known of the old one.
            None if secret.is_empty() => before.and_then(|o| o.secret_expires),
            None => None,
            Some(Json::Int(at)) if *at > 0 => Some(*at as u64),
            Some(_) => return Err(bad(format!("{at}: \"secretExpires\" must be a time"))),
        },
        secret,
        ceiling: level_of(ceiling)
            .ok_or_else(|| {
                bad(format!(
                    "{at}: \"ceiling\" must be open, internal, restricted or confidential, \
                     not \"{ceiling}\""
                ))
            })?
            .0,
        require_mfa: flag("requireMfa", true)?,
        midgard_code: flag("midgardCode", false)?,
        requests: flag("requests", true)?,
    })
}

/// An organisation as a listing shows it: everything but the secret.
fn organisation_json(o: &Organisation) -> Json {
    let mut fields = vec![
        ("id", Json::s(&o.id)),
        ("name", Json::s(&o.name)),
        ("tenant", Json::s(&o.tenant)),
        ("client", Json::s(&o.client)),
        (
            "secret",
            Json::s(if o.secret.is_empty() {
                "unchanged"
            } else {
                "set"
            }),
        ),
        ("ceiling", Json::s(band(ClassificationLevel(o.ceiling)))),
        ("requireMfa", Json::Bool(o.require_mfa)),
        ("midgardCode", Json::Bool(o.midgard_code)),
        ("requests", Json::Bool(o.requests)),
    ];
    if let Some(at) = o.secret_expires {
        fields.push(("secretExpires", Json::Int(at as i64)));
    }
    Json::obj(fields)
}

/// A change as its approver sees it: all of it, but no secret.
fn change_json(change: &Change) -> Json {
    let names = |values: &[String]| Json::Arr(values.iter().map(|v| Json::s(v)).collect());
    let who = |a: &Asking| {
        Json::obj(vec![
            ("name", Json::s(&a.name)),
            ("account", Json::s(&a.account)),
            ("tenant", Json::s(&a.tenant)),
            ("object", Json::s(&a.object)),
        ])
    };
    match change {
        Change::Organisation(o) => Json::obj(vec![("organisation", organisation_json(o))]),
        Change::Enrol(a, p) => Json::obj(vec![
            ("who", who(a)),
            (
                "principal",
                Json::obj(vec![
                    ("subject", Json::s(&p.subject)),
                    ("roles", names(&p.roles)),
                    ("clearance", Json::s(band(ClassificationLevel(p.level)))),
                    ("compartments", names(&p.compartments)),
                    ("purposes", names(&p.purposes)),
                ]),
            ),
        ]),
        Change::Link(a, s) => Json::obj(vec![("who", who(a)), ("link", Json::s(s))]),
    }
}
