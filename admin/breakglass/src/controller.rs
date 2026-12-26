//! The break-glass controller: the composed transaction that makes an emergency
//! grant real. It wires a [`GrantStore`] (validation + real-time alert), the
//! [`BreakGlassAuthority`] (the scoped, time-boxed capability that actually elevates
//! access), and a PQ-signed audit ledger, so every transition — grant, expiry,
//! review — is sealed. A grant therefore: raises a delivered alert, issues a
//! capability that elevates the grantee within scope, auto-expires, and is audited
//! throughout. [FR-AD-8] [RC-32]
//!
//! A grant takes two passkey-authenticated sessions, the requester's and a different
//! approver's, and seals both identities: a `breakglass-approve` entry whose actor is
//! the approver, then the `breakglass-grant` entry whose actor is the requester.
//! Both must hold their capability (`breakglass.request`, `breakglass.approve`) over
//! the grant's scope in the identity directory, or nothing is issued. [MG-SEC-07]
//!
//! Review and close revoke the grant's capability first, before anything that can
//! fail: the store's journal write and the audit entry come after. A grant that has
//! been reviewed, or ended early, no longer elevates anyone even though its time-box
//! has not run out, and a storage or audit failure on the way leaves the access off,
//! not on. Both can be retried. [VLD-ANB-MIDGARD-0055]
//!
//! In a deployment the store is the [`DurableBreakGlass`](crate::DurableBreakGlass)
//! journal, so grants, closes, expiries and reviews survive a restart. So does a
//! window still within its time-box: its capability is registered again from the
//! journal, ending when it was always due to end, never later. A grant that had been
//! closed, reviewed or had run out comes back conferring nothing. [RC-14] [RF-AD-2]
//!
//! ## When a write fails
//! The journal alone does not bring a window back: the audit ledger must hold its
//! `breakglass-grant` entry and no entry that ends it. So an approval that was refused
//! because it could not be sealed stays refused after a restart, and an end that
//! reached either file holds. Journal writes and audit entries that failed are owed,
//! and every [`sweep`](BreakGlassController::sweep) tries them again. Until one of the
//! two is written, only this process knows the window ended. [RF-AD-2]

use std::collections::BTreeSet;

use admin_identity::{AdminSession, IdentityDirectory};
use audit_writer::{
    Action, Actor, AuditRecord, AuditWriter, LedgerId, LedgerStore, RecordId, Resource,
    SealedEntry, Timestamp,
};
use pqc_agility::VerifyingKey;

use crate::alert::Alerter;
use crate::durable::DurableBreakGlass;
use crate::error::BreakGlassError;
use crate::grant::GrantRequest;
use crate::service::{BreakGlassService, GrantStore};
use crate::token::{BreakGlassAuthority, CapabilityToken};

const GRANTED: &str = "breakglass-grant";
const CLOSED: &str = "breakglass-closed";
const EXPIRED: &str = "breakglass-expired";
const REVIEWED: &str = "breakglass-review";

/// An audit entry that could not be sealed when it happened.
struct Owed {
    actor: String,
    action: &'static str,
    id: String,
    ts: String,
}

/// The id of the one audit entry a grant has per action.
fn record_id(grant_id: &str, action: &str) -> String {
    format!("{grant_id}:{action}")
}

/// Composes break-glass grant + real-time alert + capability elevation + audit.
/// The grant store `G` is the durable journal unless a test names the in-memory
/// [`BreakGlassService`].
pub struct BreakGlassController<A: Alerter, S: LedgerStore, G: GrantStore<A> = DurableBreakGlass<A>>
{
    service: G,
    authority: BreakGlassAuthority,
    audit: AuditWriter<S>,
    /// Audit entries still to seal.
    owed: Vec<Owed>,
    /// Grants whose end has not been returned by a sweep that fully succeeded.
    ended: Vec<String>,
    /// Grants the journal brought back that the ledger does not show open: ended at
    /// the first sweep.
    unproven: Vec<String>,
    /// Grants whose expiry the journal holds and the ledger does not: sealed at the
    /// first sweep.
    unsealed: Vec<String>,
    _alerter: std::marker::PhantomData<A>,
}

impl<A: Alerter, S: LedgerStore, G: GrantStore<A>> BreakGlassController<A, S, G> {
    /// Build the controller over an alerting grant store and an audit writer. Grants
    /// a reopened store brings back unreviewed are registered again for what is left
    /// of their time-box, which the clock checks at every use, if the audit ledger
    /// shows them opened and not ended. The first [`sweep`](Self::sweep) closes the
    /// others. [RF-AD-2]
    pub fn new(service: G, audit: AuditWriter<S>) -> Self {
        let mut authority = BreakGlassAuthority::new();
        let mut unproven = Vec::new();
        let sealed: BTreeSet<&str> = audit
            .entries()
            .iter()
            .map(|e| e.record.id.0.as_str())
            .collect();
        let mut unsealed = Vec::new();
        for grant in service.service().grants() {
            let has = |action| sealed.contains(record_id(&grant.id, action).as_str());
            if grant.expiry_alerted && !has(EXPIRED) {
                unsealed.push(grant.id.clone());
            }
            if grant.review.is_some() {
                continue;
            }
            if has(GRANTED) && ![CLOSED, EXPIRED, REVIEWED].into_iter().any(has) {
                authority.register(CapabilityToken::of(grant));
            } else {
                unproven.push(grant.id.clone());
            }
        }
        Self {
            service,
            authority,
            audit,
            owed: Vec::new(),
            ended: Vec::new(),
            unproven,
            unsealed,
            _alerter: std::marker::PhantomData,
        }
    }

    /// Open a break-glass grant elevating the request's capability within its scope:
    /// validate both sessions, their role bindings in `dir`, and the request, and
    /// raise a real-time alert (via the service); seal a `breakglass-approve` entry
    /// (actor: the approver) and a `breakglass-grant` entry (actor: the requester);
    /// then issue a scoped time-boxed [`CapabilityToken`] and register it so the
    /// subsystem honours it. A grant that cannot be sealed is closed again and
    /// elevates no one, now or after a restart. Returns the issued token. [RC-32] [MG-SEC-07] [RF-AD-2]
    #[allow(clippy::too_many_arguments)]
    pub fn grant(
        &mut self,
        dir: &IdentityDirectory,
        req: GrantRequest,
        requester: &AdminSession,
        approver: &AdminSession,
        approval_max_age: u64,
        now: u64,
        ts: &str,
    ) -> Result<CapabilityToken, BreakGlassError> {
        // Validates both sessions, their entitlement and the request, then alerts.
        let grant = self
            .service
            .grant(dir, req, requester, approver, now, approval_max_age)?;
        let approver = grant.approver.clone();
        let token = CapabilityToken::of(grant);
        let sealed = self
            .audit(&approver, "breakglass-approve", &token.grant_id, ts)
            .and_then(|_| self.audit(&token.principal, GRANTED, &token.grant_id, ts));
        if let Err(e) = sealed {
            // The error to report is the audit's; whatever of the close also fails
            // to be written is owed, and the next sweep writes it.
            let _ = self.close(&token.grant_id, &approver, now, ts);
            return Err(e);
        }
        self.authority.register(token.clone());
        Ok(token)
    }

    /// The PDP / subsystem gate: is `principal` elevated for `(scope, capability)` at
    /// `now` by an active break-glass token? [RC-32]
    pub fn elevates(&self, principal: &str, scope: &str, capability: &str, now: u64) -> bool {
        self.authority.elevates(principal, scope, capability, now)
    }

    /// Sweep expired grants: raise the one-time `ExpiredUnreviewed` alert (via the
    /// service), revoke each expired token, and seal a `breakglass-expired` audit
    /// entry per grant. Also retries every write that failed before.
    ///
    /// Returns the ids that newly expired once everything is on disk. On an error the
    /// rest has still been done, and those ids are returned by the first sweep that
    /// succeeds. [RC-32] [RF-AD-2]
    pub fn sweep(&mut self, now: u64, ts: &str) -> Result<Vec<String>, BreakGlassError> {
        for id in std::mem::take(&mut self.unproven) {
            if self.service.service().is_active(&id, now) {
                // A failed write is owed to the store, and reported by its flush.
                let _ = self.service.close(&id, now);
            }
        }
        let mut expired = std::mem::take(&mut self.unsealed);
        let swept = self.service.sweep(now).map(|newly| expired.extend(newly));
        for id in expired {
            self.authority.revoke(&id);
            let holder = self.service.service().get(&id);
            self.owed.push(Owed {
                actor: holder.map(|g| g.principal.clone()).unwrap_or_default(),
                action: EXPIRED,
                id: id.clone(),
                ts: ts.to_string(),
            });
            self.ended.push(id);
        }
        let written = self.service.flush();
        let sealed = self.seal_owed();
        swept.and(written).and(sealed)?;
        Ok(std::mem::take(&mut self.ended))
    }

    /// Revoke the grant's capability, record the mandatory post-hoc review, and seal
    /// a `breakglass-review` entry. A grant reviewed before its time-box runs out
    /// stops elevating at once, even if the review cannot be recorded: the
    /// revocation comes first and cannot fail, and a review whose write failed ends
    /// the grant as [`close`](Self::close) does and can be retried.
    /// [VLD-ANB-MIDGARD-0055] [RF-AD-2]
    pub fn review(
        &mut self,
        id: &str,
        reviewer: &str,
        note: &str,
        now: u64,
        ts: &str,
    ) -> Result<(), BreakGlassError> {
        self.authority.revoke(id);
        if let Err(e) = self.service.review(id, reviewer, note, now) {
            // Refuses an unknown or already reviewed grant, as the review did.
            let _ = self.close(id, reviewer, now, ts);
            return Err(e);
        }
        self.seal(reviewer, REVIEWED, id, ts)
    }

    /// End a grant early: revoke its capability, cut its time-box to `now` (via the
    /// store, so it enters the review backlog at once and stays closed after a
    /// restart), and seal a `breakglass-closed` entry whose actor is `closer`. The
    /// post-hoc review is still required.
    ///
    /// The revocation comes first and cannot fail, so a journal or audit failure
    /// leaves the grant unable to elevate, and the error says the close was not
    /// recorded. The journal write and the audit entry are each tried whether or not
    /// the other failed, and retried by every [`sweep`](Self::sweep). Closing again is
    /// safe: a grant already closed at or before `now` keeps its time-box.
    /// [VLD-ANB-MIDGARD-0055] [RF-AD-2]
    pub fn close(
        &mut self,
        id: &str,
        closer: &str,
        now: u64,
        ts: &str,
    ) -> Result<(), BreakGlassError> {
        self.authority.revoke(id);
        let written = match self.service.close(id, now) {
            Err(e @ (BreakGlassError::UnknownGrant(_) | BreakGlassError::AlreadyReviewed(_))) => {
                return Err(e)
            }
            written => written.map(|_| ()),
        };
        let sealed = self.seal(closer, CLOSED, id, ts);
        written.and(sealed)
    }

    /// Seal an entry, owing it to the next sweep if that fails.
    fn seal(
        &mut self,
        actor: &str,
        action: &'static str,
        id: &str,
        ts: &str,
    ) -> Result<(), BreakGlassError> {
        self.audit(actor, action, id, ts).inspect_err(|_| {
            self.owed.push(Owed {
                actor: actor.to_string(),
                action,
                id: id.to_string(),
                ts: ts.to_string(),
            });
        })
    }

    /// Seal the owed entries in order, keeping the first that fails and those after it.
    fn seal_owed(&mut self) -> Result<(), BreakGlassError> {
        let mut owed = std::mem::take(&mut self.owed).into_iter();
        while let Some(o) = owed.next() {
            if let Err(e) = self.audit(&o.actor, o.action, &o.id, &o.ts) {
                self.owed.push(o);
                self.owed.extend(owed);
                return Err(e);
            }
        }
        Ok(())
    }

    /// Seal one entry. An entry already in the ledger is not added twice: a retry
    /// after its checkpoint failed seals the checkpoint.

    fn audit(
        &mut self,
        actor: &str,
        action: &str,
        grant_id: &str,
        ts: &str,
    ) -> Result<(), BreakGlassError> {
        let failed = |e| BreakGlassError::Audit(format!("{e:?}"));
        let id = record_id(grant_id, action);
        if self.audit.entries().iter().any(|e| e.record.id.0 == id) {
            return self.audit.seal_checkpoint().map(|_| ()).map_err(failed);
        }
        let record = AuditRecord {
            id: RecordId(id),
            actor: Actor(actor.to_string()),
            action: Action(action.to_string()),
            resource: Resource(grant_id.to_string()),
            ts: Timestamp(ts.to_string()),
            context: Default::default(),
        };
        self.audit.append(record).map(|_| ()).map_err(failed)
    }

    /// The underlying grant service (state, pending reviews, alerter).
    pub fn service(&self) -> &BreakGlassService<A> {
        self.service.service()
    }

    /// Mutable access to the alert sink (e.g. to acknowledge an alert). The
    /// grants themselves change only through the controller, so each change is
    /// journalled and audited.
    pub fn alerter_mut(&mut self) -> &mut A {
        self.service.alerter_mut()
    }

    /// The elevation authority (for PDP wiring / inspection).
    pub fn authority(&self) -> &BreakGlassAuthority {
        &self.authority
    }

    /// The sealed audit trail of break-glass transitions.
    pub fn audit_entries(&self) -> &[SealedEntry] {
        self.audit.entries()
    }

    /// The audit verifying key.
    pub fn verifying_key(&self) -> &VerifyingKey {
        self.audit.verifying_key()
    }

    /// The audit ledger id.
    pub fn ledger_id(&self) -> &LedgerId {
        self.audit.ledger_id()
    }
}
