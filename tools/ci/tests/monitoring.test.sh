#!/usr/bin/env bash
# Every Midgard metric the alert rules name is one a service exports. [AMN-SOC-007]
# [AC-RF-OBS-1a]
#
#   bash tools/ci/tests/monitoring.test.sh
#
# An alert on a metric nobody exports never fires, and nothing says so. This reads the
# metric names out of deploy/monitoring/alert-rules.yaml (metrics from other exporters,
# `up` and `node_*`, are skipped) and requires each to be a literal in the services'
# Rust source.
set -uo pipefail

repo="$(cd "$(dirname "$0")/../../.." && pwd)"
rules="$repo/deploy/monitoring/alert-rules.yaml"
failures=0

names="$(grep -E '^\s*expr:' "$rules" | sed -E 's/by \([^)]*\)//g; s/\{[^}]*\}/{/g' | grep -oE '[a-z_]+(\{|\[|\))' | tr -d '{[)' |
    grep -vE '^(sum|max|min|abs|increase|rate|by|up|node_[a-z_]+)$' | sort -u)"
[ -n "$names" ] || { echo "FAIL  no metric names found in $rules"; exit 1; }

for n in $names; do
    if grep -rqF "\"$n\"" "$repo/services" "$repo/mimir" "$repo/forge" "$repo/heimdall" \
        "$repo/bifrost" --include='*.rs'; then
        echo "ok    $n is exported"
    else
        echo "FAIL  $n is named in an alert rule but no service exports it"
        failures=$((failures + 1))
    fi
done

if grep -q 'receiver: on-call' "$repo/deploy/monitoring/alertmanager.yaml"; then
    echo "ok    pages route to the on-call receiver"
else
    echo "FAIL  alertmanager.yaml does not route pages to on-call"
    failures=$((failures + 1))
fi

[ "$failures" -eq 0 ] || { echo "$failures failure(s)"; exit 1; }
echo "all monitoring checks passed"
