//! Break-glass windows: time-boxed emergency power to enrol principals, opened by two
//! people. [RF-AD-2] [RF-CA-11] [FR-AD-8] [MG-SEC-07]
//!
//! An administrator who holds `breakglass.request` over `iam` asks for a window at
//! `POST /api/v1/admin/breakglass`, saying why and for how many minutes (at most
//! [`MAX_WINDOW_MINUTES`]). Nothing opens until an administrator who holds
//! `breakglass.approve`, the Security-Officer, approves it with a fresh
//! re-authentication. An enclosure where nobody could approve refuses the request and
//! says so. A request waits [`REQUEST_TTL`] in memory, with the requester's
//! authenticated session: it lapses then, or on a restart, and is asked for again.
//!
//! ## What a window unlocks
//! One thing: `iam.user.write` over `iam`, the power to request, approve and reject
//! enrolments of principals, for its holder. Never role grants, which are checked
//! against the directory without it. While it is open, the officer who approved it may
//! also approve or reject the enrolments its holder requested, so two people are still
//! needed for each, and are enough when the second IAM administrator is out of reach.
//!
//! ## How it ends
//! At its time-box, early if its holder or an officer closes it, or when it is
//! reviewed. A restart keeps an open window, ending when it was always due to end.
//! Every window must be reviewed afterwards by an officer or auditor who is not its
//! holder; until then its holder can open no other. The officer who opened it may be
//! the reviewer: a site may have only the one, and the risk is accepted in
//! `docs/compliance/RESIDUAL_RISK_REGISTER.md`.
//!
//! ## Who is told
//! Opening, expiring unreviewed and reviewing each raise an alert in the sealed
//! [`AlertStore`]; a window whose alert cannot be recorded does not open. Alerts wait,
//! across restarts, until an officer or auditor acknowledges them, and are never
//! removed. The gateway also logs and counts each. The transitions are sealed in a
//! ledger of their own, and in the governance ledger, where each action taken inside a
//! window names it as `breakglass=<id>`.

use std::collections::BTreeMap;
use std::path::Path;

use admin_breakglass::{
    AlertKind, AlertStore, BreakGlassController, BreakGlassError, BreakGlassGrant, BreakGlassState,
    DurableBreakGlass, GrantRequest, StoredAlert, CAP_APPROVE, CAP_REQUEST, MAX_TTL_SECS,
};
use admin_identity::{AdminId, AdminSession, Elevation, IdentityDirectory, ResourceScope};
use admin_privilege::ActionClass;
use audit_writer::{AuditWriter, FileLedger, Sealer};

use super::{refuse, AdminActor, AdminControl, AdminError, AdminPurpose, IAM_SCOPE};
use super::{REAUTH_MAX_AGE, STEP_UP_MAX_AGE};
use crate::json::Json;
use crate::strict_json::{object, only_keys, text};

/// The longest a window may run, in minutes: the library's four-hour cap.
pub const MAX_WINDOW_MINUTES: i64 = (MAX_TTL_SECS / 60) as i64;
/// How long a request waits for an officer, in seconds.
pub const REQUEST_TTL: u64 = 15 * 60;
/// The capability that, like [`CAP_APPROVE`], lets an administrator review windows and
/// acknowledge alerts: the auditor's.
const CAP_AUDIT: &str = "audit.read";

/// A window asked for and not yet approved.
struct Pending {
    session: AdminSession,
    minutes: i64,
    justification: String,
    requested_at: u64,
}

/// Break-glass windows and the requests waiting for an officer.
pub(super) struct BreakGlassDesk {
    controller: BreakGlassController<AlertStore, FileLedger>,
    pending: BTreeMap<String, Pending>,
    /// How many alerts the gateway has already logged and counted.
    announced: usize,
    /// Windows that ended, with their holders, not yet on the gateway's own ledger.
    unrecorded: Vec<(String, String)>,
}

fn iam() -> ResourceScope {
    ResourceScope::all(IAM_SCOPE)
}

/// The one capability a window confers.
fn capability() -> &'static str {
    ActionClass::PrincipalEnroll.required_capability()
}

fn refusal(e: BreakGlassError) -> AdminError {
    use BreakGlassError as E;
    let status = match &e {
        E::JustificationRequired | E::InvalidTtl | E::TtlTooLong { .. } => 400,
        E::SessionMismatch
        | E::MfaRequired
        | E::SelfApprovalDenied
        | E::StaleApproval
        | E::RequesterNotAuthorised
        | E::ApproverNotAuthorised => 403,
        E::UnknownGrant(_) | E::UnknownAlert(_) => 404,
        E::DuplicateGrant(_) | E::AlreadyReviewed(_) | E::AlreadyAcknowledged(_) => 409,
        E::Io(_) | E::Audit(_) | E::AlertNotRecorded(_) => 500,
    };
    refuse(status, e.to_string())
}

impl AdminControl {
    /// Serve break-glass, replaying the windows sealed in `windows` and the alerts in
    /// `alerts`. A window still within its time-box is open again until its original
    /// end. Until this is called the routes answer 501. [RF-AD-2]
    pub fn open_breakglass(
        &mut self,
        windows: impl AsRef<Path>,
        windows_sealer: Box<dyn Sealer>,
        alerts: impl AsRef<Path>,
        alerts_sealer: Box<dyn Sealer>,
        audit: AuditWriter<FileLedger>,
    ) -> Result<(), String> {
        let alerts = AlertStore::open(alerts, alerts_sealer)
            .map_err(|e| format!("the break-glass alerts do not open: {e}"))?;
        let announced = alerts.alerts().len();
        let store = DurableBreakGlass::open(windows, windows_sealer, alerts)
            .map_err(|e| format!("the break-glass windows do not open: {e}"))?;
        self.breakglass = Some(BreakGlassDesk {
            controller: BreakGlassController::new(store, audit),
            pending: BTreeMap::new(),
            announced,
            unrecorded: Vec::new(),
        });
        Ok(())
    }

    fn windows(&self) -> Result<&BreakGlassDesk, AdminError> {
        self.breakglass
            .as_ref()
            .ok_or_else(|| refuse(501, "this gateway serves no break-glass"))
    }

    fn windows_mut(&mut self) -> Result<&mut BreakGlassDesk, AdminError> {
        self.breakglass
            .as_mut()
            .ok_or_else(|| refuse(501, "this gateway serves no break-glass"))
    }

    /// The open window `admin` acts in at `now`, by id: one they hold or, deciding
    /// enrolment `id`, one they approved whose holder requested that enrolment.
    pub fn window_of(&self, admin: &str, enrolment: Option<&str>, now: u64) -> Option<String> {
        self.live_window(admin, enrolment, now)
            .map(|g| g.id.clone())
    }

    fn live_window(
        &self,
        admin: &str,
        enrolment: Option<&str>,
        now: u64,
    ) -> Option<&BreakGlassGrant> {
        let controller = &self.breakglass.as_ref()?.controller;
        if let Some(held) = controller.authority().live_for(admin, now) {
            return controller.service().get(&held.grant_id);
        }
        let record = self.orchestrator.privilege().service().record(enrolment?)?;
        if record.request.action_class != ActionClass::PrincipalEnroll {
            return None;
        }
        let holder = &record.request.requester.0;
        let held = controller.authority().live_for(holder, now)?;
        controller
            .service()
            .get(&held.grant_id)
            .filter(|g| g.approver == admin)
    }

    /// The directory an enrolment decision by `admin` is checked against: the bindings,
    /// with the window [`Self::window_of`] finds laid over them. Only the enrolment
    /// routes use it, so a window never helps anyone grant a role. [RF-AD-2]
    pub(super) fn enrolment_directory(
        &self,
        admin: &AdminId,
        enrolment: Option<&str>,
        now: u64,
    ) -> IdentityDirectory {
        let directory = self.roles.directory();
        match self.live_window(&admin.0, enrolment, now) {
            None => directory.clone(),
            Some(window) => directory.elevated(Elevation {
                admin: admin.clone(),
                capability: window.capability.clone(),
                scope: iam(),
                risk_ceiling: ActionClass::PrincipalEnroll.risk().level(),
                not_after: window.expires_at,
            }),
        }
    }

    /// End the windows past their time-box: alert, seal, and return each id with its
    /// holder, with those [`Self::expiry_unrecorded`] gave back. Writes that failed
    /// before are tried again. [RF-AD-2]
    pub fn sweep_breakglass(&mut self, now: u64) -> Result<Vec<(String, String)>, String> {
        let Some(desk) = self.breakglass.as_mut() else {
            return Ok(Vec::new());
        };
        desk.pending
            .retain(|_, p| now < p.requested_at.saturating_add(REQUEST_TTL));
        let ended = desk
            .controller
            .sweep(now, &now.to_string())
            .map_err(|e| e.to_string())?;
        let mut unrecorded = std::mem::take(&mut desk.unrecorded);
        unrecorded.extend(ended.into_iter().filter_map(|id| {
            let holder = desk.controller.service().get(&id)?.principal.clone();
            Some((id, holder))
        }));
        Ok(unrecorded)
    }

    /// Keep an ended window whose entry the gateway's ledger did not take, for the
    /// next sweep to return again. [RF-AD-2]
    pub fn expiry_unrecorded(&mut self, id: String, holder: String) {
        if let Some(desk) = self.breakglass.as_mut() {
            desk.unrecorded.push((id, holder));
        }
    }

    /// The alerts raised since this was last called, for the gateway to log and count.
    pub fn new_alerts(&mut self) -> Vec<StoredAlert> {
        let Some(desk) = self.breakglass.as_mut() else {
            return Vec::new();
        };
        let alerts = desk.controller.service().alerter().alerts();
        let new = alerts[desk.announced..].to_vec();
        desk.announced = alerts.len();
        new
    }

    /// Whether `admin` may review windows and acknowledge alerts: an officer or an
    /// auditor over `iam`.
    fn oversees(&self, admin: &AdminId, now: u64) -> bool {
        let directory = self.roles.directory();
        [CAP_APPROVE, CAP_AUDIT]
            .iter()
            .any(|cap| directory.has_capability(admin, cap, &iam(), now))
    }

    /// `POST /api/v1/admin/breakglass` — ask for a window of `minutes`, saying why.
    /// Returns the response, the requester and the request's id, for the gateway's own
    /// audit record. [RF-AD-2]
    pub fn request_breakglass(
        &mut self,
        body: &Json,
        now: u64,
    ) -> Result<(Json, AdminActor, String), AdminError> {
        self.windows()?;
        let at = "the request";
        only_keys(
            object(body, at).map_err(|e| refuse(400, e))?,
            at,
            &[
                "admin",
                "challenge",
                "assertion",
                "totp",
                "justification",
                "minutes",
            ],
        )
        .map_err(|e| refuse(400, e))?;
        let justification = text(body, at, "justification")
            .map_err(|e| refuse(400, e))?
            .trim()
            .to_string();
        if justification.is_empty() {
            return Err(refuse(400, "\"justification\" must say why"));
        }
        let minutes = match body.get("minutes") {
            Some(Json::Int(m)) if (1..=MAX_WINDOW_MINUTES).contains(m) => *m,
            _ => {
                return Err(refuse(
                    400,
                    format!("\"minutes\" must be a whole number from 1 to {MAX_WINDOW_MINUTES}"),
                ))
            }
        };

        let (admin, challenge, assertion) = self.proof(body, AdminPurpose::BreakGlass, now)?;
        let mut session = self.sign_in(body, &admin, &challenge, &assertion, now)?;
        self.passkeys
            .authenticator()
            .step_up(&mut session, iam(), &challenge, &assertion, now)
            .map_err(|e| refuse(401, e.to_string()))?;
        session
            .authorize_scope(&iam(), now, STEP_UP_MAX_AGE)
            .map_err(|e| refuse(401, e.to_string()))?;

        let directory = self.roles.directory();
        if !directory.has_capability(&admin, CAP_REQUEST, &iam(), now) {
            return Err(refusal(BreakGlassError::RequesterNotAuthorised));
        }
        // A window nobody could approve is refused here, not left to lapse unexplained.
        let approvable = self
            .passkeys
            .admins()
            .iter()
            .any(|a| *a != admin && directory.has_capability(a, CAP_APPROVE, &iam(), now));
        if !approvable {
            return Err(refuse(
                409,
                "break-glass needs a Security-Officer to approve it, and this enclosure has \
                 none; one is added when the enclosure is set up",
            ));
        }
        let service = self.windows()?.controller.service();
        if let Some(open) = service
            .grants()
            .find(|g| g.principal == admin.0 && g.review.is_none())
        {
            return Err(refuse(
                409,
                match open.state(now) {
                    BreakGlassState::Active => {
                        format!("{} is already open for {}", open.id, admin.0)
                    }
                    _ => format!("{} must be reviewed before another window opens", open.id),
                },
            ));
        }

        let base = format!("bg-{}-{now}", admin.0);
        let id = (1..)
            .map(|n| match n {
                1 => base.clone(),
                n => format!("{base}-{n}"),
            })
            .find(|id| service.get(id).is_none())
            .expect("an unused id");
        let desk = self.windows_mut()?;
        // One request each: asking again replaces the one waiting.
        desk.pending.retain(|_, p| p.session.admin() != &admin);
        let actor = AdminActor::of(&session);
        desk.pending.insert(
            id.clone(),
            Pending {
                session,
                minutes,
                justification,
                requested_at: now,
            },
        );
        Ok((
            Json::obj(vec![
                ("id", Json::s(&id)),
                ("holder", Json::s(&admin.0)),
                ("capability", Json::s(capability())),
                ("minutes", Json::Int(minutes)),
                (
                    "lapsesAt",
                    Json::Int(now.saturating_add(REQUEST_TTL) as i64),
                ),
                ("state", Json::s("waiting for a Security-Officer")),
            ]),
            actor,
            id,
        ))
    }

    /// `POST /api/v1/admin/breakglass/approve` — a Security-Officer approves request
    /// `id`, naming its `holder`: the window opens now, once its alert and its record
    /// are on disk. Whether `id` is waiting is told only to an officer. [RF-AD-2]
    pub fn approve_breakglass(
        &mut self,
        body: &Json,
        now: u64,
    ) -> Result<(Json, AdminActor, String), AdminError> {
        self.windows()?;
        let at = "the approval";
        only_keys(
            object(body, at).map_err(|e| refuse(400, e))?,
            at,
            &["admin", "challenge", "assertion", "totp", "id", "holder"],
        )
        .map_err(|e| refuse(400, e))?;
        let id = text(body, at, "id").map_err(|e| refuse(400, e))?;
        let named = text(body, at, "holder").map_err(|e| refuse(400, e))?;

        let (admin, session) = self.reauthenticated(body, AdminPurpose::BreakGlassApprove, now)?;
        if !self
            .roles
            .directory()
            .has_capability(&admin, CAP_APPROVE, &iam(), now)
        {
            return Err(refusal(BreakGlassError::ApproverNotAuthorised));
        }
        let desk = self
            .breakglass
            .as_mut()
            .expect("checked before the caller signed in");
        let pending = desk
            .pending
            .get(id)
            .filter(|p| now < p.requested_at.saturating_add(REQUEST_TTL))
            .ok_or_else(|| {
                refuse(
                    404,
                    format!("no break-glass request {id} is waiting; one lapses after 15 minutes"),
                )
            })?;
        let holder = pending.session.admin().0.clone();
        if named != holder {
            return Err(refuse(409, format!("{id} is for {holder}, not {named}")));
        }
        let token = desk
            .controller
            .grant(
                self.roles.directory(),
                GrantRequest {
                    id: id.to_string(),
                    principal: holder.clone(),
                    scope: IAM_SCOPE.to_string(),
                    capability: capability().to_string(),
                    justification: pending.justification.clone(),
                    ttl_secs: pending.minutes as u64 * 60,
                },
                &pending.session,
                &session,
                REAUTH_MAX_AGE,
                now,
                &now.to_string(),
            )
            .map_err(refusal)?;
        desk.pending.remove(id);
        Ok((
            Json::obj(vec![
                ("id", Json::s(id)),
                ("holder", Json::s(&holder)),
                ("approvedBy", Json::s(&admin.0)),
                ("capability", Json::s(&token.capability)),
                ("endsAt", Json::Int(token.expires_at as i64)),
            ]),
            AdminActor::of(&session),
            id.to_string(),
        ))
    }

    /// `POST /api/v1/admin/breakglass/close` — end window `id` now: its holder or an
    /// officer. It still owes its review. Closing one that has ended changes nothing,
    /// so a close whose record failed can be sent again. [RF-AD-2]
    pub fn close_breakglass(
        &mut self,
        body: &Json,
        now: u64,
    ) -> Result<(Json, AdminActor, String), AdminError> {
        self.windows()?;
        let at = "the request";
        only_keys(
            object(body, at).map_err(|e| refuse(400, e))?,
            at,
            &["admin", "challenge", "assertion", "totp", "id"],
        )
        .map_err(|e| refuse(400, e))?;
        let id = text(body, at, "id").map_err(|e| refuse(400, e))?;
        let (admin, session) = self.reauthenticated(body, AdminPurpose::BreakGlassClose, now)?;
        let officer = self
            .roles
            .directory()
            .has_capability(&admin, CAP_APPROVE, &iam(), now);
        let desk = self.windows_mut()?;
        let holds = desk
            .controller
            .service()
            .get(id)
            .is_some_and(|g| g.principal == admin.0);
        if !officer && !holds {
            return Err(refuse(
                403,
                "only a window's holder or a Security-Officer may close it",
            ));
        }
        desk.controller
            .close(id, &admin.0, now, &now.to_string())
            .map_err(refusal)?;
        Ok((
            Json::obj(vec![
                ("id", Json::s(id)),
                ("closedBy", Json::s(&admin.0)),
                ("state", Json::s("closed, waiting for its review")),
            ]),
            AdminActor::of(&session),
            id.to_string(),
        ))
    }

    /// `POST /api/v1/admin/breakglass/review` — the mandatory review of window `id`, by
    /// an officer or auditor who is not its holder, with a note. A window still open
    /// ends. [RF-AD-2] [AC-AD-8]
    pub fn review_breakglass(
        &mut self,
        body: &Json,
        now: u64,
    ) -> Result<(Json, AdminActor, String), AdminError> {
        self.windows()?;
        let at = "the review";
        only_keys(
            object(body, at).map_err(|e| refuse(400, e))?,
            at,
            &["admin", "challenge", "assertion", "totp", "id", "note"],
        )
        .map_err(|e| refuse(400, e))?;
        let id = text(body, at, "id").map_err(|e| refuse(400, e))?;
        let note = text(body, at, "note").map_err(|e| refuse(400, e))?.trim();
        if note.is_empty() {
            return Err(refuse(400, "\"note\" must say what the review found"));
        }
        let (admin, session) = self.reauthenticated(body, AdminPurpose::BreakGlassReview, now)?;
        if !self.oversees(&admin, now) {
            return Err(refuse(
                403,
                "only a Security-Officer or an Auditor may review a window",
            ));
        }
        let desk = self.windows_mut()?;
        if desk
            .controller
            .service()
            .get(id)
            .is_some_and(|g| g.principal == admin.0)
        {
            return Err(refuse(403, "a window's holder may not review it"));
        }
        desk.controller
            .review(id, &admin.0, note, now, &now.to_string())
            .map_err(refusal)?;
        Ok((
            Json::obj(vec![
                ("id", Json::s(id)),
                ("reviewedBy", Json::s(&admin.0)),
                ("note", Json::s(note)),
            ]),
            AdminActor::of(&session),
            id.to_string(),
        ))
    }

    /// `POST /api/v1/admin/breakglass/acknowledge` — an officer or auditor records that
    /// they have seen alert `id`. The alert stays. [RF-CA-11]
    pub fn acknowledge_alert(
        &mut self,
        body: &Json,
        now: u64,
    ) -> Result<(Json, AdminActor, String), AdminError> {
        self.windows()?;
        let at = "the acknowledgement";
        only_keys(
            object(body, at).map_err(|e| refuse(400, e))?,
            at,
            &["admin", "challenge", "assertion", "totp", "id"],
        )
        .map_err(|e| refuse(400, e))?;
        let id = text(body, at, "id").map_err(|e| refuse(400, e))?;
        let (admin, session) =
            self.reauthenticated(body, AdminPurpose::BreakGlassAcknowledge, now)?;
        if !self.oversees(&admin, now) {
            return Err(refuse(
                403,
                "only a Security-Officer or an Auditor may acknowledge an alert",
            ));
        }
        self.windows_mut()?
            .controller
            .alerter_mut()
            .acknowledge(id, &admin.0, now)
            .map_err(refusal)?;
        Ok((
            Json::obj(vec![
                ("id", Json::s(id)),
                ("acknowledgedBy", Json::s(&admin.0)),
            ]),
            AdminActor::of(&session),
            id.to_string(),
        ))
    }

    /// `POST /api/v1/admin/breakglass/list` — [`Self::breakglass_view`], for any
    /// administrator who signs a challenge.
    pub fn list_breakglass(&mut self, body: &Json, now: u64) -> Result<Json, AdminError> {
        self.windows()?;
        let at = "the listing";
        only_keys(
            object(body, at).map_err(|e| refuse(400, e))?,
            at,
            &["admin", "challenge", "assertion", "totp"],
        )
        .map_err(|e| refuse(400, e))?;
        let (admin, challenge, assertion) = self.proof(body, AdminPurpose::BreakGlassList, now)?;
        self.sign_in(body, &admin, &challenge, &assertion, now)?;
        self.breakglass_view(now)
    }

    /// The requests waiting for an officer, every window and every alert, newest first:
    /// what `GET /api/v1/admin/alerts` serves a user the policy lets read it.
    /// [RF-CA-11]
    pub fn breakglass_view(&self, now: u64) -> Result<Json, AdminError> {
        let desk = self.windows()?;
        let service = desk.controller.service();
        let pending = desk
            .pending
            .iter()
            .filter(|(_, p)| now < p.requested_at.saturating_add(REQUEST_TTL))
            .map(|(id, p)| {
                Json::obj(vec![
                    ("id", Json::s(id)),
                    ("holder", Json::s(&p.session.admin().0)),
                    ("minutes", Json::Int(p.minutes)),
                    ("justification", Json::s(&p.justification)),
                    ("requestedAt", Json::Int(p.requested_at as i64)),
                ])
            })
            .collect();
        let mut windows: Vec<&BreakGlassGrant> = service.grants().collect();
        windows.sort_by_key(|g| std::cmp::Reverse(g.granted_at));
        let alerts = service.alerter().alerts().iter().rev().map(alert_json);
        Ok(Json::obj(vec![
            ("pending", Json::Arr(pending)),
            (
                "windows",
                Json::Arr(windows.into_iter().map(|g| window_json(g, now)).collect()),
            ),
            ("alerts", Json::Arr(alerts.collect())),
        ]))
    }
}

/// How an alert's kind is named: in its JSON, the log line and the metric.
pub fn kind_name(kind: AlertKind) -> &'static str {
    match kind {
        AlertKind::Granted => "opened",
        AlertKind::ExpiredUnreviewed => "ended-unreviewed",
        AlertKind::Reviewed => "reviewed",
    }
}

fn window_json(g: &BreakGlassGrant, now: u64) -> Json {
    let state = match g.state(now) {
        BreakGlassState::Active => "open",
        BreakGlassState::Expired => "review-due",
        BreakGlassState::Reviewed => "reviewed",
    };
    let mut row = vec![
        ("id", Json::s(&g.id)),
        ("holder", Json::s(&g.principal)),
        ("approvedBy", Json::s(&g.approver)),
        ("scope", Json::s(&g.scope)),
        ("capability", Json::s(&g.capability)),
        ("justification", Json::s(&g.justification)),
        ("openedAt", Json::Int(g.granted_at as i64)),
        ("endsAt", Json::Int(g.expires_at as i64)),
        ("state", Json::s(state)),
    ];
    if let Some(review) = &g.review {
        row.push(("reviewedBy", Json::s(&review.reviewer)));
        row.push(("reviewedAt", Json::Int(review.at as i64)));
        row.push(("reviewNote", Json::s(&review.note)));
    }
    Json::obj(row)
}

fn alert_json(a: &StoredAlert) -> Json {
    let mut row = vec![
        ("id", Json::s(&a.id)),
        ("at", Json::Int(a.alert.at as i64)),
        ("kind", Json::s(kind_name(a.alert.kind))),
        ("window", Json::s(&a.alert.grant_id)),
        ("holder", Json::s(&a.alert.principal)),
        ("detail", Json::s(&a.alert.detail)),
    ];
    if let Some(seen) = &a.acknowledged {
        row.push(("acknowledgedBy", Json::s(&seen.by)));
        row.push(("acknowledgedAt", Json::Int(seen.at as i64)));
    }
    Json::obj(row)
}
