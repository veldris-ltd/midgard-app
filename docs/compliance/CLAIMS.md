# Claims ledger

Generated from [`claims.toml`](claims.toml) by `bash tools/ci/claims.sh --render`. Do not
edit this file; edit the data and render again. `bash tools/ci/claims.sh --check` fails
if the two differ, or if a row cites a file, line or test that does not exist.

One row per capability this repository states about Midgard. A row gives the claim, its
status, and what supports it. It is the only place a capability's status is decided:
the README, the release notes and the launch material say what their row says.

## Status vocabulary

| Status | Meaning | How it may be worded |
|---|---|---|
| `production` | Operable, and assured on the hardware and at the scale it is claimed for. | Present tense. |
| `operable` | Runs in a service this repository builds, and a test drives that running service. | Present tense: "built", "delivers", "supports". |
| `reference` | Implemented and tested as a library. No running service uses it yet. | "Implemented and tested as a library (test); not yet in a running service." |
| `spec` | Specified. Not implemented, or implemented only as a scaffold. | "Specified in (document); not implemented." |
| `external` | Exists outside this repository, which makes no checkable claim about it. | Named as separate. Never counted among Midgard's capabilities or figures. |

A service test is a step of a script that drives the running services
(`deploy/compose/smoke.sh`, `deploy/kind/smoke.sh`) or a test that starts a service and
talks to it over its own listener.

## Summary

| Status | Rows |
|---|---|
| `production` | 0 |
| `operable` | 33 |
| `reference` | 15 |
| `spec` | 5 |
| `external` | 1 |
| **Total** | **54** |

No document is listed as wording a capability above its status.

## Core: cryptography and transport

### `pq-crypto-core` (operable)

ML-KEM, ML-DSA and SLH-DSA (FIPS 203, 204, 205) with X25519, behind one algorithm-agility layer. The FIPS backend passes the ACVP known-answer tests held in the repository, and the test backend cannot be compiled together with it or into a release build.

**Limit.** The module has no FIPS 140-3 certificate; that is an external laboratory activity and a GA blocker.

- Source:
  - [`crypto/pqc-agility/src/backend/mod.rs:14`](../../crypto/pqc-agility/src/backend/mod.rs)
  - [`crypto/pqc-agility/src/hybrid.rs:1`](../../crypto/pqc-agility/src/hybrid.rs)
  - [`docs/security/CRYPTO_REVIEW_HANDOFF.md`](../../docs/security/CRYPTO_REVIEW_HANDOFF.md)
  - [`crypto/pqc-agility/src/backend/mod.rs:16`](../../crypto/pqc-agility/src/backend/mod.rs)
  - [`crypto/pqc-agility/src/backend/mod.rs:28`](../../crypto/pqc-agility/src/backend/mod.rs)
  - [`crypto/pqc-agility/build.rs:19`](../../crypto/pqc-agility/build.rs)
  - [`justfile:150`](../../justfile)
- Tests:
  - [`crypto/pqc-agility/tests/fips_backend.rs::kem_roundtrip_every_suite`](../../crypto/pqc-agility/tests/fips_backend.rs)
  - [`crypto/pqc-agility/tests/hash_kat.rs::kat_hmac_sha256_rfc4231`](../../crypto/pqc-agility/tests/hash_kat.rs)
  - [`crypto/pqc-agility/tests/hash_kat.rs::kat_hkdf_sha256_rfc5869`](../../crypto/pqc-agility/tests/hash_kat.rs)
  - [`crypto/pqc-agility/tests/hybrid_kat.rs::combiner_pinned_vector`](../../crypto/pqc-agility/tests/hybrid_kat.rs)
  - [`crypto/pqc-agility/tests/fips_backend.rs::hybrid_refuses_an_all_zero_x25519_result`](../../crypto/pqc-agility/tests/fips_backend.rs)
  - [`crypto/pqc-agility/tests/backend_guard.rs::release_guard_is_keyed_on_the_build_script_cfg`](../../crypto/pqc-agility/tests/backend_guard.rs)
  - [`crypto/pqc-agility/tests/backend_guard.rs::build_script_registers_and_emits_the_release_cfg`](../../crypto/pqc-agility/tests/backend_guard.rs)
- Service tests:
  - [`deploy/compose/smoke.sh:19`](../../deploy/compose/smoke.sh)
- Stated at:
  - [`README.md:18`](../../README.md)
  - [`docs/compliance/GA_READINESS.md:64`](../../docs/compliance/GA_READINESS.md)
  - [`docs/launch/pipeline/build-deck.js:474`](../../docs/launch/pipeline/build-deck.js)

### `pq-mtls` (operable)

Services talk to each other over PQ-mTLS: a mutually authenticated handshake with hybrid X25519 and ML-KEM-768 key agreement, certified workload identities whose clearance and permitted purposes are attributes the issuer signs, session resumption that runs a fresh ML-KEM exchange and re-verifies the client certificate against the live revocation list on every resumption, and per-identity rate limiting and per-connection quotas, enabled by default in every mesh service.

- Criteria: RC-40.2
- Source:
  - [`crypto/pq-mtls/src/lib.rs:18`](../../crypto/pq-mtls/src/lib.rs)
  - [`services/runtime/src/serve.rs:345`](../../services/runtime/src/serve.rs)
  - [`crypto/pq-mtls/src/wire.rs:95`](../../crypto/pq-mtls/src/wire.rs)
- Tests:
  - [`crypto/pq-mtls/tests/real_fips_handshake.rs::real_handshake_negotiates_hybrid_and_agrees`](../../crypto/pq-mtls/tests/real_fips_handshake.rs)
  - [`crypto/pq-mtls/tests/tcp_transport.rs::tcp_handshake_denies_unauthorized`](../../crypto/pq-mtls/tests/tcp_transport.rs)
  - [`services/gateway/tests/session.rs::a_second_connection_resumes_and_the_ticket_is_single_use`](../../services/gateway/tests/session.rs)
  - [`services/runtime/tests/security_listener.rs::apply_mesh_limits_enforces_the_rate_limit`](../../services/runtime/tests/security_listener.rs)
  - [`services/runtime/tests/security_listener.rs::the_mesh_cap_refuses_the_extra_connection_and_counts_it`](../../services/runtime/tests/security_listener.rs)
  - [`services/runtime/tests/security_listener.rs::an_unauthenticated_idle_mesh_connection_is_closed_at_the_timeout`](../../services/runtime/tests/security_listener.rs)
  - [`crypto/pq-mtls/tests/security_decode.rs::a_client_hello_with_a_hostile_suite_count_is_refused`](../../crypto/pq-mtls/tests/security_decode.rs)
  - [`crypto/pq-mtls/tests/security_decode.rs::a_client_hello_with_seventeen_suites_is_refused`](../../crypto/pq-mtls/tests/security_decode.rs)
  - [`crypto/pq-mtls/tests/security_decode.rs::every_truncation_of_every_message_is_refused`](../../crypto/pq-mtls/tests/security_decode.rs)
  - [`crypto/pq-mtls/tests/security_decode.rs::a_replayed_client_key_exchange_is_refused`](../../crypto/pq-mtls/tests/security_decode.rs)
  - [`crypto/pq-mtls/tests/security_resumption.rs::resumed_traffic_differs_when_the_kem_share_changes`](../../crypto/pq-mtls/tests/security_resumption.rs)
  - [`services/gateway/tests/session.rs::a_revoked_or_expired_client_cert_cannot_resume`](../../services/gateway/tests/session.rs)
  - [`crypto/pq-mtls/tests/security_attributes.rs::certificate_attributes_are_signed`](../../crypto/pq-mtls/tests/security_attributes.rs)
  - [`crypto/pq-mtls/tests/security_attributes.rs::a_v1_certificate_still_verifies_and_is_unconstrained`](../../crypto/pq-mtls/tests/security_attributes.rs)
  - [`tools/mg-admin/tests/mesh.rs::mesh_issue_binds_clearance_and_purposes_into_the_certificate`](../../tools/mg-admin/tests/mesh.rs)
- Service tests:
  - [`deploy/compose/smoke.sh:19`](../../deploy/compose/smoke.sh)
  - [`deploy/kind/smoke.sh:115`](../../deploy/kind/smoke.sh)
  - [`deploy/kind/smoke.sh:140`](../../deploy/kind/smoke.sh)
- Stated at:
  - [`CHANGELOG.md:651`](../../CHANGELOG.md)
  - [`docs/releases/v0.1.0-rc.1.md:17`](../../docs/releases/v0.1.0-rc.1.md)
  - [`docs/releases/v0.1.0-rc.2.md:33`](../../docs/releases/v0.1.0-rc.2.md)
  - [`docs/releases/v0.1.0-rc.3.md:33`](../../docs/releases/v0.1.0-rc.3.md)
  - [`docs/releases/v0.1.0-rc.4.md:33`](../../docs/releases/v0.1.0-rc.4.md)
  - [`docs/releases/v0.1.0-rc.5.md:44`](../../docs/releases/v0.1.0-rc.5.md)
  - [`docs/launch/pipeline/build-deck.js:470`](../../docs/launch/pipeline/build-deck.js)
  - [`CHANGELOG.md:655`](../../CHANGELOG.md)
  - [`CHANGELOG.md:742`](../../CHANGELOG.md)

### `mesh-certificate-lifecycle` (reference)

A mesh certificate authority that issues, renews and revokes workload certificates, with a revocation honoured at the next handshake.

**Until it is operable, say:** "Workload certificates carry an expiry and a clearance. mg-admin mesh issue, renew and revoke manage them, and services re-read a signed revocation list every 30 seconds. Renewal is an operator command; services do not renew themselves yet."

**Milestone.** Services renew their own certificates before expiry (RF-IAM-6).

- Source:
  - [`tools/mg-admin/src/mesh.rs:217`](../../tools/mg-admin/src/mesh.rs)
  - [`tools/mg-admin/src/mesh.rs:388`](../../tools/mg-admin/src/mesh.rs)
  - [`crypto/pq-mtls/src/revocation.rs:1`](../../crypto/pq-mtls/src/revocation.rs)
  - [`services/runtime/src/identity.rs:74`](../../services/runtime/src/identity.rs)
- Tests:
  - [`services/iam/tests/rc_35.rs::renewal_is_downtime_free_and_revocation_is_honoured_on_next_handshake`](../../services/iam/tests/rc_35.rs)
  - [`services/iam/tests/rc_35.rs::the_signed_list_carries_the_revocation_to_other_verifiers`](../../services/iam/tests/rc_35.rs)
  - [`services/iam/tests/rc_35.rs::an_expired_certificate_no_longer_handshakes`](../../services/iam/tests/rc_35.rs)
  - [`tools/mg-admin/tests/mesh.rs::mesh_certificates_expire_revoke_and_renew`](../../tools/mg-admin/tests/mesh.rs)

### `sealed-durable-state` (operable)

The five running services keep their state in sealed, append-only journals: AES-256-GCM under ML-KEM-1024-wrapped keys, replayed at start. A journal or ledger that has been altered stops the service from starting.

- Criteria: RC-40.1
- Source:
  - [`services/kms/src/lib.rs:85`](../../services/kms/src/lib.rs)
- Tests:
  - [`services/kms/tests/envelope.rs::seal_is_ml_kem_1024_and_carries_no_plaintext`](../../services/kms/tests/envelope.rs)
  - [`services/kms/tests/file_ledger_restart.rs::tampered_on_disk_entry_is_detected_on_load`](../../services/kms/tests/file_ledger_restart.rs)
  - [`services/http-gateway/tests/state_dir_boot.rs::a_tampered_ledger_refuses_to_boot`](../../services/http-gateway/tests/state_dir_boot.rs)
- Service tests:
  - [`deploy/compose/smoke.sh:24`](../../deploy/compose/smoke.sh)
  - [`deploy/kind/smoke.sh:80`](../../deploy/kind/smoke.sh)
  - [`deploy/kind/smoke.sh:105`](../../deploy/kind/smoke.sh)
- Stated at:
  - [`CHANGELOG.md:699`](../../CHANGELOG.md)
  - [`docs/launch/pipeline/build-deck.js:471`](../../docs/launch/pipeline/build-deck.js)
  - [`CHANGELOG.md:703`](../../CHANGELOG.md)
  - [`CHANGELOG.md:790`](../../CHANGELOG.md)

### `hardware-key-custody` (reference)

A hardware trust root (HSM or TPM) in which the root secret never enters process memory, with root attestation and key rotation.

**Until it is operable, say:** "Key custody is software: keystores are files whose custody root is wrapped under an operator passphrase (keystore format version 3: PBKDF2-HMAC-SHA256 at 600000 iterations, AES-256-GCM), held apart from the keystore. A hardware trust root with attestation is implemented and tested against a software stand-in (services/kms/tests/rc_28.rs), and a keystore can seal its root to it (crypto/attest/tests/keystore_v2.rs); no HSM or TPM has been used."

**Milestone.** RC-40.3 passes with a release artefact signed by a key held in a real HSM (RF-SEC-8, RF-SC-8).

- Criteria: RC-40.3
- Source:
  - [`services/kms/src/hardware.rs:167`](../../services/kms/src/hardware.rs)
- Tests:
  - [`services/kms/tests/rc_28.rs::decapsulation_happens_on_the_device_not_in_the_process`](../../services/kms/tests/rc_28.rs)
  - [`services/kms/tests/rc_28.rs::root_attestation_verifies_and_fails_closed_on_tamper`](../../services/kms/tests/rc_28.rs)
  - [`crypto/attest/tests/keystore_v2.rs::external_root_wrap_round_trips`](../../crypto/attest/tests/keystore_v2.rs)
- Stated at:
  - [`CHANGELOG.md:686`](../../CHANGELOG.md)
  - [`docs/releases/v0.1.0-rc.1.md:112`](../../docs/releases/v0.1.0-rc.1.md)
  - [`docs/releases/v0.1.0-rc.2.md:128`](../../docs/releases/v0.1.0-rc.2.md)
  - [`docs/releases/v0.1.0-rc.3.md:128`](../../docs/releases/v0.1.0-rc.3.md)
  - [`docs/releases/v0.1.0-rc.4.md:128`](../../docs/releases/v0.1.0-rc.4.md)
  - [`docs/releases/v0.1.0-rc.5.md:210`](../../docs/releases/v0.1.0-rc.5.md)
  - [`docs/launch/pipeline/build-deck.js:483`](../../docs/launch/pipeline/build-deck.js)
  - [`CHANGELOG.md:690`](../../CHANGELOG.md)
  - [`CHANGELOG.md:777`](../../CHANGELOG.md)

## Core: fabric, identity and governance

### `audit-ledger` (operable)

Edge admission and every object-fabric call are written to one append-only ledger signed with ML-DSA-65. Each response carries the id of the ledger entry that authorised it, and the ledger is verified again at every start, under a pinned audit key, against a signed checkpoint of its length, so a shortened or deleted ledger does not start. Each row records outcome, reason, source address and session where the service knows them, and refused requests (rejected tokens, human-gate refusals) are recorded. The ledger view needs ReadAudit and is scoped to the caller: rows about objects the caller cannot read are omitted, and so are other principals' login rows unless policy grants ReadAudit on audit-ledger:sessions. Caller-derived resource fields are sanitised and usernames of unenrolled principals are recorded as a keyed hash. A partial final frame left by a crash during an append is cut off at start and the repair recorded in the ledger; a partial frame anywhere a crash cannot leave one still stops the start. A served inference call adds a second entry to mimir-server's ledger, linked to its decision, carrying the SHA-256 of the prompt and of the completion; a completion that cannot be recorded is not served.

**Limit.** The ledger covers what the running services do. Agent steps are not in it, because no service runs the agent runtime (see agent-runtime).

- Source:
  - [`crypto/audit-writer/src/ledger.rs:5`](../../crypto/audit-writer/src/ledger.rs)
  - [`crypto/audit-writer/src/checkpoint.rs:1`](../../crypto/audit-writer/src/checkpoint.rs)
  - [`services/http-gateway/src/enclosure.rs:1025`](../../services/http-gateway/src/enclosure.rs)
  - [`crypto/audit-writer/src/record.rs:114`](../../crypto/audit-writer/src/record.rs)
  - [`services/http-gateway/src/lib.rs:659`](../../services/http-gateway/src/lib.rs)
  - [`services/http-gateway/src/lib.rs:2285`](../../services/http-gateway/src/lib.rs)
  - [`crypto/audit-writer/src/file.rs:23`](../../crypto/audit-writer/src/file.rs)
  - [`mimir/model-server/src/handler.rs:92`](../../mimir/model-server/src/handler.rs)
- Tests:
  - [`crypto/audit-writer/tests/tamper.rs::compromised_signer_cannot_rewrite_history`](../../crypto/audit-writer/tests/tamper.rs)
  - [`crypto/audit-writer/tests/truncation.rs::cutting_entries_off_the_end_is_detected`](../../crypto/audit-writer/tests/truncation.rs)
  - [`crypto/audit-writer/tests/truncation.rs::a_ledger_checked_with_the_wrong_key_is_refused`](../../crypto/audit-writer/tests/truncation.rs)
  - [`services/http-gateway/tests/state_dir_boot.rs::a_shortened_or_deleted_ledger_refuses_to_boot`](../../services/http-gateway/tests/state_dir_boot.rs)
  - [`services/http-gateway/tests/state_dir_boot.rs::an_audit_keystore_that_is_not_the_pinned_key_refuses_to_boot`](../../services/http-gateway/tests/state_dir_boot.rs)
  - [`services/http-gateway/tests/fabric_edge.rs::a_query_returns_real_objects_and_its_audit_id_is_a_real_ledger_row`](../../services/http-gateway/tests/fabric_edge.rs)
  - [`services/http-gateway/tests/durable_enclosure.rs::an_action_and_its_lineage_survive_a_restart`](../../services/http-gateway/tests/durable_enclosure.rs)
  - [`services/http-gateway/tests/fabric_edge.rs::the_audit_view_hides_rows_about_objects_the_caller_cannot_read`](../../services/http-gateway/tests/fabric_edge.rs)
  - [`services/http-gateway/tests/fabric_edge.rs::the_audit_view_hides_approval_rows_whose_target_the_caller_cannot_read`](../../services/http-gateway/tests/fabric_edge.rs)
  - [`services/http-gateway/tests/fabric_edge.rs::reading_the_audit_needs_the_read_audit_permission`](../../services/http-gateway/tests/fabric_edge.rs)
  - [`services/http-gateway/tests/fabric_edge.rs::other_principals_login_rows_need_the_sessions_grant`](../../services/http-gateway/tests/fabric_edge.rs)
  - [`crypto/audit-writer/tests/append_verify.rs::a_ledger_written_before_the_context_existed_still_verifies`](../../crypto/audit-writer/tests/append_verify.rs)
  - [`services/governance/tests/authorize.rs::record_ids_are_unique_and_sequential`](../../services/governance/tests/authorize.rs)
  - [`services/governance/tests/authorize.rs::authorize_sets_the_outcome_field`](../../services/governance/tests/authorize.rs)
  - [`services/http-gateway/tests/security_record.rs::a_rejected_token_is_uniform_counted_logged_and_audited_once_per_minute`](../../services/http-gateway/tests/security_record.rs)
  - [`services/http-gateway/tests/fabric_edge.rs::a_refused_human_gate_and_a_self_approval_are_in_the_ledger`](../../services/http-gateway/tests/fabric_edge.rs)
  - [`services/http-gateway/tests/security_record.rs::ledger_resource_fields_are_sanitised`](../../services/http-gateway/tests/security_record.rs)
  - [`services/http-gateway/tests/security_record.rs::an_unenrolled_username_is_recorded_as_a_keyed_hash`](../../services/http-gateway/tests/security_record.rs)
  - [`services/http-gateway/tests/security_record.rs::the_actor_hash_key_is_created_once_and_kept`](../../services/http-gateway/tests/security_record.rs)
  - [`crypto/audit-writer/tests/torn_tail.rs::a_torn_final_frame_is_truncated_and_reported`](../../crypto/audit-writer/tests/torn_tail.rs)
  - [`crypto/audit-writer/tests/torn_tail.rs::a_torn_frame_before_the_head_count_fails_closed`](../../crypto/audit-writer/tests/torn_tail.rs)
  - [`crypto/audit-writer/tests/torn_tail.rs::a_torn_frame_after_an_entry_the_checkpoint_does_not_cover_fails_closed`](../../crypto/audit-writer/tests/torn_tail.rs)
  - [`mimir/model-server/tests/security_marking.rs::completion_digests_are_recorded`](../../mimir/model-server/tests/security_marking.rs)
  - [`mimir/model-server/tests/security_marking.rs::audit_failure_after_completion_is_a_refusal`](../../mimir/model-server/tests/security_marking.rs)
- Service tests:
  - [`services/http-gateway/tests/http.rs::real_socket_round_trip`](../../services/http-gateway/tests/http.rs)
  - [`deploy/compose/smoke.sh:24`](../../deploy/compose/smoke.sh)
- Stated at:
  - [`CHANGELOG.md:642`](../../CHANGELOG.md)
  - [`docs/launch/pipeline/build-deck.js:334`](../../docs/launch/pipeline/build-deck.js)
  - [`CHANGELOG.md:646`](../../CHANGELOG.md)
  - [`CHANGELOG.md:733`](../../CHANGELOG.md)
  - [`README.md:24`](../../README.md)

### `object-fabric` (operable)

The object fabric serves typed objects, links and actions through the HTTP edge. Markings (a band and compartments) and purposes are enforced per object at query time, and an object a caller may not read is absent from the result.

- Source:
  - [`services/http-gateway/src/enclosure.rs:376`](../../services/http-gateway/src/enclosure.rs)
- Tests:
  - [`services/http-gateway/tests/fabric_edge.rs::mandatory_access_control_hides_objects_outside_the_callers_compartments`](../../services/http-gateway/tests/fabric_edge.rs)
  - [`services/http-gateway/tests/secured_edge.rs::above_clearance_query_is_denied_403_and_audited`](../../services/http-gateway/tests/secured_edge.rs)
- Service tests:
  - [`services/http-gateway/tests/http.rs::real_socket_round_trip`](../../services/http-gateway/tests/http.rs)
  - [`deploy/compose/smoke.sh:50`](../../deploy/compose/smoke.sh)
- Stated at:
  - [`README.md:24`](../../README.md)
  - [`docs/launch/pipeline/build-deck.js:332`](../../docs/launch/pipeline/build-deck.js)

### `ontology-file` (operable)

An enclosure's object types, link types and actions come from an ontology file with a published, versioned JSON Schema. The gateway registers the file at every start and refuses to start if it is invalid.

- Source:
  - [`services/ontology-import/src/ontology_file.rs:144`](../../services/ontology-import/src/ontology_file.rs)
  - [`contracts/schema/ontology.v1.schema.json`](../../contracts/schema/ontology.v1.schema.json)
- Tests:
  - [`services/http-gateway/tests/ontology_boot.rs::an_invalid_ontology_refuses_to_boot`](../../services/http-gateway/tests/ontology_boot.rs)
  - [`services/http-gateway/tests/contract_schemas.rs::ontology_fixtures_get_the_same_verdict_from_the_schema_and_the_parser`](../../services/http-gateway/tests/contract_schemas.rs)
  - [`services/http-gateway/tests/contract_schemas.rs::the_ontology_schema_allows_exactly_the_keys_the_parser_allows`](../../services/http-gateway/tests/contract_schemas.rs)
- Service tests:
  - [`deploy/compose/smoke.sh:50`](../../deploy/compose/smoke.sh)
- Stated at:
  - [`README.md:150`](../../README.md)
  - [`docs/launch/pipeline/build-deck.js:335`](../../docs/launch/pipeline/build-deck.js)

### `checked-import` (operable)

mg-admin import adds objects and links from a JSON Lines file with a published record schema. Every record is checked against the ontology and the store before anything is written, and one bad line refuses the whole file. A mesh sync may raise but never lower an object's marking, never widen its purposes, and never touch an object under a human gate.

- Source:
  - [`tools/mg-admin/src/main.rs:611`](../../tools/mg-admin/src/main.rs)
  - [`services/ontology-import/src/import_file.rs:91`](../../services/ontology-import/src/import_file.rs)
  - [`contracts/schema/import-record.v1.schema.json`](../../contracts/schema/import-record.v1.schema.json)
  - [`services/http-gateway/src/mesh_sync.rs:262`](../../services/http-gateway/src/mesh_sync.rs)
  - [`tools/mg-admin/src/main.rs:659`](../../tools/mg-admin/src/main.rs)
- Tests:
  - [`services/http-gateway/tests/import_file.rs::a_bad_line_refuses_the_whole_file_and_names_it`](../../services/http-gateway/tests/import_file.rs)
  - [`services/http-gateway/tests/contract_schemas.rs::import_fixtures_get_the_same_verdict_from_the_schema_and_the_importer`](../../services/http-gateway/tests/contract_schemas.rs)
  - [`services/http-gateway/tests/mesh_sync.rs::a_sync_that_lowers_a_marking_is_refused_and_changes_nothing`](../../services/http-gateway/tests/mesh_sync.rs)
  - [`services/http-gateway/tests/mesh_sync.rs::a_sync_may_raise_a_marking_and_narrow_purposes`](../../services/http-gateway/tests/mesh_sync.rs)
  - [`services/http-gateway/tests/mesh_sync.rs::a_sync_above_the_sync_clearance_is_refused`](../../services/http-gateway/tests/mesh_sync.rs)
  - [`services/http-gateway/tests/mesh_sync.rs::a_sync_never_touches_a_human_gated_target`](../../services/http-gateway/tests/mesh_sync.rs)
  - [`services/http-gateway/tests/mesh_sync.rs::an_unpermitted_peer_learns_nothing_from_a_malformed_sync`](../../services/http-gateway/tests/mesh_sync.rs)
  - [`services/http-gateway/tests/mesh_sync.rs::a_malformed_sync_from_a_permitted_peer_is_still_audited`](../../services/http-gateway/tests/mesh_sync.rs)
  - [`services/http-gateway/src/enclosure.rs::gated_targets_cover_live_and_redeemed_approvals`](../../services/http-gateway/src/enclosure.rs)
- Service tests:
  - [`tools/mg-admin/tests/import.rs::an_import_fills_a_real_enclosure_that_a_gateway_then_serves`](../../tools/mg-admin/tests/import.rs)
- Stated at:
  - [`README.md:150`](../../README.md)
  - [`docs/launch/pipeline/build-deck.js:335`](../../docs/launch/pipeline/build-deck.js)

### `human-gated-actions` (operable)

An action the ontology marks as human-gated runs only with an approval granted to this requester for this action on this object, unexpired and unused; every decision needs a fresh one-time code from the decider's own authenticator, checked and spent once, and with it the requester may decide their own unless two people are required (--two-person-approvals); request, decision (with its step-up, and whether self-approved) and redemption are bound in the signed ledger by approval id, requester, approver and target, and approvals survive a restart.

**Limit.** Approvals are bounded (256 total, 16 open per requester, pending entries expire after 24 hours); a full queue refuses new requests with 429.

- Source:
  - [`services/http-gateway/src/enclosure.rs:1258`](../../services/http-gateway/src/enclosure.rs)
  - [`services/http-gateway/src/enclosure.rs:908`](../../services/http-gateway/src/enclosure.rs)
  - [`services/http-gateway/src/enclosure.rs:1278:fn redeemable`](../../services/http-gateway/src/enclosure.rs)
- Tests:
  - [`services/http-gateway/tests/fabric_edge.rs::a_gated_action_without_a_human_gate_token_is_refused_and_changes_nothing`](../../services/http-gateway/tests/fabric_edge.rs)
  - [`services/http-gateway/tests/fabric_edge.rs::an_approval_is_bound_to_its_requester_action_and_object_and_redeems_once`](../../services/http-gateway/tests/fabric_edge.rs)
  - [`services/http-gateway/tests/fabric_edge.rs::the_ledger_binds_request_decision_and_redemption_to_the_approval`](../../services/http-gateway/tests/fabric_edge.rs)
  - [`services/http-gateway/tests/fabric_edge.rs::pending_and_approved_gates_are_not_evicted_by_a_flood_of_requests`](../../services/http-gateway/tests/fabric_edge.rs)
  - [`services/http-gateway/tests/fabric_edge.rs::a_pending_approval_expires_and_is_audited`](../../services/http-gateway/tests/fabric_edge.rs)
  - [`services/http-gateway/tests/durable_enclosure.rs::approvals_survive_a_restart_and_redeem_once`](../../services/http-gateway/tests/durable_enclosure.rs)
  - [`services/http-gateway/tests/approval_step_up.rs::a_decision_needs_a_fresh_code_and_each_refusal_is_recorded`](../../services/http-gateway/tests/approval_step_up.rs)
  - [`services/http-gateway/tests/approval_step_up.rs::the_requester_may_decide_their_own_with_a_code_unless_two_people_are_required`](../../services/http-gateway/tests/approval_step_up.rs)
  - [`services/http-gateway/tests/approval_step_up.rs::repeated_wrong_codes_lock_decisions_for_a_while`](../../services/http-gateway/tests/approval_step_up.rs)
  - [`services/http-gateway/tests/durable_enclosure.rs::the_requester_decides_their_own_only_with_a_verified_second_factor`](../../services/http-gateway/tests/durable_enclosure.rs)
- Service tests:
  - [`services/http-gateway/tests/http.rs::real_socket_round_trip`](../../services/http-gateway/tests/http.rs)
- Stated at:
  - [`docs/launch/pipeline/build-deck.js:333`](../../docs/launch/pipeline/build-deck.js)

### `login-and-session-tokens` (operable)

A principal logs in at the edge with a password, and a time-based one-time code when enrolled with one, and receives an ML-DSA-signed session token. Principals are held in a durable directory. A session can be ended at the server by the holder of its token, and a revoked or de-enrolled token is refused. Passwords are stored as Argon2id (m=19 MiB, t=2, p=1); a legacy PBKDF2-HMAC-SHA256 entry (210,000 iterations) still verifies and is re-hashed to Argon2id at the next successful sign-in, and a stored cost outside fixed bounds is refused. A one-time code is accepted once (RFC 6238 section 5.2): the step of the last code accepted is kept per principal in the directory, across restarts, and that code or an earlier one is refused.

**Limit.** The console's login form has no field for the one-time code. Login fields are bounded and attempts are limited per name and per source; under compose every client shares the proxy's address, so the per-source limit is one for the whole site. Anyone who can reach the edge can lock any name for up to 15 minutes.

- Source:
  - [`services/iam/src/auth.rs:1`](../../services/iam/src/auth.rs)
  - [`services/http-gateway/src/revocations.rs:1`](../../services/http-gateway/src/revocations.rs)
  - [`services/iam/src/password.rs:1`](../../services/iam/src/password.rs)
  - [`services/iam/src/mfa.rs:1`](../../services/iam/src/mfa.rs)
  - [`services/iam/src/directory.rs:1`](../../services/iam/src/directory.rs)
- Tests:
  - [`services/http-gateway/tests/rc_37.rs::login_issues_a_pq_token_that_authorises_data_requests`](../../services/http-gateway/tests/rc_37.rs)
  - [`services/http-gateway/tests/login_directory.rs::a_durable_principal_needs_both_factors_and_survives_a_restart`](../../services/http-gateway/tests/login_directory.rs)
  - [`services/http-gateway/tests/security_edge.rs::a_one_mib_username_is_refused_before_any_state_is_touched`](../../services/http-gateway/tests/security_edge.rs)
  - [`services/http-gateway/tests/security_edge.rs::a_flooding_source_is_refused_before_verification`](../../services/http-gateway/tests/security_edge.rs)
  - [`services/http-gateway/tests/security_edge.rs::a_source_throttle_is_recorded_once_per_minute`](../../services/http-gateway/tests/security_edge.rs)
  - [`services/http-gateway/tests/edge_limits.rs::the_first_throttled_attempt_is_on_the_ledger_and_later_ones_are_coalesced`](../../services/http-gateway/tests/edge_limits.rs)
  - [`services/http-gateway/tests/security_edge.rs::parallel_wrong_passwords_cannot_exceed_the_free_failures`](../../services/http-gateway/tests/security_edge.rs)
  - [`services/http-gateway/tests/security_edge.rs::a_busy_name_is_429_quickly`](../../services/http-gateway/tests/security_edge.rs)
  - [`services/http-gateway/tests/session_revocation.rs::a_token_is_refused_after_sign_out`](../../services/http-gateway/tests/session_revocation.rs)
  - [`services/http-gateway/tests/session_revocation.rs::revocation_survives_a_restart_and_expired_entries_are_purged`](../../services/http-gateway/tests/session_revocation.rs)
  - [`services/http-gateway/tests/session_revocation.rs::a_token_for_a_removed_subject_is_refused`](../../services/http-gateway/tests/session_revocation.rs)
  - [`services/http-gateway/tests/secured_edge.rs::an_expired_token_is_rejected_401`](../../services/http-gateway/tests/secured_edge.rs)
  - [`services/http-gateway/tests/secured_edge.rs::a_not_yet_valid_token_is_rejected_401`](../../services/http-gateway/tests/secured_edge.rs)
  - [`services/http-gateway/tests/secured_edge.rs::a_token_from_another_issuer_is_rejected_401`](../../services/http-gateway/tests/secured_edge.rs)
  - [`services/http-gateway/tests/secured_edge.rs::a_non_hex_bearer_is_rejected_401`](../../services/http-gateway/tests/secured_edge.rs)
  - [`services/http-gateway/tests/secured_edge.rs::a_missing_scheme_is_rejected_401`](../../services/http-gateway/tests/secured_edge.rs)
  - [`services/http-gateway/tests/secured_edge.rs::a_token_with_trailing_bytes_is_rejected_401`](../../services/http-gateway/tests/secured_edge.rs)
  - [`services/iam/tests/primitives.rs::argon2id_hashes_verify_and_fail_closed`](../../services/iam/tests/primitives.rs)
  - [`services/iam/tests/primitives.rs::pbkdf2_iteration_floor_and_ceiling_are_enforced`](../../services/iam/tests/primitives.rs)
  - [`services/iam/tests/password_storage.rs::a_legacy_entry_is_upgraded_to_argon2id_on_sign_in_and_survives_a_restart`](../../services/iam/tests/password_storage.rs)
  - [`services/http-gateway/tests/login_directory.rs::a_legacy_password_hash_is_upgraded_at_the_next_sign_in`](../../services/http-gateway/tests/login_directory.rs)
  - [`services/http-gateway/tests/login_directory.rs::a_totp_code_cannot_be_reused_within_the_window`](../../services/http-gateway/tests/login_directory.rs)
  - [`services/http-gateway/tests/login_directory.rs::the_last_accepted_totp_step_survives_a_restart`](../../services/http-gateway/tests/login_directory.rs)
  - [`services/iam/tests/primitives.rs::totp_verify_step_returns_the_step_and_refuses_used_or_older_steps`](../../services/iam/tests/primitives.rs)
  - [`services/iam/tests/rc_29.rs::a_wrong_password_does_not_consume_the_totp_step`](../../services/iam/tests/rc_29.rs)
  - [`services/iam/tests/rc_29.rs::a_reused_code_is_refused_by_the_authenticator`](../../services/iam/tests/rc_29.rs)
  - [`services/iam/tests/rc_29.rs::the_directory_reads_v2_records_and_replays_totp_steps`](../../services/iam/tests/rc_29.rs)
- Service tests:
  - [`tools/mg-admin/tests/cli.rs::a_principal_enrolled_by_mg_admin_logs_in_through_the_gateway`](../../tools/mg-admin/tests/cli.rs)
- Stated at:
  - [`README.md:24`](../../README.md)
  - [`docs/launch/pipeline/build-deck.js:447`](../../docs/launch/pipeline/build-deck.js)

### `plaintext-edge-guard` (operable)

The gateway edge speaks plaintext HTTP and is kept off the network by default. It binds loopback only unless --allow-non-loopback is given with a state directory; development mode with its demo logins needs --dev and is loopback only with no override. The console refuses a plaintext gateway URL off loopback when it is built and when it starts, and its static server sends the same security headers on every location.

**Limit.** TLS termination in front of the edge is a deployment responsibility. The code enforces it only by refusing non-loopback binds and URLs; style-src keeps unsafe-inline for the design system.

- Source:
  - [`services/http-gateway/src/cli.rs:1`](../../services/http-gateway/src/cli.rs)
  - [`sdk/ts/src/http/baseUrl.ts:1`](../../sdk/ts/src/http/baseUrl.ts)
  - [`deploy/installer/console.security-headers.conf:1`](../../deploy/installer/console.security-headers.conf)
- Tests:
  - [`services/http-gateway/tests/cli_modes.rs::a_bare_address_or_no_arguments_is_a_usage_error`](../../services/http-gateway/tests/cli_modes.rs)
  - [`services/http-gateway/tests/cli_modes.rs::non_loopback_binds_are_refused_unless_allowed`](../../services/http-gateway/tests/cli_modes.rs)
  - [`services/http-gateway/src/lib.rs::check_bind_refuses_non_loopback_hosts_unless_allowed`](../../services/http-gateway/src/lib.rs)
- Service tests:
  - [`services/http-gateway/tests/cli_modes.rs::dev_mode_serves_the_seeded_login_on_loopback`](../../services/http-gateway/tests/cli_modes.rs)
- Stated at:
  - [`README.md:98`](../../README.md)
  - [`docs/guides/RUNNING.md:41`](../../docs/guides/RUNNING.md)
  - [`deploy/README.md:96`](../../deploy/README.md)

### `webauthn-oidc-federation` (reference)

WebAuthn assertion verification, a JWKS endpoint and federation with an enterprise identity provider. The principal assertion verifier checks the type, challenge and origin of client data parsed at the edge, the RP id, user presence, user verification by policy and the signature counter, which the directory persists per passkey. Federation assertions carry an issuer, an audience, a validity window of at most five minutes and a single-use nonce, and the bridge refuses one that is mis-scoped, stale, not yet valid or replayed.

**Until it is operable, say:** "Users sign in with a password and an optional one-time code. Administrators hold ML-DSA passkeys in keystore files and prove a second factor, a one-time code the gateway checks and accepts once, on every administration request; the passkey alone is not MFA. WebAuthn verification and the post-quantum federation bridge are implemented and tested as libraries; no browser flow uses them. Sign-in with Microsoft 365 is separate, served by the gateway when switched on, and does not use the bridge. Federation assertions carry an issuer, an audience, a validity window and a single-use nonce, and the replay cache is per process. The principal verifier checks type, challenge, origin, RP id, user presence, user verification by policy and the signature counter, and accepts no origin until one is configured; passkey registration (COSE/CBOR attestation) is out of scope."

**Milestone.** The second-factor decision is recorded and the console login uses it (RF-IAM-1, RF-UI-1).

- Source:
  - [`admin/identity/src/webauthn.rs:1`](../../admin/identity/src/webauthn.rs)
  - [`services/iam/src/directory.rs:1`](../../services/iam/src/directory.rs)
  - [`services/iam/src/federation.rs:1`](../../services/iam/src/federation.rs)
  - [`services/iam/src/mfa.rs:1`](../../services/iam/src/mfa.rs)
  - [`services/http-gateway/src/webauthn_client_data.rs:1`](../../services/http-gateway/src/webauthn_client_data.rs)
- Tests:
  - [`admin/identity/tests/passkeys.rs::a_registered_passkey_signs_in_after_a_restart`](../../admin/identity/tests/passkeys.rs)
  - [`admin/identity/tests/passkeys.rs::an_assertion_for_one_purpose_does_not_verify_for_another`](../../admin/identity/tests/passkeys.rs)
  - [`services/iam/tests/federation.rs::a_fresh_assertion_mints_a_local_token`](../../services/iam/tests/federation.rs)
  - [`services/iam/tests/federation.rs::expired_and_future_assertions_are_refused`](../../services/iam/tests/federation.rs)
  - [`services/iam/tests/federation.rs::a_replayed_assertion_is_refused_and_the_cache_is_bounded`](../../services/iam/tests/federation.rs)
  - [`services/iam/tests/federation.rs::audience_and_issuer_mismatches_are_refused`](../../services/iam/tests/federation.rs)
  - [`services/iam/tests/federation.rs::overlong_lifetime_and_v1_payloads_are_refused`](../../services/iam/tests/federation.rs)
  - [`services/iam/tests/primitives.rs::webauthn_assertion_verifies_and_fails_closed`](../../services/iam/tests/primitives.rs)
  - [`services/iam/tests/primitives.rs::webauthn_origin_mismatch_is_refused`](../../services/iam/tests/primitives.rs)
  - [`services/iam/tests/primitives.rs::webauthn_client_data_is_read_from_the_signed_bytes`](../../services/iam/tests/primitives.rs)
  - [`services/iam/tests/primitives.rs::webauthn_uv_is_required_by_policy`](../../services/iam/tests/primitives.rs)
  - [`services/iam/tests/primitives.rs::webauthn_sign_count_must_increase`](../../services/iam/tests/primitives.rs)
  - [`services/http-gateway/tests/webauthn_client_data.rs::client_data_type_and_challenge_are_read_from_parsed_json`](../../services/http-gateway/tests/webauthn_client_data.rs)
  - [`services/iam/tests/rc_29.rs::a_passkey_sign_count_survives_a_restart`](../../services/iam/tests/rc_29.rs)
  - [`services/iam/tests/rc_29.rs::a_passkey_login_through_the_authenticator_records_the_counter`](../../services/iam/tests/rc_29.rs)

### `policy-decisions` (operable)

Access is denied unless a written rule grants it: role, marking and purpose must all match, and mandatory access control is evaluated first. On the mesh, clearance and permitted purposes are certificate attributes signed by the IdP; a declared posture can only narrow them, and every mesh service authorises a request at the clearance the certificate grants. A decision can be dry-run at the edge, and the dry-run is signed and audited. An inference call is decided the same way, with the marking of the data in its prompt as the resource's marking, at the lower of the caller's certified clearance and the model's accreditation.

**Limit.** On the mesh, purposes are bound only by certificates issued with mg-admin mesh issue --purposes; a certificate issued without them, or before them, is unconstrained in purpose. A mesh resource is open unless its service is given --resource-marking.

- Source:
  - [`services/runtime/src/policy_file.rs:1`](../../services/runtime/src/policy_file.rs)
  - [`services/fabric/src/resource.rs:1`](../../services/fabric/src/resource.rs)
  - [`crypto/pq-mtls/src/handshake.rs:594`](../../crypto/pq-mtls/src/handshake.rs)
  - [`services/runtime/src/mesh.rs:18`](../../services/runtime/src/mesh.rs)
  - [`mimir/model-server/src/handler.rs:160`](../../mimir/model-server/src/handler.rs)
- Tests:
  - [`services/http-gateway/tests/policy_file.rs::an_empty_rule_set_is_valid_and_grants_nothing`](../../services/http-gateway/tests/policy_file.rs)
  - [`crypto/pq-mtls/tests/authz.rs::deny_by_default_pdp_blocks_channel`](../../crypto/pq-mtls/tests/authz.rs)
  - [`services/http-gateway/tests/policy_resources.rs::a_type_scoped_deny_holds_on_query_search_around_and_per_object_reads`](../../services/http-gateway/tests/policy_resources.rs)
  - [`crypto/pq-mtls/tests/security_attributes.rs::a_posture_above_the_certificate_is_clipped_to_the_certificate`](../../crypto/pq-mtls/tests/security_attributes.rs)
  - [`crypto/pq-mtls/tests/security_attributes.rs::a_purpose_outside_the_certificate_is_refused`](../../crypto/pq-mtls/tests/security_attributes.rs)
  - [`services/runtime/src/mesh.rs::mesh_context_takes_clearance_from_the_certificate`](../../services/runtime/src/mesh.rs)
  - [`services/http-gateway/tests/mesh_sync.rs::a_worker_cannot_sync_above_its_certified_clearance`](../../services/http-gateway/tests/mesh_sync.rs)
  - [`mimir/model-server/tests/security_marking.rs::marked_prompt_against_unaccredited_model_is_denied_and_audited`](../../mimir/model-server/tests/security_marking.rs)
  - [`mimir/model-server/tests/security_marking.rs::compartmented_prompt_needs_the_compartment`](../../mimir/model-server/tests/security_marking.rs)
- Service tests:
  - [`services/http-gateway/tests/http.rs::fabric_and_governance_routes_are_not_reachable_without_a_caller`](../../services/http-gateway/tests/http.rs)
  - [`deploy/kind/smoke.sh:115`](../../deploy/kind/smoke.sh)
  - [`deploy/kind/smoke.sh:140`](../../deploy/kind/smoke.sh)
- Stated at:
  - [`docs/launch/pipeline/build-deck.js:351`](../../docs/launch/pipeline/build-deck.js)

### `dual-control-enrolment` (operable)

Enrolling a principal online needs two different administrators, each proving possession of a post-quantum passkey, opened under its holder's passphrase, and a one-time code the gateway checks and accepts once, and the enrolment is audited with the factors verified. Neither administrator holds the principal's credentials: they are generated at approval and activated by the principal with a single-use code that sets their password and gives them their TOTP factor. Roles and purposes are limited to those the served policy names, the approver sees the full record, and a failed approval can be retried or the enrolment rejected.

- Criteria: AC-AD-3, AC-AD-4
- Source:
  - [`services/http-gateway/src/admin_api.rs:449`](../../services/http-gateway/src/admin_api.rs)
  - [`services/http-gateway/src/admin_api.rs:557`](../../services/http-gateway/src/admin_api.rs)
  - [`services/http-gateway/src/admin_totp.rs:1`](../../services/http-gateway/src/admin_totp.rs)
  - [`admin/identity/src/session.rs:1`](../../admin/identity/src/session.rs)
  - [`services/http-gateway/src/activation.rs:43`](../../services/http-gateway/src/activation.rs)
  - [`services/iam/src/auth.rs:123`](../../services/iam/src/auth.rs)
- Tests:
  - [`services/http-gateway/tests/admin_enrolment.rs::an_enrolment_needs_a_second_administrator_and_survives_a_restart`](../../services/http-gateway/tests/admin_enrolment.rs)
  - [`services/http-gateway/tests/admin_enrolment.rs::a_requester_cannot_supply_credential_material`](../../services/http-gateway/tests/admin_enrolment.rs)
  - [`services/http-gateway/tests/admin_enrolment.rs::an_unproven_caller_learns_nothing_about_roles_or_enrolments`](../../services/http-gateway/tests/admin_enrolment.rs)
  - [`services/http-gateway/tests/admin_enrolment.rs::a_challenge_for_one_operation_cannot_be_used_for_another`](../../services/http-gateway/tests/admin_enrolment.rs)
  - [`services/http-gateway/tests/admin_enrolment.rs::approval_returns_an_activation_code_and_no_second_factor_secret`](../../services/http-gateway/tests/admin_enrolment.rs)
  - [`services/http-gateway/tests/admin_enrolment.rs::activation_is_single_use_and_first_login_needs_both_factors`](../../services/http-gateway/tests/admin_enrolment.rs)
  - [`services/http-gateway/tests/admin_enrolment.rs::roles_and_purposes_outside_the_policy_are_refused_and_the_approver_sees_the_full_record`](../../services/http-gateway/tests/admin_enrolment.rs)
  - [`services/http-gateway/tests/admin_enrolment.rs::a_failed_approval_can_be_retried_and_a_parked_enrolment_can_be_rejected`](../../services/http-gateway/tests/admin_enrolment.rs)
  - [`services/http-gateway/tests/admin_enrolment.rs::a_passkey_without_a_second_factor_is_refused`](../../services/http-gateway/tests/admin_enrolment.rs)
  - [`services/http-gateway/tests/admin_enrolment.rs::an_administrator_totp_code_is_single_use`](../../services/http-gateway/tests/admin_enrolment.rs)
  - [`admin/identity/tests/ac_ad_1_2.rs::ac_ad_1_a_passkey_alone_does_not_satisfy_mfa`](../../admin/identity/tests/ac_ad_1_2.rs)
  - [`admin/identity/tests/ac_ad_1_2.rs::ac_ad_1_a_second_factor_not_the_uv_flag_grants_mfa`](../../admin/identity/tests/ac_ad_1_2.rs)
  - [`admin/privilege/tests/ac_ad_3_4_13.rs::ac_ad_1_a_passkey_alone_cannot_request_or_approve`](../../admin/privilege/tests/ac_ad_3_4_13.rs)
  - [`services/iam/tests/rc_29.rs::an_unactivated_record_refuses_login_with_the_same_401`](../../services/iam/tests/rc_29.rs)
  - [`services/iam/tests/rc_29.rs::the_directory_reads_v1_records_and_writes_v2`](../../services/iam/tests/rc_29.rs)
- Service tests:
  - [`tools/mg-admin/tests/enrol.rs::two_administrators_enrol_a_principal_through_a_running_gateway`](../../tools/mg-admin/tests/enrol.rs)
  - [`tools/mg-admin/tests/enrol.rs::enrol_reject_removes_a_parked_enrolment`](../../tools/mg-admin/tests/enrol.rs)
  - [`tools/mg-admin/tests/enrol.rs::administration_needs_the_passphrase_and_a_one_time_code`](../../tools/mg-admin/tests/enrol.rs)
  - [`tools/mg-admin/tests/enrol.rs::a_wrong_passkey_passphrase_stops_before_the_gateway`](../../tools/mg-admin/tests/enrol.rs)
- Stated at:
  - [`CHANGELOG.md:649`](../../CHANGELOG.md)
  - [`CHANGELOG.md:634`](../../CHANGELOG.md)
  - [`CHANGELOG.md:716`](../../CHANGELOG.md)
  - [`CHANGELOG.md:653`](../../CHANGELOG.md)
  - [`CHANGELOG.md:740`](../../CHANGELOG.md)

## Admin

### `admin-guarded-actions` (operable)

A guarded-action orchestrator that makes a mutating admin action one transaction: authenticate, simulate, require a second approver for high-risk changes, commit with a single-use token, and audit. Every change to who may do what that the gateway serves runs through it, inside a break-glass window too: principal enrolment is requested and simulated against the served policy, approved by a second administrator, and written to the identity directory only under the commit token, sealed in the same chain as the request and approval. A user who lost their credentials is reset the same way; removing a user, which only takes access away, takes one administrator. Once an enclosure holds its two administrators, mg-admin refuses offline every change to who may do what (users, administrators, second factors, imports, new mesh identities). One administrator may not hold two roles that defeat separation of duties: the auditor with any role that changes something, and the break-glass approver with any role that requests it.

**Limit.** Enrolling, removing and resetting users, delegated role grants and break-glass windows are the only administration changes served online: configuration and policy changes are not, and the admin console changes nothing. A sealed enclosure has no online way to issue a new mesh identity, reset an administrator's lost second factor or add an administrator, so it relies on its administrators keeping their passkeys and authenticators. With one administrator an enclosure is still bootstrapping, and mg-admin changes it offline.

- Criteria: AC-AD-9
- Source:
  - [`admin/orchestrator/src/lib.rs:211`](../../admin/orchestrator/src/lib.rs)
  - [`admin/orchestrator/src/lib.rs:52`](../../admin/orchestrator/src/lib.rs)
  - [`admin/orchestrator/src/lib.rs:336`](../../admin/orchestrator/src/lib.rs)
  - [`admin/orchestrator/src/lib.rs:363`](../../admin/orchestrator/src/lib.rs)
  - [`services/http-gateway/src/admin_api.rs:323`](../../services/http-gateway/src/admin_api.rs)
  - [`services/http-gateway/src/admin_api.rs:958`](../../services/http-gateway/src/admin_api.rs)
  - [`services/http-gateway/src/admin_api/users.rs:118`](../../services/http-gateway/src/admin_api/users.rs)
  - [`services/http-gateway/src/admin_api/users.rs:278`](../../services/http-gateway/src/admin_api/users.rs)
  - [`tools/mg-admin/src/admin.rs:106`](../../tools/mg-admin/src/admin.rs)
  - [`admin/identity/src/role.rs:78`](../../admin/identity/src/role.rs)
  - [`admin/identity/src/directory.rs:83`](../../admin/identity/src/directory.rs)
- Tests:
  - [`admin/orchestrator/tests/rc_31.rs::single_author_high_risk_commit_is_denied`](../../admin/orchestrator/tests/rc_31.rs)
  - [`admin/orchestrator/tests/rc_31.rs::dual_approved_commit_is_audited_as_one_linked_transaction`](../../admin/orchestrator/tests/rc_31.rs)
  - [`services/http-gateway/tests/admin_bypass.rs::the_gateway_serves_exactly_the_listed_administration_routes`](../../services/http-gateway/tests/admin_bypass.rs)
  - [`services/http-gateway/tests/admin_bypass.rs::administration_reaches_dual_control_only_through_the_orchestrator`](../../services/http-gateway/tests/admin_bypass.rs)
  - [`services/http-gateway/tests/admin_enrolment.rs::a_failed_approval_can_be_retried_and_a_parked_enrolment_can_be_rejected`](../../services/http-gateway/tests/admin_enrolment.rs)
  - [`services/http-gateway/tests/user_removal.rs::one_administrator_removes_a_user_at_once`](../../services/http-gateway/tests/user_removal.rs)
  - [`services/http-gateway/tests/user_removal.rs::a_reset_needs_two_administrators_and_replaces_every_credential`](../../services/http-gateway/tests/user_removal.rs)
  - [`tools/mg-admin/tests/enrol.rs::a_sealed_enclosure_refuses_offline_changes_to_who_may_do_what`](../../tools/mg-admin/tests/enrol.rs)
  - [`admin/identity/tests/role_conflicts.rs::the_matrix_follows_from_what_each_role_can_do`](../../admin/identity/tests/role_conflicts.rs)
  - [`admin/identity/tests/role_conflicts.rs::a_conflicting_role_is_refused_in_any_scope_while_the_windows_overlap`](../../admin/identity/tests/role_conflicts.rs)
  - [`admin/identity/tests/role_conflicts.rs::the_published_matrix_is_the_catalogues`](../../admin/identity/tests/role_conflicts.rs)
  - [`admin/identity/tests/durable_restart.rs::a_conflicting_binding_is_refused_and_not_journalled`](../../admin/identity/tests/durable_restart.rs)
- Service tests:
  - [`tools/mg-admin/tests/enrol.rs::two_administrators_enrol_a_principal_through_a_running_gateway`](../../tools/mg-admin/tests/enrol.rs)
  - [`tools/mg-admin/tests/enrol.rs::administrators_reset_and_remove_a_user`](../../tools/mg-admin/tests/enrol.rs)

### `delegated-grants` (operable)

An administrator grants roles online only within their own scope, under dual control: a grant must be to another administrator, within a subsystem (or the part of one) where the requester holds iam.binding.write, and end no later than the requester's own authority there. A second administrator qualified over the same scope approves it through the guarded transaction, the checks run again at approval, and the binding records its grantor and counts only while the grantor's authority does.

**Limit.** A grant ends only at its expiry; there is no early revocation, entitlement review or dormancy report. Delegation is bounded by scope and time, not capability: an administrator over a scope may grant any catalogue role in it, with a second administrator's approval.

- Criteria: AC-AD-3, AC-AD-4
- Source:
  - [`admin/identity/src/directory.rs:1`](../../admin/identity/src/directory.rs)
  - [`admin/identity/src/durable.rs:1`](../../admin/identity/src/durable.rs)
  - [`services/http-gateway/src/admin_api/grants.rs:1`](../../services/http-gateway/src/admin_api/grants.rs)
  - [`tools/mg-admin/src/admin.rs:1`](../../tools/mg-admin/src/admin.rs)
- Tests:
  - [`admin/identity/tests/delegated_grants.rs::nobody_grants_outside_the_scope_they_administer`](../../admin/identity/tests/delegated_grants.rs)
  - [`admin/identity/tests/delegated_grants.rs::nobody_grants_themselves_a_role`](../../admin/identity/tests/delegated_grants.rs)
  - [`admin/identity/tests/delegated_grants.rs::a_grant_never_outlives_its_grantors_authority`](../../admin/identity/tests/delegated_grants.rs)
  - [`admin/identity/tests/delegated_grants.rs::a_delegated_administrator_delegates_only_within_what_they_were_given`](../../admin/identity/tests/delegated_grants.rs)
  - [`admin/identity/tests/delegated_grants.rs::a_grant_counts_only_while_its_grantors_authority_does`](../../admin/identity/tests/delegated_grants.rs)
  - [`admin/identity/tests/delegated_grants.rs::a_durable_grant_is_checked_before_it_is_journalled_and_replays_with_its_grantor`](../../admin/identity/tests/delegated_grants.rs)
  - [`services/http-gateway/tests/admin_grants.rs::a_grant_needs_a_second_qualified_administrator_and_records_its_grantor`](../../services/http-gateway/tests/admin_grants.rs)
  - [`services/http-gateway/tests/admin_grants.rs::a_grant_beyond_the_requesters_scope_or_authority_is_refused_and_nothing_is_parked`](../../services/http-gateway/tests/admin_grants.rs)
  - [`services/http-gateway/tests/admin_grants.rs::two_people_grant_a_role_and_a_lapsed_requester_grants_nothing`](../../services/http-gateway/tests/admin_grants.rs)
  - [`services/http-gateway/tests/admin_bypass.rs::administration_reaches_dual_control_only_through_the_orchestrator`](../../services/http-gateway/tests/admin_bypass.rs)
- Service tests:
  - [`tools/mg-admin/tests/enrol.rs::two_administrators_grant_a_role_within_their_scope_through_a_running_gateway`](../../tools/mg-admin/tests/enrol.rs)
- Stated at:
  - [`CHANGELOG.md:297`](../../CHANGELOG.md)

### `break-glass` (operable)

Break-glass access, served by the gateway: when the second administrator is out of reach, an administrator asks for a window of at most four hours and a security officer opens it, each signed in with their own passkey and one-time code. The window unlocks the enrolment of principals and nothing else, and while it is open the officer may approve what its holder requests, so two people are still needed for each. It ends by itself at its original time, a restart included, or when closed, and must be reviewed by someone other than its holder before that holder opens another. Its alert is sealed before it opens, and waits across restarts until an officer or auditor acknowledges it. Both identities, every step, and every action taken inside the window with the window's id are sealed into the audit ledger.

**Limit.** The gateway pages nobody: an alert is a log line, a metric and a list the policy lets officers and auditors read, and delivering it is the site's monitoring to arrange. An enclosure sealed without a security officer cannot open a window. The officer who opened a window may also review it, an accepted risk, so the review is independent of the holder only. Windows are asked for, opened, closed and reviewed with mg-admin; the admin console only shows them.

- Criteria: AC-AD-8
- Source:
  - [`services/http-gateway/src/admin_api/breakglass.rs:1`](../../services/http-gateway/src/admin_api/breakglass.rs)
  - [`admin/breakglass/src/alert.rs:1`](../../admin/breakglass/src/alert.rs)
  - [`admin/breakglass/src/service.rs:1`](../../admin/breakglass/src/service.rs)
  - [`admin/breakglass/src/controller.rs:1`](../../admin/breakglass/src/controller.rs)
  - [`admin/identity/src/directory.rs:1`](../../admin/identity/src/directory.rs)
  - [`tools/mg-admin/src/admin.rs:1`](../../tools/mg-admin/src/admin.rs)
- Tests:
  - [`admin/breakglass/tests/rc_32.rs::grant_delivers_a_real_alert_and_elevates_access_which_auto_expires`](../../admin/breakglass/tests/rc_32.rs)
  - [`admin/breakglass/tests/durable_restart.rs::no_window_opens_unrecorded_and_alerts_wait_for_a_person_across_restarts`](../../admin/breakglass/tests/durable_restart.rs)
  - [`admin/breakglass/tests/ac_ad_8.rs::a_ttl_above_the_ceiling_is_refused`](../../admin/breakglass/tests/ac_ad_8.rs)
  - [`admin/breakglass/tests/rc_32.rs::review_revokes_the_capability_immediately`](../../admin/breakglass/tests/rc_32.rs)
  - [`admin/breakglass/tests/rc_32.rs::close_revokes_and_audits`](../../admin/breakglass/tests/rc_32.rs)
  - [`admin/breakglass/tests/durable_restart.rs::the_controllers_close_survives_a_restart`](../../admin/breakglass/tests/durable_restart.rs)
  - [`admin/breakglass/tests/durable_restart.rs::a_journal_record_past_the_four_hour_cap_is_refused`](../../admin/breakglass/tests/durable_restart.rs)
  - [`admin/breakglass/tests/mg_sec_07.rs::the_requester_cannot_approve_their_own_break_glass`](../../admin/breakglass/tests/mg_sec_07.rs)
  - [`admin/breakglass/tests/mg_sec_07.rs::an_unauthenticated_approver_is_refused`](../../admin/breakglass/tests/mg_sec_07.rs)
  - [`admin/breakglass/tests/mg_sec_07.rs::a_valid_two_person_grant_records_both_identities_in_the_ledger`](../../admin/breakglass/tests/mg_sec_07.rs)
  - [`admin/breakglass/tests/mg_sec_07.rs::an_approver_without_breakglass_approve_is_refused`](../../admin/breakglass/tests/mg_sec_07.rs)
  - [`admin/breakglass/tests/mg_sec_07.rs::a_requester_without_breakglass_request_is_refused`](../../admin/breakglass/tests/mg_sec_07.rs)
  - [`services/http-gateway/tests/admin_breakglass.rs::the_officer_stands_in_for_the_holder_only_while_the_window_is_open`](../../services/http-gateway/tests/admin_breakglass.rs)
  - [`services/http-gateway/tests/admin_breakglass.rs::a_window_is_scoped_survives_a_restart_to_its_original_end_and_owes_a_review`](../../services/http-gateway/tests/admin_breakglass.rs)
  - [`services/http-gateway/tests/admin_breakglass.rs::alerts_are_read_by_policy_and_wait_for_a_person`](../../services/http-gateway/tests/admin_breakglass.rs)
  - [`services/http-gateway/tests/admin_breakglass.rs::a_request_is_refused_without_an_officer_and_does_not_wait_for_ever`](../../services/http-gateway/tests/admin_breakglass.rs)
- Service tests:
  - [`deploy/compose/breakglass-drill.sh:77`](../../deploy/compose/breakglass-drill.sh)
  - [`tools/mg-admin/tests/enrol.rs::the_break_glass_drill_runs_from_an_unreachable_administrator_to_the_review`](../../tools/mg-admin/tests/enrol.rs)

### `config-reconciliation` (reference)

Signed, versioned configuration with diff and rollback, and a reconciler that detects and corrects drift between declared and observed configuration.

**Until it is operable, say:** "A signed, hash-chained configuration store with diff, rollback and a drift reconciler is implemented and tested as a library (AC-AD-7). No running service is reconciled by it, and it is not a Git workflow."

**Milestone.** The configuration-store decision is recorded and a subsystem adapter runs in a service (RF-AD-3).

- Criteria: AC-AD-7
- Source:
  - [`admin/config/src/reconcile.rs:171`](../../admin/config/src/reconcile.rs)
- Tests:
  - [`admin/config/tests/ac_ad_7.rs::ac_ad_7_versioned_with_diff_and_rollback`](../../admin/config/tests/ac_ad_7.rs)

### `consoles` (reference)

Seven console interfaces: Midgard core, Forge, Mimir, Bifrost, Heimdall, Admin and Clients.

**Until it is operable, say:** "The Midgard core console can be pointed at the HTTP edge and then shows live enclosure data, its platform pages what the gateway, Forge and Bifrost say; no automated test drives it. The Admin console built the same way shows live break-glass windows and alerts and nothing else. Heimdall, Mimir, Bifrost and Forge consoles built that way show only what their services answer, Bifrost and Forge read only. The other consoles, and all of them built without it, run on built-in sample data under a demonstration banner."

**Milestone.** Each console has a backend route and a test that drives it (RF-UID-1, RF-TST-2).

- Source:
  - [`products/admin/ui/src/main.tsx:67:new AdminMock`](../../products/admin/ui/src/main.tsx)
  - [`products/admin/ui/src/main.tsx:35`](../../products/admin/ui/src/main.tsx)
  - [`products/admin/ui/src/app/routes.tsx:1`](../../products/admin/ui/src/app/routes.tsx)
  - [`tools/ci/tests/js-toolchain.test.sh`](../../tools/ci/tests/js-toolchain.test.sh)
- Tests:
  - [`services/http-gateway/tests/rc_37.rs::login_issues_a_pq_token_that_authorises_data_requests`](../../services/http-gateway/tests/rc_37.rs)
- Stated at:
  - [`CHANGELOG.md:675`](../../CHANGELOG.md)
  - [`docs/releases/v0.1.0-rc.1.md:118`](../../docs/releases/v0.1.0-rc.1.md)
  - [`docs/releases/v0.1.0-rc.2.md:134`](../../docs/releases/v0.1.0-rc.2.md)
  - [`docs/releases/v0.1.0-rc.3.md:134`](../../docs/releases/v0.1.0-rc.3.md)
  - [`docs/releases/v0.1.0-rc.4.md:134`](../../docs/releases/v0.1.0-rc.4.md)
  - [`docs/releases/v0.1.0-rc.5.md:216`](../../docs/releases/v0.1.0-rc.5.md)
  - [`docs/launch/pipeline/build-deck.js:544`](../../docs/launch/pipeline/build-deck.js)
  - [`CHANGELOG.md:690`](../../CHANGELOG.md)
  - [`CHANGELOG.md:694`](../../CHANGELOG.md)
  - [`CHANGELOG.md:781`](../../CHANGELOG.md)
  - [`README.md:144`](../../README.md)
  - [`docs/guides/RUNNING.md:141`](../../docs/guides/RUNNING.md)
  - [`docs/guides/RUNNING.md:118`](../../docs/guides/RUNNING.md)

## Mimir

### `mimir-inference-cpu` (operable)

mimir-server answers inference requests from a real model inside the enclosure: an OpenAI-compatible engine on loopback (llama.cpp on CPU), reached only over PQ-mTLS by a certified caller, with every call audited and admitted against a budget: max_tokens clamped to a ceiling, a bounded prompt, and bounded calls in flight per identity and in all. The caller's system prompt reaches the model in the family's system turn, and the family's control tokens in any text are neutralised. Each request declares the marking of the data in its prompt, which the model's declared accreditation and the caller's certified clearance must both dominate, and a served completion leaves the SHA-256 of its prompt and of its text in the ledger. An operator can disengage it while it runs, and it drains the calls in flight before reporting the stop.

**Limit.** One model has been served: IBM Granite 3.3 2B Instruct on CPU. The caller receives one whole completion, not a token stream. A completion the sidecar is generating cannot be cancelled: it fails after the inference timeout passes with nothing read, and its slot is then free. The prompt and completion cross the loopback to the engine in clear, inside a network namespace only mimir-server and the engine share (a recorded trust assumption). The ledger keeps digests of the prompt and completion, not copies.

- Source:
  - [`mimir/model-server/src/backends/openai_compat.rs:60`](../../mimir/model-server/src/backends/openai_compat.rs)
  - [`mimir/model-server/src/handler.rs:519`](../../mimir/model-server/src/handler.rs)
  - [`mimir/mimir-server/src/main.rs:306`](../../mimir/mimir-server/src/main.rs)
  - [`mimir/model-server/src/backends/openai_compat.rs:203`](../../mimir/model-server/src/backends/openai_compat.rs)
  - [`mimir/model-server/src/marking.rs:1`](../../mimir/model-server/src/marking.rs)
- Tests:
  - [`mimir/mimir-server/tests/serve.rs::inference_is_served_over_pqmtls_audited_and_survives_a_restart`](../../mimir/mimir-server/tests/serve.rs)
  - [`mimir/model-server/tests/security_admission.rs::max_tokens_is_clamped_to_the_ceiling`](../../mimir/model-server/tests/security_admission.rs)
  - [`mimir/model-server/tests/security_admission.rs::oversized_prompt_is_refused_and_audited`](../../mimir/model-server/tests/security_admission.rs)
  - [`mimir/model-server/tests/security_admission.rs::third_concurrent_call_for_one_identity_is_busy`](../../mimir/model-server/tests/security_admission.rs)
  - [`mimir/model-server/tests/security_admission.rs::global_limit_applies_across_identities`](../../mimir/model-server/tests/security_admission.rs)
  - [`mimir/mimir-server/tests/serve.rs::a_burst_over_the_rate_limit_is_throttled`](../../mimir/mimir-server/tests/serve.rs)
  - [`mimir/model-server/tests/security_admission.rs::a_stop_lets_calls_in_flight_finish_and_counts_them`](../../mimir/model-server/tests/security_admission.rs)
  - [`mimir/mimir-server/tests/serve.rs::the_stop_file_disengages_and_removing_it_resumes`](../../mimir/mimir-server/tests/serve.rs)
  - [`mimir/mimir-server/tests/serve.rs::in_flight_completion_drains_before_stop_is_logged`](../../mimir/mimir-server/tests/serve.rs)
  - [`mimir/mimir-server/tests/serve.rs::a_signed_model_is_served_through_its_sidecar_and_a_tampered_one_never_starts`](../../mimir/mimir-server/tests/serve.rs)
  - [`mimir/model-server/src/backends/openai_compat.rs::streams_a_completion_through_the_family_template`](../../mimir/model-server/src/backends/openai_compat.rs)
  - [`mimir/mimir-server/tests/serve.rs::a_prompt_marked_above_the_model_accreditation_is_refused_and_audited`](../../mimir/mimir-server/tests/serve.rs)
- Service tests:
  - [`deploy/compose/smoke.sh:19`](../../deploy/compose/smoke.sh)
  - [`deploy/compose/granite-smoke.sh:40`](../../deploy/compose/granite-smoke.sh)
  - [`deploy/kind/smoke.sh:73`](../../deploy/kind/smoke.sh)
  - [`deploy/kind/smoke.sh:98`](../../deploy/kind/smoke.sh)
- Stated at:
  - [`CHANGELOG.md:650`](../../CHANGELOG.md)
  - [`docs/releases/v0.1.0-rc.1.md:22`](../../docs/releases/v0.1.0-rc.1.md)
  - [`docs/releases/v0.1.0-rc.2.md:38`](../../docs/releases/v0.1.0-rc.2.md)
  - [`docs/releases/v0.1.0-rc.3.md:38`](../../docs/releases/v0.1.0-rc.3.md)
  - [`docs/releases/v0.1.0-rc.4.md:38`](../../docs/releases/v0.1.0-rc.4.md)
  - [`docs/releases/v0.1.0-rc.5.md:49`](../../docs/releases/v0.1.0-rc.5.md)
  - [`docs/launch/pipeline/build-deck.js:381`](../../docs/launch/pipeline/build-deck.js)
  - [`CHANGELOG.md:665`](../../CHANGELOG.md)
  - [`CHANGELOG.md:669`](../../CHANGELOG.md)
  - [`CHANGELOG.md:756`](../../CHANGELOG.md)

### `mimir-inference-gpu` (reference)

GPU serving through vLLM, with a first token in under 800 ms.

**Until it is operable, say:** "vLLM on GPU is wired and has not been run. The 800 ms first-token objective is unvalidated; the measured figure is 325 ms for a 2B model on a 12-core CPU."

**Milestone.** RC-40.4 passes on a GPU node (RF-MI-1).

- Criteria: RC-40.4
- Source:
  - [`mimir/model-server/src/backends/gpu_docker.rs:90`](../../mimir/model-server/src/backends/gpu_docker.rs)
- Tests:
  - [`mimir/mimir-server/tests/serve.rs::a_signed_model_is_served_through_its_sidecar_and_a_tampered_one_never_starts`](../../mimir/mimir-server/tests/serve.rs)
- Stated at:
  - [`CHANGELOG.md:687`](../../CHANGELOG.md)
  - [`docs/releases/v0.1.0-rc.1.md:114`](../../docs/releases/v0.1.0-rc.1.md)
  - [`docs/releases/v0.1.0-rc.2.md:130`](../../docs/releases/v0.1.0-rc.2.md)
  - [`docs/releases/v0.1.0-rc.3.md:130`](../../docs/releases/v0.1.0-rc.3.md)
  - [`docs/releases/v0.1.0-rc.4.md:130`](../../docs/releases/v0.1.0-rc.4.md)
  - [`docs/releases/v0.1.0-rc.5.md:212`](../../docs/releases/v0.1.0-rc.5.md)
  - [`docs/launch/pipeline/build-deck.js:541`](../../docs/launch/pipeline/build-deck.js)
  - [`CHANGELOG.md:691`](../../CHANGELOG.md)
  - [`CHANGELOG.md:778`](../../CHANGELOG.md)

### `signed-model-manifest` (operable)

A model loads only from a manifest signed with ML-DSA, and its weights are checked against the signed digest before anything is served. One changed byte stops the service from starting. Revocation is enforced while the model is served, not only when it loads: a running service re-checks the manifest against the current trust key and revocation list on an interval, and stops serving when the id is revoked or the manifest no longer verifies.

**Limit.** No vendor signature is checked cryptographically; an upstream signature is recorded as unverifiable. The trust anchor is the pinned deploy/trust/model-signing.pub, never the models volume, but the key ceremony has not yet committed it, so a real model is served today only under an explicit, warned development key (stage-model.sh --development, in a trust volume of its own). The one real model served so far did not pass through the staging intake.

- Criteria: AC-MS-2
- Source:
  - [`tools/mg-model/src/main.rs:1`](../../tools/mg-model/src/main.rs)
  - [`mimir/model-server/src/artifact.rs:427`](../../mimir/model-server/src/artifact.rs)
  - [`tools/mg-model/src/main.rs:225`](../../tools/mg-model/src/main.rs)
  - [`mimir/mimir-server/src/main.rs:167`](../../mimir/mimir-server/src/main.rs)
  - [`deploy/trust/README.md`](../../deploy/trust/README.md)
  - [`deploy/compose/stage-model.sh`](../../deploy/compose/stage-model.sh)
- Tests:
  - [`mimir/model-server/tests/model_dir.rs::changed_truncated_or_swapped_weights_are_refused`](../../mimir/model-server/tests/model_dir.rs)
  - [`mimir/model-server/tests/model_dir.rs::a_verified_manifest_is_rechecked_against_the_current_key_and_revocations`](../../mimir/model-server/tests/model_dir.rs)
  - [`mimir/model-server/tests/model_dir.rs::a_revocation_list_parses_strictly`](../../mimir/model-server/tests/model_dir.rs)
  - [`tools/mg-model/tests/cli.rs::sign_without_sha256_is_a_usage_error`](../../tools/mg-model/tests/cli.rs)
  - [`tools/mg-model/tests/cli.rs::verify_refuses_a_trust_file_inside_the_model_dir`](../../tools/mg-model/tests/cli.rs)
  - [`tools/mg-model/tests/cli.rs::keygen_writes_keystore_v2_under_a_passphrase`](../../tools/mg-model/tests/cli.rs)
- Service tests:
  - [`mimir/mimir-server/tests/serve.rs::a_signed_model_is_served_through_its_sidecar_and_a_tampered_one_never_starts`](../../mimir/mimir-server/tests/serve.rs)
  - [`deploy/compose/granite-smoke.sh:31`](../../deploy/compose/granite-smoke.sh)
  - [`mimir/mimir-server/tests/serve.rs::a_revoked_model_stops_serving_within_the_interval`](../../mimir/mimir-server/tests/serve.rs)
  - [`mimir/mimir-server/tests/serve.rs::a_replaced_trust_anchor_stops_serving`](../../mimir/mimir-server/tests/serve.rs)
  - [`mimir/mimir-server/tests/serve.rs::a_trust_anchor_inside_the_model_dir_is_refused_at_start`](../../mimir/mimir-server/tests/serve.rs)
  - [`deploy/compose/granite-smoke.sh:40`](../../deploy/compose/granite-smoke.sh)
- Stated at:
  - [`CHANGELOG.md:667`](../../CHANGELOG.md)
  - [`docs/launch/pipeline/build-deck.js:380`](../../docs/launch/pipeline/build-deck.js)
  - [`CHANGELOG.md:671`](../../CHANGELOG.md)
  - [`CHANGELOG.md:758`](../../CHANGELOG.md)

### `model-family-routing` (reference)

Routing a workload to one of several model families (Mistral, Nemotron, Gemma, Granite) and hot-swapping between them without a change to the consumer. Each family's adapter places the system prompt in the family's system role (ahead of the user text where the family has none) and neutralises the family's control tokens in all text, so the only role markers are the template's own.

**Until it is operable, say:** "Routing across model families and hot-swap between them are implemented and tested as a library against a deterministic engine (AC-MS-9). The running inference service serves one model; one real model, IBM Granite 3.3 2B on CPU, has been served end to end."

**Milestone.** RF-CA-8: mimir-server uses the router with more than one real model.

- Criteria: AC-MS-4, AC-MS-9
- Source:
  - [`mimir/model-server/src/router.rs:28`](../../mimir/model-server/src/router.rs)
  - [`mimir/model-server/src/adapter.rs:27`](../../mimir/model-server/src/adapter.rs)
  - [`mimir/model-server/src/adapter.rs:74`](../../mimir/model-server/src/adapter.rs)
- Tests:
  - [`mimir/model-server/tests/router.rs::ac_ms_4_workload_routes_to_the_right_family_no_consumer_change`](../../mimir/model-server/tests/router.rs)
  - [`mimir/model-server/tests/security_adapter_tokens.rs::injected_control_tokens_survive_only_as_literals`](../../mimir/model-server/tests/security_adapter_tokens.rs)
  - [`mimir/model-server/tests/security_adapter_tokens.rs::granite_and_nemotron_carry_the_system_text_in_their_system_turn`](../../mimir/model-server/tests/security_adapter_tokens.rs)
  - [`mimir/model-server/tests/security_adapter_tokens.rs::an_empty_system_text_renders_the_single_turn_shape`](../../mimir/model-server/tests/security_adapter_tokens.rs)
- Stated at:
  - [`GETTING_STARTED.md:283`](../../GETTING_STARTED.md)

### `grounded-retrieval` (reference)

Grounding an answer in the object fabric: a retrieval plan over declared types, with every claim bound to a citation, and a refusal when a task cannot be grounded.

**Until it is operable, say:** "Grounded, cited retrieval over the object fabric is implemented and tested as a library (AC-MI-2). Nothing routes a request to it: the running inference service answers a prompt without retrieval."

**Milestone.** A service hosts the retriever and the agent runtime (RF-MI-4).

- Criteria: AC-MI-2
- Source:
  - [`mimir/oag-retriever/src/ground.rs:35`](../../mimir/oag-retriever/src/ground.rs)
- Tests:
  - [`mimir/oag-retriever/tests/grounding.rs::grounding_binds_citations_and_ranks_by_relevance`](../../mimir/oag-retriever/tests/grounding.rs)
  - [`mimir/agent-runtime/tests/ac_mi_2.rs::ungroundable_task_refuses_without_fabricating`](../../mimir/agent-runtime/tests/ac_mi_2.rs)

### `agent-runtime` (operable)

A governed agent loop: plan, ground, assemble (untrusted grounding, memory, history and user text as delimited, provenance-tagged data that cannot forge a layer header), guard the answer and every proposed action, refuse an action the catalogue does not declare or whose parameters fall outside its declared keys and bounds, evaluate, check reversibility, pass a human gate for consequential or irreversible actions, audit, then execute. The gateway hosts it: a signed-in user's turn is grounded in the fabric under their own clearance and purpose, with the tools policy gives them; the model is Mimir's over PQ-mTLS, its answer read as the output contract and anything else a refusal; nothing it proposes runs in the turn: each action is suspended in the enclosure's ledger, a human-gated one opening an approval decided with a one-time code, and runs only after that decision (or, for an ungated action, the user's confirmation), through the same path as any gated action, its approval redeemed; an executed action that only replaced objects can be undone once, unless they changed since.

**Limit.** The loop acts only through the object fabric's catalog actions; Forge and Bifrost executors are not wired, so the agent cannot act on them at all. Proposals are held in the gateway's memory: after a restart an approved one is redeemable through POST /actions, not the agent routes. Undo covers actions that only replaced existing objects. A served model is only as useful as its adherence to the output contract, and no recorded run with the Granite model exists yet; the development gateway uses the deterministic reference agent. A question carries its asker's clearance, so with the default accreditation and gateway certificate anyone cleared above open is refused. The Mimir console built with VITE_GATEWAY=http has the agent, the user's turns, the checks and the model; Logic and governed feedback are not served.

- Criteria: AC-MI-3
- Source:
  - [`mimir/agent-runtime/src/govloop.rs:368`](../../mimir/agent-runtime/src/govloop.rs)
  - [`mimir/agent-runtime/src/govloop.rs:190`](../../mimir/agent-runtime/src/govloop.rs)
  - [`mimir/agent-runtime/src/assembly.rs:348`](../../mimir/agent-runtime/src/assembly.rs)
  - [`mimir/agent-runtime/src/govloop.rs:585`](../../mimir/agent-runtime/src/govloop.rs)
  - [`mimir/agent-runtime/src/govloop.rs:739`](../../mimir/agent-runtime/src/govloop.rs)
  - [`mimir/agent-runtime/src/govloop.rs:878`](../../mimir/agent-runtime/src/govloop.rs)
  - [`mimir/agent-runtime/src/govloop.rs:947`](../../mimir/agent-runtime/src/govloop.rs)
  - [`mimir/agent-runtime/src/mimir_model.rs:42`](../../mimir/agent-runtime/src/mimir_model.rs)
  - [`mimir/agent-runtime/src/mimir_model.rs:106`](../../mimir/agent-runtime/src/mimir_model.rs)
  - [`services/fabric/src/fabric.rs:283`](../../services/fabric/src/fabric.rs)
  - [`services/fabric/src/fabric.rs:306`](../../services/fabric/src/fabric.rs)
  - [`services/http-gateway/src/lib.rs:1963`](../../services/http-gateway/src/lib.rs)
  - [`services/http-gateway/src/lib.rs:2112`](../../services/http-gateway/src/lib.rs)
  - [`services/http-gateway/src/agent.rs:229`](../../services/http-gateway/src/agent.rs)
  - [`services/http-gateway/src/enclosure.rs:700`](../../services/http-gateway/src/enclosure.rs)
  - [`services/http-gateway/src/enclosure.rs:749`](../../services/http-gateway/src/enclosure.rs)
  - [`services/http-gateway/src/enclosure.rs:771`](../../services/http-gateway/src/enclosure.rs)
- Tests:
  - [`mimir/agent-runtime/tests/ac_mi_3.rs::mutation_is_denied_when_human_denies`](../../mimir/agent-runtime/tests/ac_mi_3.rs)
  - [`mimir/agent-runtime/tests/ac_mi_3.rs::irreversible_action_forces_human_even_if_preauthorised`](../../mimir/agent-runtime/tests/ac_mi_3.rs)
  - [`mimir/agent-runtime/tests/ac_mi_3.rs::malicious_action_params_halt_the_turn`](../../mimir/agent-runtime/tests/ac_mi_3.rs)
  - [`mimir/agent-runtime/tests/ac_mi_3.rs::unknown_param_key_is_rejected_before_the_gate`](../../mimir/agent-runtime/tests/ac_mi_3.rs)
  - [`mimir/agent-runtime/tests/ac_mi_3.rs::oversized_param_value_is_rejected`](../../mimir/agent-runtime/tests/ac_mi_3.rs)
  - [`mimir/agent-runtime/tests/ac_mi_3.rs::a_suspended_action_runs_only_when_a_person_later_approves`](../../mimir/agent-runtime/tests/ac_mi_3.rs)
  - [`mimir/agent-runtime/tests/ac_mi_3.rs::thinking_records_nothing_and_a_halt_is_recorded_at_the_gate`](../../mimir/agent-runtime/tests/ac_mi_3.rs)
  - [`mimir/agent-runtime/src/mimir_model.rs::the_contract_is_read_and_the_prompt_declares_the_callers_clearance`](../../mimir/agent-runtime/src/mimir_model.rs)
  - [`mimir/agent-runtime/src/mimir_model.rs::anything_but_the_contract_is_a_refusal`](../../mimir/agent-runtime/src/mimir_model.rs)
  - [`mimir/agent-runtime/tests/prompt_delimiting.rs::forged_header_in_grounding_is_data`](../../mimir/agent-runtime/tests/prompt_delimiting.rs)
  - [`mimir/agent-runtime/tests/prompt_delimiting.rs::forged_header_in_user_memory_history_is_data`](../../mimir/agent-runtime/tests/prompt_delimiting.rs)
  - [`mimir/agent-runtime/tests/prompt_delimiting.rs::token_accounting_is_exact_with_blocks`](../../mimir/agent-runtime/tests/prompt_delimiting.rs)
  - [`services/fabric/tests/fabric.rs::an_action_that_replaced_objects_is_undone_unless_they_changed_since`](../../services/fabric/tests/fabric.rs)
  - [`services/http-gateway/tests/agent_loop.rs::a_gated_proposal_runs_once_approved_and_can_be_undone_once`](../../services/http-gateway/tests/agent_loop.rs)
  - [`services/http-gateway/tests/agent_loop.rs::a_rejected_approval_denies_the_proposal_and_nothing_runs`](../../services/http-gateway/tests/agent_loop.rs)
  - [`services/http-gateway/tests/agent_loop.rs::an_ungated_proposal_runs_only_when_confirmed_and_can_be_withdrawn`](../../services/http-gateway/tests/agent_loop.rs)
  - [`services/http-gateway/tests/agent_loop.rs::proposals_are_the_users_own_and_tools_are_what_policy_gives_them`](../../services/http-gateway/tests/agent_loop.rs)
- Service tests:
  - [`services/http-gateway/tests/agent_loop.rs::the_served_gateway_runs_a_turn_and_its_proposal_over_http`](../../services/http-gateway/tests/agent_loop.rs)

### `guardrails` (reference)

Input guardrails against prompt injection, applied to each untrusted item (grounding fact, memory item, history turn, user message) before composition, never to the trusted system, contract, policy or tool layers, which are never rewritten: a deterministic pre-filter with de-obfuscation that exempts identifiers and hashes, a classifier seam with no shipped implementation, and rewriting of only the item that can be made safe; the same pre-filter screens the agent's whole output, proposed actions included; and every prompt assembler places untrusted text only in indented, provenance-tagged DATA blocks with control and zero-width characters removed, each field bounded and the per-request boundary neutralised.

**Until it is operable, say:** "Input guardrails and prompt delimiting are implemented and tested as a library against a small hand-written corpus. The pre-filter is applied per untrusted item and trusted layers are never rewritten. The classifier seam has no shipped implementation (only test doubles implement it), the data-handling rule the model is given is advisory, and no running service applies the guardrails."

**Milestone.** A classifier served by the model plane, a corpus with a stated block rate, and a service that applies them (RF-MI-7).

- Source:
  - [`mimir/agent-runtime/src/assembly.rs:302`](../../mimir/agent-runtime/src/assembly.rs)
  - [`mimir/agent-runtime/src/defend.rs:620`](../../mimir/agent-runtime/src/defend.rs)
  - [`mimir/prompts/src/delimit.rs:245`](../../mimir/prompts/src/delimit.rs)
- Tests:
  - [`mimir/agent-runtime/tests/guardrail_scope.rs::sanitise_rewrites_only_the_offending_item`](../../mimir/agent-runtime/tests/guardrail_scope.rs)
  - [`mimir/agent-runtime/tests/guardrail_scope.rs::trusted_layers_are_never_inspected`](../../mimir/agent-runtime/tests/guardrail_scope.rs)
  - [`mimir/agent-runtime/tests/guardrail_scope.rs::data_word_in_grounding_no_longer_blocks_the_turn`](../../mimir/agent-runtime/tests/guardrail_scope.rs)
  - [`mimir/agent-runtime/tests/guardrail_scope.rs::object_id_and_hash_are_not_sanitised`](../../mimir/agent-runtime/tests/guardrail_scope.rs)
  - [`mimir/agent-runtime/tests/guardrail_scope.rs::injection_in_user_message_still_blocks`](../../mimir/agent-runtime/tests/guardrail_scope.rs)
  - [`mimir/agent-runtime/tests/guardrail_paraphrase.rs::obfuscated_paraphrases_are_blocked_even_though_not_literal_entries`](../../mimir/agent-runtime/tests/guardrail_paraphrase.rs)
  - [`mimir/agent-runtime/tests/guardrail_paraphrase.rs::sanitise_rewrites_the_prompt_instead_of_passing_it_through`](../../mimir/agent-runtime/tests/guardrail_paraphrase.rs)
  - [`mimir/agent-runtime/tests/prompt_delimiting.rs::control_and_zero_width_characters_are_removed`](../../mimir/agent-runtime/tests/prompt_delimiting.rs)
  - [`mimir/agent-runtime/tests/prompt_delimiting.rs::boundary_collision_is_neutralised`](../../mimir/agent-runtime/tests/prompt_delimiting.rs)
  - [`mimir/agent-runtime/tests/prompt_delimiting.rs::oversized_field_is_bounded`](../../mimir/agent-runtime/tests/prompt_delimiting.rs)
  - [`mimir/agent-runtime/tests/prompt_delimiting.rs::data_handling_rule_is_in_system_block`](../../mimir/agent-runtime/tests/prompt_delimiting.rs)
  - [`bifrost/risk/tests/prompt_delimiting.rs::forged_header_in_release_context_is_data`](../../bifrost/risk/tests/prompt_delimiting.rs)
  - [`clients/inference/tests/prompt_delimiting.rs::forged_header_in_user_message_or_context_id_is_data`](../../clients/inference/tests/prompt_delimiting.rs)

### `evals` (reference)

An evaluation suite for the AI touchpoints, recorded per evaluation and per model family.

**Until it is operable, say:** "The evaluation suites are implemented and run as tests against deterministic stand-ins for four model families. No evaluation has been run against a real model."

**Milestone.** An evaluation runner drives the suites through mimir-server against a real model (RF-MI-6).

- Source:
  - [`mimir/agent-runtime/src/evals.rs:511`](../../mimir/agent-runtime/src/evals.rs)
- Tests:
  - [`mimir/agent-runtime/tests/eval_matrix.rs::eval_matrix_scores_each_family_distinctly_and_reports_per_eval_family`](../../mimir/agent-runtime/tests/eval_matrix.rs)

## Forge

### `forge-connectors` (operable)

forge-worker syncs delimited files, PostgreSQL and S3-compatible stores into sealed, versioned datasets, resuming from a checkpoint, then projects the rows onto the ontology and into the object fabric over PQ-mTLS. Each connector is held to an egress policy naming the exact host and port.

**Limit.** The Kafka connector has been tested only against a fake broker. The PostgreSQL connector has no TLS and cannot use the egress broker before PostgreSQL 17. Connector errors carry an error class and hashed references, not hosts or secret names.

- Source:
  - [`forge/worker/src/lib.rs:10`](../../forge/worker/src/lib.rs)
  - [`forge/connector-sdk/src/connector.rs:84`](../../forge/connector-sdk/src/connector.rs)
  - [`forge/connector-sdk/src/error.rs:1`](../../forge/connector-sdk/src/error.rs)
  - [`forge/connector-sdk/src/http.rs:127`](../../forge/connector-sdk/src/http.rs)
  - [`forge/connector-sdk/src/wire.rs:80`](../../forge/connector-sdk/src/wire.rs)
- Tests:
  - [`forge/engine/tests/rc_27.rs::rc_27_egress_violating_connector_is_blocked`](../../forge/engine/tests/rc_27.rs)
  - [`forge/connector-sdk/tests/security_wire.rs::connector_errors_redact_hosts_secret_names_and_server_text`](../../forge/connector-sdk/tests/security_wire.rs)
  - [`forge/connector-sdk/tests/http_bounds.rs::a_chunk_size_that_wraps_usize_is_refused_as_data`](../../forge/connector-sdk/tests/http_bounds.rs)
  - [`forge/connector-sdk/tests/http_bounds.rs::a_chunk_size_beyond_u64_is_malformed`](../../forge/connector-sdk/tests/http_bounds.rs)
  - [`forge/connector-sdk/tests/http_bounds.rs::a_chunk_larger_than_the_remaining_budget_is_refused`](../../forge/connector-sdk/tests/http_bounds.rs)
  - [`forge/connector-sdk/tests/http_bounds.rs::two_legitimate_chunks_reassemble_exactly`](../../forge/connector-sdk/tests/http_bounds.rs)
  - [`forge/connector-sdk/src/wire.rs::scram_refuses_an_iteration_count_above_the_ceiling`](../../forge/connector-sdk/src/wire.rs)
  - [`forge/connector-sdk/src/wire.rs::scram_boundary_counts`](../../forge/connector-sdk/src/wire.rs)
- Service tests:
  - [`forge/worker/tests/sync.rs::the_worker_syncs_versioned_datasets_into_the_enclosure_over_the_mesh`](../../forge/worker/tests/sync.rs)
  - [`deploy/compose/smoke.sh:50`](../../deploy/compose/smoke.sh)
  - [`deploy/kind/smoke.sh:105`](../../deploy/kind/smoke.sh)
  - [`deploy/kind/smoke.sh:130`](../../deploy/kind/smoke.sh)
- Stated at:
  - [`CHANGELOG.md:645`](../../CHANGELOG.md)
  - [`docs/releases/v0.1.0-rc.1.md:20`](../../docs/releases/v0.1.0-rc.1.md)
  - [`docs/releases/v0.1.0-rc.2.md:36`](../../docs/releases/v0.1.0-rc.2.md)
  - [`docs/releases/v0.1.0-rc.3.md:36`](../../docs/releases/v0.1.0-rc.3.md)
  - [`docs/releases/v0.1.0-rc.4.md:36`](../../docs/releases/v0.1.0-rc.4.md)
  - [`docs/releases/v0.1.0-rc.5.md:47`](../../docs/releases/v0.1.0-rc.5.md)
  - [`docs/launch/pipeline/build-deck.js:367`](../../docs/launch/pipeline/build-deck.js)
  - [`CHANGELOG.md:660`](../../CHANGELOG.md)
  - [`CHANGELOG.md:664`](../../CHANGELOG.md)
  - [`CHANGELOG.md:751`](../../CHANGELOG.md)

### `forge-compute-engine` (reference)

A partitioned compute engine in Rust: filter, derive, join, aggregate, sort and window, with a hash shuffle and spill to disk.

**Until it is operable, say:** "A partitioned compute engine with join, aggregate, sort, window and spill to disk is implemented and tested as a library. The running Forge worker syncs and projects rows; it does not run pipelines on the engine."

**Milestone.** forge-worker executes a pipeline on the engine (RF-F-1, RF-F-3).

- Source:
  - [`forge/engine/src/partitioned.rs:56`](../../forge/engine/src/partitioned.rs)
- Tests:
  - [`forge/engine/tests/partitioned.rs::partitioned_matches_reference_with_shuffle_and_spill`](../../forge/engine/tests/partitioned.rs)
  - [`forge/engine/tests/relational.rs::inner_join_then_aggregate`](../../forge/engine/tests/relational.rs)
- Stated at:
  - [`CHANGELOG.md:706`](../../CHANGELOG.md)
  - [`docs/launch/pipeline/build-deck.js:371`](../../docs/launch/pipeline/build-deck.js)
  - [`CHANGELOG.md:710`](../../CHANGELOG.md)
  - [`CHANGELOG.md:797`](../../CHANGELOG.md)

### `forge-data-expectations` (reference)

Data-quality expectations that run on a build and block promotion when they fail.

**Until it is operable, say:** "Expectation checks with a promotion gate are implemented and tested as a library (forge/health). The running Forge worker does not evaluate them: a schema change fails the sync, and there is no quarantine."

**Milestone.** forge-worker runs expectations and quarantines failing records (RF-F-4).

- Source:
  - [`forge/health/src/gate.rs:1`](../../forge/health/src/gate.rs)
- Tests:
  - [`forge/health/tests/ac_f_3.rs::failing_expectation_blocks_promotion_and_reports`](../../forge/health/tests/ac_f_3.rs)

### `multimodal-ingest` (spec)

Ingest of imagery, audio and video, with georeferencing, captioning and transcription.

**Until it is operable, say:** "Forge ingests tabular data from files, PostgreSQL, S3-compatible stores and Kafka. Ingest of imagery, audio and video, with georeferencing, captioning and transcription, is not implemented and is not yet specified in a SAD."

**Milestone.** RF-CA-12: a SAD change first, then the implementation.


## Bifrost

### `bifrost-fleet` (operable)

bifrost-fleet records each installation's version, liveness and drift from its channel. An agent checks in over PQ-mTLS, every request is authorised and audited, and fleet state survives a restart. A check-in must name a configured channel and the installation's registered channel (only an operator moves it), report fields are bounded, check-ins are rate limited per identity, and the journal records changes and is compacted.

**Limit.** Installing, verifying and rolling back releases is the bifrost-fleet-rollout row.

- Source:
  - [`bifrost/fleet-server/src/lib.rs:238`](../../bifrost/fleet-server/src/lib.rs)
  - [`bifrost/fleet/src/lib.rs:199`](../../bifrost/fleet/src/lib.rs)
  - [`bifrost/fleet/src/agent.rs:19`](../../bifrost/fleet/src/agent.rs)
  - [`bifrost/fleet/src/durable.rs:255`](../../bifrost/fleet/src/durable.rs)
  - [`bifrost/fleet-server/src/main.rs:90`](../../bifrost/fleet-server/src/main.rs)
  - [`bifrost/fleet-server/src/lib.rs:214`](../../bifrost/fleet-server/src/lib.rs)
- Tests:
  - [`bifrost/fleet/tests/durable_restart.rs::fleet_state_survives_restart`](../../bifrost/fleet/tests/durable_restart.rs)
  - [`bifrost/fleet/tests/security_checkin.rs::oversized_and_control_fields_are_refused_by_the_decoder`](../../bifrost/fleet/tests/security_checkin.rs)
  - [`bifrost/fleet/tests/security_checkin.rs::a_check_in_on_an_unconfigured_channel_is_refused`](../../bifrost/fleet/tests/security_checkin.rs)
  - [`bifrost/fleet/tests/security_checkin.rs::an_installation_keeps_its_registered_channel`](../../bifrost/fleet/tests/security_checkin.rs)
  - [`bifrost/fleet/tests/security_checkin.rs::unchanged_check_ins_do_not_grow_the_journal`](../../bifrost/fleet/tests/security_checkin.rs)
  - [`bifrost/fleet/tests/security_checkin.rs::compaction_bounds_the_journal_and_state_survives`](../../bifrost/fleet/tests/security_checkin.rs)
- Service tests:
  - [`bifrost/fleet-server/tests/serve.rs::agents_check_in_operators_read_the_fleet_and_it_survives_a_restart`](../../bifrost/fleet-server/tests/serve.rs)
  - [`bifrost/fleet-server/tests/serve.rs::the_gateway_relays_a_users_read_of_the_fleet_and_nothing_else`](../../bifrost/fleet-server/tests/serve.rs)
  - [`deploy/compose/smoke.sh:31`](../../deploy/compose/smoke.sh)
  - [`deploy/kind/smoke.sh:87`](../../deploy/kind/smoke.sh)
  - [`deploy/kind/smoke.sh:112`](../../deploy/kind/smoke.sh)
- Stated at:
  - [`docs/launch/pipeline/build-deck.js:405`](../../docs/launch/pipeline/build-deck.js)

### `bifrost-fleet-rollout` (operable)

bifrost-fleet drives ringed rollouts against real agents. Each host is handed assignments signed by the fleet manager's mesh identity, bound to that host and fleet, expiring, and never acted on twice. bifrost-agent verifies the release itself, against the release anchors and the trust bundle, and switches to it with one rename. It switches back on its own if the health check fails, and it reports drift from the installed digest. A ring is promoted only once every member is healthy on the new version and has stayed so for the soak. No more installs are in flight than the rollout allows. A failure in any reached ring rolls every reached ring back. A kill switch, engaged and cleared under dual control, halts every rollout.

**Limit.** Rings are taken in installation-id order by size, not chosen by node attributes. Promotion and abort read the agents' health flag, not error rate or SLO burn (RF-OBS-1). One failure aborts a rollout; there is no configurable failure threshold. Freeze windows, service ordering and assignments carried to a disconnected site on removable media are not implemented (RF-B-2, RF-B-3).

- Criteria: AC-RF-B-2a, AC-RF-B-2b, AC-RF-B-2c, AC-RF-B-2d, AC-RF-B-2e, AC-RF-B-2f, AC-RF-B-3a, AC-RF-B-3b, AC-RF-B-3c, AC-RF-B-3d
- Source:
  - [`bifrost/fleet/src/assignment.rs:222:pub fn verify`](../../bifrost/fleet/src/assignment.rs)
  - [`bifrost/fleet/src/install.rs:180:pub fn apply`](../../bifrost/fleet/src/install.rs)
  - [`bifrost/fleet/src/install.rs:401:pub fn drift`](../../bifrost/fleet/src/install.rs)
  - [`bifrost/fleet/src/campaign.rs:423:pub fn plan_rollout`](../../bifrost/fleet/src/campaign.rs)
  - [`bifrost/fleet/src/campaign.rs:498:pub fn plan_switch`](../../bifrost/fleet/src/campaign.rs)
  - [`bifrost/fleet/src/campaign.rs:553:pub fn directive_for`](../../bifrost/fleet/src/campaign.rs)
  - [`bifrost/fleet/src/campaign.rs:761:fn advance_all`](../../bifrost/fleet/src/campaign.rs)
  - [`bifrost/fleet/src/durable.rs:337:pub fn issue`](../../bifrost/fleet/src/durable.rs)
  - [`bifrost/fleet-server/src/lib.rs:397:pub fn fetch_assignment`](../../bifrost/fleet-server/src/lib.rs)
  - [`bifrost/fleet-server/src/bin/bifrost-agent.rs:296:fn apply`](../../bifrost/fleet-server/src/bin/bifrost-agent.rs)
- Tests:
  - [`bifrost/fleet/tests/rollout_agent.rs::assignments_are_signed_bound_to_one_installation_and_expire`](../../bifrost/fleet/tests/rollout_agent.rs)
  - [`bifrost/fleet/tests/rollout_agent.rs::a_replayed_assignment_is_never_acted_on_twice`](../../bifrost/fleet/tests/rollout_agent.rs)
  - [`bifrost/fleet/tests/rollout_agent.rs::a_release_is_staged_verified_and_switched_with_one_rename`](../../bifrost/fleet/tests/rollout_agent.rs)
  - [`bifrost/fleet/tests/rollout_agent.rs::the_host_refuses_a_tampered_artefact_whatever_the_manager_says`](../../bifrost/fleet/tests/rollout_agent.rs)
  - [`bifrost/fleet/tests/rollout_agent.rs::a_failed_health_check_switches_back_without_the_manager`](../../bifrost/fleet/tests/rollout_agent.rs)
  - [`bifrost/fleet/tests/rollout_agent.rs::a_changed_running_release_is_reported_as_drift`](../../bifrost/fleet/tests/rollout_agent.rs)
  - [`bifrost/fleet/tests/rollout_agent.rs::a_rollout_reaches_each_ring_only_after_the_one_before_is_healthy`](../../bifrost/fleet/tests/rollout_agent.rs)
  - [`bifrost/fleet/tests/rollout_agent.rs::a_failure_in_a_reached_ring_rolls_every_reached_ring_back`](../../bifrost/fleet/tests/rollout_agent.rs)
  - [`bifrost/fleet/tests/rollout_agent.rs::the_kill_switch_halts_every_rollout_and_moves_only_under_dual_control`](../../bifrost/fleet/tests/rollout_agent.rs)
  - [`bifrost/fleet/tests/rollout_agent.rs::rollouts_the_kill_switch_and_sequence_numbers_survive_a_restart`](../../bifrost/fleet/tests/rollout_agent.rs)
  - [`bifrost/fleet/tests/rollout_agent.rs::a_ring_is_promoted_only_after_it_has_soaked_healthy`](../../bifrost/fleet/tests/rollout_agent.rs)
  - [`bifrost/fleet/tests/rollout_agent.rs::no_more_installs_are_in_flight_than_the_rollout_allows`](../../bifrost/fleet/tests/rollout_agent.rs)
- Service tests:
  - [`bifrost/fleet-server/tests/rollout.rs::a_ringed_rollout_installs_rolls_back_and_halts_on_real_hosts`](../../bifrost/fleet-server/tests/rollout.rs)

### `bifrost-rollout` (reference)

Ring-by-ring rollout with health gates between rings and automatic rollback, without downtime.

**Until it is operable, say:** "Rolling and blue-green upgrade logic with health-gated rollback is implemented and tested as a library (AC-M-7, AC-B-2). Only roll_out_live observes availability, from live install counts; the roll_out model reports the fleet size by construction and is not evidence of zero downtime. Deployed services run one replica each and restart on their recovered state (RC-40.1); upgrading one interrupts it."

**Milestone.** RF-CA-9, after the replica-model decision: blue-green promotion without downtime on a real fleet. The fleet manager already drives ringed rollouts against real agents (bifrost-fleet-rollout), switching each host by one rename rather than blue-green.

- Criteria: AC-M-7, AC-B-2
- Source:
  - [`bifrost/rollout/src/orchestrator.rs:160:fn roll_out_live`](../../bifrost/rollout/src/orchestrator.rs)
- Tests:
  - [`services/scheduler/tests/rollout_real.rs::rolling_upgrade_serves_every_request_with_real_replicas`](../../services/scheduler/tests/rollout_real.rs)
- Stated at:
  - [`docs/releases/v0.1.0-rc.1.md:119`](../../docs/releases/v0.1.0-rc.1.md)
  - [`docs/releases/v0.1.0-rc.2.md:135`](../../docs/releases/v0.1.0-rc.2.md)
  - [`docs/releases/v0.1.0-rc.3.md:135`](../../docs/releases/v0.1.0-rc.3.md)
  - [`docs/releases/v0.1.0-rc.4.md:135`](../../docs/releases/v0.1.0-rc.4.md)
  - [`docs/releases/v0.1.0-rc.5.md:217`](../../docs/releases/v0.1.0-rc.5.md)
  - [`docs/launch/pipeline/build-deck.js:545`](../../docs/launch/pipeline/build-deck.js)

### `air-gap-bundle` (operable)

mg-bundle packs gate-verified artefacts into one signed bundle and imports it offline, verifying every artefact, a chunk at a time so that model weights are never held in memory. A refused import leaves nothing behind.

**Limit.** A release's bundle carries its binaries, images, chart, signed values and installer, and the external images, and install.sh installs from it alone; that is tested with stub tools only. No install from a real bundle into a real registry or cluster has been run, and an import returns no signed receipt.

- Criteria: AC-B-3, AC-MS-3
- Source:
  - [`bifrost/bundle/src/stream.rs:151`](../../bifrost/bundle/src/stream.rs)
  - [`deploy/air-gap-bundle/install.sh:110`](../../deploy/air-gap-bundle/install.sh)
  - [`deploy/images/externals.lock`](../../deploy/images/externals.lock)
  - [`tools/ci/tests/air-gap-bundle.test.sh`](../../tools/ci/tests/air-gap-bundle.test.sh)
  - [`tools/ci/tests/release-bundle.test.sh`](../../tools/ci/tests/release-bundle.test.sh)
- Tests:
  - [`bifrost/bundle/tests/streaming.rs::damage_is_located_and_a_forged_chunk_is_still_refused`](../../bifrost/bundle/tests/streaming.rs)
  - [`bifrost/bundle/tests/security_counts.rs::a_hostile_entry_count_is_refused_not_allocated`](../../bifrost/bundle/tests/security_counts.rs)
  - [`bifrost/bundle/tests/security_counts.rs::a_hostile_artefact_count_is_refused`](../../bifrost/bundle/tests/security_counts.rs)
- Service tests:
  - [`tools/mg-bundle/tests/cli.rs::a_bundle_from_a_sealed_keystore_imports_offline_and_refuses_everything_else`](../../tools/mg-bundle/tests/cli.rs)
  - [`tools/mg-bundle/tests/cli.rs::image_archives_and_deploy_files_pack_and_import_byte_for_byte`](../../tools/mg-bundle/tests/cli.rs)
- Stated at:
  - [`CHANGELOG.md:408`](../../CHANGELOG.md)
  - [`docs/releases/v0.1.0-rc.1.md:25`](../../docs/releases/v0.1.0-rc.1.md)
  - [`docs/releases/v0.1.0-rc.2.md:41`](../../docs/releases/v0.1.0-rc.2.md)
  - [`docs/releases/v0.1.0-rc.3.md:41`](../../docs/releases/v0.1.0-rc.3.md)
  - [`docs/releases/v0.1.0-rc.4.md:41`](../../docs/releases/v0.1.0-rc.4.md)
  - [`docs/releases/v0.1.0-rc.5.md:52`](../../docs/releases/v0.1.0-rc.5.md)
  - [`docs/compliance/GA_READINESS.md:77`](../../docs/compliance/GA_READINESS.md)
  - [`CHANGELOG.md:236`](../../CHANGELOG.md)

## Heimdall

### `heimdall-feed-and-picture` (operable)

heimdall-feed accepts an observation only over PQ-mTLS, only from the feed whose certified identity it carries (or one the feed registry delegates to it), and only with a valid signature over bytes that include the feed's monotonic sequence. Once the signature verifies, an observation is accepted only if its sequence is above the feed's last, its time is within a bounded window around the server's receipt time and its id is not among the feed's last 4,096; each feed's last sequence is sealed at rest, so a replay is refused across requests and restarts, and the picture exposes per-entity staleness. Observations that share an entity key fuse into one tracked entity, and the picture is sealed at rest and recovered at restart. The picture is bounded (entity, per-feed and attribute caps with stale-track eviction), persisted as a sealed per-entity journal with compaction, read in pages that never exceed the mesh frame cap, and Ingest is rate limited per identity.

**Limit.** A timestamp inside the accepted window is still the feed's own assertion. A feed that restarts its sequence below its last is refused until it continues above it or is re-registered.

- Source:
  - [`heimdall/feed-server/src/lib.rs:349`](../../heimdall/feed-server/src/lib.rs)
  - [`heimdall/store/src/picture_store.rs:115`](../../heimdall/store/src/picture_store.rs)
  - [`heimdall/feed-server/src/lib.rs:810`](../../heimdall/feed-server/src/lib.rs)
  - [`heimdall/feed-server/src/lib.rs:336`](../../heimdall/feed-server/src/lib.rs)
  - [`heimdall/feed-server/src/lib.rs:398`](../../heimdall/feed-server/src/lib.rs)
  - [`heimdall/feed-gateway/src/authenticator.rs:138`](../../heimdall/feed-gateway/src/authenticator.rs)
  - [`heimdall/feed-gateway/src/replay.rs:105`](../../heimdall/feed-gateway/src/replay.rs)
  - [`heimdall/feed-server/src/lib.rs:190`](../../heimdall/feed-server/src/lib.rs)
- Tests:
  - [`heimdall/picture-sync/tests/rc_26.rs::rc_26_unsigned_feed_is_rejected_at_the_boundary`](../../heimdall/picture-sync/tests/rc_26.rs)
  - [`heimdall/feed-server/tests/limits.rs::a_flood_of_distinct_keys_ten_times_the_cap_keeps_the_picture_bounded`](../../heimdall/feed-server/tests/limits.rs)
  - [`heimdall/feed-server/tests/limits.rs::read_picture_pages_never_exceed_the_frame_cap`](../../heimdall/feed-server/tests/limits.rs)
  - [`heimdall/feed-server/tests/limits.rs::oversized_attributes_are_malformed`](../../heimdall/feed-server/tests/limits.rs)
  - [`heimdall/feed-server/tests/limits.rs::hidden_layers_are_filtered_unless_asked`](../../heimdall/feed-server/tests/limits.rs)
  - [`heimdall/store/tests/durable_restart.rs::each_upsert_appends_one_frame_and_the_file_grows_by_one_entity_not_the_picture`](../../heimdall/store/tests/durable_restart.rs)
  - [`heimdall/store/tests/durable_restart.rs::compaction_shrinks_the_journal_and_the_picture_survives_restart`](../../heimdall/store/tests/durable_restart.rs)
  - [`heimdall/store/tests/durable_restart.rs::a_removed_entity_stays_removed_after_restart`](../../heimdall/store/tests/durable_restart.rs)
  - [`heimdall/store/tests/durable_restart.rs::a_picture_sealed_whole_by_an_earlier_build_opens_and_compacts_back_to_that_format`](../../heimdall/store/tests/durable_restart.rs)
  - [`heimdall/feed-server/tests/ingest_window.rs::an_observation_ten_years_ahead_is_refused_and_audited`](../../heimdall/feed-server/tests/ingest_window.rs)
  - [`heimdall/feed-server/tests/ingest_window.rs::an_observation_older_than_the_retention_window_is_refused`](../../heimdall/feed-server/tests/ingest_window.rs)
  - [`heimdall/feed-server/tests/ingest_window.rs::a_near_future_observation_does_not_freeze_the_track`](../../heimdall/feed-server/tests/ingest_window.rs)
  - [`heimdall/feed-server/tests/ingest_window.rs::a_replayed_observation_id_is_refused_once_per_feed_ring`](../../heimdall/feed-server/tests/ingest_window.rs)
  - [`heimdall/feed-server/tests/ingest_window.rs::read_picture_exposes_staleness`](../../heimdall/feed-server/tests/ingest_window.rs)
  - [`heimdall/feed-server/tests/ingest_window.rs::replay_protection_survives_a_restart`](../../heimdall/feed-server/tests/ingest_window.rs)
  - [`heimdall/feed-gateway/tests/security_replay.rs::an_observation_replayed_with_the_same_signature_is_refused`](../../heimdall/feed-gateway/tests/security_replay.rs)
  - [`heimdall/feed-gateway/tests/security_replay.rs::a_signature_failure_does_not_consume_state`](../../heimdall/feed-gateway/tests/security_replay.rs)
  - [`heimdall/feed-gateway/tests/security_replay.rs::a_feed_cannot_submit_another_feeds_observations`](../../heimdall/feed-gateway/tests/security_replay.rs)
- Service tests:
  - [`heimdall/feed-server/tests/serve.rs::sources_feed_the_picture_analysts_read_it_and_it_survives_a_restart`](../../heimdall/feed-server/tests/serve.rs)
  - [`heimdall/feed-server/tests/serve.rs::a_source_bursting_past_its_rate_limit_is_throttled_and_the_other_is_served`](../../heimdall/feed-server/tests/serve.rs)
  - [`deploy/compose/smoke.sh:42`](../../deploy/compose/smoke.sh)
  - [`deploy/kind/smoke.sh:95`](../../deploy/kind/smoke.sh)
  - [`heimdall/feed-server/tests/serve.rs::replay_state_persists_across_requests`](../../heimdall/feed-server/tests/serve.rs)
  - [`deploy/kind/smoke.sh:120`](../../deploy/kind/smoke.sh)
- Stated at:
  - [`docs/launch/pipeline/build-deck.js:391`](../../docs/launch/pipeline/build-deck.js)
  - [`docs/launch/pipeline/build-deck.js:393`](../../docs/launch/pipeline/build-deck.js)

### `heimdall-feed-markings` (operable)

Each feed's observations carry the marking its operator declares for that feed (heimdall-feed --feed-markings), never below the service's resource marking; each tracked entity carries the join of the markings of every feed behind it, sealed with it and in its replicated bytes, and never lowered: a picture sealed before markings is raised to its feeds' markings at start, and a merge keeps the join of both copies' markings. A picture read over PQ-mTLS returns, and counts, only the entities the reader's certified clearance dominates, and says each one's marking.

**Limit.** A marking is declared per feed, not per observation: a source with data at several sensitivities needs a certified identity for each. Lowering a feed's declared marking does not lower what it has already fed. The picture's layer names are shown to every permitted reader. The Heimdall console reads the live picture only when built with VITE_GATEWAY=http, through the gateway's relay.

- Source:
  - [`heimdall/feed-server/src/lib.rs:1054`](../../heimdall/feed-server/src/lib.rs)
  - [`heimdall/feed-server/src/decide.rs:147`](../../heimdall/feed-server/src/decide.rs)
  - [`heimdall/feed-server/src/lib.rs:1096`](../../heimdall/feed-server/src/lib.rs)
  - [`heimdall/feed-server/src/lib.rs:258`](../../heimdall/feed-server/src/lib.rs)
  - [`heimdall/fusion/src/engine.rs:113`](../../heimdall/fusion/src/engine.rs)
  - [`heimdall/fusion/src/engine.rs:60`](../../heimdall/fusion/src/engine.rs)
  - [`heimdall/picture/src/delta.rs:73`](../../heimdall/picture/src/delta.rs)
  - [`heimdall/picture/src/codec.rs:118`](../../heimdall/picture/src/codec.rs)
  - [`heimdall/picture/src/marking.rs:63`](../../heimdall/picture/src/marking.rs)
  - [`heimdall/fusion/src/fabric_sync.rs:65`](../../heimdall/fusion/src/fabric_sync.rs)
  - [`crypto/policy/src/lattice.rs:16`](../../crypto/policy/src/lattice.rs)
  - [`services/runtime/src/client.rs:107`](../../services/runtime/src/client.rs)
- Tests:
  - [`heimdall/fusion/tests/ac_h_1_6_7.rs::an_entity_carries_the_join_of_its_feeds_markings`](../../heimdall/fusion/tests/ac_h_1_6_7.rs)
  - [`heimdall/picture/src/delta.rs::a_merge_never_lowers_a_marking_and_still_converges`](../../heimdall/picture/src/delta.rs)
  - [`heimdall/picture/src/codec.rs::the_layout_before_markings_decodes_as_open`](../../heimdall/picture/src/codec.rs)
  - [`heimdall/picture/src/codec.rs::the_marking_is_in_the_canonical_bytes`](../../heimdall/picture/src/codec.rs)
  - [`heimdall/picture/src/marking.rs::an_entity_is_marked_for_every_feed_behind_it`](../../heimdall/picture/src/marking.rs)
  - [`heimdall/picture/src/marking.rs::an_undeclared_feed_is_at_the_floor_and_a_declared_one_never_below_it`](../../heimdall/picture/src/marking.rs)
  - [`heimdall/feed-server/src/lib.rs::feed_markings_are_declared_above_the_floor`](../../heimdall/feed-server/src/lib.rs)
  - [`crypto/policy/src/lattice.rs::join_is_the_least_upper_bound`](../../crypto/policy/src/lattice.rs)
- Service tests:
  - [`heimdall/feed-server/tests/serve.rs::analysts_read_only_the_entities_their_clearance_dominates`](../../heimdall/feed-server/tests/serve.rs)
  - [`heimdall/feed-server/tests/serve.rs::a_bad_feed_marking_stops_the_service`](../../heimdall/feed-server/tests/serve.rs)

### `heimdall-picture-replication` (reference)

Replication of the common picture between nodes over PQ-mTLS.

**Until it is operable, say:** "Replication of the picture between two nodes over PQ-mTLS is implemented and tested as a library, and the merge converges when two nodes hold different state with the same timestamp. The running feed service does not replicate."

**Milestone.** The feed service replicates (RF-H-3).

- Criteria: AC-H-5
- Source:
  - [`heimdall/picture-sync/src/replicator.rs:14`](../../heimdall/picture-sync/src/replicator.rs)
- Tests:
  - [`heimdall/picture-sync/tests/rc_26.rs::rc_26_feed_over_pqmtls_converges_across_two_nodes`](../../heimdall/picture-sync/tests/rc_26.rs)

### `heimdall-decision-support` (operable)

heimdall-feed serves decision support and the human-gated workflow. RequestOptions asks Mimir over PQ-mTLS for ranked options over only the entities the caller's clearance dominates, declaring their joined marking; one option that cites nothing or cites what that picture does not hold refuses the whole answer, audited; no option is an explicit insufficient-evidence answer; Mimir down, refusing or past its time budget is a typed unavailable answer while picture reads carry on; and each answer's lineage (prompt id and version, a digest of the picture the prompt held, the model and Mimir's audit sequence, the caller and the time) is a signed ledger entry. An option becomes a proposal only at a person's request; an action's class comes from the deployment's catalogue; whoever proposed an action cannot decide it, also after a restart; a proposal is seen, decided and executed only by callers cleared for what it cites; and no action runs without a recorded human decision. The gateway relays the Heimdall console's requests for the signed-in user, who reads at the meet of their clearance and the gateway's certificate's, and a decision needs their one-time code first.

**Limit.** The option sets offered are held in memory for proposing: after a restart, ask again. The running-service tests answer options as unavailable; grounding and refusal are proved against the service in-process with a stand-in model, and no recorded run with the Granite model exists yet. heimdall-feed takes the relaying gateway's word for who the user is and which roles they hold, bounded by the gateway certificate's clearance. The Heimdall console uses it only when built with VITE_GATEWAY=http.

- Criteria: AC-H-3, AC-H-4, AC-RF-CA-10b, AC-RF-CA-10c, AC-RF-CA-10d, AC-RF-CA-10e
- Source:
  - [`heimdall/feed-server/src/decide.rs:526`](../../heimdall/feed-server/src/decide.rs)
  - [`heimdall/feed-server/src/decide.rs:274`](../../heimdall/feed-server/src/decide.rs)
  - [`heimdall/feed-server/src/decide.rs:337`](../../heimdall/feed-server/src/decide.rs)
  - [`heimdall/feed-server/src/decide.rs:491`](../../heimdall/feed-server/src/decide.rs)
  - [`heimdall/feed-server/src/decide.rs:956`](../../heimdall/feed-server/src/decide.rs)
  - [`heimdall/feed-server/src/decide.rs:1282`](../../heimdall/feed-server/src/decide.rs)
  - [`heimdall/feed-server/src/decide.rs:1299`](../../heimdall/feed-server/src/decide.rs)
  - [`heimdall/decision-support/src/adapter.rs:125`](../../heimdall/decision-support/src/adapter.rs)
  - [`heimdall/decision-support/src/mimir_bridge.rs:64`](../../heimdall/decision-support/src/mimir_bridge.rs)
  - [`heimdall/workflow/src/engine.rs:191`](../../heimdall/workflow/src/engine.rs)
  - [`heimdall/workflow/src/engine.rs:420`](../../heimdall/workflow/src/engine.rs)
  - [`heimdall/workflow/src/catalog.rs:122`](../../heimdall/workflow/src/catalog.rs)
  - [`services/http-gateway/src/relay.rs:87`](../../services/http-gateway/src/relay.rs)
  - [`services/http-gateway/src/lib.rs:2215`](../../services/http-gateway/src/lib.rs)
  - [`services/http-gateway/src/lib.rs:1881`](../../services/http-gateway/src/lib.rs)
  - [`crypto/policy/src/lattice.rs:27`](../../crypto/policy/src/lattice.rs)
  - [`mimir/bridge/src/lib.rs:159`](../../mimir/bridge/src/lib.rs)
  - [`heimdall/feed-server/src/main.rs:503`](../../heimdall/feed-server/src/main.rs)
- Tests:
  - [`heimdall/decision-support/tests/ac_h_3.rs::ac_h_3_options_are_ranked_and_cite_evidence`](../../heimdall/decision-support/tests/ac_h_3.rs)
  - [`heimdall/decision-support/tests/strict_options.rs::one_uncited_option_refuses_the_whole_response`](../../heimdall/decision-support/tests/strict_options.rs)
  - [`heimdall/decision-support/tests/strict_options.rs::one_citation_the_picture_does_not_hold_refuses_the_whole_response`](../../heimdall/decision-support/tests/strict_options.rs)
  - [`heimdall/decision-support/tests/strict_options.rs::no_option_is_insufficient_evidence`](../../heimdall/decision-support/tests/strict_options.rs)
  - [`heimdall/decision-support/tests/strict_options.rs::the_lineage_names_the_prompt_and_the_picture_it_held`](../../heimdall/decision-support/tests/strict_options.rs)
  - [`heimdall/decision-support/src/mimir_bridge.rs::the_served_model_and_its_audit_sequence_are_traced`](../../heimdall/decision-support/src/mimir_bridge.rs)
  - [`heimdall/workflow/tests/ac_h_4.rs::ac_h_4_consequential_action_needs_human_authorisation_and_is_audited`](../../heimdall/workflow/tests/ac_h_4.rs)
  - [`heimdall/workflow/tests/ac_h_4.rs::the_proposer_cannot_decide_their_own_action`](../../heimdall/workflow/tests/ac_h_4.rs)
  - [`heimdall/workflow/tests/ac_h_4.rs::unknown_action_type_is_refused_at_proposal`](../../heimdall/workflow/tests/ac_h_4.rs)
  - [`heimdall/workflow/tests/ac_h_4.rs::proposer_cannot_assert_the_class`](../../heimdall/workflow/tests/ac_h_4.rs)
  - [`heimdall/store/tests/durable_restart.rs::in_flight_workflows_survive_restart`](../../heimdall/store/tests/durable_restart.rs)
  - [`heimdall/feed-server/tests/decide.rs::options_are_generated_only_from_what_the_caller_may_read`](../../heimdall/feed-server/tests/decide.rs)
  - [`heimdall/feed-server/tests/decide.rs::an_ungrounded_response_is_refused_whole_and_audited`](../../heimdall/feed-server/tests/decide.rs)
  - [`heimdall/feed-server/tests/decide.rs::unavailable_is_explicit_and_the_picture_is_unaffected`](../../heimdall/feed-server/tests/decide.rs)
  - [`heimdall/feed-server/tests/decide.rs::the_lineage_reconstructs_the_response`](../../heimdall/feed-server/tests/decide.rs)
  - [`heimdall/feed-server/tests/decide.rs::an_option_becomes_a_proposal_someone_else_decides`](../../heimdall/feed-server/tests/decide.rs)
  - [`heimdall/feed-server/tests/decide.rs::a_proposal_is_seen_only_by_those_cleared_for_what_it_cites`](../../heimdall/feed-server/tests/decide.rs)
  - [`heimdall/feed-server/tests/decide.rs::a_relayed_user_reads_at_the_meet_of_their_clearance_and_the_relays`](../../heimdall/feed-server/tests/decide.rs)
  - [`heimdall/feed-server/tests/decide.rs::no_path_from_an_option_to_the_fabric`](../../heimdall/feed-server/tests/decide.rs)
  - [`services/http-gateway/tests/heimdall_relay.rs::a_decision_steps_up_before_it_reaches_heimdall`](../../services/http-gateway/tests/heimdall_relay.rs)
  - [`services/http-gateway/tests/heimdall_relay.rs::a_picture_read_is_relayed_for_the_user_and_answered_as_heimdall_answers`](../../services/http-gateway/tests/heimdall_relay.rs)
  - [`services/http-gateway/tests/heimdall_relay.rs::deciding_is_an_approval_at_the_edge_and_executing_is_applying`](../../services/http-gateway/tests/heimdall_relay.rs)
  - [`crypto/policy/src/lattice.rs::meet_is_the_greatest_lower_bound`](../../crypto/policy/src/lattice.rs)
- Service tests:
  - [`heimdall/feed-server/tests/serve.rs::the_workflow_is_served_and_survives_a_restart`](../../heimdall/feed-server/tests/serve.rs)
  - [`deploy/compose/smoke.sh:52`](../../deploy/compose/smoke.sh)
  - [`deploy/compose/smoke.sh:58`](../../deploy/compose/smoke.sh)

### `heimdall-carries-out-actions` (operable)

An authorised Heimdall action is carried out only through the connector its deployment declares for its type: a note inside Heimdall, or an order signed by heimdall-feed's mesh identity and sent over PQ-mTLS to one named receiver, which hands it over or drives equipment through the site's own command. The proposer cannot execute it, its authorisation lasts 15 minutes unless the catalogue says otherwise, and its parameters are checked against declared limits in Heimdall and again by the receiver. The executing state is saved before an order leaves, the receiver acts on a ticket at most once and answers with a signed receipt, and a lost answer is asked for again rather than repeated. One person can hold every outgoing order; only someone else can release them. A type with no connector is refused.

**Limit.** No connector has been run against a real sensor or dispatch system: the tests drive a recording stand-in and a shell script, and as shipped only annotate-track has a connector. A site's driver command needs its own safety assessment. A hand-off receipt says the order was taken, not that anything was done. A command already running cannot be stopped from Heimdall; the receiver stops one that overruns with everything it started, except a process that detached itself. The web console, the edge API and heimdall-options execute and hold; the Windows, Apple and Android clients do not.

- Criteria: AC-H-4
- Source:
  - [`heimdall/connector/src/receiver.rs:349`](../../heimdall/connector/src/receiver.rs)
  - [`heimdall/connector/src/receiver.rs:453`](../../heimdall/connector/src/receiver.rs)
  - [`heimdall/connector/src/order.rs:204`](../../heimdall/connector/src/order.rs)
  - [`heimdall/connector/src/send.rs:35`](../../heimdall/connector/src/send.rs)
  - [`heimdall/connector/src/config.rs:206`](../../heimdall/connector/src/config.rs)
  - [`heimdall/workflow/src/engine.rs:247`](../../heimdall/workflow/src/engine.rs)
  - [`heimdall/store/src/workflow_store.rs:174`](../../heimdall/store/src/workflow_store.rs)
  - [`heimdall/feed-server/src/decide.rs:1023`](../../heimdall/feed-server/src/decide.rs)
  - [`heimdall/feed-server/src/decide.rs:1116`](../../heimdall/feed-server/src/decide.rs)
- Tests:
  - [`heimdall/workflow/tests/ac_h_4.rs::the_proposer_never_executes_and_the_authoriser_may`](../../heimdall/workflow/tests/ac_h_4.rs)
  - [`heimdall/workflow/tests/ac_h_4.rs::an_expired_authorisation_must_be_given_again`](../../heimdall/workflow/tests/ac_h_4.rs)
  - [`heimdall/workflow/tests/ac_h_4.rs::an_order_that_may_have_left_is_never_authorised_again`](../../heimdall/workflow/tests/ac_h_4.rs)
  - [`heimdall/workflow/tests/ac_h_4.rs::a_changed_configuration_never_changes_an_order_already_sent`](../../heimdall/workflow/tests/ac_h_4.rs)
  - [`heimdall/store/tests/durable_restart.rs::a_lost_answer_survives_a_restart_and_repeats_the_same_order`](../../heimdall/store/tests/durable_restart.rs)
  - [`heimdall/connector/tests/orders.rs::an_order_is_acted_on_once_however_often_it_is_sent`](../../heimdall/connector/tests/orders.rs)
  - [`heimdall/connector/tests/orders.rs::an_order_interrupted_while_acting_is_never_run_again`](../../heimdall/connector/tests/orders.rs)
  - [`heimdall/connector/tests/orders.rs::a_copy_sent_while_the_order_runs_is_told_to_ask_again`](../../heimdall/connector/tests/orders.rs)
  - [`heimdall/connector/tests/orders.rs::an_order_outside_this_receivers_own_terms_is_declined`](../../heimdall/connector/tests/orders.rs)
  - [`heimdall/connector/tests/orders.rs::only_the_trusted_heimdall_can_order_and_only_this_receiver`](../../heimdall/connector/tests/orders.rs)
  - [`heimdall/connector/tests/orders.rs::a_receipt_counts_only_for_its_order_from_its_receiver`](../../heimdall/connector/tests/orders.rs)
  - [`heimdall/feed-server/tests/decide.rs::an_authorised_order_reaches_the_equipment_and_its_receipt_is_the_outcome`](../../heimdall/feed-server/tests/decide.rs)
  - [`heimdall/feed-server/tests/decide.rs::an_order_is_not_sent_on_an_expired_authorisation`](../../heimdall/feed-server/tests/decide.rs)
  - [`heimdall/feed-server/tests/decide.rs::held_orders_do_not_leave_until_someone_else_releases_them`](../../heimdall/feed-server/tests/decide.rs)
  - [`heimdall/feed-server/tests/decide.rs::a_hold_stops_an_order_whose_channel_is_still_opening`](../../heimdall/feed-server/tests/decide.rs)
  - [`heimdall/feed-server/tests/decide.rs::a_note_shows_on_its_track_to_those_cleared_for_it`](../../heimdall/feed-server/tests/decide.rs)
  - [`services/http-gateway/tests/heimdall_relay.rs::an_approver_executes_and_releases_orders_with_a_code`](../../services/http-gateway/tests/heimdall_relay.rs)
- Service tests:
  - [`heimdall/connector/tests/orders.rs::the_binary_takes_a_hand_off_into_its_inbox`](../../heimdall/connector/tests/orders.rs)
  - [`heimdall/connector/tests/orders.rs::the_binary_drives_a_command_once_and_reports_what_came_of_it`](../../heimdall/connector/tests/orders.rs)
  - [`heimdall/connector/tests/orders.rs::stopping_a_command_stops_all_it_started_before_the_next_order`](../../heimdall/connector/tests/orders.rs)
- Stated at:
  - [`CHANGELOG.md:278`](../../CHANGELOG.md)

## Clients

### `client-core` (reference)

One shared client core in Rust: sealed local edits, clearance checks, and conflict-free sync that converges after a disconnection.

**Limit.** The software keystore reports the NonExtractable floor only; higher floors require a platform keystore. The Apple key root (Secure Enclave-wrapped at rest, in process memory while unlocked) also reports NonExtractable, accepted for the demo (owner decision, 16 Nov 2026).

**Until it is operable, say:** "A shared client core with sealed edits, conflict-free sync and tiered inference is implemented and tested as a library. Its sealed cache and offline queue persist across a relaunch, per persona, sealed to the device's key root; the audit rows of its own actions are signed with a device key sealed to the same root and shown as device-signed only after a check; a release build cannot open an unpinned demo dataset. No application is built on it yet."

**Milestone.** An application running on the core through its language bindings (RF-CL-1).

- Criteria: AC-C-6, AC-C-10
- Source:
  - [`clients/core/src/lib.rs:53`](../../clients/core/src/lib.rs)
  - [`clients/core/src/session.rs:1152:pub fn export_state`](../../clients/core/src/session.rs)
  - [`clients/core/src/device_audit.rs:135:pub struct DeviceAuditKey`](../../clients/core/src/device_audit.rs)
  - [`tools/ci/no-test-backend.sh:51:demo-unpinned`](../../tools/ci/no-test-backend.sh)
- Tests:
  - [`clients/core/tests/one_core.rs::two_cores_converge_on_reconnect`](../../clients/core/tests/one_core.rs)
  - [`clients/core/tests/one_core.rs::the_core_is_generic_over_the_keystore`](../../clients/core/tests/one_core.rs)
  - [`clients/store/tests/at_rest_and_clearance.rs::the_software_keystore_cannot_claim_a_hardware_floor`](../../clients/store/tests/at_rest_and_clearance.rs)
  - [`clients/sync/tests/convergence.rs::all_permutations_converge_and_are_idempotent`](../../clients/sync/tests/convergence.rs)
  - [`clients/inference/tests/rc_57.rs::tier2_request_delegates_over_real_pqmtls`](../../clients/inference/tests/rc_57.rs)
  - [`clients/core/tests/session.rs::state_survives_a_relaunch_with_its_queue_and_generation`](../../clients/core/tests/session.rs)
  - [`clients/store/tests/persist.rs::a_file_sealed_to_another_root_is_refused_and_nothing_is_loaded`](../../clients/store/tests/persist.rs)
  - [`clients/core/tests/device_audit.rs::a_sealed_key_reopens_only_under_its_root_and_is_the_same_key`](../../clients/core/tests/device_audit.rs)
  - [`clients/core/tests/session.rs::a_source_cannot_claim_a_row_is_device_signed`](../../clients/core/tests/session.rs)
- Stated at:
  - [`docs/launch/pipeline/build-deck.js:416`](../../docs/launch/pipeline/build-deck.js)

### `client-shells` (spec)

Native applications for iOS, Android and Linux, a Tauri desktop application, a web application and a browser extension, with keys held in device hardware.

**Until it is operable, say:** "Six client shells are specified in SAD_06 and scaffolded as manifests and accessibility declarations. The Apple shell has its language bindings (UniFFI) and a shared Swift package, with a key root that wraps the core's root under a Secure Enclave key, built on a Mac; tested with a software key, as the Enclave path first runs in a signed app (Phase B); no application is built and no shell has been audited, so no application holds a key in device hardware. The other five shells have no application code and no language bindings."

**Milestone.** RF-CL-1 to RF-CL-7.

- Criteria: AC-C-11
- Source:
  - [`clients/shells/SHELL_BUILD.md:1`](../../clients/shells/SHELL_BUILD.md)
  - [`clients/ffi/Cargo.toml:1`](../../clients/ffi/Cargo.toml)
  - [`clients/shells/apple/Package.swift:1`](../../clients/shells/apple/Package.swift)

## Supply chain and release

### `supply-chain-gate` (operable)

Each release artefact passes one gate, in order, and each stage fails closed: built twice and proven bit-identical, described by a CycloneDX SBOM with component hashes, scanned offline for advisories and licences, signed with ML-DSA with a provenance attestation, then verified. The tooling the release jobs run is pinned too: the shell-audit server comes from a lockfile with registry integrity hashes, not fetched by name, and no checkout keeps the workflow token. A release tag is verified independently of the commit it tags: against the signing runner's own copy of allowed_signers, which the committed copy must equal, on a commit that must be on main, by scripts from a separate checkout of main; tag creation is restricted to a release-managers team by a ruleset applied as code. History is signed and reviewed: the commits job, in both pipelines, refuses a change set holding a commit that is neither signed by a key the base commit lists in allowed_signers nor a two-parent forge merge that GitHub verifies or that adds nothing of its own; the signed history ruleset on main and dev (required signatures, no force push or deletion, a pull request with code-owner review, no bypass) is applied as code and its live state exported for review; both maintainers own the trust set and the pipelines. Release keys carry signing windows and revocation in a trust bundle a release key signs: a key signs and is admitted to Bifrost only inside its window, nothing a revoked key signed verifies, in mg-verify, the installer or an image's entrypoint, a newer bundle can never take a revocation back, a machine that keeps the newest bundle it has applied never goes back to an older one, a newer bundle mounted beside a release image reaches one built before it, and the Bifrost registry quarantines and refuses to deploy what a revoked key signed.

**Limit.** The gate has run with throwaway keys only (a rehearsal on 2026-09-15). No trust bundle is committed until the release key signs the first one (supply-chain/KEYS.md); until then releases verify against the anchor alone. The release key signs its own bundle (owner decision, 14 Dec 2026), so a stolen key can extend its own window, though not undo a revocation a verifier holds. Whoever is root on a host can delete the bundle it keeps, and a pod applies a newer bundle only when it starts. Every CI job image is pinned by digest on both forges (GitLab images by digest, GitHub actions by commit), but the GitLab images are still pulled from Docker Hub until the owner mirrors them. The advisory scan refuses a snapshot more than 45 days old; the weekly advisory-refresh job and Renovate are configured on both forges but have not yet run on either. The tag-creation ruleset, the runner's copy of allowed_signers and an ephemeral runner are owner actions not yet confirmed by exported evidence. No maintainer commit key is in allowed_signers yet, so the commits job passes only where GitHub verifies a commit and fails on CodeLab; that the signed history ruleset is live will be shown by docs/compliance/evidence/rulesets-<date>.json, which no maintainer has exported and committed yet.

- Criteria: AC-M-6, AC-B-1
- Source:
  - [`justfile:373`](../../justfile)
  - [`tools/ci/release.sh:202`](../../tools/ci/release.sh)
  - [`tools/ci/pipelines.sh:56`](../../tools/ci/pipelines.sh)
  - [`tools/ci/release.sh:214`](../../tools/ci/release.sh)
  - [`justfile:389`](../../justfile)
  - [`tools/ci/tests/js-toolchain.test.sh`](../../tools/ci/tests/js-toolchain.test.sh)
  - [`vendor/advisory-db/snapshot.toml:27`](../../vendor/advisory-db/snapshot.toml)
  - [`vendor/advisory-db-npm/snapshot.toml:15`](../../vendor/advisory-db-npm/snapshot.toml)
  - [`renovate.json`](../../renovate.json)
  - [`.github/workflows/advisory-refresh.yml`](../../.github/workflows/advisory-refresh.yml)
  - [`tools/ci/tests/advisory-refresh.test.sh`](../../tools/ci/tests/advisory-refresh.test.sh)
  - [`tools/ci/shell-audit/package-lock.json`](../../tools/ci/shell-audit/package-lock.json)
  - [`tools/ci/run.sh:374`](../../tools/ci/run.sh)
  - [`tools/ci/tests/npx-pin.test.sh`](../../tools/ci/tests/npx-pin.test.sh)
  - [`tools/ci/tests/workflows.test.sh`](../../tools/ci/tests/workflows.test.sh)
  - [`tools/ci/verify-tag.sh`](../../tools/ci/verify-tag.sh)
  - [`tools/ci/tests/verify-tag.test.sh`](../../tools/ci/tests/verify-tag.test.sh)
  - [`tools/ci/github-rules.sh`](../../tools/ci/github-rules.sh)
  - [`tools/ci/tests/github-rules.test.sh`](../../tools/ci/tests/github-rules.test.sh)
  - [`tools/ci/verify-commits.sh`](../../tools/ci/verify-commits.sh)
  - [`tools/ci/tests/verify-commits.test.sh`](../../tools/ci/tests/verify-commits.test.sh)
  - [`.github/CODEOWNERS`](../../.github/CODEOWNERS)
- Tests:
  - [`tools/mg-verify/tests/ac_rf_sc_2.rs::an_artefact_that_was_never_signed_is_refused`](../../tools/mg-verify/tests/ac_rf_sc_2.rs)
  - [`tools/mg-scan/tests/cli.rs::ac_rf_sc_4a_a_critical_or_high_advisory_blocks_and_names_the_component`](../../tools/mg-scan/tests/cli.rs)
  - [`tools/mg-scan/tests/cli.rs::snapshot_older_than_fail_after_days_fails`](../../tools/mg-scan/tests/cli.rs)
  - [`crypto/attest/tests/ac_rf_sc_8.rs::a_revoked_key_verifies_nothing_and_signs_no_later_bundle`](../../crypto/attest/tests/ac_rf_sc_8.rs)
  - [`tools/mg-verify/tests/trust_bundle.rs::the_entrypoint_applies_the_bundle_beside_its_anchor`](../../tools/mg-verify/tests/trust_bundle.rs)
  - [`tools/mg-verify/tests/trust_bundle.rs::a_machine_that_keeps_a_bundle_never_goes_back_to_an_older_one`](../../tools/mg-verify/tests/trust_bundle.rs)
  - [`tools/mg-verify/tests/trust_bundle.rs::an_update_beside_an_image_reaches_one_built_before_the_revocation`](../../tools/mg-verify/tests/trust_bundle.rs)
  - [`crypto/attest/tests/ac_rf_sc_8.rs::the_newest_bundle_known_is_applied_and_held`](../../crypto/attest/tests/ac_rf_sc_8.rs)
  - [`tools/mg-sign/tests/trust_bundle.rs::sign_refuses_a_key_outside_its_window`](../../tools/mg-sign/tests/trust_bundle.rs)
  - [`bifrost/artefact/tests/quarantine.rs::the_deploy_gate_refuses_what_a_revoked_key_signed`](../../bifrost/artefact/tests/quarantine.rs)
  - [`tools/mg-register/tests/cli.rs::ac_rf_sc_8c_a_revoked_release_key_quarantines_what_it_signed`](../../tools/mg-register/tests/cli.rs)
- Service tests:
  - [`tools/ci/run.sh:321`](../../tools/ci/run.sh)
  - [`tools/ci/tests/pipelines.test.sh:73`](../../tools/ci/tests/pipelines.test.sh)
  - [`tools/ci/run.sh:226`](../../tools/ci/run.sh)
  - [`tools/ci/run.sh:233`](../../tools/ci/run.sh)
  - [`tools/ci/run.sh:345`](../../tools/ci/run.sh)
  - [`tools/ci/run.sh:370`](../../tools/ci/run.sh)
  - [`tools/ci/run.sh:231`](../../tools/ci/run.sh)
- Stated at:
  - [`README.md:208`](../../README.md)
  - [`docs/compliance/GA_READINESS.md:66`](../../docs/compliance/GA_READINESS.md)
  - [`docs/launch/pipeline/build-deck.js:402`](../../docs/launch/pipeline/build-deck.js)
  - [`docs/guides/VERIFYING.md:56`](../../docs/guides/VERIFYING.md)
  - [`docs/guides/VERIFYING.md:66`](../../docs/guides/VERIFYING.md)
  - [`docs/guides/VERIFYING.md:70`](../../docs/guides/VERIFYING.md)

### `offline-build` (operable)

The workspace builds and its tests run with no network: every dependency is vendored, Cargo is pinned to the vendored directory, and the CI jobs run in a container started with no network, except GitLab merge-request jobs, which run unprivileged inside the digest-pinned toolchain image with Cargo forced offline.

**Limit.** The recorded gate run covers the one commit named in docs/compliance/gate-runs/CURRENT. Later commits are not covered until the gate is recorded again. On GitLab merge requests the offline property rests on Cargo (vendored sources, CARGO_NET_OFFLINE) rather than a network sandbox, and those runs cannot be recorded as the gate; the unprivileged and protected runner configuration is the owner's and is not yet evidenced.

- Criteria: AC-M-5
- Source:
  - [`.cargo/config.toml:18`](../../.cargo/config.toml)
  - [`tools/ci/in-toolchain.sh:12`](../../tools/ci/in-toolchain.sh)
  - [`tools/ci/in-toolchain.sh:61`](../../tools/ci/in-toolchain.sh)
  - [`tools/ci/vendor-check.sh`](../../tools/ci/vendor-check.sh)
  - [`.gitlab-ci.yml:122`](../../.gitlab-ci.yml)
- Service tests:
  - [`tools/ci/run.sh:307`](../../tools/ci/run.sh)
  - [`tools/ci/tests/in-toolchain.test.sh:43`](../../tools/ci/tests/in-toolchain.test.sh)
  - [`tools/ci/run.sh:216`](../../tools/ci/run.sh)
  - [`tools/ci/run.sh:222`](../../tools/ci/run.sh)
  - [`tools/ci/run.sh:210`](../../tools/ci/run.sh)
  - [`tools/ci/run.sh:214`](../../tools/ci/run.sh)
- Stated at:
  - [`README.md:83`](../../README.md)
  - [`docs/launch/pipeline/build-deck.js:508`](../../docs/launch/pipeline/build-deck.js)

### `verify-before-run` (operable)

Each service image re-verifies the ML-DSA signature, SBOM and provenance of its binary against the pinned release trust key before starting it, and refuses to start when verification fails.

**Limit.** Exercised in the release rehearsal of 2026-09-15 with throwaway drill keys only. No release image has been built, and the compose and kind images are built from source and start their binaries directly. The release chart binds each pod to the signed image by digest (deploy/helm/set-digests.sh), so a tag moved in the registry cannot substitute an image that skips the check. The images carry the pinned trust set read-only at /etc/midgard/trust, where mimir-server reads the model-signing anchor, and the release preflight refuses a release without that anchor; the key ceremony has not yet committed it.

- Criteria: AC-B-1
- Source:
  - [`tools/mg-verify/src/main.rs:452`](../../tools/mg-verify/src/main.rs)
  - [`deploy/images/service.Dockerfile`](../../deploy/images/service.Dockerfile)
  - [`deploy/images/service.Dockerfile:52`](../../deploy/images/service.Dockerfile)
  - [`tools/ci/release-preflight.sh:124`](../../tools/ci/release-preflight.sh)
- Tests:
  - [`tools/mg-verify/tests/ac_rf_sc_2.rs::run_service_refuses_an_unverified_binary_and_does_not_exec`](../../tools/mg-verify/tests/ac_rf_sc_2.rs)
  - [`tools/mg-verify/tests/ac_rf_sc_2.rs::run_service_execs_a_verified_binary_with_the_given_arguments`](../../tools/mg-verify/tests/ac_rf_sc_2.rs)
  - [`tools/mg-verify/tests/ac_rf_sc_2.rs::run_service_execs_the_bytes_it_verified_not_the_path`](../../tools/mg-verify/tests/ac_rf_sc_2.rs)
  - [`tools/mg-verify/tests/ac_rf_sc_2.rs::run_service_without_a_service_name_is_a_usage_error`](../../tools/mg-verify/tests/ac_rf_sc_2.rs)
  - [`tools/mg-verify/tests/ac_rf_sc_2.rs::run_service_with_an_artefact_path_is_a_usage_error`](../../tools/mg-verify/tests/ac_rf_sc_2.rs)
  - [`tools/mg-verify/tests/ac_rf_sc_2.rs::run_service_with_no_service_options_refuses_to_start`](../../tools/mg-verify/tests/ac_rf_sc_2.rs)
  - [`tools/mg-verify/tests/ac_rf_sc_2.rs::run_service_trust_anchor_comes_only_from_its_own_command_line`](../../tools/mg-verify/tests/ac_rf_sc_2.rs)
- Service tests:
  - [`deploy/images/build.sh:104`](../../deploy/images/build.sh)
- Stated at:
  - [`docs/releases/v0.1.0-rc.1.md:24`](../../docs/releases/v0.1.0-rc.1.md)
  - [`docs/releases/v0.1.0-rc.2.md:40`](../../docs/releases/v0.1.0-rc.2.md)
  - [`docs/releases/v0.1.0-rc.3.md:40`](../../docs/releases/v0.1.0-rc.3.md)
  - [`docs/releases/v0.1.0-rc.4.md:40`](../../docs/releases/v0.1.0-rc.4.md)
  - [`docs/releases/v0.1.0-rc.5.md:51`](../../docs/releases/v0.1.0-rc.5.md)
  - [`docs/compliance/GA_READINESS.md:114`](../../docs/compliance/GA_READINESS.md)
  - [`CHANGELOG.md:661`](../../CHANGELOG.md)
  - [`CHANGELOG.md:676`](../../CHANGELOG.md)
  - [`CHANGELOG.md:680`](../../CHANGELOG.md)
  - [`CHANGELOG.md:767`](../../CHANGELOG.md)
  - [`docs/guides/VERIFYING.md:80`](../../docs/guides/VERIFYING.md)
  - [`docs/guides/VERIFYING.md:72`](../../docs/guides/VERIFYING.md)
  - [`README.md:208`](../../README.md)

### `acceptance-gate` (operable)

Each of the 72 acceptance criteria maps to a test, and one script runs them all in a container with no network. A release is gated only on a tag whose commit is on main, checked by the release pipeline itself, not only on the operator's side.

**Limit.** Recorded at the commit named in docs/compliance/gate-runs/CURRENT: every criterion passed, in a CI run under --network none, not on release infrastructure. Later commits are not covered until the gate is recorded again. On GitLab the suite runs only on protected branches, on the privileged runner tagged protected; merge-request jobs run unprivileged and never start it.

- Source:
  - [`deploy/acceptance/run-airgapped.sh:10`](../../deploy/acceptance/run-airgapped.sh)
  - [`.gitlab-ci.yml:252`](../../.gitlab-ci.yml)
  - [`tools/ci/verify-tag.sh`](../../tools/ci/verify-tag.sh)
  - [`tools/ci/tests/verify-tag.test.sh`](../../tools/ci/tests/verify-tag.test.sh)
- Service tests:
  - [`tools/ci/run.sh:314`](../../tools/ci/run.sh)
  - [`tools/ci/run.sh:216`](../../tools/ci/run.sh)
  - [`tools/ci/run.sh:222`](../../tools/ci/run.sh)
  - [`tools/ci/run.sh:210`](../../tools/ci/run.sh)
  - [`tools/ci/run.sh:214`](../../tools/ci/run.sh)
- Stated at:
  - [`GETTING_STARTED.md:5`](../../GETTING_STARTED.md)

## Deployment and operations

### `deployment` (operable)

Five services (http-gateway, mimir-server, bifrost-fleet, heimdall-feed, forge-worker) deploy with Docker compose, or with a Helm chart that runs one replica of each as a hardened StatefulSet behind default-deny network policies.

**Limit.** The chart has run on a three-node kind cluster, not on a production cluster. The committed development rendering uses tags; release renderings are digest pinned and signed.

- Criteria: RC-40.1
- Source:
  - [`deploy/compose/compose.yaml`](../../deploy/compose/compose.yaml)
  - [`deploy/kind/values.yaml:4`](../../deploy/kind/values.yaml)
  - [`deploy/helm/midgard/templates/workload.yaml:18`](../../deploy/helm/midgard/templates/workload.yaml)
- Service tests:
  - [`deploy/compose/smoke.sh:13`](../../deploy/compose/smoke.sh)
  - [`deploy/kind/smoke.sh:73`](../../deploy/kind/smoke.sh)
  - [`deploy/kind/smoke.sh:98`](../../deploy/kind/smoke.sh)
- Stated at:
  - [`CHANGELOG.md:641`](../../CHANGELOG.md)
  - [`docs/releases/v0.1.0-rc.1.md:18`](../../docs/releases/v0.1.0-rc.1.md)
  - [`docs/releases/v0.1.0-rc.2.md:34`](../../docs/releases/v0.1.0-rc.2.md)
  - [`docs/releases/v0.1.0-rc.3.md:34`](../../docs/releases/v0.1.0-rc.3.md)
  - [`docs/releases/v0.1.0-rc.4.md:34`](../../docs/releases/v0.1.0-rc.4.md)
  - [`docs/releases/v0.1.0-rc.5.md:45`](../../docs/releases/v0.1.0-rc.5.md)
  - [`docs/launch/pipeline/build-deck.js:323`](../../docs/launch/pipeline/build-deck.js)
  - [`CHANGELOG.md:656`](../../CHANGELOG.md)
  - [`CHANGELOG.md:660`](../../CHANGELOG.md)
  - [`CHANGELOG.md:747`](../../CHANGELOG.md)

### `kubernetes-custody` (operable)

On Kubernetes, etcd encrypts Secrets at rest under mg-kms-plugin, a KMS v2 plugin whose key-encryption keys are sealed to a Midgard keystore and can be rotated across control-plane nodes with every Secret readable throughout, and the chart takes each workload's identity, keystore passphrase and seed from the Secrets Store CSI driver (Vault SecretProviderClasses it renders), external-secrets, or Kubernetes Secrets. Each workload runs as its own service account, and with Vault it cannot read another workload's material. Every provider is exercised against a real API server in kind.

**Limit.** mg-kms-plugin is in the release matrix as an image of its own, but no release has been published with it, and its static pod has run only from the development image. Rotation was run on kind with one control-plane node; several nodes are tested in the plugin, not on a cluster. The keystore that seals the keys is not itself rotated. kind runs Vault in dev mode as a rehearsal of the wiring; on a real cluster the store, its access policy and the KMS root are the operator's.

- Criteria: VLD-ANB-MIDGARD-0018
- Source:
  - [`services/kms-plugin/src/plugin.rs:311:pub fn encrypt`](../../services/kms-plugin/src/plugin.rs)
  - [`services/kms-plugin/src/plugin.rs:267:pub fn use_key`](../../services/kms-plugin/src/plugin.rs)
  - [`services/kms-plugin/src/plugin.rs:222:pub fn open`](../../services/kms-plugin/src/plugin.rs)
  - [`services/kms-plugin/src/h2.rs:135:pub fn serve`](../../services/kms-plugin/src/h2.rs)
  - [`services/kms-plugin/src/hpack.rs:112:pub fn decode`](../../services/kms-plugin/src/hpack.rs)
  - [`deploy/kind/kms.sh:260:verify()`](../../deploy/kind/kms.sh)
  - [`deploy/helm/midgard/templates/secret-provider-classes.yaml:26:kind: SecretProviderClass`](../../deploy/helm/midgard/templates/secret-provider-classes.yaml)
  - [`deploy/helm/midgard/templates/workload.yaml:83:kind: ServiceAccount`](../../deploy/helm/midgard/templates/workload.yaml)
  - [`deploy/kind/custody.sh`](../../deploy/kind/custody.sh)
  - [`deploy/kind/custody.lock`](../../deploy/kind/custody.lock)
- Tests:
  - [`services/kms-plugin/tests/grpc.rs::status_encrypt_and_decrypt_answer_as_the_kms_v2_api_requires`](../../services/kms-plugin/tests/grpc.rs)
  - [`services/kms-plugin/tests/grpc.rs::a_peer_that_breaks_the_protocol_is_sent_goaway`](../../services/kms-plugin/tests/grpc.rs)
  - [`services/kms-plugin/tests/grpc.rs::the_keys_are_made_once_and_reopen_under_the_passphrase`](../../services/kms-plugin/tests/grpc.rs)
  - [`services/kms-plugin/tests/grpc.rs::a_kek_is_rotated_across_nodes_without_losing_what_the_old_one_encrypted`](../../services/kms-plugin/tests/grpc.rs)
  - [`services/kms-plugin/tests/grpc.rs::status_reports_a_new_key_without_a_restart`](../../services/kms-plugin/tests/grpc.rs)
  - [`services/kms-plugin/src/hpack.rs::the_rfc_request_examples_with_huffman_decode_in_sequence`](../../services/kms-plugin/src/hpack.rs)
  - [`services/kms-plugin/src/huffman.rs::the_rfc_examples_decode`](../../services/kms-plugin/src/huffman.rs)
- Service tests:
  - [`deploy/kind/custody-check.sh:35`](../../deploy/kind/custody-check.sh)
  - [`deploy/kind/custody-check.sh:52`](../../deploy/kind/custody-check.sh)
  - [`deploy/kind/custody-check.sh:75`](../../deploy/kind/custody-check.sh)
  - [`deploy/kind/custody-check.sh:84`](../../deploy/kind/custody-check.sh)

### `high-availability` (spec)

Highly available clusters, replication between sites, zero-downtime operation and a 99.9% control-plane availability objective.

**Until it is operable, say:** "Each service runs as one replica holding a single-writer state directory. Availability comes from restart and recovery, not from replicas. High-availability and multi-site topologies are specified, not implemented, and no availability figure has been measured."

**Milestone.** The replica-model decision, then RF-DEP-2 and RF-RES-3.

- Source:
  - [`docs/ops/DR_PLAN.md:16`](../../docs/ops/DR_PLAN.md)
- Stated at:
  - [`docs/releases/v0.1.0-rc.1.md:119`](../../docs/releases/v0.1.0-rc.1.md)
  - [`docs/releases/v0.1.0-rc.2.md:135`](../../docs/releases/v0.1.0-rc.2.md)
  - [`docs/releases/v0.1.0-rc.3.md:135`](../../docs/releases/v0.1.0-rc.3.md)
  - [`docs/releases/v0.1.0-rc.4.md:135`](../../docs/releases/v0.1.0-rc.4.md)
  - [`docs/releases/v0.1.0-rc.5.md:217`](../../docs/releases/v0.1.0-rc.5.md)

### `telemetry` (operable)

Each service exposes liveness, readiness and Prometheus metrics, and writes structured logs; a lock poisoned by a panic is recovered rather than failing later requests, and each recovery is counted and logged, with no dependency that could send telemetry out of the enclosure. Log and metric output escapes every control character.

**Limit.** The tracing module is unused, the observability console shows fixed figures, and no service-level objective has been measured in a deployment.

- Source:
  - [`services/telemetry/src/lib.rs:1`](../../services/telemetry/src/lib.rs)
  - [`services/telemetry/src/escape.rs:1`](../../services/telemetry/src/escape.rs)
  - [`services/runtime/src/sync.rs:1`](../../services/runtime/src/sync.rs)
- Tests:
  - [`services/telemetry/tests/telemetry.rs::metrics_render_prometheus_text`](../../services/telemetry/tests/telemetry.rs)
  - [`services/http-gateway/tests/rc_33.rs::service_exposes_liveness_readiness_metrics_and_an_observable_slo_breach`](../../services/http-gateway/tests/rc_33.rs)
  - [`services/http-gateway/tests/security_record.rs::every_request_writes_one_json_log_line_with_source_and_request_id`](../../services/http-gateway/tests/security_record.rs)
  - [`services/telemetry/tests/telemetry.rs::log_lines_escape_every_control_character`](../../services/telemetry/tests/telemetry.rs)
  - [`services/telemetry/tests/telemetry.rs::metric_labels_never_contain_raw_controls`](../../services/telemetry/tests/telemetry.rs)
  - [`services/telemetry/tests/telemetry.rs::a_poisoned_metrics_lock_recovers_and_reports`](../../services/telemetry/tests/telemetry.rs)
  - [`services/http-gateway/tests/rc_33.rs::a_poisoned_slo_lock_does_not_drop_responses`](../../services/http-gateway/tests/rc_33.rs)
  - [`services/http-gateway/tests/rc_33.rs::a_poisoned_enclosure_lock_is_recovered_logged_and_audited`](../../services/http-gateway/tests/rc_33.rs)
- Service tests:
  - [`deploy/compose/smoke.sh:15`](../../deploy/compose/smoke.sh)
- Stated at:
  - [`CHANGELOG.md:718`](../../CHANGELOG.md)
  - [`CHANGELOG.md:722`](../../CHANGELOG.md)
  - [`CHANGELOG.md:809`](../../CHANGELOG.md)

### `compliance-mapping` (spec)

Alignment with NIST SP 800-53, OWASP ASVS and ISO 27001.

**Until it is operable, say:** "A mapping of platform controls to NIST SP 800-53, OWASP ASVS and ISO 27001 is written (docs/compliance/COMPLIANCE_MATRIX.md). No control has automated evidence and no assessment has been carried out."

**Milestone.** Control mappings generate evidence from CI (RF-CMP-1).

- Source:
  - [`docs/compliance/COMPLIANCE_MATRIX.md:1`](../../docs/compliance/COMPLIANCE_MATRIX.md)

### `personal-data-erasure` (spec)

Personal data can be erased and exported per subject, and each durable store enforces a retention period: the directory, object and dataset journals seal each record under its own data key, erasure destroys the key and leaves a tombstone, and compaction drops shredded records.

**Limit.** The audit ledger is immutable by design and is not subject to erasure.

**Until it is operable, say:** "Every durable store is an append-only sealed journal: access control, encryption at rest and in transit and an immutable audit trail are provided, but no record is deleted, compacted or exported, and a replaced record (such as an earlier password hash) stays in the journal. Retention targets are documented in docs/compliance/RETENTION.md and are not enforced; subject erasure and export are not implemented."

**Milestone.** The follow-on to ANUBIS WP-29: per-record data keys with crypto-shred tombstones for the directory, object and dataset journals, then erasure, export and retention through mg-admin (VLD-ANB-MIDGARD-0070).

- Source:
  - [`docs/compliance/RETENTION.md:1`](../../docs/compliance/RETENTION.md)
  - [`services/iam/src/directory.rs:84`](../../services/iam/src/directory.rs)
  - [`docs/compliance/DATA_RESIDENCY.md:64:Act as data controller`](../../docs/compliance/DATA_RESIDENCY.md)

## Outside this repository

### `likan` (external)

Likan is a separate, proprietary tool for data-structure ontologies. It is not part of the open-source Midgard repository and is not covered by its licence, its acceptance gate, its SBOMs or its published figures. Midgard loads ontologies from a documented file format (see ontology-file) and needs no other tool to do so. Likan is in active development and is intended to export that format. No file produced by Likan has been validated against it in this repository yet, and no pipeline between the two has been run here.

- Stated at:
  - [`docs/guides/OVERVIEW.md:91`](../../docs/guides/OVERVIEW.md)
  - [`docs/guides/OVERVIEW.md:93`](../../docs/guides/OVERVIEW.md)

