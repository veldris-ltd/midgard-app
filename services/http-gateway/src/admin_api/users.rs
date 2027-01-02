//! Removing a user, and resetting one who lost their password or authenticator.
//! [FR-AD-5] [AC-AD-3] [AC-AD-4] [VLD-ANB-MIDGARD-0021]
//!
//! ## Removal: one administrator, at once
//! It only takes access away, and a stolen account should not stay open while a second
//! administrator is found, so one administrator who may enrol users removes one with a
//! reason. The user can no longer sign in, every session they hold ends, and what they
//! had asked for that still waits for a decision is cancelled. A Microsoft account that
//! signed in as them no longer does, whoever has the name next. Enrolling the name again
//! takes two administrators, as for anyone new, and no session from before counts again.
//!
//! ## Reset: two administrators
//! Whoever receives new credentials can act as that user, so a reset is dual-controlled
//! like an enrolment. From the request on the user is **held**: they cannot sign in and
//! their sessions have ended. A second administrator either approves, which replaces
//! every credential with a fresh second factor and a single-use activation code returned
//! once, to the approver; or rejects, which lets the old credentials work again. A
//! Microsoft account is one of those credentials: an approval takes it away, and two
//! administrators may link it again. Roles,
//! clearance and purposes are never changed. A user whose activation code was lost or
//! has expired is reset the same way.
//!
//! Holding a user is the one thing a request does before anyone approves it. It gives
//! nobody access, and one administrator could already remove the user outright.
//!
//! The hold is one sealed record in the identity directory, naming the reset, and is the
//! only record that a reset waits: a restart cannot leave a user held with nothing to
//! approve, or a reset waiting with nobody held. An approval whose write failed is
//! completed by its original approver, as for enrolments. [VLD-ANB-MIDGARD-0066]
//!
//! Both act on an administrator's standing roles only. A break-glass window unlocks the
//! enrolment of users and nothing here. [RF-AD-2]

use admin_identity::ResourceScope;
use admin_privilege::{ActionClass, ActionState, AdminActionRequest, Disposition};
use iam::{DurableDirectory, Enrollment, PasswordHasher};
use policy::PolicySet;

use super::{
    orchestrator_refusal, refuse, require_enrolment_capability, AdminActor, AdminControl,
    AdminError, AdminPurpose, ParkedEnrolment, ACTIVATION_TTL, IAM_SCOPE, STEP_UP_MAX_AGE,
};
use crate::enclosure::band;
use crate::json::Json;
use crate::strict_json::{object, only_keys, text};

/// A response, who acted, and the user acted on, for the gateway's own audit record.
type Done = Result<(Json, AdminActor, String), AdminError>;

/// The longest reason a removal, a rejection or a reset may give, in characters.
const MAX_REASON_CHARS: usize = 512;

impl ParkedEnrolment {
    /// What `subject` may do now, as an enrolment of them would ask for it.
    fn of(subject: &str, enrolled: &Enrollment) -> Self {
        let user = &enrolled.user;
        Self {
            subject: subject.to_string(),
            roles: user.roles.iter().map(|r| r.0.clone()).collect(),
            level: user.clearance.level.0,
            compartments: user
                .clearance
                .compartments
                .iter()
                .map(|c| c.0.clone())
                .collect(),
            purposes: user.purposes.iter().map(|p| p.0.clone()).collect(),
        }
    }
}

fn bad(message: String) -> AdminError {
    refuse(400, message)
}

/// Check `body` holds only an administrator's proof and `fields`.
fn shape(body: &Json, at: &str, fields: &[&str]) -> Result<(), AdminError> {
    let mut allowed = vec!["admin", "challenge", "assertion", "totp"];
    allowed.extend(fields);
    only_keys(object(body, at).map_err(bad)?, at, &allowed).map_err(bad)
}

/// The trimmed `"reason"` of `body`, which must say something.
pub(super) fn reason(body: &Json, at: &str) -> Result<String, AdminError> {
    let reason = text(body, at, "reason").map_err(bad)?.trim().to_string();
    if reason.is_empty() || reason.chars().count() > MAX_REASON_CHARS {
        return Err(refuse(
            400,
            format!("\"reason\" must say why, in at most {MAX_REASON_CHARS} characters"),
        ));
    }
    Ok(reason)
}

fn not_enrolled(subject: &str) -> AdminError {
    refuse(404, format!("no user {subject} is enrolled"))
}

/// The user held for reset `id`, or a 404.
fn held_for(directory: &DurableDirectory, id: &str) -> Result<String, AdminError> {
    directory
        .holds()
        .iter()
        .find(|(_, hold)| hold.id == id)
        .map(|(subject, _)| subject.clone())
        .ok_or_else(|| refuse(404, format!("no reset {id} is waiting")))
}

impl AdminControl {
    /// `POST /api/v1/admin/users/remove` — one qualified administrator removes a user,
    /// at once. `unlink` first takes away their Microsoft sign-in, so that no failure
    /// leaves an account joined to a name someone else may be given.
    /// `cancel` then cancels what that user had asked for and still waits,
    /// given the administrator and the user: how many, or `None` if it could not, which
    /// the reply says and the next start of the gateway completes. Whether a user is
    /// enrolled is told only to an administrator who has proved themselves and may
    /// remove one. [FR-AD-5] [VLD-ANB-MIDGARD-0021]
    pub fn remove_user(
        &mut self,
        body: &Json,
        policies: &PolicySet,
        directory: &mut DurableDirectory,
        unlink: &mut dyn FnMut(&str) -> Result<bool, String>,
        cancel: &mut dyn FnMut(&str, &str) -> Option<usize>,
        now: u64,
    ) -> Done {
        let at = "the removal";
        shape(body, at, &["subject", "reason"])?;
        let subject = text(body, at, "subject").map_err(bad)?.to_string();
        let reason = reason(body, at)?;
        let (admin, session) = self.stepped_up(body, AdminPurpose::UserRemove, now)?;
        require_enrolment_capability(self.roles.directory(), &admin, now)?;
        if directory.get(&subject).is_none() {
            return Err(not_enrolled(&subject));
        }

        let id = self.unused_id(&format!("remove-{subject}-{now}"));
        let submission = self
            .orchestrator
            .submit(
                self.roles.directory(),
                &session,
                AdminActionRequest {
                    id: id.clone(),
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
            .map_err(orchestrator_refusal)?;
        let token = submission
            .token
            .ok_or_else(|| refuse(500, "the removal was not authorised"))?;
        let mut cancelled = None;
        self.orchestrator
            .commit_with(
                &token,
                &format!("remove:{subject}"),
                || {
                    unlink(&subject)?;
                    match directory.remove(&subject, now) {
                        Ok(true) => {}
                        Ok(false) => return Err(format!("{subject} is no longer enrolled")),
                        Err(e) => return Err(e.to_string()),
                    }
                    // Only once they are gone: nothing new can be asked for after this.
                    cancelled = cancel(&admin.0, &subject);
                    Ok(())
                },
                now,
                &now.to_string(),
            )
            .map_err(orchestrator_refusal)?;

        let mut reply = vec![
            ("id", Json::s(&id)),
            ("removed", Json::s(&subject)),
            ("removedBy", Json::s(&admin.0)),
            ("reason", Json::s(&reason)),
        ];
        reply.push(match cancelled {
            Some(n) => (
                "requestsCancelled",
                Json::Int(i64::try_from(n).unwrap_or(i64::MAX)),
            ),
            None => (
                "warning",
                Json::s(
                    "requests they had waiting could not all be cancelled; that is completed \
                     when the gateway next starts",
                ),
            ),
        });
        Ok((Json::obj(reply), AdminActor::of(&session), subject))
    }

    /// `POST /api/v1/admin/users/reset` — ask that a user be given new credentials. It
    /// waits for a second administrator, and the user is held from now on.
    /// [FR-AD-5] [AC-AD-3]
    pub fn request_reset(
        &mut self,
        body: &Json,
        policies: &PolicySet,
        directory: &mut DurableDirectory,
        now: u64,
    ) -> Done {
        let at = "the reset";
        shape(body, at, &["subject", "reason"])?;
        let subject = text(body, at, "subject").map_err(bad)?.to_string();
        let reason = reason(body, at)?;
        let (admin, session) = self.stepped_up(body, AdminPurpose::UserReset, now)?;
        require_enrolment_capability(self.roles.directory(), &admin, now)?;
        let probes = match directory.get(&subject) {
            None => return Err(not_enrolled(&subject)),
            Some(enrolled) => ParkedEnrolment::of(&subject, enrolled).probes(policies),
        };
        if let Some(hold) = directory.holds().get(&subject) {
            return Err(refuse(
                409,
                format!("reset {} of {subject} is already waiting", hold.id),
            ));
        }

        let id = self.unused_id(&format!("reset-{subject}-{now}"));
        let submission = self
            .orchestrator
            .submit(
                self.roles.directory(),
                &session,
                AdminActionRequest {
                    id: id.clone(),
                    requester: admin,
                    action_class: ActionClass::PrincipalReset,
                    scope: ResourceScope::all(IAM_SCOPE),
                    justification: reason,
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
            return Err(refuse(500, "the reset was not parked for approval"));
        }
        // The hold is what makes the reset wait. Stopped before it, the request is only
        // a line in the administration ledger, and is made again.
        match directory.hold(&subject, &id, now) {
            Ok(true) => {}
            Ok(false) => return Err(not_enrolled(&subject)),
            Err(e) => return Err(refuse(500, format!("cannot record the reset: {e}"))),
        }
        Ok((
            Json::obj(vec![
                ("id", Json::s(&id)),
                ("subject", Json::s(&subject)),
                ("state", Json::s("waiting for a second administrator")),
            ]),
            AdminActor::of(&session),
            subject,
        ))
    }

    /// `POST /api/v1/admin/users/reset/approve` — a second administrator approves reset
    /// `id`, naming its `subject`. Every credential the user had is replaced; the
    /// response carries the activation code, once, and never the second factor. `unlink`
    /// takes away their Microsoft sign-in, and the response says if they had one.
    /// [FR-AD-5] [AC-AD-4] [VLD-ANB-MIDGARD-0002]
    pub fn approve_reset(
        &mut self,
        body: &Json,
        policies: &PolicySet,
        hasher: &dyn PasswordHasher,
        directory: &mut DurableDirectory,
        unlink: &mut dyn FnMut(&str) -> Result<bool, String>,
        now: u64,
    ) -> Done {
        let at = "the approval";
        shape(body, at, &["id", "subject"])?;
        let id = text(body, at, "id").map_err(bad)?.to_string();
        let named = text(body, at, "subject").map_err(bad)?.to_string();
        let (admin, session) = self.reauthenticated(body, AdminPurpose::UserResetApprove, now)?;
        let roles = self.roles.directory().clone();
        require_enrolment_capability(&roles, &admin, now)?;
        let subject = held_for(directory, &id)?;
        if named != subject {
            return Err(refuse(409, format!("{id} resets {subject}, not {named}")));
        }
        let user = directory
            .get(&subject)
            .map(|enrolled| ParkedEnrolment::of(&subject, enrolled))
            .ok_or_else(|| not_enrolled(&subject))?;

        let probes = user.probes(policies);
        let token = self.approval_token(&roles, &admin, &session, &id, policies, &probes, now)?;
        let (enrollment, code) = user.mint(hasher, now);
        let mut unlinked = false;
        self.orchestrator
            .commit_with(
                &token,
                &format!("reset:{subject}"),
                || {
                    unlinked = unlink(&subject)?;
                    // Credentials first: stopped between the two the user is still held,
                    // and the approver approves again for a code that works.
                    directory
                        .enroll(&subject, enrollment)
                        .and_then(|()| directory.release(&subject))
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                },
                now,
                &now.to_string(),
            )
            .map_err(|e| match e {
                admin_orchestrator::OrchestratorError::Apply(e) => refuse(
                    500,
                    format!(
                        "approved, but the reset was not written: {e}; {} may approve it again",
                        admin.0
                    ),
                ),
                other => orchestrator_refusal(other),
            })?;
        Ok((
            Json::obj(vec![
                ("id", Json::s(&id)),
                ("reset", Json::s(&subject)),
                ("microsoftRemoved", Json::Bool(unlinked)),
                ("approvedBy", Json::s(&admin.0)),
                ("activationCode", Json::s(&code)),
                (
                    "activationExpiresAt",
                    Json::Int(now.saturating_add(ACTIVATION_TTL) as i64),
                ),
            ]),
            AdminActor::of(&session),
            subject,
        ))
    }

    /// `POST /api/v1/admin/users/reset/reject` — an administrator other than the
    /// requester rejects reset `id` with a reason. The user signs in as before; the
    /// sessions the request ended stay ended. [FR-AD-5]
    pub fn reject_reset(
        &mut self,
        body: &Json,
        directory: &mut DurableDirectory,
        now: u64,
    ) -> Done {
        let at = "the rejection";
        shape(body, at, &["id", "reason"])?;
        let id = text(body, at, "id").map_err(bad)?.to_string();
        let reason = reason(body, at)?;
        let (admin, session) = self.reauthenticated(body, AdminPurpose::UserResetReject, now)?;
        require_enrolment_capability(self.roles.directory(), &admin, now)?;
        let subject = held_for(directory, &id)?;
        match self.orchestrator.privilege().service().state_of(&id) {
            // Rejected before, but the hold was not ended: end it now.
            Some(ActionState::Rejected { .. }) => {}
            _ => self
                .orchestrator
                .privilege_mut()
                .reject(&session, &id, &reason, &now.to_string())
                .map_err(|e| refuse(403, format!("{e:?}")))?,
        }
        directory.release(&subject).map_err(|e| {
            refuse(
                500,
                format!("rejected, but {subject} is still held: {e}; reject it again"),
            )
        })?;
        Ok((
            Json::obj(vec![
                ("id", Json::s(&id)),
                ("rejected", Json::s(&subject)),
                ("rejectedBy", Json::s(&admin.0)),
                ("reason", Json::s(&reason)),
            ]),
            AdminActor::of(&session),
            subject,
        ))
    }

    /// `POST /api/v1/admin/users/list` — every user, what they may do, and any reset
    /// waiting, for any registered administrator who signs a challenge. [FR-AD-5]
    pub fn list_users(
        &mut self,
        body: &Json,
        directory: &DurableDirectory,
        now: u64,
    ) -> Result<Json, AdminError> {
        shape(body, "the listing", &[])?;
        let (admin, challenge, assertion) = self.proof(body, AdminPurpose::UserList, now)?;
        self.sign_in(body, &admin, &challenge, &assertion, now)?;
        let names = |values: &[String]| Json::Arr(values.iter().map(|v| Json::s(v)).collect());
        let rows = directory
            .subjects()
            .filter_map(|subject| Some((subject, directory.get(subject)?)))
            .map(|(subject, enrolled)| {
                let hold = directory.holds().get(subject);
                let state = match (hold, &enrolled.credentials.activation) {
                    (Some(_), _) => "cannot sign in: a reset is waiting",
                    (None, Some(a)) if now >= a.expires_at => "activation code expired",
                    (None, Some(_)) => "not activated yet",
                    (None, None) => "active",
                };
                let user = ParkedEnrolment::of(subject, enrolled);
                let mut row = vec![
                    ("subject", Json::s(subject)),
                    ("roles", names(&user.roles)),
                    (
                        "clearance",
                        Json::s(band(policy::ClassificationLevel(user.level))),
                    ),
                    ("compartments", names(&user.compartments)),
                    ("purposes", names(&user.purposes)),
                    ("state", Json::s(state)),
                ];
                if let Some(hold) = hold {
                    let request = self
                        .orchestrator
                        .privilege()
                        .service()
                        .record(&hold.id)
                        .map(|r| &r.request);
                    row.push((
                        "reset",
                        Json::obj(vec![
                            ("id", Json::s(&hold.id)),
                            (
                                "requestedBy",
                                Json::s(request.map_or("", |r| r.requester.0.as_str())),
                            ),
                            (
                                "reason",
                                Json::s(request.map_or("", |r| r.justification.as_str())),
                            ),
                            (
                                "requestedAt",
                                Json::Int(i64::try_from(hold.since).unwrap_or(i64::MAX)),
                            ),
                        ]),
                    ));
                }
                Json::obj(row)
            })
            .collect();
        Ok(Json::obj(vec![("users", Json::Arr(rows))]))
    }
}
