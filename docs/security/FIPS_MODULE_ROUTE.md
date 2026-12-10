# FIPS 140-3: bind to an already certified module (Route B)

Recommendation record for the AMUN readiness finding set VLD-ASR-AMN-MIDGARD-20261204
(FMV and CAV workstreams). It answers the report's step 0, "build or bind", and proposes
binding. It is a proposal for the owner and the accredited laboratory to confirm. It is
not a certificate and changes no claim: until a module certificate number is cited here
and in the security policy, nothing in this repository is FIPS 140-3 validated. <!-- validation-claim: denied -->

- **Status:** proposed, 10 December 2026. Not yet approved by the owner.
- **Certificates checked:** on the CMVP pages listed in §6, on 10 December 2026. Re-check
  each before any decision: certificates move to the historical list, and security
  policies are revised.

---

## 1. Why bind rather than build

Route A, validating Midgard's own module, needs every engineering blocker in the FMV
report closed first: a defined boundary (AMN-FMV-001), an approved-service indicator
(FMV-002), an integrity test (FMV-003), power-on and on-demand self-tests with an error
state (FMV-004), pair-wise consistency tests (FMV-005), an SP 800-90A DRBG with an
entropy case (FMV-006), internal IV generation for AES-GCM (FMV-008), the Crypto Officer
services (FMV-007), the submission documents (FMV-011), an ACVP harness (CAV-002) and 18
CAVP certificates per tested environment (CAV-001). Then the laboratory's queue, which the
report measures in many months. Every later change to a vendored primitive inside the
boundary needs a revalidation scenario.

Route B puts an existing module behind the `CryptoProvider` registry in
`crypto/pqc-agility/src/registry.rs`. The module's own certificate then carries the
self-tests, integrity test, DRBG, indicator and CAVP certificates. Midgard's work shrinks
to using the module only through approved services, in its tested configuration, and
documenting that use. Most FMV findings close by inheritance; the ones that stay are
about how Midgard calls the module (§4).

## 2. Recommendation

**Primary: the AWS-LC 4 Cryptographic Module, CMVP #5595 (dynamic) / #5596 (static),
through the `aws-lc-rs` crate with its `fips` feature.**

- Active, Level 1, validated 19 November 2026, sunset 18 November 2031.
- Approved ML-KEM-512/768/1024 (FIPS 203) and ML-DSA-44/65/87 (FIPS 204), with AES-GCM,
  SHA-2, SHA-3, HMAC, the SP 800-56C KDA (HKDF and one-step), a CTR_DRBG, and PBKDF2.
- Tested on Linux aarch64 (Graviton4) and x86_64 (Xeon, EPYC), both of the release's
  architectures.
- It is the only certified module with post-quantum algorithms that has a maintained,
  pure-Cargo Rust binding (`aws-lc-rs`, MSRV 1.71, under the pinned 1.82.0), and the same
  module gives a FIPS-mode TLS 1.3 client through `rustls` with its `fips` feature. That
  is the TLS client AMN-CRY-002 (Forge connectors) and AMN-CRY-003 (browser edge) need,
  so one dependency closes the transport findings and the module question together.
- Licence: Apache-2.0 OR ISC (`aws-lc-rs`); the sys crate adds the OpenSSL licence.
  All three are on the licence allow-list's permissive side; `mg-scan` will confirm.

**Alternate: OpenSSL FIPS Provider 3.5.9, CMVP #5586.** Active, sunset 12 November 2031.
The broadest post-quantum coverage (ML-KEM, ML-DSA **and SLH-DSA**), and the only
certificate found that lists X25519MLKEM768 as a hybrid under IG D.S. Its weaknesses for
Midgard: its tested environments include Debian 12 on x86_64 but **no Linux aarch64**, and
the Rust bindings' access to its post-quantum services through the FIPS provider was not
confirmed. Choose it if SLH-DSA must stay an approved service and the release moves to
x86_64 first.

**Not suitable today:** SymCrypt #5313 (no post-quantum algorithms on the certificate);
BoringCrypto (none found, no Rust path); wolfCrypt (post-quantum CAVP certificate A8437,
but no post-quantum CMVP certificate yet; watch it).

## 3. What the binding changes in Midgard

| Today (pure Rust, uncertified) | Under AWS-LC 4 | Approved? |
|---|---|---|
| ML-KEM-768/1024 (`fips203`) | AWS-LC ML-KEM | Yes |
| ML-DSA-65/87 (`fips204`) | AWS-LC ML-DSA | Yes |
| SLH-DSA (`fips205`) | Not in the module. Keep it outside the boundary, marked non-approved by the indicator, or route that one function to the OpenSSL provider | No (or via OpenSSL) |
| AES-256-GCM with IVs generated inside `pqc-agility` (FMV-008, §7) | AWS-LC AEAD with internally generated IVs (IG C.H) | Yes: the services map one to one (§7) |
| SHA-2, SHA-3, HMAC, HKDF | AWS-LC | Yes |
| `OsRng` | The module's CTR_DRBG, seeded as its security policy states | Yes |
| PBKDF2 (keystore wrap) | AWS-LC PBKDF2, at least 14-character passwords, 128-bit salt, 1,000 iterations, for storage only | Yes, within those limits |
| Argon2id (`services/iam` password hashes) | Not in any certified module | No: stays outside the boundary as a non-security-relevant password store, or moves to PBKDF2 for the approved profile |
| X25519 and the X-Wing combiner | Not in the module | No: the hybrid stays, marked non-approved, with ML-KEM carrying the approved claim; or adopt the TLS-style ML-KEM‖X25519 order with an SP 800-56C KDA combiner, which the laboratory must rule on (IG D.S, SP 800-227 §4.6) |
| Shamir sharing | Not in the module | No: move it out of the provider crate (AMN-CRY-019) |

## 4. What Route B leaves open

1. **Operating environment.** Neither certificate lists Debian 12 distroless. Running on it
   rests on the porting provisions of the FIPS 140-3 Implementation Guidance, under which
   the CMVP gives no assurance, or on a vendor-affirmed environment from AWS. The
   laboratory or AWS must rule before anything is claimed. Building to the security
   policy's §11.1 instructions is a condition of use.
2. **Toolchain.** `aws-lc-fips-sys` compiles C and needs CMake and Go in the pinned
   toolchain image (`deploy/acceptance`), and a C compiler in the reproducibility check.
   The repository is offline and vendored, so adding it is a deliberate dependency change:
   `cargo vendor`, a licence and advisory scan, and a fresh reproducibility proof.
3. **Pin the exact module.** Confirm that the vendored `aws-lc-fips-sys` source is the
   "AWS-LC FIPS 4.0.0" tree #5595's security policy names (aws-lc-rs documents tag
   `fips-2025-09-12-lts`). Any other tree is not the certified module.
4. **Indicator and approved-only provider (FMV-002).** Expose an approved-only
   `CryptoProvider` that refuses non-approved suites, check AWS-LC's service indicator on
   every call, and make hybrid negotiation fail closed under it.
5. **Documentation (FMV-011, reduced).** A Midgard security statement that names the
   certificate, the module version, the approved services used, the caveats and the
   tested environment; not a full SP 800-140B security policy.
6. **Wording (AMN-CAV-003).** Even after binding, say "uses the FIPS 140-3 validated <!-- validation-claim: denied -->
   AWS-LC 4 module (certificate #5595)" only for the approved services, and only when
   the build is the certified one on a covered environment. `tools/ci/validation-claims.sh`
   must then allow that one wording, tied to that number.

## 5. Proposed order

1. Owner decision: AWS-LC 4 (recommended) or OpenSSL 3.5.9; and whether SLH-DSA must be
   an approved service.
2. Ask AWS (or the laboratory) about Debian 12 aarch64 and x86_64 as operating
   environments.
3. Vendor `aws-lc-rs`, `aws-lc-fips-sys` and `rustls`; add CMake and Go to the toolchain
   image; prove the build reproducible.
4. Add `backend-awslc-fips` to `pqc-agility` beside `backend-fips`, with the approved-only
   provider and the indicator check; run the existing KATs and agility tests against it.
5. Move the transports (AMN-CRY-002, AMN-CRY-003) onto `rustls` in FIPS mode.
6. Write the security statement; re-run AMUN's FMV workstream against the new boundary.

## 7. AES-GCM IV generation: which IG C.H scenario each service follows (AMN-FMV-008)

No encrypt service in `crypto/pqc-agility/src/aead.rs` accepts an IV from its caller; the
old `seal(nonce, aad, plaintext)` is gone, and a `compile_fail` doctest and a source test
(`tests/aead_kat.rs`) keep it gone. Decryption still takes the stored IV, so every blob
written before the change opens.

| Service | Construction | IG C.H scenario (proposed) | Callers |
|---|---|---|---|
| `Aes256GcmAead::seal_random` | SP 800-38D §8.2.2: a 96-bit IV drawn inside the module from the OS CSPRNG (the module's DRBG under Route B); the key refuses its 2^32+1th seal (§8.3) | 2 (random IV generated internally) | KMS envelope DEKs (`services/kms`, fresh DEK per blob), keystore root wrap (`crypto/attest`), client sealed-root keystore (`clients/keystore`), PQ-mTLS resumption tickets (one AEAD object per ticket key, so the limit is counted across tickets) |
| `Aes256GcmCounter::seal_next` / `seal_at` | SP 800-38D §8.2.1: IV = 32-bit fixed field ‖ 64-bit invocation counter owned by the key object; it starts at zero, moves one step per seal, refuses a value already used (`AeadIvRewound`) or skipped to (`AeadIvOutOfSequence`), and refuses to wrap (`AeadIvExhausted`) | 3 (deterministic IV generated internally) | PQ-mTLS record layer: one key per direction and epoch, derived from the session's traffic secret and never stored, so the counter never needs to survive a restart; its limit is the rekey bound, 2^24 records |

What remains is outside the repository: the laboratory must agree the scenario for each
service (the record layer is a Midgard protocol, not TLS 1.2 or 1.3, which is why it is
proposed under scenario 3 rather than 1), and under Route B the same two services must be
re-pointed at the bound module's internally generated IV API.

## 8. Sources

- AWS-LC 4: [CMVP #5595](https://csrc.nist.gov/projects/cryptographic-module-validation-program/certificate/5595), [#5596](https://csrc.nist.gov/projects/cryptographic-module-validation-program/certificate/5596), [security policy](https://csrc.nist.gov/CSRC/media/projects/cryptographic-module-validation-program/documents/security-policies/140sp5595.pdf)
- AWS-LC 3 (ML-KEM only): [#5298](https://csrc.nist.gov/projects/cryptographic-module-validation-program/certificate/5298), [#5314](https://csrc.nist.gov/projects/cryptographic-module-validation-program/certificate/5314)
- OpenSSL FIPS Provider 3.5.9: [CMVP #5586](https://csrc.nist.gov/projects/cryptographic-module-validation-program/certificate/5586), [security policy](https://csrc.nist.gov/CSRC/media/projects/cryptographic-module-validation-program/documents/security-policies/140sp5586.pdf)
- SymCrypt: [CMVP #5313](https://csrc.nist.gov/projects/cryptographic-module-validation-program/certificate/5313); wolfCrypt: [CMVP #5548](https://csrc.nist.gov/projects/cryptographic-module-validation-program/certificate/5548)
- `aws-lc-rs`: [crate](https://docs.rs/crate/aws-lc-rs/latest), [Linux build requirements](https://aws.github.io/aws-lc-rs/requirements/linux.html); `rustls`: [FIPS manual](https://docs.rs/rustls/latest/rustls/manual/_06_fips/index.html)
- Hybrids: [SP 800-227](https://nvlpubs.nist.gov/nistpubs/SpecialPublications/NIST.SP.800-227.pdf)
