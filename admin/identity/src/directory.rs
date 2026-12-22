//! The identity directory: the catalog of roles plus the live set of role
//! bindings, and the queries the privilege service asks of it — "does this admin
//! hold this capability, in this scope, right now?", "what is their risk
//! ceiling?", "do they hold this named role?". All queries respect scope and the
//! binding validity window, so an expired or out-of-scope binding grants nothing.
//! `[FR-AD-2]` `[NFR-SEC-1]`

use crate::binding::{AdminId, ResourceScope, RoleBinding};
use crate::capability::Capability;
use crate::error::IdentityError;
use crate::role::{AdminRole, RoleCatalog};

/// The capability that lets an administrator grant roles within the scope it is held
/// in: delegated administration. [RF-IAM-5]
pub const GRANT_CAPABILITY: &str = "iam.binding.write";

/// One capability an administrator holds for a while without a role that grants it: a
/// break-glass window. It is never bound or stored here, only laid over a copy of the
/// directory by [`IdentityDirectory::elevated`]. [RF-AD-2]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Elevation {
    /// The administrator elevated.
    pub admin: AdminId,
    /// The one capability conferred.
    pub capability: String,
    /// Where it is conferred.
    pub scope: ResourceScope,
    /// The highest risk of an action it lets them request.
    pub risk_ceiling: u8,
    /// When it ends (Unix seconds, exclusive).
    pub not_after: u64,
}

impl Elevation {
    fn covers(&self, admin: &AdminId, scope: &ResourceScope, now: u64) -> bool {
        &self.admin == admin
            && now < self.not_after
            && self.scope.subsystem == scope.subsystem
            && (self.scope.selector == "*" || self.scope.selector == scope.selector)
    }
}

/// The roles-and-bindings directory the panel authorises admins against.
#[derive(Debug, Clone)]
pub struct IdentityDirectory {
    catalog: RoleCatalog,
    bindings: Vec<RoleBinding>,
    elevations: Vec<Elevation>,
}

impl IdentityDirectory {
    /// Build a directory over a role catalog, with no bindings yet.
    pub fn new(catalog: RoleCatalog) -> Self {
        Self {
            catalog,
            bindings: Vec::new(),
            elevations: Vec::new(),
        }
    }

    /// A copy of this directory with `elevation` laid over it, for one decision. It
    /// counts for [`Self::has_capability`] and [`Self::risk_ceiling`] only: it is not a
    /// role, and confers no authority to grant one. [RF-AD-2]
    #[must_use]
    pub fn elevated(&self, elevation: Elevation) -> Self {
        let mut dir = self.clone();
        dir.elevations.push(elevation);
        dir
    }

    /// The role catalog backing this directory.
    pub fn catalog(&self) -> &RoleCatalog {
        &self.catalog
    }

    /// Grant a role to an admin (scoped and expiring). Refused, binding nothing, if
    /// it conflicts with a role the same admin holds in any scope at any time the two
    /// windows share. [RF-IAM-5]
    pub fn bind(&mut self, binding: RoleBinding) -> Result<(), IdentityError> {
        self.check_conflict(&binding)?;
        self.bindings.push(binding);
        Ok(())
    }

    /// Whether `binding` conflicts with a role its admin already holds while it is
    /// valid. [RF-IAM-5]
    pub fn check_conflict(&self, binding: &RoleBinding) -> Result<(), IdentityError> {
        for held in self.bindings.iter().filter(|b| b.admin == binding.admin) {
            let overlap =
                held.not_before < binding.not_after && binding.not_before < held.not_after;
            if !overlap {
                continue;
            }
            if let Some(why) = self.catalog.conflict(&held.role, &binding.role) {
                return Err(IdentityError::RoleConflict {
                    held: held.role.clone(),
                    requested: binding.role.clone(),
                    why,
                });
            }
        }
        Ok(())
    }

    /// Whether `grantor` may delegate `binding` at `now`, and why not. A delegated
    /// grant must:
    ///
    /// - be to someone else: nobody grants themselves a role;
    /// - name a role in the catalogue;
    /// - lie within a scope where the grantor holds [`GRANT_CAPABILITY`] now: the same
    ///   subsystem, and the whole of it only if the grantor holds it for the whole;
    /// - start no earlier than `now` and end no later than the grantor's own authority
    ///   over that scope, so a delegate's grant never outlives its delegator's;
    /// - not conflict with a role its grantee holds ([`Self::check_conflict`]).
    ///
    /// The role need not be one the grantor holds: roles are disjoint slices of power,
    /// so delegated administration is bounded by scope and time, not by capability.
    /// Granting is dual-controlled where it is served (a second administrator
    /// qualified in the same scope approves), and a delegated grant counts at use
    /// only while its grantor's authority does. [RF-IAM-5]
    pub fn check_grant(
        &self,
        grantor: &AdminId,
        binding: &RoleBinding,
        now: u64,
    ) -> Result<(), IdentityError> {
        let refuse = |why: String| Err(IdentityError::GrantRefused(why));
        if &binding.admin == grantor {
            return refuse(format!("{} may not grant themselves a role", grantor.0));
        }
        if self.catalog.get(&binding.role).is_none() {
            return refuse(format!("{} is not a role in the catalogue", binding.role));
        }
        if binding.not_before < now || binding.not_after <= binding.not_before {
            return refuse("a grant runs from now or later, for a non-empty window".into());
        }
        let scope = render(&binding.scope);
        let Some(until) = self.authority_until(grantor, &binding.scope, now) else {
            return refuse(format!(
                "{} does not hold {GRANT_CAPABILITY} over {scope}",
                grantor.0
            ));
        };
        if binding.not_after > until {
            return refuse(format!(
                "the grant would outlive {}'s own authority over {scope}, which ends at {until}",
                grantor.0
            ));
        }
        self.check_conflict(binding)
    }

    /// Grant `binding` as delegated by `grantor` at `now`, after [`Self::check_grant`].
    /// The binding records its grantor. [RF-IAM-5]
    pub fn grant(
        &mut self,
        grantor: &AdminId,
        mut binding: RoleBinding,
        now: u64,
    ) -> Result<(), IdentityError> {
        self.check_grant(grantor, &binding, now)?;
        binding.granted_by = Some(grantor.clone());
        self.bindings.push(binding);
        Ok(())
    }

    /// When `admin`'s authority to grant over `scope` ends, if they hold it at `now`:
    /// the latest end of an effective binding of theirs that grants
    /// [`GRANT_CAPABILITY`] and covers `scope`.
    pub fn authority_until(&self, admin: &AdminId, scope: &ResourceScope, now: u64) -> Option<u64> {
        self.bindings
            .iter()
            .filter(|b| &b.admin == admin && b.is_active(now) && b.covers(scope))
            .filter(|b| {
                self.catalog
                    .get(&b.role)
                    .is_some_and(|r| r.grants(&Capability::new(GRANT_CAPABILITY)))
            })
            .filter(|b| self.effective(b, now, self.bindings.len()))
            .map(|b| b.not_after)
            .max()
    }

    /// Whether `binding` counts at `now`: a grant made at setup always does; a
    /// delegated grant only while its grantor still holds [`GRANT_CAPABILITY`] over its
    /// scope through bindings that count themselves. `depth` bounds the chain, so a
    /// cycle counts for nothing. [RF-IAM-5]
    fn effective(&self, binding: &RoleBinding, now: u64, depth: usize) -> bool {
        let Some(grantor) = &binding.granted_by else {
            return true;
        };
        if depth == 0 {
            return false;
        }
        self.bindings.iter().any(|b| {
            &b.admin == grantor
                && b.is_active(now)
                && b.covers(&binding.scope)
                && self
                    .catalog
                    .get(&b.role)
                    .is_some_and(|r| r.grants(&Capability::new(GRANT_CAPABILITY)))
                && self.effective(b, now, depth - 1)
        })
    }

    /// Every binding, as granted: expired and lapsed ones included.
    pub fn bindings(&self) -> &[RoleBinding] {
        &self.bindings
    }

    /// The distinct roles an admin holds that are active and cover `scope` at
    /// `now`. A delegated binding whose grantor's authority has lapsed grants nothing.
    /// [RF-IAM-5]
    pub fn active_roles(
        &self,
        admin: &AdminId,
        scope: &ResourceScope,
        now: u64,
    ) -> Vec<&AdminRole> {
        let mut out: Vec<&AdminRole> = Vec::new();
        for b in &self.bindings {
            if &b.admin == admin
                && b.is_active(now)
                && b.covers(scope)
                && self.effective(b, now, self.bindings.len())
            {
                if let Some(role) = self.catalog.get(&b.role) {
                    if !out.iter().any(|r| r.name == role.name) {
                        out.push(role);
                    }
                }
            }
        }
        out
    }

    /// Whether the admin holds `capability` in `scope` at `now`, via some active
    /// binding's role, or an elevation laid over this copy.
    pub fn has_capability(
        &self,
        admin: &AdminId,
        capability: &str,
        scope: &ResourceScope,
        now: u64,
    ) -> bool {
        let cap = Capability::new(capability);
        self.active_roles(admin, scope, now)
            .iter()
            .any(|r| r.grants(&cap))
            || self
                .elevations
                .iter()
                .any(|e| e.capability == capability && e.covers(admin, scope, now))
    }

    /// Whether the admin holds the named role, active and covering `scope`, at
    /// `now`.
    pub fn holds_role(
        &self,
        admin: &AdminId,
        role_name: &str,
        scope: &ResourceScope,
        now: u64,
    ) -> bool {
        self.active_roles(admin, scope, now)
            .iter()
            .any(|r| r.name == role_name)
    }

    /// The highest risk ceiling across the admin's active roles in `scope` at
    /// `now` (0 if they hold no active role there).
    pub fn risk_ceiling(&self, admin: &AdminId, scope: &ResourceScope, now: u64) -> u8 {
        self.active_roles(admin, scope, now)
            .iter()
            .map(|r| r.risk_ceiling)
            .chain(
                self.elevations
                    .iter()
                    .filter(|e| e.covers(admin, scope, now))
                    .map(|e| e.risk_ceiling),
            )
            .max()
            .unwrap_or(0)
    }
}

/// A scope as the refusals name it: `subsystem/selector`.
fn render(scope: &ResourceScope) -> String {
    format!("{}/{}", scope.subsystem.0, scope.selector)
}
