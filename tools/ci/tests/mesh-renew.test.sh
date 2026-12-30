#!/usr/bin/env bash
# Tests for deploy/helm/mesh-renew.sh, which renews an enclosure's mesh certificates on
# Kubernetes. [MG-SEC-02] [RC-35]
#
#   bash tools/ci/tests/mesh-renew.test.sh
#
# No cluster: `kubectl` is a stand-in that keeps Secrets in a file and runs what the
# script would run in its pod on local directories, and mg-admin is a stand-in that writes
# recognisable keys. The claims under test: it refuses, having changed nothing, where it
# cannot renew; the gateway is stopped before its volume is opened and started again
# whatever happens; a Secret is updated once, its keys and certificates together; an
# interrupted run can be resumed or undone; and no key or passphrase is printed or put in
# an argument. The rehearsal on a real cluster is in docs/ops/MESH_RENEWAL_KUBERNETES.md.
# Needs python3; skipped without it.
set -uo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
script="$here/../../../deploy/helm/mesh-renew.sh"
command -v python3 >/dev/null || { echo "mesh-renew: skipped (no python3)"; exit 0; }
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
failures=0
pass() { echo "ok    $1"; }
fail() { echo "FAIL  $1"; failures=$((failures + 1)); }
check() { local n="$1"; shift; if "$@"; then pass "$n"; else fail "$n"; fi; }

cat > "$work/kubectl" <<'PY'
#!/usr/bin/env python3
import base64, json, os, re, shutil, subprocess, sys
d = os.environ["FAKE"]; a = sys.argv[1:]
open(d + "/calls", "a").write(" ".join(a).replace("\n", " ") + "\n")
S = json.load(open(d + "/state.json"))
def save(): json.dump(S, open(d + "/state.json", "w"))
def out(s): sys.stdout.write(s)
if a[:1] == ["-n"]: a = a[2:]
t = next((x.split("=", 1)[1] for x in a if x.startswith("go-template=")), "")
sec, verb, kind = S["secrets"], a[0], a[1] if len(a) > 1 else ""
name = a[2] if len(a) > 2 and not a[2].startswith("-") else ""
services = ["http-gateway", "mimir-server"]
if verb == "get" and kind == "statefulset":
    if "eq .name \"identity\"" in t: out(S["source"])
    elif "initContainers" in t: out("seed@sha256:1 IfNotPresent")
    elif "containers" in t: out("gateway@sha256:2 IfNotPresent")
    else: out("statefulset/http-gateway")
elif verb == "get" and kind == "statefulsets":
    for s in services: out(f"{s} 1 {s}-identity\n")
elif verb == "get" and kind == "secrets":
    if "-l" in a: [out(n + "\n") for n in sorted(sec) if n.endswith("-before-renewal")]
    else: [out(n + "\n") for n in sorted(sec) if "mesh.anchor" in sec[n]]
elif verb == "get" and kind == "secret":
    if name not in sec:
        sys.exit(0 if "--ignore-not-found" in a else 1)
    if "-o" in a and a[a.index("-o") + 1] == "name": out("secret/" + name)
    elif "ownerReferences" in t: out(S.get("owner", ""))
    elif t.startswith("{{index"): out(sec[name][re.search(r'"(.+)"', t).group(1)])
    elif '"apiVersion"' in t: out(json.dumps({"metadata": {"name": name + "-before-renewal"}, "data": sec[name]}))
    elif '"data"' in t: out(json.dumps({"data": sec[name]}))
    else: [out(k + "\n") for k in sorted(sec[name])]
elif verb == "get" and kind == "pod":
    if name == "mesh-renew": out("pod/mesh-renew" if S["pod"] else "")
    elif "Ready" in t: out("True" if S["gateway"] or name != "http-gateway-0" else "")
    else: out("0\n")
elif verb == "get" and kind == "pods":
    if "persistentVolumeClaim" in t and S["gateway"]: out("http-gateway-0 ")
elif verb == "scale":
    S["gateway"] = int(a[-1].split("=")[1]); save()
elif verb == "create":
    body = sys.stdin.read()
    if "kind: Pod" in body:
        if "claimName: state-http-gateway-0" in body and S["gateway"]: sys.exit("volume in use")
        S["pod"] = 1; save()
        shutil.rmtree(d + "/pod", ignore_errors=True); os.makedirs(d + "/pod/work")
        os.makedirs(d + "/pod/state-pass")
        open(d + "/pod/state-pass/passphrase", "w").write("PASSPHRASE-http-gateway")
        for n in re.findall(r"mountPath: /src/([\w-]+)", body):
            os.makedirs(f"{d}/pod/src/{n}")
            for k, v in sec[n].items():
                if f"/pass/{n}" in body or k.endswith(".cert"):
                    open(f"{d}/pod/src/{n}/{k}", "wb").write(base64.b64decode(v))
        for n in re.findall(r"mountPath: /pass/([\w-]+)", body):
            os.makedirs(f"{d}/pod/pass/{n}")
            open(f"{d}/pod/pass/{n}/passphrase", "w").write("PASSPHRASE-" + n)
    else:
        b = json.loads(body); sec[b["metadata"]["name"]] = b["data"]; save()
elif verb == "patch":
    b = json.load(sys.stdin)["data"]; sec[name].update(b)
    S["patches"].append([name, sorted(b)]); save()
elif verb == "delete":
    if kind == "pod" and name == "mesh-renew": S["pod"] = 0
    if kind == "secret":
        for n in [n for n in sec if (n.endswith("-before-renewal") if name == "" else n == name)]: del sec[n]
    save()
elif verb == "exec":
    c = a[a.index("--") + 1:]; i = c.index("-c")
    fix = lambda s: re.sub(r"(?<![\w$/}])/(work|src|pass|state-pass)(?=[/ \";]|$)", lambda m: f"{d}/pod/{m[1]}", s)
    sys.exit(subprocess.call(["bash", "-c", fix(c[i + 1])] + [fix(x) for x in c[i + 2:]]))
PY
cat > "$work/mg-admin" <<'A'
#!/usr/bin/env bash
if [ "$1" = --help ]; then [ -e "$FAKE/old-admin" ] || echo "mg-admin mesh show --cert <file>"; exit 0; fi
if [ "$2" = show ]; then echo "left: $(sed -n 's/^left //p' "$4")"; exit 0; fi
while [ "$#" -gt 0 ]; do case "$1" in --service) s="$2" ;; --out) o="$2" ;; --within) w="$2" ;; --identity-passphrase-file) p="$2" ;; esac; shift; done
if [ -n "${w:-}" ]; then echo "'$s' does not need renewing: its certificate is valid for $(sed -n 's/^left \([0-9]*\).*/\1/p' "$o/$s.cert") more days"; exit 0; fi
[ -s "$p" ] || { echo "mg-admin: no passphrase"; exit 1; }
if [ -e "$FAKE/fail-at-$s" ]; then echo "mg-admin: broken on purpose"; exit 1; fi
n="$RANDOM$RANDOM"
printf 'SECRETKEY %s\n' "$n" > "$o/$s.keystore"
printf 'left 90 days\nkey %s\n' "$n" > "$o/$s.cert"
echo "renewed '$s': a new key and a certificate valid for 90 days. Restart the service to present it."
A
chmod +x "$work/kubectl" "$work/mg-admin"

fresh() { # an enclosure with a two-client Secret, its certificates good for LEFT
    export FAKE="$work/cluster"
    rm -rf "$FAKE"; mkdir -p "$FAKE"
    LEFT="${1:-5 days}" python3 - "$FAKE/state.json" <<'PY'
import base64, json, os, sys
e = lambda s: base64.b64encode(s.encode()).decode()
sec = {}
for name, who in {"http-gateway": ["http-gateway"], "mimir-server": ["mimir-server"], "fleet-clients": ["agent", "operator"]}.items():
    sec[name + "-identity"] = {"mesh.anchor": e("anchor"), "mesh.crl": e("crl")}
    sec[name + "-keystore-passphrase"] = {"passphrase": e("PASSPHRASE")}
    for w in who:
        sec[name + "-identity"].update({f"{w}.keystore": e("SECRETKEY old " + w + "\n"), f"{w}.audit.keystore": e("AUDITKEY " + w),
                                        f"{w}.cert": e("left " + os.environ["LEFT"] + "\nkey old " + w + "\n")})
json.dump({"secrets": sec, "gateway": 1, "pod": 0, "source": "secret", "patches": []}, open(sys.argv[1], "w"))
PY
}
run() { KUBECTL="$work/kubectl" MESH_RENEW_WAIT=3 bash "$script" "$@" --mg-admin "$work/mg-admin" >"$FAKE/out" 2>&1; }
state() { python3 -c 'import base64,json,sys; S=json.load(open(sys.argv[1])); sec=S["secrets"]
d=lambda n,k: base64.b64decode(sec[n][k]).decode()
pairs=[(n,k[:-5]) for n in sec for k in sec[n] if k.endswith(".cert")]
match=all(d(n,s+".cert").split("key ")[1]==d(n,s+".keystore").split("SECRETKEY ")[1] for n,s in pairs)
sys.exit(0 if eval(sys.argv[2]) else 1)' "$FAKE/state.json" "$1"; }
says() { grep -qF -- "$1" "$FAKE/out"; }
refuses() { # refuses NAME TEXT COMMAND...
    local name="$1" text="$2"; shift 2
    if run "$@"; then fail "refuses $name"; elif ! says "$text"; then fail "refuses $name, saying \"$text\": $(cat "$FAKE/out")"
    elif ! state 'S["gateway"]==1 and S["pod"]==0 and not S["patches"]'; then fail "refuses $name, having changed nothing"
    else pass "refuses $name, having changed nothing"; fi
}
none_leaked() { ! grep -qE 'SECRETKEY|AUDITKEY|PASSPHRASE|U0VDUkVUS0VZ' "$FAKE/out" "$FAKE/calls"; }

fresh; python3 - "$FAKE/state.json" <<'PY'
import json,sys; S=json.load(open(sys.argv[1])); S["source"]="other"; json.dump(S,open(sys.argv[1],"w"))
PY
refuses "identities from a CSI store" "secrets store" renew
fresh; python3 - "$FAKE/state.json" <<'PY'
import json,sys; S=json.load(open(sys.argv[1])); S["owner"]="ExternalSecret "; json.dump(S,open(sys.argv[1],"w"))
PY
refuses "a Secret an ExternalSecret owns" "ExternalSecret" renew
fresh; python3 - "$FAKE/state.json" <<'PY'
import json,sys; S=json.load(open(sys.argv[1])); del S["secrets"]["fleet-clients-keystore-passphrase"]; json.dump(S,open(sys.argv[1],"w"))
PY
refuses "a missing passphrase" "fleet-clients-keystore-passphrase is missing" renew
fresh; touch "$FAKE/old-admin"
refuses "an mg-admin that would drop the clearance" "--clearance" renew
refuses "to undo what was not done" "nothing to undo" undo
fresh; refuses "a lifetime out of range" "between 1 and 365" renew --days 366

fresh
check "check lists every certificate" run check
check "with how long each has left" grep -qE '^5 days +operator +fleet-clients-identity' "$FAKE/out"
check "and changes nothing" state 'S["gateway"]==1 and S["pod"]==0 and not S["patches"]'

fresh
check "renews" run renew
check "every Secret once, each key with its certificate" state 'sorted(S["patches"])==[["fleet-clients-identity",["agent.cert","agent.keystore","operator.cert","operator.keystore"]],["http-gateway-identity",["http-gateway.cert","http-gateway.keystore"]],["mimir-server-identity",["mimir-server.cert","mimir-server.keystore"]]]'
check "leaving new keys that match their certificates" state 'match and "old" not in d("mimir-server-identity","mimir-server.keystore")'
check "and the audit keystores alone" state 'd("mimir-server-identity","mimir-server.audit.keystore")=="AUDITKEY mimir-server"'
check "the gateway runs again and the helper is gone" state 'S["gateway"]==1 and S["pod"]==0'
check "no key or passphrase was printed or passed as an argument" none_leaked
check "finish deletes the copies" run finish
check "all of them" state 'not [n for n in sec if n.endswith("-before-renewal")]'

fresh; touch "$FAKE/old-admin"
check "renews with an earlier mg-admin, told the clearance" run renew --clearance open

fresh; touch "$FAKE/fail-at-mimir-server"
if run renew; then fail "a renewal that fails half-way fails"; else pass "a renewal that fails half-way fails"; fi
check "it says how to go on or back" says "Run \`renew\` again to go on, or \`undo\` to go back"
check "the gateway is started, the helper removed" state 'S["gateway"]==1 and S["pod"]==0'
check "no key is parted from its certificate" state 'match and len(S["patches"])==2'
if run finish; then fail "finish waits for the rest"; else pass "finish waits for the rest"; fi
cp "$FAKE/state.json" "$FAKE/half.json"
rm "$FAKE/fail-at-mimir-server"
check "running it again goes on" run renew
check "with what was left, only" state 'match and [p[0] for p in S["patches"]][2:]==["mimir-server-identity"]'
cp "$FAKE/half.json" "$FAKE/state.json"
check "or undo goes back" run undo
check "to every identity as it was" state 'match and all("old" in d(n,s+".keystore") for n,s in pairs) and not [n for n in sec if n.endswith("-before-renewal")]'

fresh expired
check "renews what has already expired" run renew
if run undo; then fail "refuses to go back to expired certificates"; else pass "refuses to go back to expired certificates"; fi
python3 - "$FAKE/state.json" <<'PY'
import base64,json,sys; S=json.load(open(sys.argv[1])); S["patches"]=[]
for n,v in S["secrets"].items():
    for k in v:
        if k.endswith(".cert"): v[k]=base64.b64encode(base64.b64decode(v[k]).replace(b"left 90 days",b"left expired")).decode()
json.dump(S,open(sys.argv[1],"w"))
PY
check "starts anew when a renewal nobody finished has expired too" run renew
check "for every Secret" state 'match and len(S["patches"])==3'

[ "$failures" -eq 0 ] && { echo "mesh-renew: all checks passed"; exit 0; }
echo "mesh-renew: $failures check(s) failed"; exit 1
