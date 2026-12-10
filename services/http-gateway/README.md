# http-gateway — the browser-facing HTTP/JSON edge

A runnable Rust service that exposes the `GatewayClient` contract (see
`@midgard/sdk`) over plain **HTTP/JSON**, so the console UIs can reach real data
from a real process instead of the in-browser mock.

It is deliberately **std-only** — a thread-per-connection `std::net::TcpListener`,
a hand-rolled HTTP/1.1 parser (`http.rs`), and a hand-rolled JSON codec
(`json`, shared with the mesh services from `services/runtime`) — mirroring the PQ-mTLS `gateway`'s lean-std transport and the repo's
no-async/serde posture. No external dependencies.

## Why it exists

The enclosure's internal data plane is a custom PQ-mTLS + bespoke-binary protocol
a browser cannot speak. This edge is the browser-friendly termination point.

Object types, query, human-gated actions, search-around, audit and policy
dry-runs are served by the real `fabric` + `governance` crates (`enclosure.rs`).
`Fabric` owns the single governance spine, so edge admission and every fabric
call land in one PQ-signed ledger. The keys view lists the key files a state directory holds and the
identities view the principals the directory enrols (AMN-CRY-040); the other platform
read views in `data.rs` (compute, observability, resilience, SDK surface) are still
fixed data, and the development gateway's keys view is labelled sample data.

There are two startup modes:

- **Development** (`SecuredGateway::dev()`): an in-memory store and ledger, an
  ephemeral IdP key, one built-in login and an illustrative seed.
- **State directory** (`boot::open_state_dir`): serves the enclosure `mg-admin init`
  created, with its persisted issuer and audit keys, durable KMS-sealed object store,
  audit ledger and identity directory, and `policy.json`. Logins go through
  `iam::Authenticator` (password, then any enrolled TOTP). Boot re-verifies the
  recovered ledger and fails closed on anything that does not authenticate. The
  ledger is checked under a pinned audit key (`--audit-pin`, from outside the
  keystore that signs it), must already exist (`mg-admin init` creates it), and must
  reach its signed checkpoint, so a shortened or deleted ledger refuses to boot.
  [MG-SEC-05] With `--checkpoint-mirror DIR` every checkpoint is also written to a
  directory on another mount, and a ledger behind it (rolled back together with its
  checkpoint, or restored from an older backup) refuses to boot too. An
  exclusive lock keeps a second gateway or `mg-admin` out while it runs. The schema
  comes from `ontology.json` (`ontology_file`), registered on every boot. Data is added
  offline with `mg-admin import`, checked against the ontology by `import_file`.
  Principals can also be enrolled online under dual control (`admin_api`):
  `POST /api/v1/admin/challenge`, `enrolments`, `enrolments/approve`,
  `enrolments/reject` and `enrolments/list` are authenticated by administrators'
  ML-DSA-65 passkey assertions rather than bearer tokens, and a request waits for a
  second, distinct administrator. The approval creates the principal's credentials
  and returns a single-use activation code; the principal presents it to
  `POST /api/v1/activate` (`activation`) to set their password and receive their TOTP
  secret (`202`), then again with a first code from it, which completes the
  activation (AMN-CRY-045). `POST /api/v1/admin/principals` (`principal`) parks a
  disable, re-activate, remove or revoke-sessions request the same way, and
  `POST /api/v1/password` changes a password with the bearer, the current password and
  a code; either ends the principal's earlier sessions (AMN-CRY-004). The
  administrator's credential is a key-signature assertion bound to this gateway's
  identity, the `verifier` each challenge carries: not WebAuthn (AMN-CRY-027). A challenge request names its
  administrator and the one operation it is for (`{"admin": ..., "purpose": ...}`,
  the purpose `request`, `approve`, `reject` or `list`); the challenge is theirs alone
  and answers that operation only, since the passkey signs the purpose with the nonce.
  Each administrator holds at most four, and a flood naming one cannot evict
  another's.
- **Mesh door** (`mesh_sync`, `--mesh-bind` with `--mesh-identity-dir`): certified
  workloads — the Forge worker — sync objects and links into the fabric over PQ-mTLS.
  Each `SyncRecords` call is authorised by `policy.json` and audited in the one ledger.
  It is then checked against the ontology by `import_file`, and what it changes is
  recorded before it is applied. Objects are created or replaced, and links are added
  once.

## Run

```bash
cargo run -p http-gateway --features dev-demo -- --dev                # development mode on 127.0.0.1:7710
cargo run -p http-gateway --features dev-demo -- --dev 127.0.0.1:8080 # another loopback port

# a real enclosure (see the repository README, "Run a real enclosure")
cargo run -p http-gateway -- --state-dir ./enclosure \
  --bind 127.0.0.1:7710 --allow-origin http://localhost:5173
```

Options of the state-directory mode:

| Option | Meaning |
|---|---|
| `--state-dir DIR` | the state directory `mg-admin init` created (required) |
| `--audit-pin FILE` | the audit verifying key the ledger is checked under, kept outside `DIR`; default `DIR/trust/audit.pub`, with a warning [MG-SEC-05] |
| `--no-checkpoint-mirror` | no checkpoint mirror, as an explicit choice; printed and recorded in the ledger as `CONFIG ...` (AMN-CRY-039) |
| `--profile standard\|production` | `production` refuses to start without an `--audit-pin` outside `DIR`, and without `--checkpoint-mirror` or `--no-checkpoint-mirror`; `standard` (the default) starts, printing and recording each weaker choice (AMN-CRY-039) |
| `--checkpoint-mirror DIR` | a directory on another mount (NFS, an object-store FUSE mount, a separate volume) that every audit ledger checkpoint is also written to. The ledger must not be behind it at boot; an append whose checkpoint it does not take fails. It must exist and lie outside the state directory; give each enclosure its own. Default: none, the checkpoint is kept beside the ledger only. See `docs/ops/BACKUP_RESTORE.md` [MG-SEC-05] |
| `--bind ADDR` | the HTTP bind address (default `127.0.0.1:7710`); loopback only unless `--allow-non-loopback` is given |
| `--allow-non-loopback` | let `--bind` name an address that is not loopback, for a container behind PQ-mTLS or TLS 1.3 termination. The edge speaks plaintext HTTP; without the flag such an address is a usage error. Development mode has no such override [RC-24] [VLD-ANB-MIDGARD-0032] |
| `--allow-origin URL` | a browser origin for the CORS allowlist, repeatable |
| `--mesh-bind ADDR`, `--mesh-identity-dir DIR` | serve the PQ-mTLS mesh door (together) |
| `--mesh-service NAME`, `--mesh-purpose P` | the mesh identity's service name and the purpose of mesh calls |

The gateway is safe by default. With no arguments, or with only an address, it
refuses to start: it needs a state directory. Development mode (seeded in-memory
data and the published demo logins `operator` / `midgard-demo` and `approver` /
`midgard-approve`) needs the explicit `--dev` flag, and listens on a loopback address
only: `--dev 0.0.0.0:7710` is refused. [MG-SEC-06]

Point a console at it (Midgard core surface):

```bash
VITE_GATEWAY=http pnpm --filter @midgard/console-midgard dev
# or set VITE_GATEWAY_URL to a non-default edge, e.g. http://127.0.0.1:8080/api/v1;
# plaintext http:// is accepted for loopback only, anything else must be https://
```

## Endpoints (`/api/v1`)

| Method | Path | GatewayClient method |
|---|---|---|
| GET | `/health` | — |
| GET | `/object-types` | `listObjectTypes` |
| POST | `/query` | `query` — `filter` (exact), `where` (`eq` `ne` `lt` `lte` `gt` `gte` `contains`; `*` = any text property), `orderBy` + `descending`, `offset` + `limit`/`maxResults` (≤ 500). Returns `total`, the readable matches. A property, value or operator the schema can't answer is **400** |
| POST | `/actions` | `applyAction` — on one object (`params.target` = `<type>/<id>`; a wildcard is **400**). A gated action needs `humanGateToken` = the id of an approval granted for this caller, action and object, else **403** |
| GET | `/whoami` | `whoami` — the caller's subject, roles, clearance, compartments, purpose and `expiresAt`, read from their verified token |
| POST | `/logout` | `logout` — revokes the bearer token until its expiry: **204**, and from then on that token is **401** `token revoked`. Recorded in the ledger as `LOGOUT` |
| GET | `/approvals` | `listApprovals` — approvals whose object the caller can read |
| POST | `/approvals` | `requestApproval` — `{actionType, target}` → a pending approval |
| POST | `/approvals/{id}/approve` · `/approvals/{id}/reject` | `decideApproval` — needs the policy's `Approve` action; never the requester. **409** once decided |
| POST | `/search-around` | `searchAround` — `seedId` (`<type>/<id>` or `<type>/*`), `hops` (1–4), `limit` (nodes, default 60, ≤ 500). `truncated` says the walk had more than `limit`; `seedObjects` counts the starting objects |
| GET | `/audit?limit=` | `getAudit` (polled for `auditStream`) |
| GET | `/policies` | `listPolicies` |
| POST | `/policy/simulate` | `simulatePolicy` (deny-by-default PDP) |
| GET | `/identities` | the enrolled principals: roles, clearance, purposes, state (AMN-CRY-040) |
| GET | `/keys` | the state directory's key files: id, algorithm, custody, wrapped, last written; **404** where none is served, labelled sample data on the development gateway (AMN-CRY-040) |
| POST | `/password` | change the caller's password: `{currentPassword, newPassword, totp}`; every earlier token is then refused (AMN-CRY-004) |
| GET | `/compute` `/observability` `/resilience` `/sdk-surface` | the platform reads (fixed data) |

Every route except `/health`, `/ready`, `/metrics` and `/login` needs a bearer
token from `POST /login`. A missing, wrong, forged or signed-out token returns `401`,
and so does one whose subject is no longer enrolled. A gateway serving a state
directory keeps revocations in `revocations.journal`, so they survive a restart.
A permitted request is audited before it is served; a denied one is audited and
returns `403`.
CORS is locked to `http://localhost:5173`.

Limits, each answered before anything is read or authenticated:

| Request | Status |
|---|---|
| Body over 1 MiB (`MAX_BODY_BYTES`) | **413** |
| Request line and headers over 16 KiB (`MAX_HEAD_BYTES`) | **431** |
| `Transfer-Encoding` (a chunked body) | **411**: send `Content-Length` |
| A `Content-Length` that is not a number | **400** |

Logins are throttled per username (`login_throttle.rs`): after five failures in a row the name is locked for 30 s, doubling with each further failure up to 15 minutes, and refused with **429** and `Retry-After` until it lapses, even with the right password. A success, or 15 minutes without a failure, clears the count. Every throttled attempt is audited. The edge sees no client address, so limiting by source is left to the TLS front end.

## Test

```bash
cargo test -p http-gateway   # JSON codec + router logic + a real-socket round-trip
```

Off the native toolchain, build/test via the repo's Docker path:
`docker run --rm -v "$PWD":/work -w /work rust:1.82 cargo test -p http-gateway`.
