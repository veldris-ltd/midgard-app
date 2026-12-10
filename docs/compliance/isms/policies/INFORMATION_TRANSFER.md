# Information transfer and classification policy

| Document control | |
|---|---|
| Owner (role) | ISMS manager |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | 12 months after approval |

Serves ISO/IEC 27001:2022 Annex A 5.12 to 5.14, 5.33, 5.34, 6.6 and 8.33. It covers
how Veldris classifies the information it holds and moves it.

## Classes

| Class | Examples | Handling |
|---|---|---|
| **Public** | The repository, releases, release notes, published samples once the data protection decision allows them | May be published; changes still go through review |
| **Internal** | Assessment reports, the findings tracker, supplier contracts, ISMS records with names | Veldris systems and named recipients only; not committed to the public repository |
| **Restricted** | Unpublished vulnerability details, private keys, keystore passphrases, recovery codes, personal data | Named people only; encrypted at rest and in transit; never in chat, email body or the repository |

The repository is public. Nothing above **Public** is committed to it. A document
that names an internal record says that it exists and who holds it, never where.

## Transfer rules

1. Restricted information moves only encrypted end to end: the PGP key in
   `SECURITY.md` for vulnerability reports, or an encrypted file over a channel the
   recipient confirms.
2. Public keys and trust anchors move by signed commit, with their fingerprints
   confirmed over a second channel.
3. Releases are transferred as signed artefacts and, for air-gapped sites, a signed
   bundle the recipient verifies against anchors they hold.
4. Agreements: anyone who receives Internal or Restricted information outside
   Veldris is under a confidentiality agreement first (A.6.6).
5. Personal data is transferred only under the data protection lead's decision.
