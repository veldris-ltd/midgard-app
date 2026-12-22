//! The break-glass service: grant → (active, time-boxed) → expire → forced review.

use std::collections::BTreeMap;

use admin_identity::{AdminSession, IdentityDirectory};

use crate::alert::{AlertKind, Alerter, BreakGlassAlert};
use crate::error::BreakGlassError;
use crate::grant::{BreakGlassGrant, BreakGlassState, GrantRequest, Review};

/// The capability a requester must hold over the grant's scope. `[MG-SEC-07]`
pub const CAP_REQUEST: &str = "breakglass.request";
/// The capability an approver must hold over the grant's scope (the security
/// officer's). `[MG-SEC-07]`
pub const CAP_APPROVE: &str = "breakglass.approve";

/// The longest time-box a grant may carry: four hours. Emergency access that is
/// needed for longer is granted again, with a fresh justification and approval, so
/// no grant outlives a shift unreviewed. [FR-AD-8] [VLD-ANB-MIDGARD-0055]
pub const MAX_TTL_SECS: u64 = 4 * 3600;

/// Manages break-glass grants over an injected clock and alert sink.
pub struct BreakGlassService<A: Alerter> {
    grants: BTreeMap<String, BreakGlassGrant>,
    alerter: A,
}

impl<A: Alerter> BreakGlassService<A> {
    /// Build a service over an alert sink.
    pub fn new(alerter: A) -> Self {
        Self {
            grants: BTreeMap::new(),
            alerter,
        }
    }

    /// Open a break-glass grant. Requires a justification and a non-zero time-box of
    /// at most [`MAX_TTL_SECS`]; raises a real-time `Granted` alert. `[FR-AD-8]`
    /// `[VLD-ANB-MIDGARD-0055]`
    ///
    /// Two people, both authenticated: `requester` must be the session of the
    /// principal being elevated, and `approver` the session of a *different*
    /// administrator whose passkey re-authentication is within `approval_max_age`
    /// seconds of `now`. Sessions exist only after a verified passkey assertion
    /// ([`admin_identity::AdminAuthenticator::sign_in`]), so the identities compared
    /// and recorded are authenticated ones, never names anyone typed. `[MG-SEC-07]`
    ///
    /// Both must also be entitled, per `dir`'s role bindings active at `now` and
    /// covering the request's [`GrantRequest::resource_scope`]: the requester holds
    /// [`CAP_REQUEST`], the approver [`CAP_APPROVE`]. Any refusal leaves no grant
    /// and raises no alert. `[MG-SEC-07]`
    ///
    /// The alert is raised before the grant exists: a sink that cannot record it
    /// refuses the grant. `[RF-CA-11]`
    pub fn grant(
        &mut self,
        dir: &IdentityDirectory,
        req: GrantRequest,
        requester: &AdminSession,
        approver: &AdminSession,
        now: u64,
        approval_max_age: u64,
    ) -> Result<&BreakGlassGrant, BreakGlassError> {
        if requester.admin().0 != req.principal {
            return Err(BreakGlassError::SessionMismatch);
        }
        if !requester.has_mfa() || !approver.has_mfa() {
            return Err(BreakGlassError::MfaRequired);
        }
        if approver.admin() == requester.admin() {
            return Err(BreakGlassError::SelfApprovalDenied);
        }
        if !approver.has_fresh_reauth(now, approval_max_age) {
            return Err(BreakGlassError::StaleApproval);
        }
        // Authenticated is not entitled: each must hold their half of the capability
        // pair over this scope, now, as the privilege service checks. [MG-SEC-07]
        let scope = req.resource_scope();
        if !dir.has_capability(requester.admin(), CAP_REQUEST, &scope, now) {
            return Err(BreakGlassError::RequesterNotAuthorised);
        }
        if !dir.has_capability(approver.admin(), CAP_APPROVE, &scope, now) {
            return Err(BreakGlassError::ApproverNotAuthorised);
        }
        if req.justification.trim().is_empty() {
            return Err(BreakGlassError::JustificationRequired);
        }
        if req.ttl_secs == 0 {
            return Err(BreakGlassError::InvalidTtl);
        }
        if req.ttl_secs > MAX_TTL_SECS {
            return Err(BreakGlassError::TtlTooLong { max: MAX_TTL_SECS });
        }
        if self.grants.contains_key(&req.id) {
            return Err(BreakGlassError::DuplicateGrant(req.id));
        }

        let expires_at = now.saturating_add(req.ttl_secs);
        let grant = BreakGlassGrant {
            id: req.id.clone(),
            principal: req.principal.clone(),
            approver: approver.admin().0.clone(),
            scope: req.scope,
            capability: req.capability,
            justification: req.justification,
            granted_at: now,
            expires_at,
            review: None,
            expiry_alerted: false,
        };
        self.alerter.alert(BreakGlassAlert {
            at: now,
            kind: AlertKind::Granted,
            grant_id: req.id.clone(),
            principal: req.principal,
            detail: format!("break-glass granted until {expires_at}"),
        })?;
        self.grants.insert(req.id.clone(), grant);
        Ok(self.grants.get(&req.id).expect("just inserted"))
    }

    /// Rehydrate a previously-issued grant WITHOUT re-alerting — the durable store
    /// uses this to reload persisted grants on boot. [RC-14]
    ///
    /// A grant whose time-box is longer than [`MAX_TTL_SECS`] is refused with
    /// [`BreakGlassError::TtlTooLong`]: [`grant`](Self::grant) could never have
    /// issued it, so it comes from an old or tampered record. [VLD-ANB-MIDGARD-0055]
    pub fn restore_grant(&mut self, grant: BreakGlassGrant) -> Result<(), BreakGlassError> {
        if grant.expires_at.saturating_sub(grant.granted_at) > MAX_TTL_SECS {
            return Err(BreakGlassError::TtlTooLong { max: MAX_TTL_SECS });
        }
        self.grants.insert(grant.id.clone(), grant);
        Ok(())
    }

    /// Forget a grant whose record could not be written, so it confers nothing.
    pub(crate) fn forget(&mut self, id: &str) {
        self.grants.remove(id);
    }

    /// Every grant ever opened, in id order.
    pub fn grants(&self) -> impl Iterator<Item = &BreakGlassGrant> {
        self.grants.values()
    }

    /// The state of a grant at `now`.
    pub fn state(&self, id: &str, now: u64) -> Option<BreakGlassState> {
        self.grants.get(id).map(|g| g.state(now))
    }

    /// Whether a grant currently confers access.
    pub fn is_active(&self, id: &str, now: u64) -> bool {
        self.grants.get(id).is_some_and(|g| g.is_active(now))
    }

    /// A grant by id.
    pub fn get(&self, id: &str) -> Option<&BreakGlassGrant> {
        self.grants.get(id)
    }

    /// Sweep for grants that have passed their time-box without review, raising a
    /// one-time `ExpiredUnreviewed` alert for each. Returns the ids that now need a
    /// review. Idempotent: an already-alerted grant is not re-alerted. `[FR-AD-8]`
    ///
    /// A grant whose alert cannot be recorded is left for the next sweep, and the
    /// error is returned if none could be: access has lapsed by time either way.
    pub fn sweep(&mut self, now: u64) -> Result<Vec<String>, BreakGlassError> {
        let mut newly = Vec::new();
        for g in self.grants.values_mut() {
            if g.state(now) == BreakGlassState::Expired && !g.expiry_alerted {
                let raised = self.alerter.alert(BreakGlassAlert {
                    at: now,
                    kind: AlertKind::ExpiredUnreviewed,
                    grant_id: g.id.clone(),
                    principal: g.principal.clone(),
                    detail: "break-glass expired; post-hoc review required".to_string(),
                });
                match raised {
                    Ok(()) => g.expiry_alerted = true,
                    Err(e) if newly.is_empty() => return Err(e),
                    Err(_) => break,
                }
                newly.push(g.id.clone());
            }
        }
        Ok(newly)
    }

    /// Every grant that has expired and not yet been reviewed — the outstanding
    /// review backlog the panel forces to be cleared. `[FR-AD-8]` `[AC-AD-8]`
    pub fn pending_reviews(&self, now: u64) -> Vec<&BreakGlassGrant> {
        self.grants
            .values()
            .filter(|g| g.state(now) == BreakGlassState::Expired)
            .collect()
    }

    /// Whether every grant that has ever been opened has been reviewed (nothing
    /// outstanding at `now`).
    pub fn all_reviewed(&self, now: u64) -> bool {
        self.pending_reviews(now).is_empty()
    }

    /// Record the mandatory post-hoc review of a grant. `[FR-AD-8]` `[AC-AD-8]`
    pub fn review(
        &mut self,
        id: &str,
        reviewer: &str,
        note: &str,
        now: u64,
    ) -> Result<&BreakGlassGrant, BreakGlassError> {
        let g = self
            .grants
            .get_mut(id)
            .ok_or_else(|| BreakGlassError::UnknownGrant(id.to_string()))?;
        if g.review.is_some() {
            return Err(BreakGlassError::AlreadyReviewed(id.to_string()));
        }
        self.alerter.alert(BreakGlassAlert {
            at: now,
            kind: AlertKind::Reviewed,
            grant_id: g.id.clone(),
            principal: g.principal.clone(),
            detail: format!("reviewed by {reviewer}: {note}"),
        })?;
        g.review = Some(Review {
            reviewer: reviewer.to_string(),
            at: now,
            note: note.to_string(),
        });
        Ok(g)
    }

    /// End a grant early: its time-box is cut to `now`, so it stops conferring
    /// access and joins the review backlog straight away. Closing an already-expired
    /// grant leaves its expiry as it was; a reviewed grant cannot be closed.
    /// `[FR-AD-8]` `[VLD-ANB-MIDGARD-0055]`
    pub fn close(&mut self, id: &str, now: u64) -> Result<&BreakGlassGrant, BreakGlassError> {
        let g = self
            .grants
            .get_mut(id)
            .ok_or_else(|| BreakGlassError::UnknownGrant(id.to_string()))?;
        if g.review.is_some() {
            return Err(BreakGlassError::AlreadyReviewed(id.to_string()));
        }
        g.expires_at = g.expires_at.min(now);
        Ok(g)
    }

    /// The alert sink (for inspection).
    pub fn alerter(&self) -> &A {
        &self.alerter
    }

    /// Mutable access to the alert sink (e.g. to acknowledge an alert). [RC-32]
    pub fn alerter_mut(&mut self) -> &mut A {
        &mut self.alerter
    }
}

/// Where the [`BreakGlassController`](crate::BreakGlassController) keeps its grants:
/// every transition it makes goes through here. In a deployment this is the
/// [`DurableBreakGlass`](crate::DurableBreakGlass) store, which journals each
/// transition so it survives a restart. The bare [`BreakGlassService`] keeps them in
/// memory only and is for tests. [FR-AD-8] [RC-14] [VLD-ANB-MIDGARD-0055]
pub trait GrantStore<A: Alerter> {
    /// Open a grant; see [`BreakGlassService::grant`].
    fn grant(
        &mut self,
        dir: &IdentityDirectory,
        req: GrantRequest,
        requester: &AdminSession,
        approver: &AdminSession,
        now: u64,
        approval_max_age: u64,
    ) -> Result<&BreakGlassGrant, BreakGlassError>;

    /// Sweep for newly expired grants; see [`BreakGlassService::sweep`].
    fn sweep(&mut self, now: u64) -> Result<Vec<String>, BreakGlassError>;

    /// Record the post-hoc review; see [`BreakGlassService::review`].
    fn review(
        &mut self,
        id: &str,
        reviewer: &str,
        note: &str,
        now: u64,
    ) -> Result<&BreakGlassGrant, BreakGlassError>;

    /// End a grant early; see [`BreakGlassService::close`].
    fn close(&mut self, id: &str, now: u64) -> Result<&BreakGlassGrant, BreakGlassError>;

    /// Write whatever a failed close or sweep still owes the disk; a store that keeps
    /// nothing on disk owes nothing. [RF-AD-2]
    fn flush(&mut self) -> Result<(), BreakGlassError> {
        Ok(())
    }

    /// The grants, for reads (`state`, `is_active`, `get`, `pending_reviews`).
    fn service(&self) -> &BreakGlassService<A>;

    /// Mutable access to the alert sink (e.g. to acknowledge an alert).
    fn alerter_mut(&mut self) -> &mut A;
}

impl<A: Alerter> GrantStore<A> for BreakGlassService<A> {
    fn grant(
        &mut self,
        dir: &IdentityDirectory,
        req: GrantRequest,
        requester: &AdminSession,
        approver: &AdminSession,
        now: u64,
        approval_max_age: u64,
    ) -> Result<&BreakGlassGrant, BreakGlassError> {
        BreakGlassService::grant(self, dir, req, requester, approver, now, approval_max_age)
    }

    fn sweep(&mut self, now: u64) -> Result<Vec<String>, BreakGlassError> {
        BreakGlassService::sweep(self, now)
    }

    fn review(
        &mut self,
        id: &str,
        reviewer: &str,
        note: &str,
        now: u64,
    ) -> Result<&BreakGlassGrant, BreakGlassError> {
        BreakGlassService::review(self, id, reviewer, note, now)
    }

    fn close(&mut self, id: &str, now: u64) -> Result<&BreakGlassGrant, BreakGlassError> {
        BreakGlassService::close(self, id, now)
    }

    fn service(&self) -> &BreakGlassService<A> {
        self
    }

    fn alerter_mut(&mut self) -> &mut A {
        BreakGlassService::alerter_mut(self)
    }
}
