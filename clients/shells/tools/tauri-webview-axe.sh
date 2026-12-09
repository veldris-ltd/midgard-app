#!/usr/bin/env bash
# The Windows client's on-device accessibility audit (RT-49 / RC-49). [FR-C-3] [AC-C-11]
#
# Builds the app (its six consoles and its own page, then the debug executable), starts
# it with its WebView2 DevTools port open on loopback, and runs axe-core in that
# webview on every page a user reaches (clients/shells/desktop-tauri/tools/axe-audit.mjs).
# Prints the space-separated list of FAILED affordances on stdout (empty: all pass) for
# record-audit.sh, and writes the report and the device (WebView2's version) to
# shell-audit/desktop-tauri-<release>.{json,device}.
#
# Runs on Windows only: the app's key roots are the TPM and DPAPI. Fails closed
# (non-zero, nothing on stdout) when the app is not built or does not start: an audit is
# never recorded for a UI that did not run.
set -uo pipefail
release="${1:?release}"
cd "$(dirname "$0")/../../.." || exit 2
root="clients/shells/desktop-tauri"
report="shell-audit/desktop-tauri-$release.json"
port=9223

case "$(uname -s)" in
    MINGW* | MSYS* | CYGWIN*) ;;
    *)
        echo "tauri-webview-axe: the Windows client is audited on Windows only — nothing ran (RC-49)" >&2
        exit 1
        ;;
esac
if [ ! -e "$root/src-tauri/tauri.conf.json" ]; then
    echo "tauri-webview-axe: $root has no Tauri project — cannot audit (RC-49)" >&2
    exit 1
fi

{
    bash "$root/build-ui.sh" &&
        bash "$root/cargo.sh" build --locked &&
        (cd tools/ci/shell-audit && npm ci --ignore-scripts --no-audit --no-fund)
} >&2 || {
    echo "tauri-webview-axe: the app did not build — nothing audited (RC-49)" >&2
    exit 1
}
exe="$root/target/debug/midgard.exe"
[ -x "$exe" ] || {
    echo "tauri-webview-axe: $exe is missing — nothing audited (RC-49)" >&2
    exit 1
}

mkdir -p shell-audit
# A debug build with no Windows Hello prompt (runners have none); the DevTools port on
# loopback only, for this run.
MIDGARD_NO_PROMPT=1 \
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS="--remote-debugging-port=$port --remote-debugging-address=127.0.0.1" \
    "$exe" >&2 &
app=$!
trap 'kill "$app" 2>/dev/null || true' EXIT

node "$root/tools/axe-audit.mjs" --port "$port" \
    --axe tools/ci/shell-audit/node_modules/axe-core/axe.min.js --report "$report"
