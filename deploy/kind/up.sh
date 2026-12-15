#!/usr/bin/env bash
# Midgard on a local kind cluster: create the cluster if it is not there, build the
# image from this checkout and load it, install the chart, provision the secrets, and
# wait for every service to be ready. Safe to run again. [RC-33] [NFR-SEC-1]
#
# Needs kind, helm, kubectl and docker on PATH (or KIND, HELM, KUBECTL set), and the
# acceptance toolchain image: `docker build -t midgard-acceptance:1.82.0 deploy/acceptance`.
#
# Custody [VLD-ANB-MIDGARD-0018]: etcd encrypts Secrets at rest under the Midgard KMS v2
# plugin (deploy/kind/kms.sh), always. MIDGARD_KIND_SECRETS picks where the workloads'
# identities, keystore passphrases and seeds come from:
#   kubernetes       (default) Kubernetes Secrets, encrypted in etcd
#   csi              Secrets Store CSI volumes from Vault; nothing in etcd
#   externalSecrets  external-secrets populating the Secrets from Vault
# csi and externalSecrets install the backend first (deploy/kind/custody.sh). State the
# cluster needs that is not in the repository (the encryption configuration, the Vault
# root token) lives in MIDGARD_KIND_STATE (default ~/.midgard/kind-<cluster>).
set -euo pipefail

cd "$(dirname "$0")/../.."
CLUSTER="${MIDGARD_KIND_CLUSTER:-midgard}"
NS="${MIDGARD_NAMESPACE:-midgard-enclosure}"
KIND="${KIND:-kind}"
HELM="${HELM:-helm}"
export KUBECTL="${KUBECTL:-kubectl} --context kind-$CLUSTER"

SECRETS="${MIDGARD_KIND_SECRETS:-kubernetes}"
export MIDGARD_KIND_STATE="${MIDGARD_KIND_STATE:-$HOME/.midgard/kind-$CLUSTER}"
case "$SECRETS" in
    kubernetes) provider=(--set secrets.provider=kubernetes) ;;
    csi) provider=(--set secrets.provider=csi --set secrets.csi.vault.enabled=true) ;;
    externalSecrets) provider=(--set secrets.provider=externalSecrets
                               --set secrets.externalSecrets.storeRef.name=midgard-vault) ;;
    *) echo "up.sh: MIDGARD_KIND_SECRETS must be kubernetes, csi or externalSecrets" >&2; exit 2 ;;
esac

if ! $KIND get clusters 2>/dev/null | grep -qx "$CLUSTER"; then
    # The API server starts with identity-only encryption; kms.sh switches it to KMS v2.
    mkdir -p "$MIDGARD_KIND_STATE/enc"
    bash deploy/kind/kms.sh config identity > "$MIDGARD_KIND_STATE/enc/encryption.yaml"
    enc="$MIDGARD_KIND_STATE/enc"
    if command -v cygpath >/dev/null 2>&1; then enc="$(cygpath -m "$enc")"; fi
    config="$(mktemp)"
    sed "s#@MIDGARD_KIND_ENC@#$enc#" deploy/kind/cluster.yaml > "$config"
    $KIND create cluster --name "$CLUSTER" --config "$config" --wait 180s
    rm -f "$config"
fi

docker compose -f deploy/compose/compose.yaml build init
$KIND load docker-image midgard/dev:local --name "$CLUSTER"
bash deploy/kind/kms.sh
if [ "$SECRETS" != kubernetes ]; then
    bash deploy/kind/custody.sh
fi

# MIDGARD_KIND_MODEL=granite keeps a model that deploy/kind/model.sh loaded being served.
overlay=()
[ "${MIDGARD_KIND_MODEL:-}" = granite ] && overlay=(-f deploy/kind/values-granite.yaml)
# Every secret first, then the chart: the workloads start on their own material, never
# on what an earlier run left in Vault. bootstrap-secrets.sh creates the namespace, for
# the release to adopt, when it is not there yet.
MIDGARD_KIND_SECRETS="$SECRETS" bash deploy/kind/bootstrap-secrets.sh
$HELM upgrade --install midgard deploy/helm/midgard \
    --kube-context "kind-$CLUSTER" --namespace default \
    -f deploy/kind/values.yaml "${overlay[@]}" "${provider[@]}"

for service in http-gateway mimir-server bifrost-fleet heimdall-feed forge-worker; do
    $KUBECTL -n "$NS" rollout status "statefulset/$service" --timeout=300s
done
$KUBECTL -n "$NS" get pods -o wide
