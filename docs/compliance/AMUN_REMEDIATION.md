# AMUN remediation tracker

Status of every finding in Veldris's AMUN readiness assessment VLD-ASR-AMN-MIDGARD-20261204, which assessed `29202d54` (2 December 2026). The report set itself is internal; this file records only each finding's identifier, rating and remediation state, so that the release record ([GA_READINESS.md](GA_READINESS.md) §4b) can point at one place.

States: **open**; **fixed** (the change named closes the acceptance criteria that can be shown from the repository); **partly** (the in-repository part is done, and what remains is named); **owner** (needs a decision, a setting or an action only the owner can take); **external** (needs a laboratory, auditor, reviewer or hardware outside the repository). A finding is closed only when AMUN re-tests it.


## FIPS 140-3 module validation

| ID | Rating | Blocker | State | Change / what remains |
|---|---|---|---|---|
| AMN-FMV-004 | Critical | Yes | partly | `1b869ce7`: a sticky error state that every key generation, encapsulation and signature honours; full self-tests are inherited under Route B |
| AMN-FMV-001 | High | Yes | owner | Route B (binding to a certified module, `docs/security/FIPS_MODULE_ROUTE.md`) defines the boundary by the module chosen; an owner decision in `isms/OWNER_DECISIONS.md` |
| AMN-FMV-002 | High | Yes | owner | An approved-only provider and the module's service indicator come with the binding (FIPS_MODULE_ROUTE.md §4.4) |
| AMN-FMV-003 | High | Yes | owner | Inherited from the certified module under Route B |
| AMN-FMV-005 | High | Yes | fixed | `1b869ce7`: pair-wise consistency test on every ML-KEM, ML-DSA and SLH-DSA key pair, fault-injection tested |
| AMN-FMV-006 | High | Yes | owner | Inherited from the certified module's DRBG under Route B |
| AMN-FMV-008 | High | Yes | fixed | `27853e05`: no encrypt call takes an IV; random IVs drawn inside the module with a use limit, or a counter that refuses rewind, skip and exhaustion. The laboratory must agree the IG C.H scenario |
| AMN-FMV-011 | High | Yes | owner | Reduced to a security statement under Route B |
| AMN-FMV-007 | Medium | Yes | owner | Inherited under Route B |
| AMN-FMV-009 | Medium | No | external | Needs the laboratory's ruling on the hybrid combiner (FIPS_MODULE_ROUTE.md §3) |
| AMN-FMV-010 | Low | No | fixed | `1b869ce7`: secret arrays wrapped in `Zeroizing` and the stack scrubbed |

## CAVP algorithm validation

| ID | Rating | Blocker | State | Change / what remains |
|---|---|---|---|---|
| AMN-CAV-001 | High | Yes | external | Inherited from the module's CAVP certificates under Route B |
| AMN-CAV-002 | High | Yes | owner | Not needed under Route B |
| AMN-CAV-003 | Medium | No | fixed | `a344389b`, `6b6b9b40`: wording corrected; `tools/ci/validation-claims.sh` in the claims job |

## Cryptographic audit

| ID | Rating | Blocker | State | Change / what remains |
|---|---|---|---|---|
| AMN-CRY-001 | High | No | fixed | `878fcff8`: every sealed record is tagged under the custody root's origin key; untagged records refused; one-off upgrade |
| AMN-CRY-002 | High | No | partly | `12659caa`: the worker refuses a non-loopback source without an egress route unless overridden, audited; PostgreSQL 17 direct TLS through the broker. In-process TLS and SCRAM-PLUS need a vendored TLS library (owner decision) |
| AMN-CRY-003 | Medium | No | fixed | `b7f0e6f6`: `--trusted-proxy` required with the override, other peers refused, ledger entry; TLS 1.3 terminator with HSTS in every shipped profile |
| AMN-CRY-004 | Medium | No | fixed | `dd415082`: dual-controlled disable, re-activate, remove and revoke-sessions; password change ends sessions |
| AMN-CRY-005 | Medium | No | fixed | `dd415082`, `312d52c3`: second factor mandatory; password-only logins exist only in dev and test builds |
| AMN-CRY-006 | Medium | No | fixed | `12659caa`: connector credentials sealed under the custody root; plaintext files refused unless overridden and not group or world readable |
| AMN-CRY-007 | Medium | No | fixed | `8816bb09`: client release floor, client-only bundle installs, bundle sequence floor |
| AMN-CRY-008 | Medium | No | partly | `232ca684`: protocol v3, specification, injectivity property test, vectors. The signed independent review is external |
| AMN-CRY-009 | Medium | No | fixed | `878fcff8`: one pinned open path verifying before the first append; first-start marker |
| AMN-CRY-010 | Medium | No | fixed | `878fcff8`: authenticated journal heads, mirrored off the server |
| AMN-CRY-011 | Medium | No | partly | `237cd4f1`: signers sign inside custody; `expose_signing_key` removed. A PKCS#11 or TPM token needs a vendored library and hardware |
| AMN-CRY-012 | Medium | No | fixed | `237cd4f1`: attestation against a pinned anchor with a nonce, fixed algorithm and domain label |
| AMN-CRY-013 | Medium | No | partly | `237cd4f1`, `7b0e132c`: keystore rewrap; the audit key rolls under a pin set; a data-sealing root rotates with old data readable. Re-sealing under the new root, and a mesh service's audit-key roll, remain |
| AMN-CRY-014 | Medium | No | fixed | `1d6db921`: signed name, version and role checked before run; minimum version |
| AMN-CRY-015 | Medium | No | fixed | `1d6db921`: anchor validity windows and revocation lines |
| AMN-CRY-016 | Medium | No | owner | `76c7a4c5`: register agrees with the record. Moving the password database and rewrapping the model keystore are the owner's |
| AMN-CRY-017 | Low | No | fixed | `61040313`: revocation lists carry a signed next update and a stale one is refused; `mg-admin mesh refresh-crl`. Scheduling the refresh is the operator's |
| AMN-CRY-018 | Low | No | fixed | `232ca684`: session and resumption secrets no longer public |
| AMN-CRY-019 | Low | No | fixed | `5d0d90db`: Shamir sharing moved to its own crate |
| AMN-CRY-020 | Low | No | fixed | `dd415082`: tokens carry audience and key id; separate token key |
| AMN-CRY-021 | Low | No | fixed | `878fcff8`: policy and ontology need an approval MAC |
| AMN-CRY-022 | Low | No | fixed | `bbda6774`: unmarked routes decided role-only; every route classified by test |
| AMN-CRY-023 | Low | No | fixed | `8e574976`: activation costs one derivation whatever the outcome |
| AMN-CRY-024 | Low | No | fixed | `29a79d1f`, `15f4d6e7`: IPv6 /64 buckets; locks survive a restart |
| AMN-CRY-025 | Low | No | fixed | `6639e525`: ambiguous framing refused |
| AMN-CRY-026 | Low | No | fixed | `8e574976`: deny list, higher Argon2id cost, optional pepper |
| AMN-CRY-027 | Low | No | fixed | `d6da353b`: assertions bound to the issuing gateway |
| AMN-CRY-028 | Low | No | fixed | `247ed272`: bounded health listener |
| AMN-CRY-029 | Low | No | fixed | `b0897ed4` |
| AMN-CRY-030 | Low | No | fixed | `878fcff8`, `c7909731`, `456a1b64`: floors, revocation state, refs and journals authenticated. A cell put back with its head is caught only by an off-server anchor |
| AMN-CRY-031 | Low | No | fixed | `5615851c`: each signature carries its purpose |
| AMN-CRY-032 | Low | No | fixed | `93747170`: recorded as an accepted residual with its reasoning |
| AMN-CRY-033 | Low | No | fixed | `f78ba1ef` |
| AMN-CRY-034 | Low | No | fixed | `2db1b00f` |
| AMN-CRY-035 | Low | No | fixed | `237cd4f1`, `90d103fc`: separate passphrases for mesh identities and for the audit keystore |
| AMN-CRY-036 | Low | No | fixed | `237cd4f1` |
| AMN-CRY-037 | Low | No | fixed | `237cd4f1` |
| AMN-CRY-038 | Low | No | fixed | `237cd4f1` |
| AMN-CRY-039 | Low | No | partly | `dd415082`, `21e9a49e`: a production ledger profile, used by the compose deployment and mg-install. The Helm chart still starts on the default profile |
| AMN-CRY-040 | Low | No | fixed | `dd415082` |
| AMN-CRY-041 | Observation | No | owner | A high-assurance algorithm profile is an owner decision |
| AMN-CRY-042 | Observation | No | owner | `cf2739e8`: documentation drift fixed; the rest recorded for the owner to confirm |
| AMN-CRY-043 | Observation | No | open | Observation: libraries not yet wired into services (carried by the RF-* items) |
| AMN-CRY-044 | Observation | No | fixed | `bbda6774`: demo logins and test hooks only in dev and test builds, checked in CI |
| AMN-CRY-045 | Observation | No | fixed | `8e574976` |
| AMN-CRY-046 | Observation | No | fixed | `776cf9c2`, `f35278ad`: every certificate held to its clearance |
| AMN-CRY-047 | Observation | No | fixed | `232ca684`, `e4baefe3`: PQ-mTLS and keystore vectors |
| AMN-CRY-048 | Observation | No | open | Observation: client keystore in memory (RF-PER-5) |

## SOC 2 readiness

| ID | Rating | Blocker | State | Change / what remains |
|---|---|---|---|---|
| AMN-SOC-001 | High | Yes | partly | `d0fec807`: governance set drafted, awaiting approval and records |
| AMN-SOC-002 | Medium | No | partly | `73b21f0c`: rulesets as code for main and dev. The owner applies them and commits an export |
| AMN-SOC-003 | Medium | No | partly | `8478b8aa`: the refresh hands its snapshots to a maintainer. Two scheduled refreshes merged are still to show |
| AMN-SOC-004 | Medium | No | fixed | `bb45010a` |
| AMN-SOC-005 | Medium | No | partly | `7e0c5e10`: objectives restated; a timed restore of a deployed stack remains |
| AMN-SOC-006 | Medium | No | fixed | `7ac0062f`, `625c0da9` |
| AMN-SOC-007 | Medium | No | fixed | `2e2f38fe` |
| AMN-SOC-008 | Medium | No | partly | `3dec613e`: register drafted; assurance reports to obtain |
| AMN-SOC-009 | Medium | No | partly | `e19c0a7d`..`72834d3a`: per-record data keys and crypto-shred for the identity directory and object store, compaction, a recorded retention sweep. Forge datasets, subject export and the other stores remain |
| AMN-SOC-010 | Medium | No | partly | `625c0da9`: plan updated; roles to assign and an exercise to hold |
| AMN-SOC-011 | Low | No | partly | `71654506`: deputy procedure and review export. A second tag signer and retiring the shared key are the owner's |
| AMN-SOC-012 | Low | No | fixed | `13c5fc44`: each broker upstream names its destination CIDRs |
| AMN-SOC-013 | Low | No | partly | `2a7ab70e`: policy; the toolchain digest and mirror remain |
| AMN-SOC-014 | Low | No | fixed | `a0623a75` |
| AMN-SOC-015 | Low | No | owner | Secret scanning, push protection and private vulnerability reporting are off; repository settings are the owner's |
| AMN-SOC-016 | Observation | No | partly | `73b21f0c`: pull request template. The inline-style CSP item stays as recorded |

## ISO/IEC 27001:2022

| ID | Rating | Blocker | State | Change / what remains |
|---|---|---|---|---|
| AMN-ISO-001 | High | Yes | partly | `a53eb0d6`: drafts awaiting approval |
| AMN-ISO-002 | High | Yes | partly | `5d17312e`: method, plan and SoA drafted; decisions remain |
| AMN-ISO-003 | High | Yes | partly | `eb3ef4a6`: programme drafted; first audit and review to hold |
| AMN-ISO-004 | Medium | No | partly | `f00a3d6a`: corrective action log |
| AMN-ISO-005 | Medium | No | owner | The DPO's decision on the published sample data |
| AMN-ISO-006 | Low | No | fixed | `6da042af` |
