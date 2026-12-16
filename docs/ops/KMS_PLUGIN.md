# Encrypting Kubernetes Secrets with the Midgard KMS plugin

`mg-kms-plugin` is a Kubernetes KMS v2 plugin. The API server asks it to encrypt the keys
that encrypt Secrets in etcd, so etcd and its backups hold ciphertext only. The plugin's
key-encryption key (KEK) is sealed to a Midgard keystore. [VLD-ANB-MIDGARD-0018]

It is a signed release image, `mg-kms-plugin`, in `images.lock` and the air-gap bundle
like the others. On kind, `deploy/kind/kms.sh` does everything on this page.

**Back up `/etc/midgard-kms` before every step, apart from etcd's backups.** Without the
KEK, every Secret in etcd is lost, and nobody can recover it.

## Install

On one control-plane node, as root, with `IMAGE` the image's digest reference from the
release's `images.lock`:

1. Make the keys, once:

   ```bash
   mkdir -p /etc/midgard-kms && chmod 0700 /etc/midgard-kms && umask 077
   head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' > /etc/midgard-kms/passphrase
   ctr -n k8s.io run --rm --user 0 --mount type=bind,src=/etc/midgard-kms,dst=/etc/midgard-kms,options=rbind:rw \
       "$IMAGE" mg-kms-init /usr/local/bin/mg-verify --trust-anchor /trust/release-trust.pub \
       --run-service -- init --dir /etc/midgard-kms/keys \
       --keystore-passphrase-file /etc/midgard-kms/passphrase
   ```

2. Copy `/etc/midgard-kms` to every other control-plane node, root-owned, directories
   `0700` and files `0600`. All of them must hold the same keys.
3. On every control-plane node, copy `deploy/kms/mg-kms-plugin.yaml` to
   `/etc/kubernetes/manifests/` with the image's digest in it, and wait for
   `/var/run/kmsplugin/socket.sock`.
4. Give the API server an `EncryptionConfiguration` with the plugin first and `identity`
   second (`bash deploy/kind/kms.sh config kms` prints one), and mount
   `/var/run/kmsplugin` into it.
5. Write every Secret again, so those stored before are encrypted:

   ```bash
   kubectl get secrets --all-namespaces -o json | kubectl replace -f -
   ```

The passphrase sits beside the keystore on the node. A production control plane should
keep the root in an HSM or TPM behind the same KMS seam ([PKI.md](PKI.md)).

## Rotate the KEK

Rotate it yearly, and at once if a node's disk or a backup of `/etc/midgard-kms` may have
been read. Nothing is restarted and no Secret becomes unreadable, **if the steps are done
in this order**. An API server may read what another wrote, so a key must decrypt on every
node before it encrypts on any.

Run each command in the plugin's image as in "Install", step 1, on one node. "Copy the
keys" means copying `/etc/midgard-kms/keys` to every other control-plane node.

| Step | Do | Then wait until |
|---|---|---|
| 1 | `add-key --dir … --keystore-passphrase-file …` prints the new key id. **Copy the keys** | every plugin's log says `<old> encrypts, <new> decrypt only` |
| 2 | `use-key --key-id <new> --dir … --keystore-passphrase-file …`. **Copy the keys** | every plugin's log says `<new> encrypts` |
| 3 | Write every Secret again (`kubectl get … | kubectl replace -f -`, above) | no Secret in etcd names `<old>`; see below |
| 4 | `retire-key --key-id <old> --dir …`, and move the same file on every other node | every plugin's log no longer names `<old>` |

A running plugin looks for new keys when the API server asks for its status, about once a
minute.

**Check before step 4.** Each Secret in etcd stores the id of the key it is under, in the
clear. Read every `/registry/secrets/` value with `etcdctl` and make sure none contains the
old id. `deploy/kind/kms.sh rotate` does this and refuses to retire the key otherwise; a
value it cannot read counts as a reason to stop.

`retire-key` moves the file to `keys/retired/` and deletes nothing. If a Secret turns out to
need it, move the file back to `keys/keks/`. Once etcd's old backups have expired, delete
it: those backups need it until then.

If etcd or a backup was exposed together with the old KEK, rotating protects what is
written from now on. Treat the Secrets that were exposed as known, and replace them.

## What this does not cover

- **The keystore's own root.** A new KEK is sealed to the same keystore. To replace the
  keystore or its passphrase's secret, make a new directory with `init`, and move over with
  two KMS providers in the `EncryptionConfiguration`.
- **An HSM-backed root**, which is tested against a software stand-in only.
