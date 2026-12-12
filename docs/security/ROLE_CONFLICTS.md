# Administrator role conflicts

One administrator may not hold two roles that would let them defeat separation of
duties. The matrix below is not a list someone keeps: it follows from what each role in
the standard catalogue (`admin/identity/src/role.rs`) can do, by two rules.

- **The auditor is independent of what they audit.** A read-only role (Auditor) may not
  be held with any role that can change something.
- **No one approves their own emergency elevation.** A role that approves break-glass
  (Security-Officer) may not be held with a role that requests it (IAM-Admin,
  Model-Steward, Release-Manager).

A role added to the catalogue later is held to the same rules. The rules apply whatever
the scope: a Security-Officer binding in `kms` conflicts with a Release-Manager binding
in `bifrost`. They apply while the two bindings' validity windows overlap, so a role
may follow one that has lapsed.

## Enforcement

`IdentityDirectory::bind` and `DurableIdentityDirectory::bind` refuse a binding that
conflicts with one the administrator holds, with `IdentityError::RoleConflict`, and
bind nothing. The durable directory checks before it journals, so a refused binding
leaves nothing to replay. A journal that already holds a conflicting pair, bound by a
build before the matrix, does not open: the conflict is resolved before anyone
administers under it. `admin/identity/tests/role_conflicts.rs` checks that this table
is the catalogue's. [RF-IAM-5] [FR-AD-2]

## The matrix

| Role | Role | Why one person may not hold both |
|------|------|----------------------------------|
| IAM-Admin | Security-Officer | whoever approves break-glass cannot request it |
| IAM-Admin | Auditor | an auditor is independent of what they audit |
| Security-Officer | Model-Steward | whoever approves break-glass cannot request it |
| Security-Officer | Release-Manager | whoever approves break-glass cannot request it |
| Security-Officer | Auditor | an auditor is independent of what they audit |
| Model-Steward | Auditor | an auditor is independent of what they audit |
| Release-Manager | Auditor | an auditor is independent of what they audit |

Every other pair may be held together: IAM-Admin with Model-Steward or Release-Manager,
and Model-Steward with Release-Manager.
