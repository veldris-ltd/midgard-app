# Operational Runbooks

| Document control | |
|---|---|
| Owner (role) | Engineering lead |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | 12 months after approval, and whenever a control a runbook relies on changes status in the claims ledger |

Concrete, in-enclosure procedures for the recurring operational tasks. Each is safe to
follow under pressure; each ends with a **verification** step. Signals come from the
local telemetry stack (RT-33).

Some runbooks were written for controls that exist so far only as tested libraries
that no running service uses. Each such step is marked **Not yet available in a
deployment**, names the claims ledger row ([CLAIMS.md](../compliance/CLAIMS.md)) that
grades it, and gives the **interim procedure** to follow instead. [AMN-SOC-006]

Index:
- [RB-1: Diagnose a service that is not ready](#rb-1-service-not-ready)
- [RB-2: Availability / first-token SLO breach](#rb-2-slo-breach)
- [RB-3: Node/disk loss → restore](#rb-3-node-loss)
- [RB-4: Rotate the KMS trust root](#rb-4-rotate-trust-root) (hardware root not yet available; interim procedure)
- [RB-5: Break-glass emergency access](#rb-5-break-glass) (not yet available in a deployment; interim procedure)
- [RB-6: Apply a high-risk config change](#rb-6-high-risk-config) (not yet available in a deployment; interim procedure)
- [RB-7: Verify the audit chain](#rb-7-verify-audit)
- [RB-8: Disengage Mimir inference](#rb-8-disengage-mimir-inference)
- [RB-9: Rotate or withdraw the model trust anchor](#rb-9-rotate-or-withdraw-the-model-trust-anchor)
- [RB-10: Heimdall feed observations refused as stale or replayed](#rb-10-heimdall-feed-observations-refused-as-stale-or-replayed)
- [RB-11: A service could not lock process memory](#rb-11-memory-lock)

Release engineering (not an in-enclosure operational task):
- [Execute the GA gate — readiness §4 A–C](RUNBOOK_ga_gate.md)

---

## RB-1: Service not ready
**Trigger:** `GET /api/v1/ready` returns 503, or an orchestrator marks a service down.
1. Read the readiness JSON — each dependency reports `healthy` + `detail`; find the
   unhealthy one(s).
2. Check that dependency: KMS trust root reachable? sealed store opened cleanly on boot
   (no fail-closed on a tampered record)? upstream PQ-mTLS peer authenticated?
3. Remediate the specific dependency (restart it, recover its store per RB-3, restore
   its trust root per RB-4).
4. **Verify:** `/api/v1/ready` returns 200 with every dependency `healthy`; availability
   SLO in `/metrics` stops breaching.

## RB-2: SLO breach
**Trigger:** `slo_breaching{slo="..."} 1` in `/metrics`.
1. Identify which SLO — `gateway_availability` (5xx ratio) or a latency SLO (e.g. Mimir
   `first_token`).
2. Availability: correlate `http_requests_total{status=~"5.."}` and logs by `trace_id`
   to find the failing route/dependency; apply RB-1 for the root dependency.
3. Latency: inspect the histogram tail (`*_latency_ms_bucket`); if first-token, check
   the model-server backend (GPU sidecar reachable, queue depth).
4. **Verify:** the attainment ratio recovers above objective and `slo_breaching` returns
   to 0 in the next scrape.

## RB-3: Node loss
Follow the tested restore runbook in [DR_PLAN.md](DR_PLAN.md#restore-runbook-simulated-node-loss--service).
The automated drill (`admin/config/tests/dr_drill.rs`) is the reference for one store:
it asserts that every commit up to the snapshot is recovered and that a tampered backup
is rejected. It does not time a deployed stack; record a real restore with the
[restore test record](templates/RESTORE_TEST_RECORD.md).

## RB-4: Rotate the trust root
**Trigger:** scheduled rotation, or suspected root exposure.

**Not yet available in a deployment:** a hardware trust root (HSM or TPM) with
attestation, and root rotation through `RotatingKms`, are implemented and tested
against a software stand-in only; no service uses them (claims ledger
`hardware-key-custody`: reference). The steps that need them are kept for when they
are wired:

1. Provision the new root on the HSM/TPM; verify its **attestation** (RT-28).
2. `RotatingKms::rotate_to(new_root)` — new data seals to the new root; **old journals
   are NOT rewritten** and still unseal with the retained old root.
3. Optionally re-seal hot stores under the new root on their next compaction.
4. Retire the old root only once all data under it is re-sealed or expired
   (`RotatingKms::retire` refuses to drop the current root).
5. **Verify:** seal/unseal round-trips on the new root; old blobs still open; audit the
   rotation.

**Interim procedure (software custody, available today):**

1. For a keystore whose root seals nothing but its own key (a mesh service's identity
   keystore, a passkey, the release, admission and model-signing keystores): stop what
   uses it, back up the file, and run
   `mg-admin keystore rotate-root --keystore FILE [--state-dir STATE]`. It gives the
   keystore a new custody root and keeps its signing and verifying keys, so anchors and
   certificates stay valid; it checks the new file unseals the same key before
   replacing the old one. With `--state-dir` the rotation is recorded in that
   enclosure's audit ledger. [VLD-ANB-MIDGARD-0007]
2. The enclosure's own trust root (a state directory's `keys/*.keystore`) and a
   service's `<service>.audit.keystore` seal the stores and ledgers, and
   `rotate-root` refuses them. Where one of those may be exposed there is no in-place
   rotation yet: re-initialise the enclosure, as [UPGRADING.md](UPGRADING.md)
   describes, and treat the event as a Sev-1 incident.
3. **Verify:** `mg-admin keystore verify --keystore FILE` reports `unlocks: yes`; the
   service starts and `/api/v1/ready` is healthy.

## RB-5: Break-glass
**Trigger:** an operator needs emergency elevation an incident requires.

**Not yet available in a deployment:** the break-glass controller (RT-32) and its
alert path are a tested library; the admin console that would drive it runs on
fixture data (claims ledger `break-glass`: reference). Steps 1 to 4 below describe it
for when it is served. **Interim procedure:** follow "Emergency access" in
[INCIDENT_RESPONSE.md](INCIDENT_RESPONSE.md), part B: host or cluster administrator
access by a named operator, with a second person present, recorded in the incident
record with start and end times, credentials rotated afterwards, reviewed by the
security officer within one working day.

1. Open a grant through the break-glass controller (RT-32): justification + a distinct
   approver + a non-zero time-box. This **issues a scoped, time-boxed capability** and
   raises a **real-time security-officer alert**.
2. Use the elevation; it **auto-expires** at the time-box — do not rely on manual
   revoke.
3. After expiry, complete the **mandatory post-hoc review** (the grant stays outstanding
   until reviewed).
4. **Verify:** the grant, expiry, and review are all in the audit chain (RB-7).

## RB-6: High-risk config change
**Trigger:** a config change classified risk ≥ 4.

**Not yet available in a deployment:** the guarded-action orchestrator (RT-31) and the
signed configuration store with its reconciler are tested libraries that no running
service uses (claims ledger `admin-guarded-actions` and `config-reconciliation`:
reference). Steps 1 to 4 below describe them for when they are served. **Interim
procedure:** make the change as a reviewed change to the deployment's configuration
(the compose files and `.env`, or the Helm values, kept under version control): a
second operator reviews and approves it before it is applied, the file hashes before
and after are recorded, and the service is restarted and checked with RB-1. A change
of principals' roles goes through dual-control enrolment, which is available
(`dual-control-enrolment`: operable).

1. Submit through the guarded-action orchestrator (RT-31): it authenticates, **simulates**
   the change (real PDP dry-run), and parks it for approval.
2. A **distinct, qualified approver** approves → a **single-use, time-boxed commit token**
   is issued.
3. Commit with the token → the change lands in the signed config history and is audited
   as one linked transaction (request → approve → commit).
4. **Verify:** `head()` reflects the change; the linked audit entries verify (RB-7). A
   single-author attempt is refused by construction.

## RB-7: Verify the audit chain
**Trigger:** integrity check, post-mortem, or scheduled attestation.

There is no stand-alone verification command yet: `audit_writer::verify_chain` is a
library function. Every service re-verifies its ledger's signed chain and checkpoint
when it starts, and refuses to start if it does not verify.

1. Copy the ledger and its `.checkpoint` (to preserve them), then restart the service
   that owns the ledger; a clean start means the chain and checkpoint re-verified, and
   the log line `the audit ledger does not re-verify` means they did not.
2. A break means either tampering or a truncated/spliced ledger — treat as **Sev-1**
   (integrity compromise); do not continue serving from a store whose chain fails.
3. **Verify:** the chain re-verifies end-to-end; record the attestation result.

## RB-8: Disengage Mimir inference
**Trigger:** a model's approval is withdrawn (licence, CVE, evaluation regression), or
inference must stop now, for an incident or on command. [VLD-ANB-MIDGARD-0057]

mimir-server re-reads two files in its state directory (`--state-dir`, `/state` in
compose and Helm) every `--reload-interval` seconds (default 60). Writing there needs
host or volume access, which is the authority this switch requires; there is no network
endpoint for it.

1. To stop all inference, create the stop file: `touch /state/STOP` (for example
   `docker compose exec mimir-server touch /state/STOP`, or
   `kubectl exec <mimir-server pod> -- touch /state/STOP`). Calls are refused
   `SERVING_STOPPED`.
2. To withdraw one model, sign its manifest id (the `model` field of the `serving` log
   line) into the revocation list with the model-signing keystore, in staging:
   `mg-model revoke --keystore model-signing.keystore --list revoked.list --add <id>`,
   then copy `revoked.list` to `/state/revoked.list` (or the `--revocation-file`
   path). Calls are refused `MODEL_REVOKED`. The list is signed and carries an issue
   number that only rises: an unsigned list (including the plain list of an earlier
   build), one signed by another key, an older issue than one already accepted, and a
   missing list once one has been accepted (remembered across restarts in
   `/state/revocations.seen`) all stop serving: they fail closed. (AMN-CRY-030)
3. Within one interval the log says `serving stopped` with the `reason` and `detail`,
   then `drained` once the completions already admitted have returned (at most
   `--infer-timeout` later; `drain timed out` if they have not).
4. To resume, delete `/state/STOP`, or sign the next issue without the id
   (`mg-model revoke ... --remove <id>`, only once the model is approved again) and copy
   it in. Within one interval the log says `serving resumed`.
5. **Verify:** while stopped, `GET /readyz` on the health port returns 503 with
   `model-verified` failing, so an orchestrator stops routing; `mimir-probe` is refused
   `SERVING_STOPPED` or `MODEL_REVOKED`; `/metrics` counts
   `inference_refused_total{reason="serving_stopped"}` or `{reason="model_revoked"}`.
   The ledger holds each refused call as its decision entry followed by an
   `Infer:SERVING_STOPPED` or `Infer:MODEL_REVOKED` entry; verify it per RB-7. After
   resuming, `/readyz` returns 200 and a probe is served.

## RB-9: Rotate or withdraw the model trust anchor
**Trigger:** the model-signing key is rotated, or suspected of exposure.
[VLD-ANB-MIDGARD-0057]
1. Re-sign the approved model manifests with the new key (`mg-model sign`) and stage
   them beside the weights.
2. Replace the model trust anchor mimir-server reads (`--model-trust`, the pinned
   `deploy/trust/model-signing.pub`, carried read-only in the image at
   `/etc/midgard/trust/model-signing.pub`; in Helm the `model-signing.pub` key of the
   `trustConfigMap`) with the new public key from `mg-model keygen`, committed
   through a signed, reviewed change. [VLD-ANB-MIDGARD-0028]
3. A running service re-checks its manifest against the trust file every reload
   interval: a manifest the new key does not verify stops serving, refused
   `MODEL_REVOKED`, with `the manifest signature does not verify` in the
   `serving stopped` log line. Restart the service on the re-signed manifest; to
   withdraw a key with no replacement, replacing the trust file is enough to stop
   serving everywhere it is mounted.
4. **Verify:** the restarted service logs `serving` with the expected `model` and
   `model_version`, `/readyz` returns 200 and `mimir-probe` is served.

## RB-10: Heimdall feed observations refused as stale or replayed
**Trigger:** a feed source reports `denied` from `heimdall-feed`, or the feed ledger
shows `Ingest refused` rows with reason `observed-at-out-of-window`, `replay` or
`sequence-unset`. [VLD-ANB-MIDGARD-0041]
1. Read the refusal's message and reason. The feed gateway's checks are, in order:
   - **SequenceUnset** (reason `sequence-unset`): the source sent sequence 0. It was
     built against observation format version 1 or does not number its observations;
     upgrade it (version 1 observations are refused at decode as malformed).
   - **SequenceNotMonotonic** (reason `replay`, message "is not after the last
     admitted sequence"): either a replay of an observation already admitted, or a
     feed that restarted its sequence counter. A restarted feed must continue its
     sequence above the last one it sent (`heimdall-source` numbers by the clock in
     nanoseconds, so this means its clock stepped back), or be re-registered under a
     new feed identity. The service keeps each feed's last sequence in
     `feed-sequences.sealed` in its state directory, so restarting `heimdall-feed`
     does not clear it; removing that file while the service is stopped resets every
     feed, and reopens replay of anything still inside the freshness window.
   - **Stale** (reason `observed-at-out-of-window`): the feed's clock and the
     server's differ by more than `--max-observation-skew` (ahead) or the observation
     is older than `--max-observation-age`. Check both clocks; widen the age only for
     a deliberate backfill (as `mg-install`'s sample replay does), then restore it.
   - **Replayed** (reason `replay`, message "already been received"): the same
     observation id arrived again under a new sequence. The gateway remembers the last
     4,096 ids per feed in memory; the window restarts empty after a gateway restart,
     when the persisted sequence alone refuses earlier observations.
2. A run of `replay` refusals from one feed that is not explained by a restart or a
   clock change is a possible capture-and-replay attempt: treat it as a security
   event, preserve the ledger and check who holds that feed's certificate.
3. **Verify:** the source's next observation is `accepted`, and the ledger shows no
   further refusals for it.

## RB-11: A service could not lock process memory
**Trigger:** a service logs `could not lock process memory (...)` at start, naming
`RLIMIT_MEMLOCK` and `CAP_IPC_LOCK`. [VLD-ANB-MIDGARD-0036]
1. The service is running, but key material is kept out of swap only per secret, not
   for the whole process. Every mesh service calls `mlockall(MCL_CURRENT | MCL_FUTURE)`
   at start, and only when `RLIMIT_MEMLOCK` is unlimited: with a finite limit, every
   allocation past it would fail.
2. Set the memory-lock limit to unlimited for the service: `ulimit -l unlimited` in
   its start script, `LimitMEMLOCK=infinity` in a systemd unit, `ulimits: memlock:
   -1` in Compose, or the container runtime's equivalent on Kubernetes. Granting
   `CAP_IPC_LOCK` alone is not enough while the limit stays finite.
3. A locked process cannot be swapped, so its resident memory counts in full against
   the container memory limit; size `defaultResources` in
   `deploy/helm/midgard/values.yaml` for that. If a host cannot absorb it, set
   `MIDGARD_NO_MLOCKALL=1` for the service (it logs that it is running without the
   process lock) and record the decision.
4. **Verify:** restart the service; it no longer logs the line, and
   `grep -E "VmLck|VmRSS" /proc/<pid>/status` shows locked memory close to its resident size.
