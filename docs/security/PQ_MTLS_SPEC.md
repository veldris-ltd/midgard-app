# PQ-mTLS protocol specification, version 3

The mutually authenticated, post-quantum channel every Midgard service uses to talk to
another: handshake, record layer, session resumption, certificates and revocation. It
is written for an independent reviewer and as the input to a symbolic model (Tamarin or
ProVerif); section 12 lists the properties such a model should prove. The
implementation is `crypto/pq-mtls`; where this document and the code differ, that is a
defect, and the golden vectors (section 13) decide which.

Status (AMN-CRY-008). Version 3 replaces version 2 as of this document. It has had no
independent cryptographic review. The review, and the signed report the acceptance
criterion asks for, are outside the repository: Veldris must commission them
(`docs/security/CRYPTO_REVIEW_HANDOFF.md` is the hand-off). Each reviewer finding is to
be closed or accepted in `docs/compliance/RESIDUAL_RISK_REGISTER.md`.

## 1. Notation and primitives

| Symbol | Meaning |
|---|---|
| `‖` | byte concatenation |
| `u8(x)`, `u32(x)`, `u64(x)` | unsigned integer, 1, 4 or 8 bytes, **little-endian** (except the record nonce, section 9) |
| `bytes(b)` | `u32(len(b)) ‖ b` |
| `str(s)` | `bytes(UTF-8 of s)`; a decoder refuses invalid UTF-8 |
| `list(T, xs)` | `u32(count) ‖ T(x₁) ‖ … ‖ T(xₙ)` |
| `set(T, xs)` | `list(T, xs)` with members in strictly increasing order (byte-wise order of the UTF-8 strings). A decoder refuses a member not greater than the one before it, so a set has exactly one encoding |
| `H(m)` | SHA-256 |
| `HKDF(salt, ikm, info)` | HKDF-SHA256 (RFC 5869), extract then expand, output length 32 |
| `MAC(k, m)` | HMAC-SHA256 |
| `KEM` | one of the suites below; `KeyGen`, `Encaps(pk) → (ct, ss)`, `Decaps(sk, ct) → ss`, `ss` 32 bytes |
| `Sign`, `Verify` | the certificate's signature algorithm, empty context string, hedged signing |
| `AEAD` | AES-256-GCM, 12-byte nonce, 16-byte tag |

Algorithm identifiers (one byte each):

| Byte | KEM suite | Byte | Signature algorithm |
|---|---|---|---|
| 1 | ML-KEM-768 | 1 | ML-DSA-44 |
| 2 | ML-KEM-1024 | 2 | ML-DSA-65 |
| 3 | X25519 + ML-KEM-768 (X-Wing) | 3 | ML-DSA-87 |
| 4 | X25519 + ML-KEM-1024 (X-Wing construction, own label) | 4 | SLH-DSA-SHA2-128s |

Any other byte is refused when decoded. The hybrid combiner is specified in
`CRYPTO_REVIEW_HANDOFF.md`. Every suite is post-quantum; both sides require a hybrid
suite (3 or 4) unless the operator explicitly opts out (`allow_non_hybrid`).

## 2. Composite encodings

```text
sigalg(a)          = u8(a)
signature(s)       = sigalg(s.alg) ‖ bytes(s.bytes)
verifying_key(k)   = sigalg(k.alg) ‖ bytes(k.bytes)
kem_pk(p)          = u8(p.suite) ‖ bytes(p.bytes)
ciphertext(c)      = u8(c.suite) ‖ bytes(c.bytes)
posture(p)         = u8(p.level) ‖ set(str, p.compartments)
identity(i)        = str(i.service_id) ‖ set(str, i.roles) ‖ sigalg(i.sig_alg) ‖ verifying_key(i.key)
capabilities(c)    = list(u8, c.kem_suites) ‖ list(u8, c.sig_algs)        -- each list ≤ 16 entries
cert2(c)           = identity(c.identity) ‖ u64(serial) ‖ u64(not_before) ‖ u64(not_after)
                     ‖ posture(clearance) ‖ sigalg(c.ca_sig_alg) ‖ signature(c.ca_signature)
cert3(c)           = cert2(c) ‖ set(str, c.purposes)
```

A certificate is version 3 if it binds purposes (the set may be empty) and version 2 if
it binds none. Which encoding follows is always said by the enclosing frame (message tag,
presence byte or file magic), never inferred from the remaining length.

Levels: 0 UNCLASSIFIED, 1 CONFIDENTIAL, 2 SECRET, 3 TOP SECRET (other values are
accepted on the wire and compared numerically).

A decoder reads exactly one value and refuses trailing bytes, truncation, an unknown
identifier, a count that the remaining frame cannot hold (each item at least its minimum
size), or a non-canonical set. Hence every encoding above is injective and has the
decoder as its left inverse.

## 3. Framing and connection modes

Every flight is a frame `u32(len) ‖ body`. A handshake or resumption frame is refused if
`len > 65 536` before any body byte is read; a record frame if `len > 1 048 576`. The
connecting side writes one mode byte first: `0x01` full handshake, `0x02` resumption.

## 4. Handshake messages

```text
ClientHello        = 0x01 ‖ u8(version) ‖ nonce_c[32] ‖ capabilities ‖ str(purpose) ‖ posture
ServerHello_signed = tag_sh ‖ nonce_s[32] ‖ u8(suite) ‖ kem_pk ‖ certX ‖ sigalg(sig_alg_r)
ServerHello        = ServerHello_signed ‖ signature(sig_r)
CKE_signed         = 0x03 ‖ ciphertext ‖ presence ‖ [certX] ‖ sigalg(sig_alg_i)
ClientKeyExchange  = CKE_signed ‖ signature(sig_i) ‖ finished_i[32]
Finished           = 0x04 ‖ finished_r[32]
```

`tag_sh` is `0x02` with `cert2` or `0x05` with `cert3`. `presence` is `0x00` (no
certificate, refused by the responder), `0x01` with `cert2`, `0x02` with `cert3`.
`version` is 3. The posture in a `ClientHello` is what the client *requests*; it is
never authorised above its certificate (section 7).

`capabilities.sig_algs` is advertised but not negotiated: each side signs with its
certificate's algorithm. `suite` is chosen by the responder: the first suite in its own
preference order that the client also offered (and, by default, is hybrid).

## 5. Transcript

```text
item(label, body) = bytes(label) ‖ bytes(body)
T₀  = item("midgard-pqmtls-transcript-v3", "")
T₁  = T₀ ‖ item("client-hello",        ClientHello)
T₂  = T₁ ‖ item("server-hello",        ServerHello_signed)
T₃  = T₂ ‖ item("server-signature",    signature(sig_r))
T₄  = T₃ ‖ item("client-key-exchange", CKE_signed)
T₅  = T₄ ‖ item("client-signature",    signature(sig_i))
T₆  = T₅ ‖ item("client-finished",     finished_i)
```

Each side builds the bodies by re-encoding the values it holds (what it sent or what it
decoded); because the decoders refuse non-canonical input, these equal the bytes on the
wire. `item` is a prefix code and each body is an injective encoding, so `Tₖ` determines
every value absorbed into it (proved informally here; checked by the property tests in
`crypto/pq-mtls/src/transcript.rs`, section 13).

Changes from version 2: version 2 folded the client hello with `0xff` list terminators
and length-prefixed compartments without a count, absorbed the KEM key and ciphertext
without their lengths or suite bytes, and never absorbed the signatures or their
algorithm fields. None of that is left.

## 6. Key schedule and signatures

```text
sig_r       = Sign(sk_R, "midgard-pqmtls-v3 server-auth" ‖ H(T₂))
sig_i       = Sign(sk_I, "midgard-pqmtls-v3 client-auth" ‖ H(T₄))
(ct, ss)    = Encaps(kem_pk)                          -- initiator; responder: ss = Decaps(kem_sk, ct)
td_auth     = H(T₅)
traffic     = HKDF(td_auth, ss, "midgard-pqmtls-traffic-v3")
k_cfin      = HKDF(td_auth, ss, "midgard-pqmtls-client-finished-v3")
k_sfin      = HKDF(td_auth, ss, "midgard-pqmtls-server-finished-v3")
finished_i  = MAC(k_cfin, td_auth)
finished_r  = MAC(k_sfin, H(T₆))
```

The responder's KEM key pair is ephemeral (one per handshake). The finished keys are
separate from the traffic secret. `sig_alg_r` must equal the server certificate's
algorithm and `sig_r.alg`; likewise for the client. Both signatures and both algorithm
fields are inside `td_auth`, so the key confirmation covers them.

## 7. State machines

Initiator `I` is configured with its certificate and signing key, a trust anchor, the
**expected peer service id**, a purpose, a requested posture and whether hybrid is
required. Responder `R` with its certificate and key, the anchor, a policy decision
point (PDP) and the channel resource.

```text
I: START
   send ClientHello(version 3, fresh nonce_c, offered suites, purpose, posture); absorb T₁
I: WAIT_SH  — on ServerHello:
   1. verify_cert(server cert, anchor, now)          else PeerCertUntrusted/Expired/Revoked
   2. cert.service_id == expected peer               else PeerIdentityMismatch   (nothing sent)
   3. sig_alg_r == cert alg == sig_r.alg             else PeerSignatureInvalid
   4. absorb T₂; Verify(sig_r)                       else PeerSignatureInvalid
   5. absorb T₃; suite ∈ own offer, PQ, hybrid if required   else HybridRequired/DowngradeDetected
   6. (ct, ss) = Encaps; absorb T₄; sig_i; absorb T₅; derive; finished_i; absorb T₆
   send ClientKeyExchange
I: WAIT_FIN — on Finished: finished_r == MAC(k_sfin, H(T₆)) (constant time)
   else KeyConfirmationFailed; → ESTABLISHED(traffic)

R: WAIT_CH  — on ClientHello:
   1. version == 3                                   else UnsupportedVersion(v)
   2. absorb T₁; choose suite                        else HybridRequired/Negotiation
   3. ephemeral KEM key pair; nonce_s; absorb T₂; sig_r; absorb T₃
   send ServerHello
R: WAIT_CKE — on ClientKeyExchange:
   1. a certificate is present                       else MissingPeerCredential
   2. verify_cert(client cert, anchor, now)          else PeerCert*
   3. sig_alg_i == cert alg == sig_i.alg             else PeerSignatureInvalid
   4. absorb T₄; Verify(sig_i); absorb T₅            else PeerSignatureInvalid
   5. ss = Decaps; derive; finished_i correct (constant time)   else KeyConfirmationFailed
   6. absorb T₆; clearance = min(cert clearance, requested posture);
      authorise (below)                              else Authz(Denied/PurposeNotCertified)
   send Finished; → ESTABLISHED(traffic, authorisation)
```

Any decode error, unexpected message or failed check aborts the connection with no
further message. There is no alert protocol and no renegotiation.

`verify_cert`: `ca_sig_alg == anchor alg`; the CA signature verifies over the
certificate body (section 10); `not_before ≤ now < not_after`; the fingerprint
`H(verifying key bytes)` is not in the installed revocation list.

Authorisation (responder only): the effective clearance is the lower level and the
intersection of compartments of the certificate's clearance and the requested posture.
If the certificate binds purposes, the declared purpose must be one of them
(`PurposeNotCertified` otherwise). The PDP is asked whether a subject with the
certificate's service id and roles, the effective clearance and that purpose may perform
`OpenChannel` on the channel resource.

## 8. Version negotiation and downgrade

The client offers exactly one version; the responder accepts exactly version 3 and
refuses every other with `UnsupportedVersion`, before it sends anything. There is no
fallback: an enclosure upgrades every service together (`docs/ops/UPGRADING.md`), so no
mixed-version window exists and version 2 is not accepted. The version byte is in `T₁`,
which the server signs and both finished MACs cover, so a version 3 pair can only ever
establish a version 3 session (tests: `crypto/pq-mtls/tests/protocol_v3.rs`).

## 9. Record layer

```text
k_c2s = HKDF("client-to-server", traffic, "midgard-pqmtls-record-v2")
k_s2c = HKDF("server-to-client", traffic, "midgard-pqmtls-record-v2")
record = AEAD.Seal(k_dir, nonce = 0x00000000 ‖ u64be(seq), aad, type ‖ data)
```

The nonce is built inside `pqc-agility` by its deterministic GCM construction
(`Aes256GcmCounter`, SP 800-38D §8.2.1): the record layer passes the `seq` it expects and
the module refuses one it has already used, one it would skip to, or one at the rekey
bound, so a nonce cannot repeat under a key even if the layer's own count went wrong
(AMN-FMV-008). The bytes on the wire are unchanged.

`type` is `0x00` data or `0x01` end of stream (with no data; nothing may follow it). Each
direction keeps `seq`, `bytes` and `epoch`. After each record `seq += 1`,
`bytes += len(data)`; when `seq ≥ 2²⁴` or `bytes ≥ 2³⁴` the direction rekeys:
`epoch += 1`, `k_dir = HKDF(u64be(epoch), k_dir, "midgard-pqmtls-rekey-v2")`,
`seq = bytes = 0`. A record that fails to open does not advance the stream; the
connection ends. A stream that ends without the end-of-stream record is reported as
truncated. The AAD is chosen by the application (the gateway uses fixed labels; the
first record after a full handshake carries a session ticket under AAD
`"midgard-pqmtls-new-ticket-v2"`).

## 10. Certificates and revocation

```text
cert_body = "midgard-pqmtls-cert-v2" ‖ identity ‖ u64(serial) ‖ u64(not_before) ‖ u64(not_after)
            ‖ u8(level) ‖ set(str, compartments)                           -- no purposes
cert_body = "midgard-pqmtls-cert-v3" ‖ … same … ‖ set(str, purposes)       -- purposes bound
ca_signature = Sign(sk_CA, cert_body)
```

Files: `"MGCERT2" ‖ cert2`, `"MGCERT3" ‖ cert3`, anchor `"MGANCHOR2" ‖ sigalg ‖
verifying_key`. A file whose key algorithm differs from the declared one is refused.

Revocation list: `crl_body = "midgard-pqmtls-crl-v1" ‖ u64(version) ‖ u64(issued_at) ‖
u32(n) ‖ fp₁ ‖ … ‖ fpₙ` (sorted 32-byte fingerprints), signed by the CA; file
`"MGCRL1" ‖ u64 ‖ u64 ‖ u32 ‖ fps ‖ sigalg ‖ signature`. An anchor installs a list
only if it verifies under the CA key and its version is not lower than the installed one
(an equal version must not drop entries). Installed revocations never shrink. Every
handshake and every resumption checks the live state.

## 11. Resumption

After a full handshake the responder may issue a ticket; the initiator keeps it with the
resumption master secret.

```text
rms     = HKDF("midgard-pqmtls-resumption-master-v2", traffic, "resumption-master")
body    = bytes(cert file of the client) ‖ posture(authorised clearance) ‖ str(purpose)
          ‖ u8(suite) ‖ u64(issued_at) ‖ u64(ttl) ‖ rms[32]
ticket  = key_id ‖ nonce[12] ‖ AEAD.Seal(K_ticket[key_id], nonce, "midgard-pqmtls-ticket-v3" ‖ key_id, body)
ttl     = min(requested ttl, cert.not_after − now)
```

The ticket travels inside the record layer (section 9), never in clear.

```text
ResumeHello_prefix = bytes(ticket) ‖ nonce_c[32] ‖ u8(suite) ‖ bytes(pk_e)     -- fresh ephemeral KEM key
binder             = MAC(HKDF("midgard-pqmtls-resume-binder-v3", rms, "binder-key"),
                         "resume-binder" ‖ ResumeHello_prefix)
ResumeHello        = ResumeHello_prefix ‖ binder
ResumeAccept_prefix= nonce_s[32] ‖ u8(suite) ‖ bytes(ct)                         -- Encaps(pk_e)
traffic'           = HKDF(H(ResumeHello ‖ ResumeAccept_prefix), rms ‖ ss, "midgard-pqmtls-resume-traffic-v3")
ResumeAccept       = ResumeAccept_prefix ‖ MAC(traffic', "resume-server-finished")
```

Initiator: before sending, refuse if the server's certificate fingerprint is now revoked
or its `not_after` has passed; after receiving, refuse a ciphertext in another suite and
a finished MAC that does not match. Responder, in this order: the ticket opens under the
key it names; `now ≤ issued_at + ttl`; the binder (constant time) — a failed binder never
consumes the ticket; the KEM share is in the ticket's suite; the single-use replay guard;
the client certificate re-verified (signature, validity, revocation); re-authorisation as
in section 7 with the ticket's clearance and purpose. Then it encapsulates, replies and
establishes the session. The resumed session has its own `rms'` derived from `traffic'`.

Both resumption messages are self-delimiting, so `ResumeHello ‖ ResumeAccept_prefix`
determines both.

## 12. Security goals for the model

Adversary: Dolev-Yao on the network; may compromise long-term signing keys, ticket keys
and session state of other sessions; may obtain the CA's revocation of a key; cannot
break the primitives. Properties to prove (each for full handshake and resumption):

1. **Mutual authentication / injective agreement.** If `I` completes with `R` (service
   id `s`) on transcript `T₆`, then `R`, holding the certificate for `s`, ran the
   responder with the same `T₆`, and vice versa — unless the peer's signing key (full
   handshake) or the ticket key or the original session (resumption) was compromised.
2. **Secrecy of `traffic`** (and record keys), including after later compromise of both
   long-term signing keys (forward secrecy from the ephemeral KEM), and for resumption
   after later compromise of the ticket key or `rms` (fresh KEM in every resumption).
3. **Key separation.** `traffic`, `k_cfin`, `k_sfin`, `rms` and the channel binding are
   independent.
4. **Downgrade resistance.** Two version 3 peers never complete on another version, a
   suite outside both offers, or a non-hybrid suite when either requires hybrid.
5. **Peer binding.** `I` never sends a `ClientKeyExchange` to a responder whose
   certificate names a service other than the expected one.
6. **Revocation and expiry.** No session (full or resumed) completes with a certificate
   revoked or expired at the time of the check.
7. **Authorisation integrity.** The responder's authorisation (clearance, purpose)
   never exceeds the client certificate's grant; a resumed session's never exceeds the
   original's.
8. **Ticket single use.** With a working replay guard, a ticket resumes at most once, and
   an unauthenticated `ResumeHello` cannot consume it.
9. **Record layer.** Records are delivered in order, unmodified, without replay, and a
   truncation is detected.

## 13. Test vectors and property tests

- `crypto/pq-mtls/tests/vectors/wire_v3.txt`: the four messages and both certificate
  file versions over fixed inputs.
- `crypto/pq-mtls/tests/vectors/schedule_v3.txt`: the two signed inputs, `td_auth`,
  `traffic`, both finished keys and MACs, `H(T₆)`, for fixed messages and
  `ss = 0x99³²`.
- `crypto/pq-mtls/tests/vectors/record_v2.txt`: records in both directions and the end
  of stream under `traffic = 0x42³²`, and the channel binding.
- Produced by `crypto/pq-mtls/src/vectors.rs`, which fails on any change. While this
  version was written, the schedule and record vectors were recomputed from this
  document alone with Python (`hashlib`, `hmac`, pyca/cryptography HKDF and AES-GCM)
  and matched.
- Injectivity: `crypto/pq-mtls/src/transcript.rs` tests — decoder left inverse on 5 000
  generated handshakes, a 20 000-handshake collision search over tiny alphabets, and
  exhaustive enumeration of 4 704 client hellos and 432 certificate variations, all with
  a fixed-seed generator.
- Downgrade, algorithm binding, canonical sets: `crypto/pq-mtls/tests/protocol_v3.rs`.

## 14. Known limitations and version 4 items

1. **No identity hiding.** Certificates, service ids, roles, clearance, the declared
   purpose and the requested posture travel in clear: an observer learns who talks to
   whom, for what, at what clearance. Encrypting them was considered for version 3 and
   left out: the client's purpose and posture are in the first flight, before any shared
   key exists, and the server's certificate precedes the client's KEM output. Hiding them
   needs a client key share in the `ClientHello` (as TLS 1.3 does) and a handshake-traffic
   key, a larger change to the message flow. Recorded for version 4.
2. **SHA-256 throughout** the transcript and key schedule (128-bit collision strength)
   with ML-DSA-87 and ML-KEM-1024 available at category 5. See AMN-CRY-042.
3. **`sig_algs` capability** is advertised but unused.
4. **Labels.** The record layer, rekey, resumption-master and new-ticket labels keep
   their version 2 names; they were not changed by version 3 and are versioned by the
   handshake that feeds them.
5. **No alerts.** A failure closes the connection; the peer learns nothing about why,
   which is deliberate, but also has no explicit signal.
6. **Single responder ephemeral key, no client key share in the full handshake.** Forward
   secrecy rests on the responder's ephemeral KEM key alone.
