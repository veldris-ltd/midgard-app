# Acceptable use policy

| Document control | |
|---|---|
| Owner (role) | ISMS manager |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | 12 months after approval |

Serves ISO/IEC 27001:2022 Annex A 5.10, 5.11, 6.7, 7.7, 7.9, 7.10, 8.1 and 8.7. It
applies to everyone in the [ISMS scope](../ISMS_SCOPE.md), employees and contractors,
on every device and account they use for Midgard work. Each person acknowledges it at
induction and every year
([record template](../templates/TRAINING_AND_ACKNOWLEDGEMENT_RECORD.md)).

## You must

1. Use Veldris information and accounts only for Veldris work.
2. Keep the device you use for Midgard work patched, with full-disk encryption, a
   screen lock of five minutes or less, and the operating system's malware protection
   on.
3. Lock your screen when you step away, and keep keys, tokens, recovery codes and
   printed secrets out of sight and out of reach of others (clear desk).
4. Keep your hardware security key and any signing token on your person or locked
   away; report a lost one at once.
5. Work remotely only on networks you trust, or through an encrypted connection, and
   where the screen cannot be overlooked.
6. Report anything that looks like a security event to the incident manager
   ([incident management policy](INCIDENT_MANAGEMENT.md)).
7. Return every Veldris device, token and medium when you leave, and hand over
   anything you hold that only you can open.

## You must not

1. Commit or paste a secret (key, token, passphrase, customer information) into the
   repository, an issue, a pull request, a chat or an AI assistant. The secret scan
   (`tools/ci/run.sh secrets`, gitleaks) is a safety net, not permission.
2. Share an account, a signing key or a token with anyone.
3. Install software from an untrusted source on a device used for release or key work.
4. Copy release keys, keystores or passphrases off the signing runner or the ceremony
   media.
5. Use a removable medium for Veldris information unless it is encrypted.
6. Turn off a security control (a ruleset, a CI check, malware protection) without an
   approved exception.

## AI assistants and automated agents

Work produced with an AI assistant is the committing person's responsibility, is
signed with their own key and goes through the same review as any other change. No
secret, personal data or unpublished vulnerability detail is given to an assistant
whose provider is not in the [supplier register](../SUPPLIER_REGISTER.md).
