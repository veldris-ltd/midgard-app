#!/usr/bin/env bash
# The egress broker reaches only the destinations its values name. [AMN-SOC-012]
# [NFR-SEC-1]
#
#   bash tools/ci/tests/egress-broker-cidrs.test.sh
#
# An upstream with no destination CIDRs does not render; the replaced upstreamPorts key
# does not render; an upstream with CIDRs renders exactly those blocks, and nothing
# renders 0.0.0.0/0 unless a value says so. Needs helm; skipped, with a notice, without.
set -uo pipefail

root="$(cd "$(dirname "$0")/../../.." && pwd)"
HELM="${HELM:-helm}"
failures=0
pass() { echo "ok    $1"; }
fail() { echo "FAIL  $1"; failures=$((failures + 1)); }

if ! command -v "$HELM" >/dev/null 2>&1; then
    echo "skip  helm is not on PATH: the egress broker render checks need it"
    exit 0
fi

render() { "$HELM" template midgard "$root/deploy/helm/midgard" --set image.allowTag=true --set secrets.acknowledgeEtcdEncryption=true --set egressBroker.enabled=true "$@" 2>&1; }

if out="$(render --set 'egressBroker.upstreams[0].port=5432')"; then
    fail "an upstream without cidrs rendered"
elif grep -q 'names no destination cidrs' <<<"$out"; then
    pass "an upstream without cidrs does not render"
else
    fail "an upstream without cidrs failed for another reason: $out"
fi

if out="$(render --set 'egressBroker.upstreamPorts={9000}')"; then
    fail "the replaced upstreamPorts key rendered"
elif grep -q 'replaced by egressBroker.upstreams' <<<"$out"; then
    pass "the replaced upstreamPorts key does not render"
else
    fail "upstreamPorts failed for another reason: $out"
fi

if out="$(render --set 'egressBroker.upstreams[0].port=5432' \
    --set 'egressBroker.upstreams[0].cidrs={10.20.0.0/24,10.30.0.5/32}')"; then
    egress="$(awk '/name: allow-forge-worker-egress/,/^---/' <<<"$out")"
    if grep -q 'cidr: 10.20.0.0/24' <<<"$egress" && grep -q 'cidr: 10.30.0.5/32' <<<"$egress" &&
        ! grep -q '0.0.0.0/0' <<<"$egress"; then
        pass "an upstream renders exactly its cidrs, and no open destination"
    else
        fail "the forge-worker egress policy: $egress"
    fi
else
    fail "an upstream with cidrs did not render: $out"
fi

if out="$(render)"; then
    if grep -q '0.0.0.0/0' <<<"$(awk '/name: allow-forge-worker-egress/,/^---/' <<<"$out")"; then
        fail "a broker with no upstreams renders an open destination"
    else
        pass "a broker with no upstreams reaches nothing outside the cluster"
    fi
else
    fail "a broker with no upstreams did not render: $out"
fi

[ "$failures" -eq 0 ] || { echo "$failures failure(s)"; exit 1; }
echo "egress broker cidr tests: all passed"
