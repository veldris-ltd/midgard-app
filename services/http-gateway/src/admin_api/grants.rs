//! Delegated grants of administrator roles, under dual control. [RF-IAM-5] [FR-AD-5]
//! [AC-AD-3] [AC-AD-4]
//!
//! An administrator who holds `iam.binding.write` over a scope may ask, at
//! `POST /api/v1/admin/grants`, that another administrator be granted a role within
//! it. The request is checked against what the requester may delegate
//! ([`admin_identity::IdentityDirectory::check_grant`]): the grant must be to someone
//! else, within a scope where the requester holds `iam.binding.write`, starting now
//! and ending no later than the requester's own authority there, and with no role the
//! grantee holds in conflict. It is submitted as a privilege escalation, so it is
//! **parked** until a second administrator, qualified over the same scope, approves it
//! with a fresh re-authentication: two people, a requester who is not the grantee and
//! an approver who is not the requester, as an enclosure's two administrators are. The grant runs from its
//! approval to the end that was asked for. At approval the same checks run again,
//! against the requester's authority as it is then, and the binding is written
//! naming the requester as its grantor, under the commit token the approval grants,
//! sealed as `commit:grant:<grantee>:<role>:<subsystem>/<selector>`. A delegated grant
//! counts only while its grantor's authority does. Parked grants are sealed at rest.
//!
//! As with enrolments, an approval whose write failed may be completed by its original
//! approver, and a parked grant may be rejected, which purges it.

use std::collections::BTreeMap;
use std::path::Path;

use admin_identity::{AdminId, ResourceScope, RoleBinding, Subsystem, GRANT_CAPABILITY};
use admin_orchestrator::OrchestratorError;
use admin_privilege::{ActionClass, ActionState, AdminActionRequest, Disposition};
use audit_writer::{AuditError, SealedJournal, Sealer};
use policy::PolicySet;

use super::{orchestrator_refusal, refuse, AdminActor, AdminControl, AdminError, AdminPurpose};
use super::{REAUTH_MAX_AGE, STEP_UP_MAX_AGE};
use crate::json::Json;
use crate::strict_json::{identifier, object, only_keys, text};

/// The longest a delegated grant may run, in days; the grantor's own authority may
/// end it sooner.
pub const MAX_GRANT_DAYS: i64 = 366;
const DOMAIN: &[u8] = b"midgard-admin-pending-grants-v1";
const OP_PARKED: u8 = 0;
const OP_SETTLED: u8 = 1;

/// Grants waiting for a second administrator, sealed at rest.
pub(super) struct GrantDesk {
    journal: SealedJournal,
    parked: BTreeMap<String, RoleBinding>,
}

/// A grant as the responses and the audit record name it:
/// `<grantee>:<role>:<subsystem>/<selector>`.
pub fn describe(b: &RoleBinding) -> String {
    format!(
        "{}:{}:{}/{}",
        b.admin.0, b.role, b.scope.subsystem.0, b.scope.selector
    )
}

impl AdminControl {
    /// Serve delegated grants, replaying those parked in `path`. Until this is called
    /// the grant routes answer 501.
    pub fn open_grants(
        &mut self,
        path: impl AsRef<Path>,
        sealer: Box<dyn Sealer>,
    ) -> Result<(), String> {
        let (journal, records) = SealedJournal::open(path.as_ref(), sealer, DOMAIN)
            .map_err(|e| format!("the pending grants do not open: {e}"))?;
        let mut parked = BTreeMap::new();
        for record in &records {
            match decode(record)? {
                (id, Some(binding)) => {
                    parked.insert(id, binding);
                }
                (id, None) => {
                    parked.remove(&id);
                }
            }
        }
        self.grants = Some(GrantDesk { journal, parked });
        Ok(())
    }

    /// Grants waiting for a second administrator.
    pub fn parked_grants(&self) -> usize {
        self.grants.as_ref().map_or(0, |g| g.parked.len())
    }

    fn desk(&self) -> Result<&GrantDesk, AdminError> {
        self.grants
            .as_ref()
            .ok_or_else(|| refuse(501, "this gateway serves no delegated grants"))
    }

    /// `POST /api/v1/admin/grants` — ask that `grant.subject`, an administrator, be
    /// given `grant.role` over `grant.subsystem` (and `grant.selector`, default `*`)
    /// for `grant.days` days from now. Refused unless the requester may delegate it;
    /// otherwise parked for a second administrator. Returns the response and the
    /// requester, for the gateway's own audit record. [RF-IAM-5]
    pub fn request_grant(
        &mut self,
        body: &Json,
        policies: &PolicySet,
        now: u64,
    ) -> Result<(Json, AdminActor, String), AdminError> {
        self.desk()?;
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
                "grant",
            ],
        )
        .map_err(|e| refuse(400, e))?;
        let justification = text(body, at, "justification")
            .map_err(|e| refuse(400, e))?
            .to_string();
        let mut binding = parse_grant(body.get("grant"), now)?;

        let (admin, challenge, assertion) = self.proof(body, AdminPurpose::Grant, now)?;
        let mut session = self.sign_in(body, &admin, &challenge, &assertion, now)?;
        self.passkeys
            .authenticator()
            .step_up(
                &mut session,
                binding.scope.clone(),
                &challenge,
                &assertion,
                now,
            )
            .map_err(|e| refuse(401, e.to_string()))?;

        // What the requester may delegate is consulted only once they have proved
        // themselves, so a caller who cannot sign in learns nothing of it.
        if !self.passkeys.admins().contains(&binding.admin) {
            return Err(refuse(
                404,
                format!("{} is not an administrator", binding.admin.0),
            ));
        }
        self.roles
            .directory()
            .check_grant(&admin, &binding, now)
            .map_err(|e| refuse(403, e.to_string()))?;
        let what = describe(&binding);
        if self.desk()?.parked.values().any(|p| describe(p) == what) {
            return Err(refuse(
                409,
                format!("a grant of {what} is already waiting for approval"),
            ));
        }

        let base = format!("grant-{}-{now}", binding.admin.0);
        let id = (1..)
            .map(|n| match n {
                1 => base.clone(),
                n => format!("{base}-{n}"),
            })
            .find(|id| self.orchestrator.privilege().service().record(id).is_none())
            .expect("an unused id");
        let submission = self
            .orchestrator
            .submit(
                self.roles.directory(),
                &session,
                AdminActionRequest {
                    id: id.clone(),
                    requester: admin.clone(),
                    // Every delegated grant is dual-controlled, whatever the role.
                    action_class: ActionClass::PrivilegeEscalation,
                    scope: binding.scope.clone(),
                    justification,
                },
                policies,
                policies,
                &[],
                now,
                STEP_UP_MAX_AGE,
                &now.to_string(),
            )
            .map_err(orchestrator_refusal)?;
        if submission.disposition != Disposition::NeedsApproval {
            return Err(refuse(500, "a delegated grant was not parked for approval"));
        }
        binding.granted_by = None;
        let desk = self.grants.as_mut().expect("checked above");
        desk.journal
            .append(&encode(&id, Some(&binding)))
            .map_err(|e| refuse(500, format!("cannot record the parked grant: {e}")))?;
        desk.parked.insert(id.clone(), binding.clone());

        Ok((
            Json::obj(vec![
                ("id", Json::s(&id)),
                ("grant", grant_json(&binding)),
                ("state", Json::s("waiting for a second administrator")),
            ]),
            AdminActor::of(&session),
            what,
        ))
    }

    /// `POST /api/v1/admin/grants/approve` — a second administrator, qualified over
    /// the grant's scope, approves parked grant `id`, naming the grantee. The grant is checked again against the requester's authority now and
    /// written naming them as its grantor. Returns the response, the approver and the
    /// grant, for the gateway's own audit record. [RF-IAM-5]
    pub fn approve_grant(
        &mut self,
        body: &Json,
        policies: &PolicySet,
        now: u64,
    ) -> Result<(Json, AdminActor, String), AdminError> {
        self.desk()?;
        let at = "the approval";
        only_keys(
            object(body, at).map_err(|e| refuse(400, e))?,
            at,
            &["admin", "challenge", "assertion", "totp", "id", "subject"],
        )
        .map_err(|e| refuse(400, e))?;
        let id = text(body, at, "id")
            .map_err(|e| refuse(400, e))?
            .to_string();
        let named = text(body, at, "subject")
            .map_err(|e| refuse(400, e))?
            .to_string();

        let (admin, session) = self.reauthenticated(body, AdminPurpose::GrantApprove, now)?;
        self.require_grant_capability(&admin, now)?;
        let mut binding = self.waiting_grant(&id)?.clone();
        // A grant runs from its approval, not its request; its end stays as asked.
        binding.not_before = now;
        if named != binding.admin.0 {
            return Err(refuse(
                409,
                format!("{id} grants to {}, not {named}", binding.admin.0),
            ));
        }
        let requester = self
            .orchestrator
            .privilege()
            .service()
            .record(&id)
            .map(|r| r.request.requester.clone())
            .ok_or_else(|| refuse(500, format!("{id} has no dual-control record")))?;
        // Checked again now: the requester's authority may have ended while it waited.
        self.roles
            .directory()
            .check_grant(&requester, &binding, now)
            .map_err(|e| refuse(403, e.to_string()))?;

        if self.orchestrator.simulation(&id).is_none() {
            self.orchestrator
                .resimulate(&id, policies, policies, &[])
                .map_err(orchestrator_refusal)?;
        }
        let token = match self.orchestrator.privilege().service().state_of(&id) {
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
            _ => self
                .orchestrator
                .approve(
                    self.roles.directory(),
                    &session,
                    &id,
                    now,
                    REAUTH_MAX_AGE,
                    &now.to_string(),
                )
                .map_err(orchestrator_refusal)?,
        };

        let what = describe(&binding);
        let roles = &mut self.roles;
        let grant = binding.clone();
        self.orchestrator
            .commit_with(
                &token,
                &format!("grant:{what}"),
                || {
                    roles
                        .grant(&requester, grant, now)
                        .map_err(|e| e.to_string())
                },
                now,
                &now.to_string(),
            )
            .map_err(|e| match e {
                OrchestratorError::Apply(e) => refuse(
                    500,
                    format!(
                        "approved, but the grant was not written: {e}; {} may approve it again",
                        admin.0
                    ),
                ),
                other => orchestrator_refusal(other),
            })?;
        self.settle_grant(&id)
            .map_err(|e| refuse(500, format!("granted, but not marked settled: {e}")))?;

        Ok((
            Json::obj(vec![
                ("id", Json::s(&id)),
                ("granted", grant_json(&binding)),
                ("grantedBy", Json::s(&requester.0)),
                ("approvedBy", Json::s(&admin.0)),
            ]),
            AdminActor::of(&session),
            what,
        ))
    }

    /// `POST /api/v1/admin/grants/reject` — an administrator who may grant roles, other
    /// than the requester, rejects parked grant `id` with a reason; it is purged.
    pub fn reject_grant(
        &mut self,
        body: &Json,
        now: u64,
    ) -> Result<(Json, AdminActor, String), AdminError> {
        self.desk()?;
        let at = "the rejection";
        only_keys(
            object(body, at).map_err(|e| refuse(400, e))?,
            at,
            &["admin", "challenge", "assertion", "totp", "id", "reason"],
        )
        .map_err(|e| refuse(400, e))?;
        let id = text(body, at, "id")
            .map_err(|e| refuse(400, e))?
            .to_string();
        let reason = text(body, at, "reason")
            .map_err(|e| refuse(400, e))?
            .trim()
            .to_string();

        let (admin, session) = self.reauthenticated(body, AdminPurpose::GrantReject, now)?;
        self.require_grant_capability(&admin, now)?;
        let what = describe(self.waiting_grant(&id)?);
        match self.orchestrator.privilege().service().state_of(&id) {
            Some(ActionState::Rejected { .. }) => {}
            _ => self
                .orchestrator
                .privilege_mut()
                .reject(&session, &id, &reason, &now.to_string())
                .map_err(|e| refuse(403, format!("{e:?}")))?,
        }
        self.settle_grant(&id)
            .map_err(|e| refuse(500, format!("rejected, but not marked settled: {e}")))?;
        Ok((
            Json::obj(vec![
                ("id", Json::s(&id)),
                ("rejected", Json::s(&what)),
                ("rejectedBy", Json::s(&admin.0)),
                ("reason", Json::s(&reason)),
            ]),
            AdminActor::of(&session),
            what,
        ))
    }

    /// `POST /api/v1/admin/grants/list` — the parked grants, for any administrator who
    /// signs a challenge.
    pub fn list_grants(&mut self, body: &Json, now: u64) -> Result<Json, AdminError> {
        self.desk()?;
        let at = "the listing";
        only_keys(
            object(body, at).map_err(|e| refuse(400, e))?,
            at,
            &["admin", "challenge", "assertion", "totp"],
        )
        .map_err(|e| refuse(400, e))?;
        let (admin, challenge, assertion) = self.proof(body, AdminPurpose::GrantList, now)?;
        self.sign_in(body, &admin, &challenge, &assertion, now)?;
        let rows = self
            .desk()?
            .parked
            .iter()
            .map(|(id, b)| {
                let record = self.orchestrator.privilege().service().record(id);
                let requester = record
                    .map(|r| r.request.requester.0.clone())
                    .unwrap_or_default();
                let justification = record
                    .map(|r| r.request.justification.clone())
                    .unwrap_or_default();
                let state = match record.map(|r| &r.state) {
                    Some(ActionState::Authorised {
                        approver: Some(approver),
                    }) => format!(
                        "approved by {0} but not written; {0} may approve it again",
                        approver.0
                    ),
                    Some(ActionState::Rejected { .. }) => "rejected".to_string(),
                    _ => "waiting for a second administrator".to_string(),
                };
                Json::obj(vec![
                    ("id", Json::s(id)),
                    ("grant", grant_json(b)),
                    ("requestedBy", Json::s(&requester)),
                    ("justification", Json::s(&justification)),
                    ("state", Json::s(&state)),
                ])
            })
            .collect();
        Ok(Json::obj(vec![("grants", Json::Arr(rows))]))
    }

    /// Refuse an administrator who holds `iam.binding.write` over no scope now: only
    /// such an administrator is told whether a grant is waiting. The privilege service
    /// then requires it over the grant's own scope. [RF-IAM-5]
    fn require_grant_capability(&self, admin: &AdminId, now: u64) -> Result<(), AdminError> {
        let directory = self.roles.directory();
        let qualified = directory
            .bindings()
            .iter()
            .filter(|b| &b.admin == admin)
            .any(|b| directory.authority_until(admin, &b.scope, now).is_some());
        if qualified {
            Ok(())
        } else {
            Err(refuse(
                403,
                format!("ApproverNotQualified {{ capability: \"{GRANT_CAPABILITY}\" }}"),
            ))
        }
    }

    fn waiting_grant(&self, id: &str) -> Result<&RoleBinding, AdminError> {
        self.desk()?
            .parked
            .get(id)
            .ok_or_else(|| refuse(404, format!("no grant {id} is waiting")))
    }

    fn settle_grant(&mut self, id: &str) -> Result<(), AuditError> {
        if let Some(desk) = self.grants.as_mut() {
            desk.journal.append(&encode(id, None))?;
            desk.parked.remove(id);
        }
        Ok(())
    }
}

/// The grant a request describes: `subject`, `role`, `subsystem`, optional `selector`
/// (default `*`) and `days`, from `now`. Its shape only; what the requester may grant
/// is checked once they have signed in.
fn parse_grant(item: Option<&Json>, now: u64) -> Result<RoleBinding, AdminError> {
    let at = "the grant";
    let item = item.ok_or_else(|| refuse(400, "missing \"grant\""))?;
    only_keys(
        object(item, at).map_err(|e| refuse(400, e))?,
        at,
        &["subject", "role", "subsystem", "selector", "days"],
    )
    .map_err(|e| refuse(400, e))?;
    let subject = identifier(item, at, "subject").map_err(|e| refuse(400, e))?;
    let role = identifier(item, at, "role").map_err(|e| refuse(400, e))?;
    let subsystem = identifier(item, at, "subsystem").map_err(|e| refuse(400, e))?;
    let selector = match item.get("selector") {
        None => "*",
        Some(Json::Str(s)) if s == "*" => "*",
        Some(_) => identifier(item, at, "selector").map_err(|e| refuse(400, e))?,
    };
    let days = match item.get("days") {
        Some(Json::Int(d)) if (1..=MAX_GRANT_DAYS).contains(d) => *d as u64,
        _ => {
            return Err(refuse(
                400,
                format!("{at}: \"days\" must be a whole number from 1 to {MAX_GRANT_DAYS}"),
            ))
        }
    };
    Ok(RoleBinding {
        admin: AdminId(subject.to_string()),
        role: role.to_string(),
        scope: ResourceScope {
            subsystem: Subsystem(subsystem.to_string()),
            selector: selector.to_string(),
        },
        not_before: now,
        not_after: now.saturating_add(days * 86_400),
        granted_by: None,
    })
}

fn grant_json(b: &RoleBinding) -> Json {
    Json::obj(vec![
        ("subject", Json::s(&b.admin.0)),
        ("role", Json::s(&b.role)),
        ("subsystem", Json::s(&b.scope.subsystem.0)),
        ("selector", Json::s(&b.scope.selector)),
        ("notBefore", Json::Int(b.not_before as i64)),
        ("notAfter", Json::Int(b.not_after as i64)),
    ])
}

fn put(o: &mut Vec<u8>, s: &str) {
    o.extend_from_slice(&(s.len() as u32).to_le_bytes());
    o.extend_from_slice(s.as_bytes());
}

fn encode(id: &str, parked: Option<&RoleBinding>) -> Vec<u8> {
    let mut o = Vec::new();
    match parked {
        None => {
            o.push(OP_SETTLED);
            put(&mut o, id);
        }
        Some(b) => {
            o.push(OP_PARKED);
            put(&mut o, id);
            put(&mut o, &b.admin.0);
            put(&mut o, &b.role);
            put(&mut o, &b.scope.subsystem.0);
            put(&mut o, &b.scope.selector);
            o.extend_from_slice(&b.not_before.to_le_bytes());
            o.extend_from_slice(&b.not_after.to_le_bytes());
        }
    }
    o
}

struct Reader<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let e = self
            .p
            .checked_add(n)
            .filter(|&e| e <= self.b.len())
            .ok_or_else(malformed)?;
        let s = &self.b[self.p..e];
        self.p = e;
        Ok(s)
    }
    fn text(&mut self) -> Result<String, String> {
        let n = self.take(4)?;
        let n = u32::from_le_bytes([n[0], n[1], n[2], n[3]]) as usize;
        String::from_utf8(self.take(n)?.to_vec()).map_err(|_| malformed())
    }
    fn u64(&mut self) -> Result<u64, String> {
        let mut a = [0u8; 8];
        a.copy_from_slice(self.take(8)?);
        Ok(u64::from_le_bytes(a))
    }
}

fn malformed() -> String {
    "a pending grant record is malformed".to_string()
}

fn decode(b: &[u8]) -> Result<(String, Option<RoleBinding>), String> {
    let mut r = Reader { b, p: 0 };
    let op = r.take(1)?[0];
    let id = r.text()?;
    let out = match op {
        OP_SETTLED => (id, None),
        OP_PARKED => {
            let admin = AdminId(r.text()?);
            let role = r.text()?;
            let subsystem = Subsystem(r.text()?);
            let selector = r.text()?;
            let not_before = r.u64()?;
            let not_after = r.u64()?;
            (
                id,
                Some(RoleBinding {
                    admin,
                    role,
                    scope: ResourceScope {
                        subsystem,
                        selector,
                    },
                    not_before,
                    not_after,
                    granted_by: None,
                }),
            )
        }
        _ => return Err(malformed()),
    };
    if r.p != b.len() {
        return Err(malformed());
    }
    Ok(out)
}
