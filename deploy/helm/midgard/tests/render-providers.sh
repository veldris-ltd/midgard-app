#!/usr/bin/env bash
# Render the chart with each secrets provider and check what it gives. [NFR-SEC-1]
# [VLD-ANB-MIDGARD-0018] [AC-29.3]
#
#   bash deploy/helm/midgard/tests/render-providers.sh
#
#   csi_renders_csi_volumes                    csi mounts secrets-store.csi.k8s.io volumes
#                                              and no Secret a workload would mount
#   external_secrets_renders_one_per_workload  externalSecrets renders an ExternalSecret
#                                              for each Secret each workload mounts, and
#                                              mounts those Secret names unchanged
#   kubernetes_without_ack_fails               kubernetes outside the kind profile fails
#                                              without the etcd-encryption acknowledgement
#   csi_vault_renders_one_class_per_secret     csi with csi.vault renders a Vault
#                                              SecretProviderClass for each mounted name,
#                                              each read as the workload's own role
#   microsoft_is_off_unless_enabled            signing in with Microsoft renders nothing by
#                                              default; enabled, only its broker may leave
#                                              the cluster
#   every_workload_has_its_own_account         each workload runs as its own service
#                                              account, with no API token mounted
#
# Needs helm on PATH (or HELM set).
set -uo pipefail

cd "$(dirname "$0")/../../../.."
HELM="${HELM:-helm}"
CHART=deploy/helm/midgard
command -v "${HELM%% *}" >/dev/null 2>&1 || { echo "render-providers: helm is not on PATH" >&2; exit 1; }
failures=0
pass() { echo "ok    $1"; }
fail() {
    echo "FAIL  $1"
    failures=$((failures + 1))
}
# A release render needs a digest for every service image (WP-37); these cases are about
# the secrets provider, so each service gets the same placeholder digest.
pins=()
for s in http-gateway mimir-server bifrost-fleet heimdall-feed forge-worker; do
    pins+=(--set "image.digests.$s=sha256:$(printf 'a%.0s' $(seq 64))")
done
render() { $HELM template midgard "$CHART" --namespace default "${pins[@]}" "$@" 2>&1 | tr -d '\r'; }

# The workloads that hold an identity, and those that also seed state, in the values.
workloads=(http-gateway mimir-server bifrost-fleet heimdall-feed forge-worker)
seeded=(http-gateway mimir-server bifrost-fleet heimdall-feed)

# csi_renders_csi_volumes
out="$(render --set secrets.provider=csi)"
if [ "$(grep -c 'driver: secrets-store.csi.k8s.io' <<<"$out")" -eq $(( ${#workloads[@]} * 2 + ${#seeded[@]} )) ]; then
    pass "csi: every identity, passphrase and seed is a secrets-store.csi.k8s.io volume"
else
    fail "csi: expected $(( ${#workloads[@]} * 2 + ${#seeded[@]} )) CSI volumes: $(grep -c 'secrets-store.csi.k8s.io' <<<"$out")"
fi
for w in "${workloads[@]}"; do
    if grep -qE "secretName: $w-(identity|keystore-passphrase|seed)\b" <<<"$out"; then
        fail "csi: $w still mounts a Kubernetes Secret"
    fi
    grep -q "secretProviderClass: $w-keystore-passphrase" <<<"$out" \
        || fail "csi: $w has no keystore passphrase SecretProviderClass"
done
grep -q "kind: ExternalSecret" <<<"$out" && fail "csi: renders ExternalSecret objects"
pass "csi: no workload Secret is mounted"

# external_secrets_renders_one_per_workload
out="$(render --set secrets.provider=externalSecrets --set secrets.externalSecrets.storeRef.name=custody)"
for w in "${workloads[@]}"; do
    for kind in identity keystore-passphrase; do
        [ "$(grep -A3 '^kind: ExternalSecret' <<<"$out" | grep -c "^  name: $w-$kind$")" -eq 1 ] \
            || fail "externalSecrets: no single ExternalSecret for $w-$kind"
        grep -q "secretName: $w-$kind," <<<"$out" || fail "externalSecrets: $w does not mount $w-$kind"
    done
done
for w in "${seeded[@]}"; do
    [ "$(grep -A3 '^kind: ExternalSecret' <<<"$out" | grep -c "^  name: $w-seed$")" -eq 1 ] \
        || fail "externalSecrets: no single ExternalSecret for $w-seed"
done
total=$(( ${#workloads[@]} * 2 + ${#seeded[@]} ))
[ "$(grep -c '^kind: ExternalSecret' <<<"$out")" -eq "$total" ] \
    && pass "externalSecrets: one ExternalSecret per workload Secret ($total)" \
    || fail "externalSecrets: expected $total ExternalSecret objects, got $(grep -c '^kind: ExternalSecret' <<<"$out")"
grep -q "key: midgard/http-gateway-keystore-passphrase" <<<"$out" \
    && pass "externalSecrets: the passphrase is a remote key of its own" \
    || fail "externalSecrets: the passphrase is not its own remote key"
out="$(render --set secrets.provider=externalSecrets)"
grep -q "needs secrets.externalSecrets.storeRef.name" <<<"$out" \
    && pass "externalSecrets: a missing store fails the render" \
    || fail "externalSecrets: rendered without a store"

# kubernetes_without_ack_fails
out="$(render)"
grep -q "secrets.provider=kubernetes needs etcd encryption at rest" <<<"$out" \
    && pass "kubernetes: the release values fail without the etcd acknowledgement" \
    || fail "kubernetes: rendered without the etcd acknowledgement"
out="$(render --set secrets.acknowledgeEtcdEncryption=true)"
grep -q "secretName: http-gateway-keystore-passphrase, defaultMode: 288" <<<"$out" \
    && pass "kubernetes: with the acknowledgement it renders the passphrase Secret" \
    || fail "kubernetes: with the acknowledgement it does not render: $(head -3 <<<"$out")"
out="$(render -f deploy/kind/values.yaml)"
grep -q "kind: StatefulSet" <<<"$out" && pass "kubernetes: the kind profile renders" \
    || fail "kubernetes: the kind profile does not render: $(head -3 <<<"$out")"
out="$(render --set secrets.provider=vault)"
grep -q "secrets.provider must be kubernetes, csi or externalSecrets" <<<"$out" \
    && pass "an unknown provider fails the render" || fail "an unknown provider rendered"

# csi_vault_renders_one_class_per_secret [VLD-ANB-MIDGARD-0018]
out="$(render --set secrets.provider=csi --set secrets.csi.vault.enabled=true)"
total=$(( ${#workloads[@]} * 2 + ${#seeded[@]} ))
[ "$(grep -c '^kind: SecretProviderClass' <<<"$out")" -eq "$total" ] \
    && pass "csi.vault: one SecretProviderClass per mounted name ($total)" \
    || fail "csi.vault: expected $total SecretProviderClasses, got $(grep -c '^kind: SecretProviderClass' <<<"$out")"
for w in "${workloads[@]}"; do
    classes="$(awk -v w="$w" '/^kind: SecretProviderClass/{c=1} c&&/^  name: /{n=$2} c&&/roleName:/{print n, $2; c=0}' <<<"$out")"
    while read -r name role; do
        case "$name" in "$w"-*) [ "$role" = "\"midgard-$w\"" ] || fail "csi.vault: $name is read as $role" ;; esac
    done <<<"$classes"
done
grep -q 'secretPath: "secret/data/midgard/http-gateway-keystore-passphrase"' <<<"$out" \
    && grep -q 'encoding: base64' <<<"$out" \
    && pass "csi.vault: each object reads its own KV v2 path, base64-decoded" \
    || fail "csi.vault: objects do not read secret/data/midgard/<name> as base64"
[ "$(grep -c '^kind: SecretProviderClass' <<<"$(render --set secrets.provider=csi)")" -eq 0 ] \
    && pass "csi: without csi.vault no SecretProviderClass is rendered" \
    || fail "csi: renders SecretProviderClasses without csi.vault"
grep -q '^apiVersion: external-secrets.io/v1$' <<<"$(render --set secrets.provider=externalSecrets --set secrets.externalSecrets.storeRef.name=custody)" \
    && pass "externalSecrets: rendered as external-secrets.io/v1" \
    || fail "externalSecrets: not external-secrets.io/v1"

# every_workload_has_its_own_account [VLD-ANB-MIDGARD-0018]
out="$(render --set secrets.acknowledgeEtcdEncryption=true)"
for w in "${workloads[@]}"; do
    grep -A3 '^kind: ServiceAccount' <<<"$out" | grep -q "^  name: $w$" \
        || fail "$w has no service account of its own"
done
[ "$(grep -c "serviceAccountName: " <<<"$out")" -eq "${#workloads[@]}" ] \
    && [ "$(grep -A8 '^kind: ServiceAccount' <<<"$out" | grep -c '^automountServiceAccountToken: false')" -eq "${#workloads[@]}" ] \
    && pass "every workload runs as its own service account, with no token mounted" \
    || fail "a workload shares an account or mounts a token"

# trust_update_reaches_every_workload [AC-RF-SC-8b]
if grep -q "trust-update" <<<"$out"; then
    fail "a trust update is mounted though none is named"
else
    pass "no trust update is mounted unless one is named"
fi
out="$(render --set secrets.acknowledgeEtcdEncryption=true --set trustUpdateConfigMap=midgard-trust-update)"
[ "$(grep -c 'name: trust-update, mountPath: /etc/midgard/trust-update, readOnly: true' <<<"$out")" -ge "${#workloads[@]}" ] \
    && [ "$(grep -c 'configMap: { name: midgard-trust-update }' <<<"$out")" -eq "${#workloads[@]}" ] \
    && pass "a named trust update reaches every workload" \
    || fail "a named trust update does not reach every workload"

# Every provider: the service reads its passphrase from memory it owns, never the source.
out="$(render --set secrets.provider=csi)"
[ "$(grep -c 'value: /keystore-passphrase/passphrase' <<<"$out")" -eq "${#workloads[@]}" ] \
    && pass "every workload is pointed at /keystore-passphrase/passphrase" \
    || fail "MIDGARD_KEYSTORE_PASSPHRASE_FILE is not set on every workload"

# microsoft_is_off_unless_enabled [RF-IAM-4] [NFR-PRV-1]
out="$(render --set secrets.provider=csi)"
if grep -qi microsoft <<<"$out" || grep -q ipBlock <<<"$out"; then
    fail "microsoft: something renders, or may leave the cluster, by default"
else
    pass "microsoft: off by default, and nothing may leave the cluster"
fi
on=(--set secrets.provider=csi --set microsoft.enabled=true)
out="$(render "${on[@]}" --set microsoft.origin=https://midgard.example.org)"
if [ "$(grep -c 'cidr: 0.0.0.0/0' <<<"$out")" = 1 ] &&
    grep -q '"--microsoft-via","microsoft-egress:7750","--microsoft-origin","https://midgard.example.org"' <<<"$out" &&
    [ "$(grep -c -- '--microsoft-via' <<<"$out")" = 1 ] &&
    [ "$(grep -c 'server microsoft ipv4@login.microsoftonline.com:443 ssl verify required' <<<"$out")" = 1 ]; then
    pass "microsoft: enabled, the gateway asks the broker, and the broker alone may leave the cluster"
else
    fail "microsoft: enabled, it does not render the broker, its one way out and the gateway's options"
fi
for origin in "" http://midgard.example.org https://midgard.example.org/console; do
    out="$(render "${on[@]}" --set "microsoft.origin=$origin")"
    if grep -q "microsoft.origin must be the https:// address" <<<"$out"; then
        pass "microsoft: refuses the origin '$origin'"
    else
        fail "microsoft: rendered with the origin '$origin'"
    fi
done

if [ "$failures" -gt 0 ]; then
    echo "$failures failure(s)"
    exit 1
fi
echo "render-providers: all checks pass"
