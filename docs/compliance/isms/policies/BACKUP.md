# Backup policy

| Document control | |
|---|---|
| Owner (role) | Security officer |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | 12 months after approval |

Serves ISO/IEC 27001:2022 Annex A 8.13, 5.29 and 5.30, and SOC 2 CC9.1. It covers
what Veldris holds. Backup of a deployed Midgard is the operator's, described in
[`docs/ops/BACKUP_RESTORE.md`](../../../ops/BACKUP_RESTORE.md).

## What is backed up

| Information | How | Where | Restore test |
|---|---|---|---|
| Source and history | The forge, plus the GitLab mirror and every maintainer's clone; signed history makes a tampered copy detectable | Two forges and endpoints | Yearly: clone from the mirror and verify signatures with `tools/ci/verify-commits.sh` |
| Release artefacts and evidence | Published releases; gate records in the repository | Forge releases; repository | On each release: download and verify against the published anchors |
| Release signing and admission keystores | Encrypted backup made in the key ceremony | Encrypted removable medium, stored apart from the passphrases | Yearly: unlock check (`mg-admin keystore verify`) on an offline machine, witnessed |
| Keystore passphrases | Written record | Held apart from the keystores and from the medium above | With the keystore test |
| ISMS records outside the repository | The records' own service | To be recorded per record | Yearly |

## Rules

1. A backup that holds a keystore never also holds its passphrase.
2. Backup media are encrypted, labelled without revealing contents, and kept where
   only the security officer and a named deputy can reach them.
3. Every backup is checked readable when made; a restore is tested at least yearly
   and recorded ([restore test record](../../../ops/templates/RESTORE_TEST_RECORD.md)).
4. Retention: keystore backups for the life of the key plus one year; then destroyed
   in a recorded ceremony.

No restore test of the key backups has been recorded yet.
