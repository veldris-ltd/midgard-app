# Joiner, mover and leaver procedure

| Document control | |
|---|---|
| Owner (role) | Security officer |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | 12 months after approval |

ISO/IEC 27001:2022 Annex A 5.11, 5.16, 5.18, 6.1, 6.2, 6.5 and 6.6; SOC 2 CC6.2 and
CC6.3. Applies to employees and to contractors in scope. Each step is recorded in the
person's access register entry, with date and who did it. **No joiner, mover or
leaver has yet been processed under this procedure.**

## Joiner

| # | Step | By |
|---|---|---|
| 1 | Screening completed and recorded before access ([SCREENING_AND_DISCIPLINARY.md](SCREENING_AND_DISCIPLINARY.md)) | Accountable executive |
| 2 | Contract or engagement terms that reference the information security policy and include confidentiality; contractor confidentiality agreement signed | Accountable executive |
| 3 | Role assigned and recorded in [ROLES.md](ROLES.md); access needed for the role agreed | Accountable executive |
| 4 | Induction: information security policy, acceptable use policy, staff code of conduct, incident reporting; acknowledgement and training recorded ([template](templates/TRAINING_AND_ACKNOWLEDGEMENT_RECORD.md)) | ISMS manager |
| 5 | Forge account with MFA (hardware key where possible) added to the organisation and the least team that fits | Security officer |
| 6 | If the role signs commits: the person's own public key added to `deploy/trust/commit_signers` by a signed commit reviewed by a maintainer who is not the joiner, fingerprint confirmed over a second channel | Security officer, maintainer |
| 7 | If the role releases: added to `release-managers` and, in a key ceremony, to `deploy/trust/allowed_signers` | Security officer |
| 8 | Endpoint and tokens recorded in the asset register, with encryption confirmed | Security officer |

## Mover

1. The new role's access is agreed; access the old role needed and the new one does
   not is removed **the same day**.
2. Signer list changes follow joiner steps 6 and 7 (or leaver step 3).
3. Role assignment register updated.

## Leaver

| # | Step | When | By |
|---|---|---|---|
| 1 | Forge: removed from the organisation and teams; personal access tokens and deploy keys they created revoked; their open pull requests reassigned | Last working day, or at once on dismissal | Security officer |
| 2 | Supplier consoles, signing runner and any shared vault: access removed; any secret they knew (passphrases, recovery codes) rotated | Same day | Security officer |
| 3 | Commit and tag keys removed from `deploy/trust/commit_signers` and `allowed_signers` by a signed, reviewed commit; tag keys removed in a recorded ceremony if the release chain requires | Within 5 working days | Security officer, maintainer |
| 4 | Devices, tokens and media returned and checked against the asset register; Veldris information removed from personal devices, confirmed in writing | Last working day | Security officer |
| 5 | Reminder of continuing confidentiality duties | Exit | Accountable executive |
| 6 | Role assignment register updated; deputy takes over | Last working day | Accountable executive |

Each leaver check is confirmed at the next quarterly access review.
