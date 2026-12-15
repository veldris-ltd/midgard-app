#!/usr/bin/env bash
# The secrets backend for a kind rehearsal of Kubernetes custody: HashiCorp Vault in
# dev mode with its Secrets Store CSI provider, the Secrets Store CSI driver, and
# external-secrets with a ClusterSecretStore on that Vault. Every chart and image is the
# one deploy/kind/custody.lock pins. Safe to run again. [VLD-ANB-MIDGARD-0018]
# [NFR-SEC-1]
#
#   bash deploy/kind/custody.sh
#
# Vault authenticates pods with Kubernetes service-account tokens. Each Midgard
# workload runs as its own service account (the chart makes one per service) and may
# read only its own secrets: role midgard-<service>, policy reading
# secret/data/midgard/<service>-*. external-secrets reads them all, as role midgard-eso.
# The workloads' secrets are written by deploy/kind/bootstrap-secrets.sh under
# secret/midgard/<secret name>, one property per file, base64-encoded.
#
# Dev mode keeps Vault's data in memory, unsealed, over plain HTTP inside the cluster:
# a rehearsal of the wiring, not a custody store. Its root token is generated here and
# kept in $MIDGARD_KIND_STATE/vault-token (0600), never in the repository.
#
# For kind only: it refuses any context whose name does not start with kind-.
set -euo pipefail
export MSYS_NO_PATHCONV=1

cd "$(dirname "$0")/../.."
CLUSTER="${MIDGARD_KIND_CLUSTER:-midgard}"
NS="${MIDGARD_NAMESPACE:-midgard-enclosure}"
HELM="${HELM:-helm} --kube-context kind-$CLUSTER"
KUBECTL="${KUBECTL:-kubectl} --context kind-$CLUSTER"
STATE="${MIDGARD_KIND_STATE:-$HOME/.midgard/kind-$CLUSTER}"
LOCK=deploy/kind/custody.lock
SERVICES=(http-gateway mimir-server bifrost-fleet heimdall-feed forge-worker)

case "kind-$CLUSTER" in kind-?*) ;; *) exit 1 ;; esac

entries() { tr -d '\r' < "$LOCK" | sed 's/#.*//' | awk 'NF'; }
chart_repo() { entries | awk -v n="$1" '$1 == "chart" && $2 == n { print $3 }'; }
chart_version() { entries | awk -v n="$1" '$1 == "chart" && $2 == n { print $4 }'; }
# pin <reference>: "<tag>@<digest>" for a locked image reference.
pin() { entries | awk -v r="$1" '$1 == "image" && $2 == r { split($2, p, ":"); print p[length(p)] "@" $3 }'; }
digest() { entries | awk -v r="$1" '$1 == "image" && $2 == r { print $3 }'; }
chart() { echo --repo "$(chart_repo "$1")" --version "$(chart_version "$1")"; }

mkdir -p "$STATE"
token_file="$STATE/vault-token"
if [ ! -s "$token_file" ]; then
    (umask 077; head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n' > "$token_file")
fi
TOKEN="$(cat "$token_file")"

# The Secrets Store CSI driver. No secret is ever synced into a Kubernetes Secret.
$HELM upgrade --install csi-secrets-store secrets-store-csi-driver $(chart secrets-store-csi-driver) \
    --namespace kube-system --wait \
    --set syncSecret.enabled=false \
    --set linux.image.digest="$(digest registry.k8s.io/csi-secrets-store/driver:v1.6.2)" \
    --set linux.crds.image.tag="$(pin registry.k8s.io/csi-secrets-store/driver-crds:v1.6.2)" \
    --set linux.registrarImage.digest="$(digest registry.k8s.io/sig-storage/csi-node-driver-registrar:v2.16.0)" \
    --set linux.livenessProbeImage.digest="$(digest registry.k8s.io/sig-storage/livenessprobe:v2.18.0)"

# Vault in dev mode, with its CSI provider; no agent injector.
$HELM upgrade --install vault vault $(chart vault) \
    --namespace vault --create-namespace --wait \
    --set server.dev.enabled=true \
    --set server.dev.devRootToken="$TOKEN" \
    --set injector.enabled=false \
    --set csi.enabled=true \
    --set server.image.tag="$(pin hashicorp/vault:2.2.2)" \
    --set csi.image.tag="$(pin hashicorp/vault-csi-provider:1.8.0)" \
    --set csi.agent.image.tag="$(pin hashicorp/vault:2.2.2)"
$KUBECTL -n vault wait --for=condition=Ready pod/vault-0 --timeout=180s

# external-secrets, with its CRDs.
eso="$(pin ghcr.io/external-secrets/external-secrets:v2.15.0)"
$HELM upgrade --install external-secrets external-secrets $(chart external-secrets) \
    --namespace external-secrets --create-namespace --wait \
    --set installCRDs=true \
    --set image.tag="$eso" --set webhook.image.tag="$eso" --set certController.image.tag="$eso"

# vault <args...>: the Vault CLI in vault-0 as root; stdin passes through.
vault() { $KUBECTL -n vault exec -i vault-0 -- env VAULT_TOKEN="$TOKEN" vault "$@"; }

if ! vault auth list -format=json | grep -q '"kubernetes/"'; then
    vault auth enable kubernetes >/dev/null
fi
vault write auth/kubernetes/config kubernetes_host=https://kubernetes.default.svc >/dev/null
for svc in "${SERVICES[@]}"; do
    printf 'path "secret/data/midgard/%s-*" { capabilities = ["read"] }\n' "$svc" \
        | vault policy write "midgard-$svc" - >/dev/null
    vault write "auth/kubernetes/role/midgard-$svc" \
        bound_service_account_names="$svc" bound_service_account_namespaces="$NS" \
        policies="midgard-$svc" audience=vault ttl=10m >/dev/null
done
printf 'path "secret/data/midgard/*" { capabilities = ["read"] }\n' \
    | vault policy write midgard-eso - >/dev/null
vault write auth/kubernetes/role/midgard-eso \
    bound_service_account_names=external-secrets bound_service_account_namespaces=external-secrets \
    policies=midgard-eso audience=vault ttl=10m >/dev/null

$KUBECTL apply -f - <<YAML
apiVersion: external-secrets.io/v1
kind: ClusterSecretStore
metadata:
  name: midgard-vault
spec:
  provider:
    vault:
      server: http://vault.vault.svc:8200
      path: secret
      version: v2
      auth:
        kubernetes:
          mountPath: kubernetes
          role: midgard-eso
          serviceAccountRef:
            name: external-secrets
            namespace: external-secrets
            audiences: [vault]
YAML
echo "custody: Vault, the Secrets Store CSI driver and external-secrets are ready"
