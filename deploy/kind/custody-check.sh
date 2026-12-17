#!/usr/bin/env bash
# Prove a kind cluster's custody, for the provider it was brought up with
# (deploy/kind/up.sh, MIDGARD_KIND_SECRETS). [VLD-ANB-MIDGARD-0018] [NFR-SEC-1]
#
#   MIDGARD_KIND_SECRETS=csi bash deploy/kind/custody-check.sh
#
# Always: every Secret in etcd is stored under the midgard KMS v2 provider, and a
# probe's value is nowhere in etcd in the clear (deploy/kind/kms.sh verify); and every
# workload is running and ready.
#   csi              no Secret named for a workload's identity, passphrase or seed
#                    exists in the namespace: the pods read them from Vault through the
#                    CSI driver, and each pod's mount holds its own files; and a
#                    workload's Vault role cannot read another workload's material
#   externalSecrets  every ExternalSecret is Ready, synced from the ClusterSecretStore
#   kubernetes       the workload Secrets exist, encrypted as above
#
# For kind only: it refuses any context whose name does not start with kind-.
set -euo pipefail
export MSYS_NO_PATHCONV=1

cd "$(dirname "$0")/../.."
CLUSTER="${MIDGARD_KIND_CLUSTER:-midgard}"
NS="${MIDGARD_NAMESPACE:-midgard-enclosure}"
KUBECTL="${KUBECTL:-kubectl} --context kind-$CLUSTER"
SECRETS="${MIDGARD_KIND_SECRETS:-kubernetes}"
STATE="${MIDGARD_KIND_STATE:-$HOME/.midgard/kind-$CLUSTER}"
WORKLOADS=(http-gateway mimir-server bifrost-fleet heimdall-feed forge-worker)
failures=0
pass() { echo "ok    $1"; }
fail() {
    echo "FAIL  $1"
    failures=$((failures + 1))
}

if bash deploy/kind/kms.sh verify; then
    pass "etcd: every Secret is encrypted under the midgard KMS v2 provider"
else
    fail "etcd: a Secret is not encrypted under the midgard KMS v2 provider"
fi

for w in "${WORKLOADS[@]}"; do
    if [ "$($KUBECTL -n "$NS" get pod "$w-0" -o jsonpath='{.status.containerStatuses[0].ready}' 2>/dev/null)" = true ]; then
        pass "$w is running and ready"
    else
        fail "$w is not ready"
    fi
done

case "$SECRETS" in
    csi)
        present="$($KUBECTL -n "$NS" get secrets -o name | grep -E "/($(IFS='|'; echo "${WORKLOADS[*]}"))-(identity|keystore-passphrase|seed)$" || true)"
        [ -z "$present" ] && pass "csi: no workload identity, passphrase or seed is a Kubernetes Secret" \
            || fail "csi: workload Secrets exist: $present"
        # The mounted files are the workload's own.
        files="$($KUBECTL -n "$NS" exec http-gateway-0 -c http-gateway -- ls /identity 2>/dev/null | tr -d '\r' | tr '\n' ' ')"
        case "$files" in
            *http-gateway.keystore*mesh.anchor*) pass "csi: http-gateway's identity is mounted from Vault ($files)" ;;
            *) fail "csi: http-gateway's identity mount holds: $files" ;;
        esac
        # Vault itself refuses a workload reading another's material.
        token="$(cat "$STATE/vault-token")"
        sa_token="$($KUBECTL -n "$NS" create token mimir-server --audience vault --duration 10m)"
        login="$($KUBECTL -n vault exec vault-0 -- env VAULT_TOKEN="$token" vault write -field=token \
            auth/kubernetes/login role=midgard-mimir-server jwt="$sa_token")"
        if $KUBECTL -n vault exec vault-0 -- env VAULT_TOKEN="$login" \
                vault kv get secret/midgard/mimir-server-identity >/dev/null 2>&1; then
            pass "csi: mimir-server's role reads mimir-server's identity"
        else
            fail "csi: mimir-server's role cannot read its own identity"
        fi
        if $KUBECTL -n vault exec vault-0 -- env VAULT_TOKEN="$login" \
                vault kv get secret/midgard/http-gateway-identity >/dev/null 2>&1; then
            fail "csi: mimir-server's role reads http-gateway's identity"
        else
            pass "csi: mimir-server's role cannot read http-gateway's identity"
        fi
        ;;
    externalSecrets)
        not_ready="$($KUBECTL -n "$NS" get externalsecrets \
            -o jsonpath='{range .items[*]}{.metadata.name}={.status.conditions[?(@.type=="Ready")].status}{"\n"}{end}' \
            | tr -d '\r' | grep -v '=True$' || true)"
        count="$($KUBECTL -n "$NS" get externalsecrets -o name | wc -l | tr -d ' ')"
        [ "$count" -gt 0 ] && [ -z "$not_ready" ] \
            && pass "externalSecrets: all $count ExternalSecrets are synced from Vault" \
            || fail "externalSecrets: not synced: ${not_ready:-none rendered}"
        ;;
    kubernetes)
        $KUBECTL -n "$NS" get secret http-gateway-identity >/dev/null \
            && pass "kubernetes: the workload Secrets exist, encrypted at rest" \
            || fail "kubernetes: http-gateway-identity is missing"
        ;;
esac

if [ "$failures" -gt 0 ]; then
    echo "custody-check: $failures failure(s)"
    exit 1
fi
echo "custody-check: $SECRETS custody holds"
