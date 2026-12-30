#!/usr/bin/env bash
# The break-glass drill on a running compose enclosure: a window opened with mg-admin
# shows, by policy, at the edge the admin console reads; the alert is still there,
# unacknowledged, after the gateway restarts; and a user without the role is refused.
# [RF-AD-2] [RF-CA-11] [AC-AD-8]
#
#   bash deploy/compose/breakglass-drill.sh PROJECT
#
# It creates administrators and users, which seals the enclosure, so it is for a
# throwaway project (smoke.sh runs it last), never one you keep.
set -euo pipefail

[ $# -eq 1 ] || { echo "usage: breakglass-drill.sh PROJECT (a throwaway one)" >&2; exit 2; }
project="$1"
cd "$(dirname "$0")"
export MSYS_NO_PATHCONV=1
compose() { docker compose -p "$project" -f compose.yaml "$@"; }
edge=http://127.0.0.1:7710/api/v1
password="drill-$(od -An -N12 -tx1 /dev/urandom | tr -d ' \n')"

# The administrators' passkeys, on a volume of the drill's own.
keys="$project-drill-keys"
docker volume create "$keys" >/dev/null
said="$(mktemp)"
trap 'rm -f "$said"; docker volume rm -f "$keys" >/dev/null 2>&1 || true' EXIT
docker run --rm --user 0 -v "$keys:/keys" --entrypoint chown midgard/dev:local 10001:10001 /keys

offline() { compose run --rm --no-deps -T -v "$keys:/keys" --entrypoint mg-admin init "$@"; }

# The code for base32 key $1 in 30-second step $2: RFC 6238, HMAC-SHA256, 6 digits, 30 seconds.
totp() {
    local key="$1" hexkey counter mac off
    key+="$(printf '%*s' $(((8 - ${#key} % 8) % 8)) '' | tr ' ' '=')"
    hexkey="$(printf '%s' "$key" | base32 -d | od -An -vtx1 | tr -d ' \n')"
    counter="$(printf '%016x' "$2")"
    mac="$(printf '%b' "$(sed 's/../\\x&/g' <<<"$counter")" |
        openssl dgst -sha256 -mac HMAC -macopt "hexkey:$hexkey" -binary | od -An -vtx1 | tr -d ' \n')"
    off=$((16#${mac:62:2} & 15))
    printf '%06d' $(((16#${mac:$((off * 2)):8} & 0x7fffffff) % 1000000))
}
declare -A key used
learn() { key[$1]="$(sed -n "s/.*Midgard:$1?.*secret=\([A-Z2-7]*\).*/\1/p" <<<"$2")"; }

# mg-admin as administrator $1, on the gateway's own loopback. A code works once, so a
# second command by the same person waits for their next one.
as() {
    local who="$1" network step
    shift
    while step=$(($(date +%s) / 30)) && [ "${used[$who]:-}" = "$step" ]; do sleep 1; done
    used[$who]="$step"
    network="container:$(compose ps -q gateway)"
    docker run --rm --network "$network" --user 10001:10001 -v "$keys:/keys:ro" \
        -v "${project}_core-passphrase:/keystore-passphrase:ro" \
        -e MIDGARD_KEYSTORE_PASSPHRASE_FILE=/keystore-passphrase/passphrase \
        --entrypoint mg-admin midgard/dev:local "$@" \
        --gateway http://127.0.0.1:7710 --admin "$who" --keystore "/keys/$who" --totp "$(totp "${key[$who]}" "$step")"
}

token() {
    curl -fsS "$edge/login" -H 'Content-Type: application/json' \
        -d "{\"username\":\"$1\",\"password\":\"$password\"}" | sed -n 's/.*"token":"\([^"]*\)".*/\1/p'
}
alerts() { curl -fsS "$edge/admin/alerts" -H "Authorization: Bearer $1"; }

echo "--- an enclosure with two administrators, a security officer and an auditor"
compose stop gateway
out="$(offline admin add --state-dir /vol/core-state --admin alice --role IAM-Admin --keystore /keys/alice)"
learn alice "$out"
for user in olivia:operator andre:operator,auditor; do
    offline user add --state-dir /vol/core-state --subject "${user%%:*}" --roles "${user#*:}" \
        --clearance internal --purposes operations <<<"$password" >/dev/null
done
out="$(offline admin add --state-dir /vol/core-state --admin bob --role IAM-Admin --keystore /keys/bob \
    --officer sam --officer-keystore /keys/sam)"
learn sam "$out"
compose up -d --wait gateway

echo "--- alice asks, sam opens the window"
# Not in $(...): a subshell would forget that alice's code is spent.
as alice break-glass request --minutes 30 --justification 'drill: bob is out of reach' >"$said"
cat "$said"
window="$(grep -o 'bg-alice-[0-9]*' "$said" | head -n 1)"
as sam break-glass approve --id "$window" --holder alice

echo "--- the alert is at the edge, for the auditor's role only"
listed="$(alerts "$(token andre)")"
echo "$listed"
grep -q "\"kind\":\"opened\",\"window\":\"$window\",\"holder\":\"alice\"" <<<"$listed"
refused="$(curl -sS -w '\n%{http_code}' "$edge/admin/alerts" -H "Authorization: Bearer $(token olivia)" | tail -n 1)"
[ "$refused" = 403 ] || { echo "a user without the role got $refused, not 403" >&2; exit 1; }

echo "--- the gateway can say what its model server serves"
model="$(curl -fsS "$edge/agent/model" -H "Authorization: Bearer $(token olivia)")"
grep -q '"status":{"engine":' <<<"$model" || { echo "$model" >&2; exit 1; }

echo "--- the gateway restarts: the window is open and the alert unacknowledged"
compose restart gateway
compose up -d --wait gateway
listed="$(alerts "$(token andre)")"
grep -q "\"id\":\"$window\"" <<<"$listed"
grep -q '"state":"open"' <<<"$listed"
grep -q '"id":"alert-1"' <<<"$listed"
! grep -q acknowledgedBy <<<"$listed"

echo "--- it is closed and reviewed, and its alerts acknowledged"
as alice break-glass close --id "$window"
as sam break-glass review --id "$window" --note 'drill complete'
as sam break-glass acknowledge --id alert-1
listed="$(alerts "$(token andre)")"
grep -q '"state":"reviewed"' <<<"$listed"
grep -q '"acknowledgedBy":"sam"' <<<"$listed"
echo "break-glass drill: PASS"
