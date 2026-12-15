//! Durable, KMS-sealed identity directory. Each role [`RoleBinding`] is appended to
//! a [`SealedJournal`] (encrypted + `fsync`ed at rest) and replayed into an
//! [`IdentityDirectory`] on boot, so scoped/expiring role bindings survive a
//! restart. The role catalog is static configuration supplied at open. [FR-AD-2]
//! [RC-14]

use audit_writer::{SealedJournal, Sealer};

use crate::binding::{AdminId, ResourceScope, RoleBinding, Subsystem};
use crate::directory::IdentityDirectory;
use crate::error::IdentityError;
use crate::role::RoleCatalog;

const DOMAIN: &[u8] = b"midgard-admin-identity-v1";

/// An identity directory whose role bindings are durable and recovered on boot.
pub struct DurableIdentityDirectory {
    inner: IdentityDirectory,
    journal: SealedJournal,
}

impl DurableIdentityDirectory {
    /// Open (creating if absent), replaying persisted bindings over `catalog`.
    pub fn open(
        path: impl AsRef<std::path::Path>,
        sealer: Box<dyn Sealer>,
        catalog: RoleCatalog,
    ) -> Result<Self, IdentityError> {
        let (journal, records) = SealedJournal::open(path, sealer, DOMAIN)
            .map_err(|e| IdentityError::Io(e.to_string()))?;
        let mut inner = IdentityDirectory::new(catalog);
        // A journal that holds conflicting roles for one administrator (bound by a
        // build before the matrix) does not open: the conflict is resolved before
        // anyone administers under it. [RF-IAM-5]
        for r in &records {
            inner.bind(decode_binding(r)?)?;
        }
        Ok(Self { inner, journal })
    }

    /// Grant a role binding (scoped, expiring), durably.
    pub fn bind(&mut self, binding: RoleBinding) -> Result<(), IdentityError> {
        // Checked before it is journalled: a refused binding leaves no trace to
        // replay. [RF-IAM-5]
        self.inner.check_conflict(&binding)?;
        self.journal
            .append(&encode_binding(&binding))
            .map_err(|e| IdentityError::Io(e.to_string()))?;
        self.inner.bind(binding)
    }

    /// Grant `binding` as delegated by `grantor` at `now`, durably: checked
    /// ([`IdentityDirectory::check_grant`]) before it is journalled, with its grantor
    /// recorded, so it replays as the delegated grant it is. [RF-IAM-5]
    pub fn grant(
        &mut self,
        grantor: &AdminId,
        mut binding: RoleBinding,
        now: u64,
    ) -> Result<(), IdentityError> {
        self.inner.check_grant(grantor, &binding, now)?;
        binding.granted_by = Some(grantor.clone());
        self.journal
            .append(&encode_binding(&binding))
            .map_err(|e| IdentityError::Io(e.to_string()))?;
        self.inner.bind(binding)
    }

    /// The recovered directory (all query methods: `has_capability`, `active_roles`,
    /// `risk_ceiling`, …).
    pub fn directory(&self) -> &IdentityDirectory {
        &self.inner
    }
}

fn put_str(o: &mut Vec<u8>, s: &str) {
    o.extend_from_slice(&(s.len() as u32).to_le_bytes());
    o.extend_from_slice(s.as_bytes());
}

fn encode_binding(b: &RoleBinding) -> Vec<u8> {
    let mut o = Vec::new();
    put_str(&mut o, &b.admin.0);
    put_str(&mut o, &b.role);
    put_str(&mut o, &b.scope.subsystem.0);
    put_str(&mut o, &b.scope.selector);
    o.extend_from_slice(&b.not_before.to_le_bytes());
    o.extend_from_slice(&b.not_after.to_le_bytes());
    // A delegated grant carries its grantor after the fields an earlier build wrote,
    // so that build's records still read as grants made at setup. [RF-IAM-5]
    if let Some(grantor) = &b.granted_by {
        o.push(GRANTED_BY);
        put_str(&mut o, &grantor.0);
    }
    o
}

/// The tag before a delegated grant's grantor.
const GRANTED_BY: u8 = 1;

struct R<'a> {
    b: &'a [u8],
    p: usize,
}
impl<'a> R<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], IdentityError> {
        let e = self
            .p
            .checked_add(n)
            .filter(|&e| e <= self.b.len())
            .ok_or_else(|| IdentityError::Io("truncated binding record".into()))?;
        let s = &self.b[self.p..e];
        self.p = e;
        Ok(s)
    }
    fn u32(&mut self) -> Result<usize, IdentityError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    }
    fn u64(&mut self) -> Result<u64, IdentityError> {
        let mut a = [0u8; 8];
        a.copy_from_slice(self.take(8)?);
        Ok(u64::from_le_bytes(a))
    }
    fn s(&mut self) -> Result<String, IdentityError> {
        let n = self.u32()?;
        String::from_utf8(self.take(n)?.to_vec())
            .map_err(|_| IdentityError::Io("binding record invalid utf8".into()))
    }
}

fn decode_binding(b: &[u8]) -> Result<RoleBinding, IdentityError> {
    let mut r = R { b, p: 0 };
    let admin = AdminId(r.s()?);
    let role = r.s()?;
    let subsystem = Subsystem(r.s()?);
    let selector = r.s()?;
    let not_before = r.u64()?;
    let not_after = r.u64()?;
    let granted_by = if r.p == b.len() {
        None
    } else if r.take(1)? == [GRANTED_BY] {
        Some(AdminId(r.s()?))
    } else {
        return Err(IdentityError::Io(
            "binding record has an unknown field".into(),
        ));
    };
    if r.p != b.len() {
        return Err(IdentityError::Io("binding record trailing bytes".into()));
    }
    Ok(RoleBinding {
        admin,
        role,
        scope: ResourceScope {
            subsystem,
            selector,
        },
        not_before,
        not_after,
        granted_by,
    })
}
