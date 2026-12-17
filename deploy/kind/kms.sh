#!/usr/bin/env bash
# etcd encryption at rest for a kind cluster, under a KMS v2 plugin backed by the
# Midgard KMS (mg-kms-plugin). Run by deploy/kind/up.sh after the cluster is created
# and the image is loaded, before any Midgard Secret exists. Safe to run again.
# [VLD-ANB-MIDGARD-0018] [NFR-SEC-1]
#
#   bash deploy/kind/kms.sh            enable, then verify
#   bash deploy/kind/kms.sh verify     verify only
#   bash deploy/kind/kms.sh rotate     replace the key-encryption key, then verify
#   bash deploy/kind/kms.sh config identity|kms   print an EncryptionConfiguration
#
# The cluster is created (deploy/kind/cluster.yaml) with the API server reading its
# EncryptionConfiguration from $MIDGARD_KIND_STATE/enc/encryption.yaml, reloaded
# automatically, and mounting /var/run/kmsplugin. It starts with the identity provider
# only. This script then:
#
#   1. makes the plugin's keys once, in a Docker volume (a keystore wrapped under a
#      random passphrase, and a KEK sealed to it: `mg-kms-plugin init`), and copies them
#      to the control-plane node, root-owned and 0600;
#   2. runs mg-kms-plugin there as a static pod, serving /var/run/kmsplugin/socket.sock;
#   3. switches the configuration to the kms v2 provider "midgard" first, identity
#      second (so anything written before still reads), and waits until a new Secret
#      is stored under it;
#   4. writes every existing Secret again, so all of them are encrypted;
#   5. verifies, reading etcd directly: every Secret's value starts with
#      k8s:enc:kms:v2:midgard:, and a probe Secret's value is nowhere in it.
#
# The passphrase sits beside the keystore on the node: on kind the node is the custody
# boundary. A production control plane keeps the root in an HSM or TPM behind the same
# KMS seam (docs/security/PKI.md).
#
# `rotate` is docs/ops/KMS_PLUGIN.md's procedure on one control-plane node: add a key that
# only decrypts, copy the keys to the node, wait for the plugin to hold it, use it, copy
# again, wait until the API server writes under it, write every Secret again, check in
# etcd that none is under the old key, and only then retire the old key. Nothing is
# restarted. Stopped at any point, it leaves every Secret readable; run it again.
#
# For kind only: it refuses any context whose name does not start with kind-.
set -euo pipefail
export MSYS_NO_PATHCONV=1

cd "$(dirname "$0")/../.."
CLUSTER="${MIDGARD_KIND_CLUSTER:-midgard}"
KUBECTL="${KUBECTL:-kubectl} --context kind-$CLUSTER"
IMAGE="${MIDGARD_IMAGE:-midgard/dev:local}"
STATE="${MIDGARD_KIND_STATE:-$HOME/.midgard/kind-$CLUSTER}"
NODE="$CLUSTER-control-plane"
VOLUME="midgard-kind-kms-$CLUSTER"
PREFIX="k8s:enc:kms:v2:midgard:"

case "kind-$CLUSTER" in kind-?*) ;; *) exit 1 ;; esac

# The EncryptionConfiguration with the kms provider first, or identity only.
encryption_config() {
    cat <<'YAML'
apiVersion: apiserver.config.k8s.io/v1
kind: EncryptionConfiguration
resources:
  - resources: [secrets]
    providers:
YAML
    if [ "$1" = kms ]; then
        cat <<'YAML'
      - kms:
          apiVersion: v2
          name: midgard
          endpoint: unix:///var/run/kmsplugin/socket.sock
          timeout: 3s
YAML
    fi
    echo "      - identity: {}"
}

# etcd_value <key>: the raw stored value of an etcd key, as the API server wrote it.
etcd_value() {
    $KUBECTL -n kube-system exec "etcd-$NODE" -- etcdctl \
        --endpoints=https://127.0.0.1:2379 \
        --cacert=/etc/kubernetes/pki/etcd/ca.crt \
        --cert=/etc/kubernetes/pki/etcd/server.crt \
        --key=/etc/kubernetes/pki/etcd/server.key \
        get "$1" --print-value-only
}

etcd_keys() {
    $KUBECTL -n kube-system exec "etcd-$NODE" -- etcdctl \
        --endpoints=https://127.0.0.1:2379 \
        --cacert=/etc/kubernetes/pki/etcd/ca.crt \
        --cert=/etc/kubernetes/pki/etcd/server.crt \
        --key=/etc/kubernetes/pki/etcd/server.key \
        get /registry/secrets/ --prefix --keys-only | tr -d '\r' | awk 'NF'
}

# stored_has <key> <text>: 0 if the stored value holds the text, 1 if it does not, 2 if it
# could not be read. The value is read whole first: a grep that stops at a match would
# break the pipe, and with pipefail a match would then read as none.
stored_has() {
    local value found
    value="$(mktemp)"
    if ! etcd_value "$1" > "$value" 2>/dev/null || ! [ -s "$value" ]; then
        rm -f "$value"
        return 2
    fi
    found=1
    grep -aqF -e "$2" "$value" && found=0
    rm -f "$value"
    return "$found"
}

# encrypted <key>: whether the stored value starts with the provider's prefix. (kubectl
# complains when head closes the pipe early; that is expected, so it is not shown.)
encrypted() { etcd_value "$1" 2>/dev/null | head -c "${#PREFIX}" | grep -qxF "$PREFIX"; }

keys() {
    docker volume create "$VOLUME" >/dev/null
    docker run --rm --network none -u 10001 -v "$VOLUME:/identity" --entrypoint sh "$IMAGE" -c '
        set -e
        [ -f /identity/keys/kek.sealed ] && exit 0
        umask 077
        head -c 32 /dev/urandom | od -An -tx1 | tr -d " \n" > /identity/passphrase
        mg-kms-plugin init --dir /identity/keys --keystore-passphrase-file /identity/passphrase'
    push_keys
}

# The keys volume onto the node, root-owned and 0600. Files are only added or replaced:
# one retire-key takes out of keks/ is moved aside on the node by rotate.
push_keys() {
    docker run --rm --network none -v "$VOLUME:/identity" --entrypoint tar "$IMAGE" -C /identity -cf - . \
        | docker exec -i "$NODE" sh -c 'mkdir -p /etc/midgard-kms && tar -C /etc/midgard-kms -xf - \
            && chown -R 0:0 /etc/midgard-kms && find /etc/midgard-kms -type d -exec chmod 0700 {} + \
            && find /etc/midgard-kms -type f -exec chmod 0600 {} +'
}

# plugin_keys COMMAND...: mg-kms-plugin on the keys volume.
plugin_keys() {
    docker run --rm --network none -u 10001 -v "$VOLUME:/identity" --entrypoint mg-kms-plugin "$IMAGE" \
        "$@" --dir /identity/keys
}

# until_logged PATTERN WHAT: wait for the plugin to say it. The API server asks for its
# status, which is when it looks for new keys, about once a minute.
until_logged() {
    local log
    for _ in $(seq 60); do
        log="$($KUBECTL -n kube-system logs "mg-kms-plugin-$NODE" 2>/dev/null || true)"
        grep -qE "$1" <<<"$log" && return 0
        sleep 3
    done
    echo "kms: the plugin did not $2 within three minutes" >&2
    return 1
}

# under KEY_ID: how many Secrets in etcd are encrypted under it. The API server stores
# the key id beside each ciphertext, in the clear. Fails if any cannot be read: one that
# was not looked at must never count as "not under the old key".
under() {
    local key n=0 found keys
    keys="$(etcd_keys)" || return 1
    while read -r key; do
        [ -n "$key" ] || continue
        found=0
        stored_has "$key" "$1" || found=$?
        case "$found" in
            0) n=$((n + 1)) ;;
            2) echo "kms: $key could not be read from etcd" >&2; return 1 ;;
        esac
    done <<<"$keys"
    echo "$n"
}

# volume_sh COMMAND: a shell command over the keys volume.
volume_sh() {
    docker run --rm --network none -u 10001 -v "$VOLUME:/identity" --entrypoint sh "$IMAGE" -c "$1"
}

rotate() {
    local old new probe=midgard-kms-rotate left
    # Which key is being replaced by which is written down, so a rotation stopped part way
    # goes on from there: which key encrypts does not say which is the older.
    read -r old new <<<"$(volume_sh 'cat /identity/rotating 2>/dev/null || true')" || true
    if [ -z "$old" ] || [ -z "$new" ]; then
        old="$(plugin_keys keys | awk '$2 == "encrypts" { print $1 }')"
        [ -n "$old" ] || { echo "kms: no key is in use" >&2; return 1; }
        new="$(plugin_keys add-key --keystore-passphrase-file /identity/passphrase)"
        volume_sh "echo '$old $new' > /identity/rotating.tmp && mv /identity/rotating.tmp /identity/rotating"
    fi
    echo "kms: rotating from $old to $new"
    push_keys
    until_logged "encrypts.*$new|$new encrypts" "take up the new key" || return 1
    plugin_keys use-key --key-id "$new" --keystore-passphrase-file /identity/passphrase
    push_keys
    until_logged "$new encrypts" "encrypt under the new key" || return 1
    for _ in $(seq 60); do
        $KUBECTL -n default delete secret "$probe" --ignore-not-found >/dev/null
        $KUBECTL -n default create secret generic "$probe" --from-literal=v=1 >/dev/null
        stored_has "/registry/secrets/default/$probe" "$new" && break
        sleep 3
    done
    $KUBECTL -n default delete secret "$probe" >/dev/null
    for _ in 1 2 3; do
        $KUBECTL get secrets --all-namespaces -o json | $KUBECTL replace -f - >/dev/null || true
        left="$(under "$old")" || return 1
        [ "$left" = 0 ] && break
    done
    if [ "$left" != 0 ]; then
        echo "kms: $left Secret(s) are still under $old, so it is NOT retired; run rotate again" >&2
        return 1
    fi
    [ "$(under "$new")" != 0 ] || { echo "kms: no Secret is under $new, so $old is NOT retired" >&2; return 1; }
    # Already retired here, if a run stopped just after.
    if plugin_keys keys | awk '{ print $1 }' | grep -xF "$old" >/dev/null; then
        plugin_keys retire-key --key-id "$old"
    fi
    docker exec "$NODE" sh -c "mkdir -p /etc/midgard-kms/keys/retired && \
        if [ -e /etc/midgard-kms/keys/keks/$old.sealed ]; then \
            mv /etc/midgard-kms/keys/keks/$old.sealed /etc/midgard-kms/keys/retired/; fi"
    until_logged "keys changed: $new encrypts\$" "drop the old key" || return 1
    volume_sh 'rm -f /identity/rotating'
    echo "kms: $(under "$new") Secret(s) are under $new, none under $old, which is retired"
}

static_pod() {
    docker exec -i "$NODE" sh -c 'cat > /etc/kubernetes/manifests/mg-kms-plugin.yaml' <<YAML
apiVersion: v1
kind: Pod
metadata:
  name: mg-kms-plugin
  namespace: kube-system
  labels: { app.kubernetes.io/name: mg-kms-plugin, app.kubernetes.io/part-of: midgard }
spec:
  hostNetwork: true
  priorityClassName: system-node-critical
  containers:
    - name: plugin
      image: $IMAGE
      imagePullPolicy: Never
      command: [mg-kms-plugin, serve, --dir, /etc/midgard-kms/keys,
                --socket, /var/run/kmsplugin/socket.sock,
                --keystore-passphrase-file, /etc/midgard-kms/passphrase]
      securityContext:
        runAsUser: 0
        runAsNonRoot: false
        readOnlyRootFilesystem: true
        allowPrivilegeEscalation: false
        capabilities: { drop: [ALL] }
      volumeMounts:
        - { name: keys, mountPath: /etc/midgard-kms, readOnly: true }
        - { name: socket, mountPath: /var/run/kmsplugin }
  volumes:
    - { name: keys, hostPath: { path: /etc/midgard-kms, type: Directory } }
    - { name: socket, hostPath: { path: /var/run/kmsplugin, type: DirectoryOrCreate } }
YAML
    for _ in $(seq 60); do
        docker exec "$NODE" test -S /var/run/kmsplugin/socket.sock && return 0
        sleep 2
    done
    echo "kms: mg-kms-plugin did not open its socket; see: $KUBECTL -n kube-system logs mg-kms-plugin-$NODE" >&2
    return 1
}

verify() {
    local probe=midgard-kms-probe marker bad=0 n=0 key
    marker="midgard-plaintext-$(head -c 8 /dev/urandom | od -An -tx1 | tr -d ' \n')"
    $KUBECTL -n default delete secret "$probe" --ignore-not-found >/dev/null
    $KUBECTL -n default create secret generic "$probe" --from-literal=value="$marker" >/dev/null
    local found=0
    stored_has "/registry/secrets/default/$probe" "$marker" || found=$?
    case "$found" in
        0) echo "kms: FAIL the probe Secret's value is in etcd in the clear" >&2; bad=1 ;;
        2) echo "kms: FAIL the probe Secret could not be read from etcd" >&2; bad=1 ;;
    esac
    $KUBECTL -n default delete secret "$probe" >/dev/null
    while read -r key; do
        n=$((n + 1))
        if ! encrypted "$key"; then
            echo "kms: FAIL $key is not stored under the midgard KMS provider" >&2
            bad=1
        fi
    done < <(etcd_keys)
    [ "$bad" = 0 ] || return 1
    echo "kms: every Secret in etcd ($n) is stored under the midgard KMS v2 provider"
}

enable() {
    local config="$STATE/enc/encryption.yaml"
    if ! docker exec "$NODE" grep -q encryption-provider-config /etc/kubernetes/manifests/kube-apiserver.yaml; then
        echo "kms: kind-$CLUSTER was created without encryption at rest; delete it" \
             "(kind delete cluster --name $CLUSTER) and run deploy/kind/up.sh again" >&2
        return 1
    fi
    keys
    static_pod
    encryption_config kms > "$config"
    local probe=midgard-kms-switch
    for _ in $(seq 60); do
        $KUBECTL -n default delete secret "$probe" --ignore-not-found >/dev/null
        $KUBECTL -n default create secret generic "$probe" --from-literal=v=1 >/dev/null
        if encrypted "/registry/secrets/default/$probe"; then
            $KUBECTL -n default delete secret "$probe" >/dev/null
            # Everything written before the switch, written again under the provider.
            $KUBECTL get secrets --all-namespaces -o json | $KUBECTL replace -f - >/dev/null
            return 0
        fi
        sleep 5
    done
    echo "kms: the API server did not start encrypting under the midgard provider" >&2
    return 1
}

case "${1:-enable}" in
    config) encryption_config "${2:-kms}" ;;
    enable) enable && verify ;;
    verify) verify ;;
    rotate) rotate && verify ;;
    *) echo "usage: kms.sh [enable|verify|rotate|config identity|kms]" >&2; exit 2 ;;
esac
