# Renewing mesh certificates on Kubernetes

For an enclosure installed with the Helm chart. Every service and client proves who it is
with a certificate that expires: 30 days after issue by default, or whatever `--days` said.
`deploy/helm/mesh-renew.sh` renews all of them in one go. On a compose or package install
use `mg-admin mesh renew` directly ([PKI.md](PKI.md), "Renewal"). [MG-SEC-02] [RC-35]

**When.** Renew at two-thirds of the lifetime: from day 60 of 90. Put it in a calendar;
nothing renews by itself. **If a certificate expires, the gateway does not start again**
after its next restart, and services refuse each other's connections. The same steps repair
that (see [If they have already expired](#if-they-have-already-expired)).

**How long.** People cannot sign in or work for about two minutes, while the gateway and
then the other services restart.

**What stays.** Users, administrators, audit ledgers, data and passwords are untouched. The
enclosure may be sealed: a renewal needs no administrator to sign in. Each one is recorded
in the audit ledger before it is made.

## What you need

- The cluster's administrator rights, on a machine with `kubectl` and `bash`: on a
  one-node cluster, the server itself, as root. No internet connection.
- `deploy/helm/mesh-renew.sh`. The air-gap bundle's deploy kit carries it; to take it out of
  a bundle you have imported: `tar -xOf deploy-kit.tar deploy/helm/mesh-renew.sh > mesh-renew.sh`.
- A release's `mg-admin` **for the node's architecture**, checked with `mg-verify` as at
  install. v0.1.0-rc.6's works with v0.1.0-rc.6's images. With that release or an earlier
  one, add `--clearance open` to `renew`: its `mg-admin` cannot keep a certificate's
  clearance by itself, and the script stops rather than change it unnoticed. If you issued
  the identities with another `--clearance`, name that one. If some have a different one
  from others, or have compartments, use a later release's `mg-admin`, which keeps each.
- The chart's `secrets.provider: kubernetes`. With `csi` or `externalSecrets` the script
  refuses: see [Other secret stores](#other-secret-stores).

## Steps

1. **Take a backup** of the volumes and the identity Secrets ([BACKUP_RESTORE.md](BACKUP_RESTORE.md)).
2. **Look.** This changes nothing and stops nothing:

   ```bash
   bash mesh-renew.sh check --mg-admin /usr/local/bin/mg-admin
   ```

3. **Renew.** Add `--clearance open` for v0.1.0-rc.6. `--days` is 90 if left out:

   ```bash
   bash mesh-renew.sh renew --mg-admin /usr/local/bin/mg-admin --days 90
   ```

   It ends with `done:`. If it names a pod for you to restart, that pod is not part of the
   chart but uses one of the identities.
4. **Check that it works.** Sign in to the console, and run `check` again: every line shows
   the new lifetime. To see a call go through the mesh, look for new `connection served`
   lines in the gateway's log, or run a client Job as `deploy/kind/smoke.sh` does.
5. **Copy new client identities out**, if a client runs outside the cluster with files taken
   from `fleet-clients-identity` or `heimdall-clients-identity`. Its old certificate works
   until it expires.
6. **Finish**, once you are satisfied. This deletes the copies of the old identities, and
   there is no way back afterwards:

   ```bash
   bash mesh-renew.sh finish
   ```

7. **Take a new backup.** The earlier one holds the old identities. They stop working when
   they expire, so a restore from it would need a renewal as well.

## If it stops half-way

Nothing is broken: a Secret gets its new keys and their certificates in one update, so none
is ever parted from the other, and old and new certificates work together until the old ones
expire. The script starts the gateway again on its way out.

- **Go on:** run `renew` again. It renews what is left and restarts everything.
- **Go back:** `bash mesh-renew.sh undo --mg-admin /usr/local/bin/mg-admin`. It puts the old
  identities back and restarts everything. It refuses if an old certificate has expired.
- **If the script itself was killed** (a lost connection, a power cut), the gateway may be
  stopped and the pod `mesh-renew` left behind. Running the script again says so. Make sure
  nobody else is running it, then:

  ```bash
  kubectl -n midgard-enclosure delete pod mesh-renew
  ```

  and run `renew` or `undo`. The pod ends by itself after 30 minutes.

## If they have already expired

Run the same steps. The renewal reads the old certificate for its name and roles and does not
mind that it has expired; the issuer that signs the new one does not expire. The gateway's log
says `PeerCertExpired` and the pod restarts over and over until then. Going back with `undo`
is not possible, since the old certificates no longer work.

If the **issuer's key** is lost (the gateway's volume and every backup of it), nothing can
renew the certificates: that is a restore, not a renewal ([DR_PLAN.md](DR_PLAN.md)).

## Where the keys are

The issuer's key and the audit ledger are on the gateway's volume, which one process at a
time may use. So the gateway stops, and a pod of its own signed image, with no network and no
access to the cluster's API, mounts that volume and the identity Secrets and runs `mg-admin`.
New keys are made in the pod's memory and go straight into their Secrets. They are never
written to a disk outside the cluster's own store, passed as an argument or printed.

- The Secrets are as safe as etcd is: encrypt it at rest ([KMS_PLUGIN.md](KMS_PLUGIN.md)).
  Until `finish`, the old identities are there too, as `<name>-identity-before-renewal`.
- A Kubernetes **audit policy** that logs request bodies for Secrets would record the keys.
  Log Secrets at `Metadata` level only.
- A renewal does not revoke. If you renew because a key may have leaked, revoke the old
  certificate as well ([PKI.md](PKI.md), "Revocation").

## Other secret stores

With `secrets.provider` `csi` or `externalSecrets`, the identities live in your own store and
the script changes nothing. There is no rehearsed procedure for these yet. The parts are the
same: stop the gateway, run `mg-admin mesh renew` against its volume with the identities on
an in-memory filesystem, write each keystore and its certificate to the store as one new
version, start the gateway and restart the other services. Rehearse it before you depend on it.

## Rehearsed

On 27 December 2026, on a throwaway one-node kind cluster (Kubernetes 1.37, the `restricted`
pod security standard enforced, no registry), with v0.1.0-rc.6's signed aarch64 services in
their distroless images, an enclosure sealed by two administrators, one user, ten identities in
eight Secrets, and the script run on the node:

| What | Result |
|---|---|
| `check` with the services running | every certificate listed, nothing restarted |
| `renew` with rc.6's `mg-admin`, the script killed outright after three identities, then run again | finished; all services and clients connected |
| `undo` | the old identities back; all connected |
| `renew` with this release's `mg-admin`, interrupted, then run again, then `finish` | the gateway started by itself; finished; all connected |
| every certificate expired (issued by a backdated `mg-admin`), and an earlier renewal never finished | clients refused with `PeerCertExpired`, the gateway would not start; `undo` and `finish` refused; `renew` repaired it in 79 seconds |

"Connected" is an inference call, a fleet check-in and its operator, a signed observation and
its reader, and Forge at the gateway, each over the mesh with its own identity. Afterwards the
user directory was byte for byte the same, both administrators were there, and the gateway
verified the whole ledger at its start. Not covered: a cluster of several nodes, x86_64 images, a
registry pull, and signing in by hand.

`tools/ci/tests/mesh-renew.test.sh` repeats the refusals, the interruption and the undo against
a stand-in cluster on every change.
