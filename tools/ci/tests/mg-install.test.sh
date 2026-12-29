#!/usr/bin/env bash
# Tests for the guards in deploy/installer/mg-install: the install folder it fills as
# root and `uninstall --purge` deletes, the Docker apt key it trusts, and the file the
# unattended install reads the first password from. The installer is sourced, not run,
# and its functions are called unprivileged; they only look, and every real folder used
# here is under a temporary one. [RC-33] [NFR-SEC-1] [AC-40.1] [AC-40.2] [AC-40.3]
# [AC-40.4] [AC-40.5] (VLD-ANB-MIDGARD-0048)
#
#   bash tools/ci/tests/mg-install.test.sh
set -uo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../../.." && pwd)"
installer="$repo/deploy/installer/mg-install"
work="$(mktemp -d)"
trap 'chmod -R u+w "$work" 2>/dev/null; rm -rf "$work"' EXIT
failures=0
me="$(id -u)"

# call_in SCRIPT FUNCTION [ARG...]: source an installer in a fresh bash and call one of
# its functions. $0 is not the script, so its main does not run.
call_in() { bash -c '. "$1"; shift; "$@"' mg-install-test "$@"; }
call() { call_in "$installer" "$@"; }

pass() { echo "ok    $1"; }
fail() { echo "FAIL  $1"; failures=$((failures + 1)); }

# refuses NAME COMMAND...: COMMAND fails and says why on stderr.
refuses() {
    local name="$1" err rc
    shift
    err="$("$@" 2>&1 >/dev/null)"; rc=$?
    if [ "$rc" -ne 0 ] && [ -n "$err" ]; then pass "$name: $err"
    else fail "$name: wanted a refusal with a reason, got status $rc and '$err'"; fi
}

# accepts NAME COMMAND...: COMMAND succeeds.
accepts() {
    local name="$1" out rc
    shift
    out="$("$@" 2>&1)"; rc=$?
    if [ "$rc" -eq 0 ]; then pass "$name"
    else fail "$name: wanted success, got status $rc and '$out'"; fi
}

# expect NAME WANT COMMAND...: COMMAND's output, stdout and stderr, is WANT.
expect() {
    local name="$1" want="$2" got
    shift 2
    got="$("$@" 2>&1)"
    if [ "$got" = "$want" ]; then pass "$name"
    else fail "$name: wanted '$want', got '$got'"; fi
}

# --- the script can be sourced, and still runs as before ------------------------------ [AC-40.5]
accepts "the installer parses" bash -n "$installer"
expect "sourcing it runs nothing" "" call true
expect "--help still prints the usage" "mg-install 0.1.0: install and manage the Midgard Suite on one server." \
    bash -c 'bash "$0" --help | head -n 1' "$installer"

# --- install folders that are refused ----------------------------------------------- [AC-40.1]
for dir in / /home /usr /opt /root /tmp /var /etc /opt/ //opt; do
    refuses "validate_install_dir refuses $dir" call validate_install_dir "$dir"
done
refuses "validate_install_dir refuses an empty value" call validate_install_dir ""
refuses "validate_install_dir refuses a relative path" call validate_install_dir relative/dir
refuses "validate_install_dir refuses /opt/../" call validate_install_dir /opt/../
refuses "validate_install_dir refuses /opt/midgard/../.." call validate_install_dir /opt/midgard/../..
refuses "validate_install_dir refuses a name with a newline" call validate_install_dir $'/opt/mid\ngard'
refuses "validate_install_dir refuses the installer's own folder" call validate_install_dir "$repo/deploy/installer"
refuses "validate_install_dir refuses the repository root" call validate_install_dir "$repo"
refuses "validate_install_dir refuses a folder inside the repository" call validate_install_dir "$repo/install"

# --- install folders that are accepted, and their traps ------------------------------ [AC-40.2]
accepts "validate_install_dir accepts /opt/midgard" call validate_install_dir /opt/midgard
mkdir "$work/midgard"
accepts "validate_install_dir accepts a dedicated folder" call validate_install_dir "$work/midgard"
accepts "validate_install_dir accepts it with a trailing slash" call validate_install_dir "$work/midgard/"
ln -s "$work/midgard" "$work/link"
refuses "validate_install_dir refuses a symbolic link to it" call validate_install_dir "$work/link"
refuses "validate_install_dir refuses the link with a trailing slash" call validate_install_dir "$work/link/"
mkdir -p "$work/open/midgard"
chmod 1777 "$work/open"
refuses "validate_install_dir refuses a folder whose parent anyone can write" \
    call validate_install_dir "$work/open/midgard"
touch "$work/a-file"
refuses "validate_install_dir refuses a file" call validate_install_dir "$work/a-file"

# The installed layout: run as /usr/local/bin/mg-install, the repository is DIR/src.
mkdir -p "$work/opt/midgard/src/deploy/installer"
cp "$installer" "$work/opt/midgard/src/deploy/installer/mg-install"
accepts "the installed copy accepts its own install folder" \
    call_in "$work/opt/midgard/src/deploy/installer/mg-install" validate_install_dir "$work/opt/midgard"
refuses "the installed copy refuses its source folder" \
    call_in "$work/opt/midgard/src/deploy/installer/mg-install" validate_install_dir "$work/opt/midgard/src"

# --- what uninstall --purge may delete ------------------------------------------------ [AC-40.2]
refuses "purge_dir_is_safe refuses / " call purge_dir_is_safe /
refuses "purge_dir_is_safe refuses a folder without install.env" call purge_dir_is_safe "$work/midgard"
mkdir "$work/marker-dir" "$work/marker-dir/install.env"
refuses "purge_dir_is_safe refuses install.env that is a folder" call purge_dir_is_safe "$work/marker-dir"
mkdir "$work/marker-link"
ln -s "$work/a-file" "$work/marker-link/install.env"
refuses "purge_dir_is_safe refuses install.env that is a link" call purge_dir_is_safe "$work/marker-link"
refuses "purge_dir_is_safe refuses the symbolic link" call purge_dir_is_safe "$work/link"
touch "$work/midgard/install.env"
accepts "purge_dir_is_safe accepts a folder with install.env" call purge_dir_is_safe "$work/midgard"
if [ "$me" = 0 ]; then
    expect "as root, the owner check runs silently" "" call purge_dir_is_safe "$work/midgard"
else
    expect "unprivileged, the skipped owner check says so" \
        "not running as root, so the check that $work/midgard is owned by root was skipped" \
        call purge_dir_is_safe "$work/midgard"
fi
grep -n 'purge_dir_is_safe "$INSTALL_DIR"\|rm -rf "$INSTALL_DIR"$' "$installer" | cut -d: -f1 >"$work/lines"
if [ "$(wc -l <"$work/lines")" = 2 ] && [ "$(head -n 1 "$work/lines")" -lt "$(tail -n 1 "$work/lines")" ]; then
    pass "cmd_uninstall checks the folder before rm -rf"
else
    fail "cmd_uninstall checks the folder before rm -rf: lines $(tr '\n' ' ' <"$work/lines")"
fi

# --- the unattended password file ----------------------------------------------------- [AC-40.4]
other=0; [ "$me" = 0 ] && other=1
printf 'correct horse battery\n' >"$work/pw"
chmod 0600 "$work/pw"
refuses "require_private_file refuses a missing file" call require_private_file "$work/none" "$me"
refuses "require_private_file refuses no file at all" call require_private_file "" "$me"
ln -s "$work/pw" "$work/pw-link"
refuses "require_private_file refuses a symbolic link" call require_private_file "$work/pw-link" "$me"
refuses "require_private_file refuses a folder" call require_private_file "$work/midgard" "$me"
refuses "require_private_file refuses mode 0600 owned by another uid" call require_private_file "$work/pw" "$other"
accepts "require_private_file accepts mode 0600 owned by the expected uid" call require_private_file "$work/pw" "$me"
chmod 0400 "$work/pw"
accepts "require_private_file accepts mode 0400" call require_private_file "$work/pw" "$me"
chmod 0644 "$work/pw"
refuses "require_private_file refuses mode 0644" call require_private_file "$work/pw" "$me"
chmod 0640 "$work/pw"
refuses "require_private_file refuses mode 0640" call require_private_file "$work/pw" "$me"
if [ "$me" != 0 ]; then
    chmod 0600 "$work/pw"
    refuses "require_private_file expects root by default" call require_private_file "$work/pw"
fi

# --- the Docker apt key ------------------------------------------------------------------ [AC-40.3]
expect "the Docker key fingerprint is pinned once" 1 \
    grep -c '^DOCKER_APT_KEY_FPR=9DC858229FC7DD38854AE2D88D81803C0EBFCD88$' "$installer"
if command -v gpg >/dev/null; then
    export GNUPGHOME="$work/gnupg"
    mkdir -m 0700 "$GNUPGHOME"
    for who in one two; do
        gpg --batch --quiet --pinentry-mode loopback --passphrase '' \
            --quick-generate-key "mg-install test $who <$who@test.invalid>" ed25519 sign never 2>/dev/null
    done
    fpr_one="$(gpg --with-colons --fingerprint one@test.invalid 2>/dev/null | awk -F: '/^fpr:/ {print $10; exit}')"
    gpg --armor --export one@test.invalid >"$work/one.asc" 2>/dev/null
    gpg --armor --export >"$work/both.asc" 2>/dev/null
    gpgconf --kill gpg-agent 2>/dev/null || true
    unset GNUPGHOME
    refuses "a key that is not Docker's is refused" call docker_key_fingerprint_matches "$work/one.asc"
    accepts "the same key is accepted when its own fingerprint is expected" \
        call docker_key_fingerprint_matches "$work/one.asc" "$fpr_one"
    refuses "a file with a second key is refused, even with the first expected" \
        call docker_key_fingerprint_matches "$work/both.asc" "$fpr_one"
    refuses "a file that is not a key is refused" call docker_key_fingerprint_matches "$work/a-file" "$fpr_one"
else
    echo "skip  the Docker key cases: gpg is not installed"
fi

echo
# ---- progress events (MG_EVENTS) and the host checks ---------------------------------
# Each event is one JSON object per line, parsed back here; a title with quotes,
# backslashes and a line break stays one valid string. A step run through run() writes
# its start and its end. [RC-33]
events="$work/events.jsonl"
MG_EVENTS="$events" call event screen "number=2" 'title=SERVER "CHECK" \ one
two' >/dev/null
# LOG and INTERACTIVE_TERM after sourcing: the installer sets both when it loads.
MG_EVENTS="$events" bash -c '. "$1"; LOG="$2"; INTERACTIVE_TERM=0
    run "Writing the site" true; run "Failing on purpose" false' mg-install-test "$installer" "$work/install.log" \
    >/dev/null 2>&1
if command -v python3 >/dev/null 2>&1; then
    if python3 - "$events" <<'PY'
import json, sys
lines = open(sys.argv[1], encoding="utf-8").read().splitlines()
ev = [json.loads(l) for l in lines]
assert ev[0]["event"] == "screen" and ev[0]["number"] == 2, ev[0]
assert ev[0]["title"] == 'SERVER "CHECK" \\ one\ntwo', ev[0]["title"]
names = [(e["event"], e.get("id")) for e in ev[1:]]
assert names == [("step-start", "writing-the-site"), ("step-done", "writing-the-site"),
                 ("step-start", "failing-on-purpose"), ("step-failed", "failing-on-purpose")], names
assert ev[-1]["status"] == 1 and isinstance(ev[2]["seconds"], int)
PY
    then pass "progress events are one valid JSON object per line, for screens and for each step's start, end and failure"
    else fail "progress events: $(cat "$events")"; fi
    if python3 -I "$repo/deploy/installer/test_hostcheck.py" >"$work/hostcheck.out" 2>&1; then
        pass "the host checks pass their own tests ($(grep -o 'Ran [0-9]* tests' "$work/hostcheck.out"))"
    else
        fail "the host checks' tests: $(tail -n 20 "$work/hostcheck.out")"
    fi
    # The browser wizard and the terminal UI: their engine, server and screens. [RC-33]
    if python3 -I "$repo/deploy/installer/test_wizard.py" >"$work/wizard.out" 2>&1; then
        pass "the wizard and the terminal UI pass their own tests ($(grep -o 'Ran [0-9]* tests' "$work/wizard.out"))"
    else
        fail "the wizard's tests: $(tail -n 30 "$work/wizard.out")"
    fi
    # Hardening: every module's plan, apply and undo, and the SSH and firewall net, on a
    # fake server in a folder. Nothing on this machine is changed. [RC-33] [NFR-SEC-1]
    if python3 -I "$repo/deploy/installer/test_harden.py" >"$work/harden.out" 2>&1; then
        pass "the hardening modules pass their own tests ($(grep -o 'Ran [0-9]* tests' "$work/harden.out"))"
    else
        fail "the hardening tests: $(tail -n 30 "$work/harden.out")"
    fi
    # Publishing over HTTPS: the domain check, the nginx site, apply and unpublish, the
    # firewall and the owner's certificate, on a fake server in a folder. [RC-33] [NFR-SEC-1]
    if python3 -I "$repo/deploy/installer/test_publish.py" >"$work/publish.out" 2>&1; then
        pass "publishing passes its own tests ($(grep -o 'Ran [0-9]* tests' "$work/publish.out"))"
    else
        fail "the publishing tests: $(tail -n 30 "$work/publish.out")"
    fi
    # The answers reach publish.py as its options, and only those given.
    got="$(bash -c '. "$1"; declare -A ANSWER=([PUBLISH_DOMAIN]=midgard.example.org [PUBLISH_CERTIFICATE]=own
             [PUBLISH_CERT_FILE]="/root/a b.crt" [PUBLISH_KEY_FILE]=/root/m.key); publish_args_from_answers
             printf "<%s>" "${PUBLISH_ARGS[@]}"' mg-install-test "$installer" 2>&1)"
    if [ "$got" = "<--domain><midgard.example.org><--certificate><own><--cert-file></root/a b.crt><--key-file></root/m.key>" ]; then
        pass "the PUBLISH_* answers become publish.py's options, each one word"
    else
        fail "publish_args_from_answers: $got"
    fi
    # The gateway trusts the edge network's own address, as Docker reports it, and only
    # an address.
    fakebin="$(mktemp -d)"
    printf '#!/bin/sh\ncase "$1 $2" in "network ls") echo n1 ;; "network inspect") echo "$FAKE_GW " ;; esac\n' >"$fakebin/docker"
    chmod +x "$fakebin/docker"
    if [ "$(PATH="$fakebin:$PATH" FAKE_GW=172.18.0.1 bash -c '. "$1"; edge_proxy_address' t "$installer")" = 172.18.0.1 ] &&
        ! PATH="$fakebin:$PATH" FAKE_GW='172.18.0.1", --dev, "x' bash -c '. "$1"; edge_proxy_address' t "$installer" >/dev/null; then
        pass "the proxy's address is the edge network's gateway, and nothing but an address"
    else
        fail "edge_proxy_address"
    fi
    # The gateway's extra settings: the two-person rule only when chosen, and the proxy
    # only while published. [NFR-AI-1]
    expect "no extra gateway settings by default" "" \
        env MG_PUBLISH_STATE=/nonexistent bash -c '. "$1"; TWO_PERSON=no; gateway_extra_args' t "$installer"
    expect "two people adds --two-person-approvals" ", --two-person-approvals" \
        env MG_PUBLISH_STATE=/nonexistent bash -c '. "$1"; TWO_PERSON=yes; gateway_extra_args' t "$installer"
    # The rules a release brings: named by default, none when the answers say no. [NFR-SEC-2]
    expect "an upgrade adds the access rules its release brings" "unset" \
        bash -c '. "$1"; docker() { echo "${MIDGARD_POLICY_UPDATES:-unset}"; }; COMPONENTS=""; dc up' t "$installer"
    expect "POLICY_UPDATES=no leaves them to the owner" "none" \
        bash -c '. "$1"; docker() { echo "${MIDGARD_POLICY_UPDATES:-unset}"; }; COMPONENTS=""; POLICY_UPDATES=no; dc up' t "$installer"
    # Microsoft sign-in: off unless chosen and published, and then through the broker, on
    # networks only the gateway and it share. [RF-IAM-4] [NFR-PRV-1]
    mspub="$(mktemp)"
    printf '{"domain": "midgard.example.org"}\n' >"$mspub"
    expect "Microsoft sign-in adds nothing until Midgard is on a domain" "" \
        env MG_PUBLISH_STATE=/nonexistent bash -c '. "$1"; MICROSOFT=yes; gateway_extra_args' t "$installer"
    expect "Microsoft sign-in is off on a domain unless asked for" "gateway" \
        env MG_PUBLISH_STATE="$mspub" bash -c '. "$1"; CONSOLE=no; services_of' t "$installer"
    expect "switched on, the gateway asks the broker and gives the domain" \
        ', --microsoft-via, "microsoft-egress:7750", --microsoft-origin, "https://midgard.example.org"' \
        env MG_PUBLISH_STATE="$mspub" bash -c '. "$1"; edge_proxy_address() { return 1; }; MICROSOFT=yes; gateway_extra_args' t "$installer"
    expect "switched on, the broker is one of the services" "gateway microsoft-egress" \
        env MG_PUBLISH_STATE="$mspub" bash -c '. "$1"; CONSOLE=no; MICROSOFT=yes; services_of' t "$installer"
    mssite="$(mktemp -d)"
    for on in no yes; do
        env MG_PUBLISH_STATE="$mspub" bash -c '. "$1"; dc() { :; }; edge_proxy_address() { return 1; }
            SRC="$2" SITE="$3/$4" HERE="$2/deploy/installer" LOG="$3/log" PROFILE=legal COMPONENTS="" CONSOLE=no
            CPUS=4 RAM_MB=8192 MICROSOFT="$4"; write_site' t "$installer" "$repo" "$mssite" "$on" 2>>"$mssite/log"
    done
    if ! grep -qi microsoft "$mssite/no/compose.site.yaml" &&
        grep -q "networks: \[microsoft, microsoft-out\]" "$mssite/yes/compose.site.yaml" &&
        grep -A1 "^  microsoft:" "$mssite/yes/compose.site.yaml" | grep -q "internal: true" &&
        [ "$(grep -c "microsoft-out" "$mssite/yes/compose.site.yaml")" = 2 ] &&
        grep -q "image: $(awk '$4 == "egressBroker.image" { print $1 "@" $2 }' "$repo/deploy/images/externals.lock")" "$mssite/yes/compose.site.yaml"; then
        pass "only the broker is on a network with a way out, and only when switched on"
    else
        fail "the broker's configuration: $(cat "$mssite/log" "$mssite/yes/compose.site.yaml" 2>&1 | tail -n 40)"
    fi
    if cmp -s "$repo/deploy/compose/microsoft-egress.cfg" "$repo/deploy/helm/midgard/files/microsoft-egress.cfg" &&
        cmp -s "$repo/deploy/compose/microsoft-egress.sh" "$repo/deploy/helm/midgard/files/microsoft-egress.sh"; then
        pass "the installer's broker is the chart's"
    else
        fail "deploy/compose/ and deploy/helm/midgard/files/ hold different microsoft-egress files"
    fi
    for p in legal medical military utilities; do
        v="$(bash -c '. "$1"; echo "$PROFILE_TWO_PERSON"' t "$repo/deploy/installer/profiles/$p/profile.env")"
        case "$v" in yes | no) pass "profile $p recommends two-person approvals: $v" ;;
            *) fail "profile $p has no PROFILE_TWO_PERSON (yes or no): '$v'" ;; esac
    done
    pubstate="$(mktemp)"
    printf '{"domain": "midgard.example.org"}\n' >"$pubstate"
    expect "the published domain is read from publish.json" "midgard.example.org" \
        env MG_PUBLISH_STATE="$pubstate" bash -c '. "$1"; published_domain' t "$installer"
    # The install history: chained records, tampering and removal shown. [RC-33] [NFR-AUD-1]
    if python3 -I "$repo/deploy/installer/test_history.py" >"$work/history.out" 2>&1; then
        pass "the install history passes its own tests ($(grep -o 'Ran [0-9]* tests' "$work/history.out"))"
    else
        fail "the history tests: $(tail -n 30 "$work/history.out")"
    fi
    # A run leaves a record with its steps, whether or not MG_EVENTS is set.
    hdir="$(mktemp -d)"
    printf 'PROFILE="legal"\nSOURCE_COMMIT="abc"\n' >"$hdir/install.env"
    bash -c '. "$1"; unset MG_EVENTS; INSTALL_DIR="$2"; STATE_FILE="$2/install.env"; SOURCE_COMMIT=abc
             history_begin install ""; event step-start "id=a" "title=Copying"; event step-done "id=a" "title=Copying" "seconds=1"
             history_end 0' mg-install-test "$installer" "$hdir" >/dev/null 2>&1
    if python3 -I "$repo/deploy/installer/history.py" list --dir "$hdir/history" --json 2>/dev/null |
        python3 -I -c 'import json,sys; v=json.load(sys.stdin); r=v["records"]; sys.exit(not (v["ok"] and len(r)==1 and r[0]["action"]=="install" and r[0]["steps"]==1))' &&
        [ -z "$(ls -A "$hdir/history" | grep '^\.run-')" ]; then
        pass "an installer run leaves one history record with its steps, and no scratch file"
    else
        fail "the history record of a run: $(ls -la "$hdir/history" 2>&1)"
    fi
    # describe: what both faces read, as one JSON document, on this machine as it is.
    if MG_INSTALL_DIR="$work/no-install" bash "$installer" describe >"$work/describe.json" 2>"$work/describe.err" &&
        python3 -I - "$work/describe.json" <<'PY'
import json, sys
d = json.load(open(sys.argv[1]))
for key in ("server", "checks", "profiles", "components", "feed_families", "answer_keys", "install"):
    assert key in d, key
assert {p["id"] for p in d["profiles"]} == {"legal", "medical", "military", "utilities"}, d["profiles"]
assert [c["id"] for c in d["components"]] == ["forge", "mimir", "bifrost", "heimdall"], d["components"]
assert all(c["event"] == "check" and c["level"] in ("ok", "warn", "bad") for c in d["checks"]), d["checks"]
assert d["checks"], "the server check's verdicts"
assert d["install"] is None
assert "OPERATOR_PASSWORD_FILE" in d["answer_keys"]
assert "PUBLISH_DOMAIN" in d["answer_keys"] and "publish" in d
PY
    then pass "describe prints the server, its checks, the profiles, products and feeds as one JSON document"
    else fail "describe: $(head -c 600 "$work/describe.json") $(cat "$work/describe.err")"; fi
else
    echo "skip  the progress-event and host-check cases: python3 is not installed"
fi
expect "without MG_EVENTS, no event is written" "" \
    bash -c '. "$1"; unset MG_EVENTS; cd "$2" && event screen number=1 title=x && ls' mg-install-test "$installer" "$(mktemp -d)"

# --- Midgard's own Linux on a Mac or PC, and the Midgard apps' commands ------------------ [RC-33] [RF-CL-5]
hostfile="$work/hosted"
hosted_with() { printf '%s' "$1" >"$hostfile"; MG_HOST_FILE="$hostfile" call hosted; }
expect "a host file saying wsl is Midgard's own Linux on Windows" wsl hosted_with wsl
expect "a host file saying mac, with a newline, is one on a Mac" mac hosted_with $'mac\n'
if hosted_with 'wsl; id' >/dev/null || hosted_with '' >/dev/null || MG_HOST_FILE="$work/none" call hosted >/dev/null; then
    fail "only the words wsl and mac make a hosted Linux"
else pass "any other word, an empty file and no file are a server like any other"; fi
printf 'wsl' >"$hostfile"; ln -s "$hostfile" "$work/hosted-link"
if MG_HOST_FILE="$work/hosted-link" call hosted >/dev/null; then fail "a symbolic link is not the host file"
else pass "a symbolic link is not the host file"; fi

# A stand-in docker and curl: every service healthy unless FAKE_STATE says otherwise.
fb="$work/fakebin"; mkdir -p "$fb"
cat >"$fb/docker" <<'SH'
#!/bin/sh
case "$*" in
    *"init user add"*) read -r pw; [ "$pw" = "a long password!" ] || { echo "wrong password"; exit 1; }
        echo "otpauth://totp/Midgard:n?secret=JBSWY3DPEHPK3PXP&issuer=Midgard" ;;
    inspect*Health*) echo healthy ;;
    inspect*) echo "${FAKE_STATE:-running}" ;;
esac
SH
printf '#!/bin/sh\nexit 0\n' >"$fb/curl"; chmod +x "$fb/docker" "$fb/curl"
inst="$work/inst/midgard"; mkdir -p "$inst/src/deploy/compose" "$inst/site"
printf 'PROFILE="utilities"\nCOMPONENTS="forge"\nCONSOLE="no"\nOPERATOR="j.smith"\nSTATUS="complete"\nSOURCE_COMMIT="abc"\n' >"$inst/install.env"
# manage CODE: run CODE in the sourced installer on that install, as if root, compose stood in.
manage() { PATH="$fb:$PATH" MG_INSTALL_DIR="$inst" bash -c '. "$1"; need_root() { :; }; dc() { docker compose "$@"; }
    eval "$2"' mg-install-test "$installer" "$1"; }
json_is() { # json_is NAME PYTHON-CONDITION-ON-d  <json
    if python3 -I -c 'import json,sys; d=json.loads(sys.stdin.read()); sys.exit(not eval(sys.argv[1]))' "$2" 2>"$work/json.err"; then pass "$1"
    else fail "$1: $(tail -n 2 "$work/json.err")"; fi
}
if command -v python3 >/dev/null 2>&1; then
    manage 'main status --json' 2>/dev/null | json_is "status --json: healthy, with each service" \
        'd["healthy"] and d["gateway"] and [s["name"] for s in d["services"]]==["gateway","forge-worker"]'
    FAKE_STATE=exited manage 'main status --json' 2>/dev/null | json_is "status --json: a stopped service is not healthy" \
        'not d["healthy"] and d["services"][0]["state"]=="exited"'
    printf 'a long password!\n' >"$work/pw"; chmod 600 "$work/pw"
    printf 'NEW_USER=a.new\nROLE=approver\nNEW_USER_PASSWORD_FILE=%s\n' "$work/pw" >"$work/add"
    # The password file must be root's; these tests run as anyone, so they pass their own uid.
    as_me='eval "$(declare -f require_private_file | sed "s/uid=\"\${2:-0}\"/uid=$(id -u)/")"; '
    manage "$as_me main --with '$work/add' add-user --json" 2>"$work/add.err" | json_is "add-user --json: enrolled from a file, with the authenticator key" \
        'd["enrolled"] and d["subject"]=="a.new" and d["roles"]=="approver" and d["authenticator_uri"].startswith("otpauth://")'
    if grep -q 'JBSWY3DP\|JBSW Y3DP\|a long password' "$work/add.err"; then fail "add-user --json repeats a secret on stderr"
    else pass "add-user --json gives the key in its answer only, and the password nowhere"; fi
    printf 'NEW_USER=Not Valid\nNEW_USER_PASSWORD_FILE=%s\n' "$work/pw" >"$work/bad"
    out="$(manage "$as_me main --with '$work/bad' add-user --json" 2>&1)" && fail "a bad NEW_USER is refused" || {
        case "$out" in *"NEW_USER must be"*) pass "a bad NEW_USER is refused, not asked for again" ;; *) fail "a bad NEW_USER: $out" ;; esac; }
    printf 'ADMIN_1="a"\nADMIN_2="b"\n' >>"$inst/install.env"
    manage "main --with '$work/add' add-user --json" 2>/dev/null | json_is "add-user --json: a sealed enclosure says so" \
        'd=={"enrolled":False,"reason":"sealed","admins":["a","b"]}'
    MG_HOST_FILE="$hostfile" MG_INSTALL_DIR="$work/no-install" bash "$installer" describe 2>/dev/null |
        json_is "describe names Midgard's own Linux" 'd["hosted"]=="wsl"'
    MG_HOST_FILE="$work/none" MG_INSTALL_DIR="$work/no-install" bash "$installer" describe 2>/dev/null |
        json_is "describe: any other server is not hosted" 'd["hosted"] is None'
fi
said() { call "$@" >&2; }  # die speaks on stdout
refuses "--with answers only the management commands" said main --with "$work/add" install
printf 'PROFILE=legal\n' >"$work/mixed"
refuses "--with refuses an install's keys" said main --with "$work/mixed" uninstall
printf 'PURGE=DELETE\n' >"$work/mixed2"
refuses "an install's answers file cannot carry PURGE" said read_answers "$work/mixed2"
# The wizard reads the logs and the full report through --release when run from one.
for c in "logs --no-follow gateway" "check --report"; do
    # shellcheck disable=SC2086
    expect "--release passes on: $c" "$c" bash -c '. "$1"; check_release() { :; }; d="$(mktemp -d)"
        eval "$(declare -f main | sed "1s/main/main0/")"; main() { echo "$*"; }; main0 --release "$d" "${@:2}"' \
        mg-install-test "$installer" $c
done

# --- an install found: upgrade or repair, and the backup check ------------------------- [RC-33]
up() { bash -c '. "$1"; RELEASE_DIR=/r; RELEASE_VERSION="$2"; STATUS="$3"; INSTALLED_SOURCE="$4"; upgrading' \
    mg-install-test "$installer" "$@"; }
accepts "an install from another release is upgraded" up 0.1.0-rc.5 complete release-0.1.0-rc.4
refuses "the same release is repaired, not upgraded" bash -c '. "$1"; RELEASE_DIR=/r; RELEASE_VERSION=0.1.0-rc.5; STATUS=complete; INSTALLED_SOURCE=release-0.1.0-rc.5; upgrading || { echo repair >&2; exit 1; }' mg-install-test "$installer"
refuses "an install that never finished is not upgraded but resumed" bash -c '. "$1"; RELEASE_DIR=/r; RELEASE_VERSION=0.1.0-rc.5; STATUS=in-progress; INSTALLED_SOURCE=release-0.1.0-rc.4; upgrading || { echo resume >&2; exit 1; }' mg-install-test "$installer"

bk="$work/backup"
mkdir -p "$bk/vol"
echo data > "$bk/vol/f"
tar -C "$bk/vol" -czf "$bk/midgard_core-state.tar.gz" . && rm -rf "$bk/vol"
(cd "$bk" && sha256sum ./*.tar.gz > SHA256SUMS)
accepts "a whole backup passes its check" call backup_verify "$bk"
cp "$bk/midgard_core-state.tar.gz" "$work/keep.tgz"
printf 'x' >> "$bk/midgard_core-state.tar.gz"
refuses "an archive that changed since SHA256SUMS is refused" bash -c '. "$1"; backup_verify "$2" >&2' mg-install-test "$installer" "$bk"
head -c 40 "$work/keep.tgz" > "$bk/midgard_core-state.tar.gz"
(cd "$bk" && sha256sum ./*.tar.gz > SHA256SUMS)
refuses "an archive that does not read back whole is refused, even with its sum" bash -c '. "$1"; backup_verify "$2" >&2' mg-install-test "$installer" "$bk"
rm -f "$bk/SHA256SUMS"
refuses "a folder with no SHA256SUMS is not a backup" bash -c '. "$1"; backup_verify "$2" >&2' mg-install-test "$installer" "$bk"

# --- installing a signed release: get.sh, then mg-install --release ------------------- [RC-33]
# A release folder as get.sh leaves it, with a stand-in mg-verify whose verdict the case
# sets (MGV_OK=1 accepts). Nothing is downloaded: there is no release URL.
rel="$work/release"
mkdir -p "$rel"
arch="$(call release_arch 2>/dev/null || echo x86_64)"
printf '#!/bin/sh\n[ "${MGV_OK:-0}" = 1 ] || { echo "mg-verify: refused $1" >&2; exit 1; }\n' > "$rel/mg-verify-linux-$arch"
chmod 0755 "$rel/mg-verify-linux-$arch"
echo "ML-DSA-87 test 00" > "$rel/release-trust.pub"
for f in http-gateway-linux-$arch http-gateway-linux-$arch.sig http-gateway-linux-$arch.att \
         http-gateway-linux-$arch.sbom.cdx.json; do echo x > "$rel/$f"; done
in_release() { bash -c '. "$1"; RELEASE_DIR="$2"; RELEASE_URL=""; shift 2; "$@"' mg-install-test "$installer" "$rel" "$@"; }

refuses "a release artefact mg-verify refuses is not used" in_release release_verify "http-gateway-linux-$arch"
accepts "a release artefact mg-verify accepts is" env MGV_OK=1 bash -c \
    '. "$1"; RELEASE_DIR="$2"; RELEASE_URL=""; release_verify "http-gateway-linux-$3"' mg-install-test "$installer" "$rel" "$arch"
refuses "a file not in the folder, with no release URL, is not fetched" in_release release_fetch mimir-server-linux-$arch
refuses "a folder get.sh did not fill is refused" \
    bash -c '. "$1"; RELEASE_DIR="$2"; RELEASE_VERSION=1.0.0; check_release >&2' mg-install-test "$installer" "$work"
refuses "a release with no version is refused" \
    bash -c '. "$1"; RELEASE_DIR="$2"; RELEASE_VERSION=""; check_release >&2' mg-install-test "$installer" "$rel"
accepts "a folder get.sh filled, with its version, is accepted" \
    bash -c '. "$1"; RELEASE_DIR="$2"; RELEASE_VERSION=0.1.0-rc.5; check_release' mg-install-test "$installer" "$rel"

# A console bundle with anything outside dist/ is not unpacked, even once it verifies.
mkdir -p "$work/bundle/dist" "$work/src/deploy/installer"
echo '<script>abc</script>' > "$work/bundle/dist/index.html"
echo x > "$work/bundle/extra"
tar -cf "$rel/midgard-console-midgard.ui.tar" -C "$work/bundle" dist extra
for s in sig att sbom.cdx.json; do echo x > "$rel/midgard-console-midgard.ui.tar.$s"; done
refuses "a console bundle with more than dist/ is refused" env MGV_OK=1 bash -c \
    '. "$1"; RELEASE_DIR="$2"; RELEASE_URL=""; INSTALL_DIR="$3"; SRC="$3/src"; build_release_console' \
    mg-install-test "$installer" "$rel" "$work"

# The gateway is connected to the installed products, and to no other. [RF-H-4] [RF-MI-4]
expect "the gateway is connected to Heimdall, Mimir and Bifrost when they are installed" \
    ', --heimdall-addr, "heimdall-feed:7730", --mimir-addr, "mimir-server:7720", --bifrost-addr, "bifrost-fleet:7740"' \
    env MG_PUBLISH_STATE=/nonexistent bash -c '. "$1"; COMPONENTS="forge heimdall mimir bifrost"; gateway_extra_args' t "$installer"
expect "and to none of them when they are not" "" \
    env MG_PUBLISH_STATE=/nonexistent bash -c '. "$1"; COMPONENTS="forge"; gateway_extra_args' t "$installer"

# The other apps' consoles: only those of installed products, each verified, in a folder
# of its own, and listed for the switcher. [RC-37]
expect "every installed product is served beside Midgard" "heimdall forge mimir bifrost" \
    bash -c '. "$1"; COMPONENTS="forge mimir bifrost heimdall"; web_apps' t "$installer"
expect "an app is served only when its product is installed" "mimir" \
    env MG_WEB_APPS="heimdall mimir" bash -c '. "$1"; COMPONENTS="mimir"; web_apps' t "$installer"
if command -v python3 >/dev/null 2>&1; then
    site="$work/site"
    mkdir -p "$site/src/deploy/installer" "$site/a/dist" "$site/b/dist"
    cp "$repo"/deploy/installer/console* "$site/src/deploy/installer/"
    echo '<script>abc</script>' > "$site/a/dist/index.html"
    echo '<script>abd</script>' > "$site/b/dist/index.html"
    tar -cf "$rel/midgard-console-midgard.ui.tar" -C "$site/a" dist
    tar -cf "$rel/midgard-console-mimir-web.ui.tar" -C "$site/b" dist
    for s in sig att sbom.cdx.json; do echo x > "$rel/midgard-console-mimir-web.ui.tar.$s"; done
    expect "a release's site holds each app and lists them, every page's script admitted" \
        '{ "apps": ["midgard", "mimir"] } 2 yes' \
        env MGV_OK=1 MG_WEB_APPS="heimdall mimir" bash -c '. "$1"; RELEASE_DIR="$2"; RELEASE_URL=""; INSTALL_DIR="$3"; SRC="$3/src"
            COMPONENTS="mimir"; docker() { :; }; build_release_console >/dev/null 2>&1 || exit 1
            d="$3/console-release"; echo "$(cat "$d/dist/apps.json") $(grep "^add_header Content" "$d/console.security-headers.conf" | grep -o "sha256-" | wc -l | tr -d " ") $([ -s "$d/dist/mimir/index.html" ] && echo yes)"' \
        mg-install-test "$installer" "$rel" "$site"
fi

# The console's headers without Node: console-csp.py hashes what console.Dockerfile's
# node step hashes, and refuses what it refuses.
csp="$repo/deploy/installer/console-csp.py"
if command -v python3 >/dev/null 2>&1; then
    printf '<script>abc</script><script type="module" src="/a.js"></script>' > "$work/index.html"
    printf 'script-src __INLINE_SCRIPTS__; connect-src __GATEWAY_ORIGIN__' > "$work/headers.conf"
    # sha256("abc"), base64: the inline script's hash; the script with src= is not hashed.
    expect "the console's inline script is admitted by its hash, and the gateway by origin" \
        "script-src 'sha256-ungWv48Bz+pBQUDeXa4iI7ADYaOWF3qctBD/YfIAFa0='; connect-src http://127.0.0.1:7710" \
        bash -c 'python3 -I "$@" 2>/dev/null' csp "$csp" "$work/index.html" "$work/headers.conf" http://127.0.0.1:7710/api/v1
    refuses "a plaintext gateway off loopback is refused" \
        python3 -I "$csp" "$work/index.html" "$work/headers.conf" http://gateway.example/api/v1
    accepts "an HTTPS gateway is accepted" \
        python3 -I "$csp" "$work/index.html" "$work/headers.conf" https://gateway.example/api/v1
else
    echo "skip  the console-header cases: python3 is not installed"
fi
expect "the release console serves from the image console.Dockerfile pins" \
    "$(grep '^ARG RUNTIME=' "$repo/deploy/installer/console.Dockerfile")" \
    grep '^ARG RUNTIME=' "$repo/deploy/installer/console.release.Dockerfile"
# A floating tag hid that the pinned digest was an old nginx. The official image starts as
# root and writes outside /tmp unless the Dockerfile says otherwise.
for dockerfile in console.Dockerfile console.release.Dockerfile; do
    runtime_stage="$(tr -d '\r' < "$repo/deploy/installer/$dockerfile" | sed -n '/^FROM \${RUNTIME}/,$p')"
    accepts "$dockerfile pins nginx by its exact version and digest" \
        bash -c 'tr -d "\r" < "$0" | grep -Eq "^ARG RUNTIME=nginx:[0-9]+\.[0-9]+\.[0-9]+-alpine-slim@sha256:[0-9a-f]{64}$"' "$repo/deploy/installer/$dockerfile"
    accepts "$dockerfile runs nginx as its own user" grep -qx 'USER 101:101' <<<"$runtime_stage"
    accepts "$dockerfile installs the main configuration" \
        grep -Eq '^COPY .*console\.main\.nginx\.conf /etc/nginx/nginx\.conf$' <<<"$runtime_stage"
done

# get.sh: every placeholder in the template is one release.sh fills.
expect "release.sh fills every placeholder get.sh.in holds" \
    "$(grep -o '@[A-Z0-9_]*@' "$repo/deploy/installer/get.sh.in" | sort -u)" \
    bash -c 'grep -o "s|@[A-Z0-9_]*@|" "$0" | tr -d "s|" | sort -u' "$repo/tools/ci/release.sh"

echo
if [ "$failures" -ne 0 ]; then
    echo "$failures test(s) failed."
    exit 1
fi
echo "All mg-install guard tests passed."
