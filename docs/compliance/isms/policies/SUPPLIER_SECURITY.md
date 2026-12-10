# Supplier security policy

| Document control | |
|---|---|
| Owner (role) | ISMS manager |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | 12 months after approval |

Serves ISO/IEC 27001:2022 Annex A 5.19 to 5.23 and SOC 2 CC9.2.

## Rules

1. **Register every supplier** whose service touches information in scope, or whose
   output enters a release, in the [supplier register](../SUPPLIER_REGISTER.md) before
   it is relied on: service, data shared, assurance held, treatment in a SOC 2 system
   description (carve-out or inclusive), owner role and review date.
2. **Assess before use, and every twelve months.** The supplier owner obtains the
   supplier's current assurance report (SOC 2 Type 2, ISO/IEC 27001 certificate or
   equivalent) where one exists, reads its exceptions and its complementary user
   entity controls, and records the review. Where none exists, the owner records what
   was checked instead and the residual risk.
3. **Agreements.** Use the supplier's terms only where they cover confidentiality,
   incident notification and data location adequately for what is shared; otherwise
   record the gap as a risk.
4. **Verify what suppliers deliver.** Nothing a supplier delivers is trusted by
   reputation alone. Dependencies are vendored and checksum-verified
   (`tools/ci/vendor-check.sh`); images and CI actions are pinned by digest or commit
   (`tools/ci/pipelines.sh`, `deploy/images/externals.lock`); tools are pinned by
   release and checksum; models are pinned by revision and SHA-256. These controls stay
   with Veldris whatever the supplier's assurance.
5. **Cloud services** (A.5.23): the forge and its runners are cloud services. Their
   administrator settings (MFA enforcement, secret scanning, audit log retention) are
   recorded at each review, and exit is planned: the GitLab mirror and the
   no-forge release path (`run.sh release-offline`) keep releases possible if the
   forge is lost.
6. **Change and exit.** A change of supplier, or a supplier's material change, is
   assessed before it takes effect. On exit, access and tokens are revoked and data
   is retrieved or deleted.
