# Cryptography and key management policy

| Document control | |
|---|---|
| Owner (role) | Security officer |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | 12 months after approval, or when an algorithm, module or custody decision changes |

Serves ISO/IEC 27001:2022 Annex A 8.24 (and 5.17 for key passphrases), and SOC 2
CC6.1 and CC6.7. It covers the keys Veldris holds to build and release Midgard and
the rules Veldris follows when it designs cryptography into the product.

## Rules for the product

1. Midgard uses the algorithms the product documents (FIPS 203, 204 and 205 with
   X25519, AES-256-GCM, SHA-2, SHA-3 and the KDFs listed in
   [COMPLIANCE_MATRIX.md](../../COMPLIANCE_MATRIX.md)), behind one algorithm-agility
   layer, so an algorithm can be replaced.
2. No document or source file claims a CAVP or CMVP certificate Veldris does not hold.
   `tools/ci/validation-claims.sh` enforces this in CI.
3. The route to a certified module is an owner decision
   ([OWNER_DECISIONS.md](../OWNER_DECISIONS.md), D-13; `docs/security/FIPS_MODULE_ROUTE.md`).
4. New cryptographic code is reviewed by someone other than its author and, before
   general availability, by an independent cryptographic reviewer
   (`docs/security/CRYPTO_REVIEW_HANDOFF.md`).

## Keys Veldris holds

| Key | Purpose | Custody today | Rule |
|---|---|---|---|
| Release signing key, Bifrost admission key | Sign release artefacts and admit them | Software keystores on the signing runner, passphrase held apart (`docs/ops/PKI.md`) | Generated only in a recorded key ceremony (`docs/ops/KEY_CEREMONY.md`); used only by the release pipeline |
| Model-signing key | Sign model manifests | Generated in the 2026-11-06 ceremony | As above |
| Release-tag signing keys | Sign `v*` tags | FIDO2 security key (`deploy/trust/allowed_signers`) | Hardware token; one person per key |
| Commit signing keys | Sign commits | Listed in `deploy/trust/commit_signers` | One key per person; shared keys are retired (D-12) |

## Lifecycle

- **Generation** in a ceremony with a witness, on a machine with every network
  interface down, recorded under `docs/ops/ceremonies/`.
- **Distribution** of public halves by signed, reviewed commit and a second channel
  for fingerprints.
- **Storage**: private keys never in the repository, never on a developer endpoint
  except a hardware token; passphrases never beside the keystore or in a backup that
  holds it.
- **Rotation**: release and admission keys at least every two years or on suspicion;
  tag and commit keys when a person leaves or a token is lost.
- **Revocation and destruction** recorded in a ceremony record; the 2026-11-06 record
  shows one destruction.
- **Hardware custody** (HSM or TPM) is the target; whether and when is owner decision
  D-14. Until then software custody is an accepted, recorded risk (register row
  "Compromised signing key", and ORG-06).

## Records

Ceremony records (`docs/ops/ceremonies/`), the custody register kept with the keys
(outside the repository), and the access register.
