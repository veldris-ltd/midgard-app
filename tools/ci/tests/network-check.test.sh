#!/usr/bin/env bash
# Tests for the check mg-install keeps of the server's own routes, by which the consoles
# show an air gap. [NFR-PRV-1]
#
#   bash tools/ci/tests/network-check.test.sh
#
# The claims under test: any route past private networks reads as open, private, local and
# dead ones as isolated; routes that cannot be read leave no answer; the timer runs a
# helper that stands alone; the gateway is given the answer; uninstalling removes it all.
# Nothing here needs root: ip and systemctl are fakes on PATH.
set -uo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
installer="$here/../../../deploy/installer/mg-install"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
failures=0
pass() { echo "ok    $1"; }
fail() { echo "FAIL  $1"; failures=$((failures + 1)); }
check() { # check NAME COMMAND...
    local name="$1"
    shift
    if "$@"; then pass "$name"; else fail "$name"; fi
}

bin="$work/bin"
mkdir -p "$bin" "$work/etc"
cat >"$bin/ip" <<'FAKE'
#!/usr/bin/env bash
[ -f "$FAKE/routes" ] || exit 1
case " $* " in *" -4 "*) grep -v : "$FAKE/routes" || true ;; *) grep : "$FAKE/routes" || true ;; esac
FAKE
cat >"$bin/systemctl" <<'FAKE'
#!/usr/bin/env bash
echo "systemctl $*" >>"$FAKE/calls"
FAKE
chmod +x "$bin/ip" "$bin/systemctl"
export FAKE="$work" PATH="$bin:$PATH"

eval "$(tr -d '\r' <"$installer" | sed -n \
    -e '/^way_out() {/,/^}/p' -e '/^check_network() {/,/^}/p' \
    -e '/^install_network_check() {/,/^}/p' -e '/^remove_network_check() {/,/^}/p')"
NETWORK_DIR="$work/state"
NETWORK_HELPER="$work/etc/helper"
NETWORK_UNIT="$work/etc/midgard-network-check"

says() { [ "$(printf '%s\n' "$2" | way_out)" = "$1" ]; }
check "a default route is a way out" says open "default via 10.0.0.1 dev eth0 proto static"
check "a typed default route is a way out" says open "unicast default via 10.0.0.1 dev eth0"
check "a route that halves the internet is a way out" says open "0.0.0.0/1 dev tun0"
check "a public network on a card is a way out" says open "157.90.0.0/26 dev eth0 scope link"
check "an IPv6 default route is a way out" says open "default via fe80::1 dev eth0 metric 1024"
check "an IPv6 public network is a way out" says open "2a01:4f8::/64 dev eth0 proto kernel"
check "private, local and dead routes are not" says isolated \
"10.0.0.0/8 dev eth0
172.18.0.0/16 dev br-1 proto kernel
100.64.0.0/10 dev vpn0
192.168.1.0/24 dev eth1
169.254.0.0/16 dev eth0
fe80::/64 dev eth0 proto kernel
fd00::/8 dev eth0
::1 dev lo
local 203.0.113.9 dev lo table local
broadcast 157.90.0.63 dev eth0
multicast ff00::/8 dev eth0
unreachable default dev lo metric 4294967295
default via 192.168.9.1 dev eth3 linkdown"
check "172.32 and 100.128 are public" says open "172.32.0.0/16 dev eth0"
check "no routes at all is isolated" says isolated ""

echo "default via 10.0.0.1 dev eth0" >"$work/routes"
check "installing succeeds" install_network_check
check "the answer says open, and when" grep -qE '^open [0-9]{10}$' "$NETWORK_DIR/state"
check "the timer is enabled and started" grep -qx 'systemctl enable --now midgard-network-check.timer' "$work/calls"
check "the timer repeats each minute" grep -qx 'OnUnitActiveSec=60' "$NETWORK_UNIT.timer"
check "the service runs the helper" grep -qx "ExecStart=$NETWORK_HELPER" "$NETWORK_UNIT.service"

echo "10.0.0.0/8 dev eth0" >"$work/routes"
check "the helper stands alone" bash "$NETWORK_HELPER"
check "the helper sees the route gone" grep -q '^isolated ' "$NETWORK_DIR/state"

rm "$work/routes" "$NETWORK_DIR/state"
if bash "$NETWORK_HELPER" 2>/dev/null; then fail "unreadable routes fail the helper"; else pass "unreadable routes fail the helper"; fi
check "unreadable routes leave no answer" test ! -e "$NETWORK_DIR/state"
check "a server whose routes cannot be read still installs" install_network_check 2>/dev/null

remove_network_check
check "uninstalling removes the units, the helper and the answer" \
    test ! -e "$NETWORK_UNIT.timer" -a ! -e "$NETWORK_UNIT.service" -a ! -e "$NETWORK_HELPER" -a ! -e "$NETWORK_DIR"
check "uninstalling runs the removal" grep -q 'remove_network_check >/dev/null' \
    <(tr -d '\r' <"$installer" | sed -n '/^cmd_uninstall() {/,/^}/p')
site="$(tr -d '\r' <"$installer" | sed -n -e '/^write_site() {/,/^}/p' -e '/^gateway_extra_args() {/,/^}/p')"
check "the gateway is given the answer, read only" \
    grep -qF '$NETWORK_DIR:/etc/midgard/network:ro' <<<"$site"
check "the gateway reads it there" grep -qF -- '--network-file, /etc/midgard/network/state' <<<"$site"

[ "$failures" -eq 0 ] || { echo "$failures failure(s)"; exit 1; }
