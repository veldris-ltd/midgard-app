#!/usr/bin/env bash
# Renew the mesh certificates of an enclosure installed with the Helm chart. [MG-SEC-02]
# [RC-35] The procedure around it is docs/ops/MESH_RENEWAL_KUBERNETES.md.
#
#   mesh-renew.sh check  [options]   how long every certificate has left; changes nothing
#   mesh-renew.sh renew  [options]   a new key and certificate for every service and client,
#                                    then restart the services; run it again to resume
#   mesh-renew.sh undo   [options]   put the identities from before the renewal back
#   mesh-renew.sh finish [options]   delete the copies `undo` needs, once all is well
#
#   --namespace NS      the enclosure's namespace (default midgard-enclosure)
#   --mg-admin FILE     the release's mg-admin for the node's architecture, already checked
#                       with mg-verify (default: the one on PATH); not needed by finish
#   --days N            how long the new certificates last (default 90, at most 365)
#   --clearance BAND    only for an mg-admin without `mesh show` (v0.1.0-rc.6 and
#                       earlier), which cannot keep a certificate's clearance: the one
#                       every identity was issued with, `open` unless you chose another
#   KUBECTL             the kubectl command (default: kubectl), with cluster-admin rights
#
# How it works. The issuer's key and the ledger that records each renewal are on the
# gateway's volume, which one process at a time may hold. So the gateway stops, and a pod
# of its own image, with no network and its scratch space in memory, mounts that volume and
# the identity Secrets and runs mg-admin. Each renewed key and certificate go back
# together, in one update of their Secret, through a pipe: they are never on a disk,
# in an argument or on the screen. Before the first change, every identity Secret is
# copied in the cluster (<name>-before-renewal). Certificates renewed and not yet renewed
# work together, because a renewal revokes nothing: an interrupted run leaves a working
# enclosure as soon as the gateway is started, which this does on its way out.
#
# Only for secrets.provider kubernetes. With csi or externalSecrets the identities belong
# to your secrets store, and this refuses.
set -euo pipefail
umask 077

NS=midgard-enclosure GATEWAY=http-gateway HELPER=mesh-renew
MG_ADMIN="${MG_ADMIN:-mg-admin}" DAYS=90 CLEARANCE=""
KUBECTL="${KUBECTL:-kubectl}"
LABEL=midgard.veldris.io/mesh-renewal SUFFIX=-before-renewal
WAIT="${MESH_RENEW_WAIT:-300}"

die() { echo "mesh-renew: $*" >&2; exit 1; }
say() { echo "mesh-renew: $*"; }
usage() { sed -n '2,20p' "$0" | sed 's/^# \{0,1\}//' >&2; exit 2; }
# shellcheck disable=SC2086 # KUBECTL may carry options.
k() { $KUBECTL -n "$NS" "$@"; }

[ "$#" -ge 1 ] || usage
command="$1"; shift
case "$command" in check | renew | undo | finish) ;; *) usage ;; esac
while [ "$#" -gt 0 ]; do
    [ "$#" -ge 2 ] || usage
    case "$1" in
        --namespace) NS="$2" ;;
        --mg-admin) MG_ADMIN="$2" ;;
        --days) DAYS="$2" ;;
        --clearance) CLEARANCE="$2" ;;
        *) usage ;;
    esac
    shift 2
done
case "$DAYS" in '' | *[!0-9]*) die "--days must be a whole number" ;; esac
[ "$DAYS" -ge 1 ] && [ "$DAYS" -le 365 ] || die "--days must be between 1 and 365"
case "$CLEARANCE" in "" | open | internal | restricted | confidential) ;;
    *) die "--clearance must be open, internal, restricted or confidential" ;; esac

# --- what is there --------------------------------------------------------------------

exists() { [ -n "$(k get "$1" "$2" --ignore-not-found -o name)" ]; }
# The keys of a Secret, never its values.
keys() { k get secret "$1" -o go-template='{{range $k, $v := .data}}{{$k}}{{"\n"}}{{end}}'; }
certs() { keys "$1" | sed -n 's/\.cert$//p'; }
cert_data() { k get secret "$1" -o go-template="{{index .data \"$2.cert\"}}"; }
renewed() { [ "$(cert_data "$1" "$2")" != "$(cert_data "$1$SUFFIX" "$2")" ]; }

# Every Secret that holds mesh identities, by what is in it: a trust anchor and at least
# one certificate. Workloads and clients alike, whatever the site added.
identities() {
    k get secrets -o go-template='{{range .items}}{{if .data}}{{if index .data "mesh.anchor"}}{{.metadata.name}}{{"\n"}}{{end}}{{end}}{{end}}' \
        | { grep -v -- "$SUFFIX\$" || true; }
}

# The Secret with the passphrase an identity Secret's keystores are wrapped under.
passphrase_secret() { echo "${1%-identity}-keystore-passphrase"; }

# The StatefulSets, running now, that mount a given Secret as a volume.
users_of() {
    k get statefulsets -o go-template='{{range .items}}{{$s := .}}{{range .spec.template.spec.volumes}}{{if .secret}}{{$s.metadata.name}} {{$s.spec.replicas}} {{.secret.secretName}}{{"\n"}}{{end}}{{end}}{{end}}' \
        | awk -v s="$1" '$3 == s && $2 > 0 { print $1 }'
}

preflight() {
    local s owner source
    k get statefulset "$GATEWAY" -o name >/dev/null || die "no $GATEWAY in namespace $NS; nothing changed"
    source="$(k get statefulset "$GATEWAY" -o go-template='{{range .spec.template.spec.volumes}}{{if eq .name "identity"}}{{if .secret}}secret{{else}}other{{end}}{{end}}{{end}}')"
    [ "$source" = secret ] || die "the identities do not come from Kubernetes Secrets here (secrets.provider csi): renew them in your secrets store; nothing changed"
    mapfile -t SECRETS < <(identities)
    [ "${#SECRETS[@]}" -gt 0 ] || die "no mesh identity Secrets in namespace $NS; nothing changed"
    for s in "${SECRETS[@]}"; do
        owner="$(k get secret "$s" -o go-template='{{range .metadata.ownerReferences}}{{.kind}} {{end}}')"
        case "$owner" in *ExternalSecret*) die "$s belongs to an ExternalSecret, which would overwrite a renewal: renew it in your secrets store; nothing changed" ;; esac
        case "$s" in *-identity) ;; *) die "$s holds mesh identities but is not named <name>-identity, so its passphrase cannot be found; nothing changed" ;; esac
        exists secret "$(passphrase_secret "$s")" || die "$(passphrase_secret "$s") is missing; nothing changed"
    done
}

# --- the helper pod -------------------------------------------------------------------

# In the pod, `sh -c` through whichever shell it has.
in_pod() { k exec -i "$HELPER" -c mg-admin -- "${SHELL_IN_POD[@]}" -c "PATH=/work/bin:\$PATH; umask 077; $1" mesh-renew "${@:2}"; }

# helper STATE KEYS NAME...: start the pod over the named Secrets. STATE=state also mounts
# the gateway's volume; KEYS=certs mounts the certificates only, no key and no passphrase.
helper() {
    local state="$1" what="$2" image tools single volumes="" mounts="" s c n=0
    shift 2
    ! exists pod "$HELPER" || die "the pod $HELPER is there: another run is at work, or one was killed. If none is running, delete it ($KUBECTL -n $NS delete pod $HELPER) and run this again"
    image="$(k get statefulset "$GATEWAY" -o go-template='{{range .spec.template.spec.containers}}{{if eq .name "'"$GATEWAY"'"}}{{.image}} {{.imagePullPolicy}}{{end}}{{end}}')"
    tools="$(k get statefulset "$GATEWAY" -o go-template='{{range .spec.template.spec.initContainers}}{{if eq .name "keystore-passphrase"}}{{.image}} {{.imagePullPolicy}}{{end}}{{end}}')"
    [ -n "$image" ] && [ -n "$tools" ] || die "cannot read the gateway's images"
    # A release image has glibc and libgcc but no shell; the chart's seed image has a
    # static BusyBox. A development cluster's single image has a shell of its own.
    if [ "$image" = "$tools" ]; then
        single=1 SHELL_IN_POD=(/bin/sh)
    else
        single="" SHELL_IN_POD=(/work/bin/busybox sh)
    fi
    for s in "$@"; do
        n=$((n + 1))
        volumes+="
    - name: id-$n
      secret:
        secretName: $s
        defaultMode: 288"
        if [ "$what" = certs ]; then
            volumes+="
        items:"
            for c in $(certs "$s"); do volumes+="
          - { key: $c.cert, path: $c.cert }"; done
        else
            volumes+="
    - name: pass-$n
      secret: { secretName: $(passphrase_secret "$s"), defaultMode: 288 }"
            mounts+="
        - { name: pass-$n, mountPath: /pass/$s, readOnly: true }"
        fi
        mounts+="
        - { name: id-$n, mountPath: /src/$s, readOnly: true }"
    done
    if [ "$state" = state ]; then
        volumes+="
    - name: state
      persistentVolumeClaim: { claimName: state-$GATEWAY-0 }
    - name: state-pass
      secret: { secretName: $GATEWAY-keystore-passphrase, defaultMode: 288 }"
        mounts+="
        - { name: state-pass, mountPath: /state-pass, readOnly: true }
        - { name: state, mountPath: /state }"
    fi
    k create -f - >/dev/null <<YAML
apiVersion: v1
kind: Pod
metadata:
  name: $HELPER
  labels: { app.kubernetes.io/name: $HELPER, app.kubernetes.io/part-of: midgard }
spec:
  restartPolicy: Never
  # A pod nobody came back to does not keep the keys mounted.
  activeDeadlineSeconds: 1800
  terminationGracePeriodSeconds: 1
  automountServiceAccountToken: false
  enableServiceLinks: false
  securityContext:
    runAsNonRoot: true
    runAsUser: 10001
    runAsGroup: 10001
    fsGroup: 10001
    seccompProfile: { type: RuntimeDefault }
  initContainers:
    - name: tools
      image: ${tools% *}
      imagePullPolicy: ${tools##* }
      command: ["sh", "-c", "mkdir -p /work/bin && if [ -x /busybox/busybox ]; then cp /busybox/busybox /work/bin/ && /work/bin/busybox --install -s /work/bin; fi"]
      securityContext: &hardened
        allowPrivilegeEscalation: false
        readOnlyRootFilesystem: true
        capabilities: { drop: ["ALL"] }
      resources: &small
        requests: { cpu: 50m, memory: 64Mi }
        limits: { cpu: "1", memory: 256Mi }
      volumeMounts:
        - { name: work, mountPath: /work }
  containers:
    - name: mg-admin
      image: ${image% *}
      imagePullPolicy: ${image##* }
      command: [$([ -n "$single" ] || echo '"/work/bin/busybox", ')"sleep", "1800"]
      securityContext: *hardened
      resources: *small
      volumeMounts:
        - { name: work, mountPath: /work }$mounts
  volumes:
    - name: work
      emptyDir: { medium: Memory, sizeLimit: 128Mi }$volumes
YAML
    HELPER_MADE=1
    k wait --for=condition=Ready "pod/$HELPER" --timeout="${WAIT}s" >/dev/null \
        || die "the helper pod did not start: $KUBECTL -n $NS describe pod $HELPER"
    in_pod 'cat > /work/mg-admin && chmod 0700 /work/mg-admin' < "$ADMIN_FILE"
    in_pod '/work/mg-admin --help >/dev/null 2>&1' </dev/null \
        || die "$ADMIN_FILE does not run in the gateway's image: it must be the release's mg-admin for the node's architecture"
    if in_pod '/work/mg-admin --help 2>&1' </dev/null | grep 'mesh show --cert' >/dev/null; then SHOWS=1; else SHOWS=""; fi
}

helper_gone() {
    k delete pod "$HELPER" --ignore-not-found --wait=true --timeout=120s >/dev/null && HELPER_MADE=""
}

find_admin() {
    ADMIN_FILE="$(command -v "$MG_ADMIN" 2>/dev/null)" && [ -f "$ADMIN_FILE" ] \
        || die "mg-admin is not here: give the release's with --mg-admin FILE; nothing changed"
}

# left SECRET SERVICE: how long its mounted certificate has, "<n> days" or "expired".
left() {
    local out
    if [ -n "$SHOWS" ]; then
        in_pod '/work/mg-admin mesh show --cert "/src/$1/$2.cert"' "$1" "$2" </dev/null | sed -n 's/^left: //p'
        return
    fi
    # An earlier mg-admin says it when asked to renew what does not need it. With no
    # passphrase and no state directory it can do nothing else.
    out="$(in_pod '/work/mg-admin mesh renew --state-dir /nowhere --service "$2" --out "/src/$1" --within 0 2>&1' "$1" "$2" </dev/null 2>/dev/null || true)"
    case "$out" in
        *'is valid for '*' more days'*) sed -n 's/.*is valid for \([0-9]*\) more days.*/\1 days/p' <<<"$out" ;;
        *assphrase*) echo expired ;;
        *) die "cannot read $1/$2.cert: $out" ;;
    esac
}

# --- stopping and starting --------------------------------------------------------------

GATEWAY_STOPPED="" HELPER_MADE=""
leave() {
    local status=$?
    trap - EXIT INT TERM HUP
    set +e
    if [ -n "$HELPER_MADE" ]; then helper_gone; fi
    if [ -n "$GATEWAY_STOPPED" ]; then
        if [ -n "$HELPER_MADE" ]; then
            echo "mesh-renew: the pod $HELPER would not go, so the gateway is left stopped: delete the pod, then run this again" >&2
        else
            say "starting the gateway again"
            k scale statefulset "$GATEWAY" --replicas=1 >/dev/null
        fi
    fi
    if [ "$status" -ne 0 ] && [ "$command" = renew ] && [ -n "$GATEWAY_STOPPED$STARTED" ]; then
        echo "mesh-renew: not finished. Every service still has a key and certificate that belong together. Run \`renew\` again to go on, or \`undo\` to go back." >&2
    fi
    exit "$status"
}
STARTED=""
trap leave EXIT
trap 'exit 130' INT
trap 'exit 143' TERM HUP

stop_gateway() {
    GATEWAY_STOPPED=1
    k scale statefulset "$GATEWAY" --replicas=0 >/dev/null
    local holders
    for _ in $(seq "$WAIT"); do
        # The gateway's lock file means nothing to another pod, so what proves that no
        # process holds the volume is that no pod has it.
        holders="$(k get pods -o go-template='{{range .items}}{{$p := .metadata.name}}{{range .spec.volumes}}{{if .persistentVolumeClaim}}{{if eq .persistentVolumeClaim.claimName "state-'"$GATEWAY"'-0"}}{{$p}} {{end}}{{end}}{{end}}{{end}}')"
        [ -n "$holders" ] || return 0
        sleep 1
    done
    die "the gateway's volume is still held by: $holders"
}

ready() {
    local crashes
    for _ in $(seq "$WAIT"); do
        if [ "$(k get pod "$1-0" --ignore-not-found -o go-template='{{if not .metadata.deletionTimestamp}}{{range .status.conditions}}{{if eq .type "Ready"}}{{.status}}{{end}}{{end}}{{end}}')" = True ]; then
            return 0
        fi
        # A service that keeps stopping will not become ready by waiting.
        crashes="$(k get pod "$1-0" --ignore-not-found -o go-template='{{range .status.containerStatuses}}{{.restartCount}}{{"\n"}}{{end}}' | sort -n | tail -1)"
        [ "${crashes:-0}" -lt 4 ] || die "$1 stops as soon as it starts: $KUBECTL -n $NS logs $1-0"
        sleep 1
    done
    die "$1 did not become ready: $KUBECTL -n $NS logs $1-0"
}

# Restart every service that mounts one of the identities, the gateway first, by
# replacing its pod: the StatefulSet itself, which Helm owns, is not edited.
restart_services() {
    local s w list=()
    for s in "${SECRETS[@]}"; do
        while IFS= read -r w; do
            [ -z "$w" ] || [ "$w" = "$GATEWAY" ] || list+=("$w")
        done < <(users_of "$s")
    done
    [ -n "$GATEWAY_STOPPED" ] || k delete pod "$GATEWAY-0" --ignore-not-found --wait=true >/dev/null
    k scale statefulset "$GATEWAY" --replicas=1 >/dev/null
    GATEWAY_STOPPED=""
    ready "$GATEWAY"; say "restarted $GATEWAY"
    mapfile -t list < <(printf '%s\n' "${list[@]:-}" | sed '/^$/d' | sort -u)
    # Together: each takes half a minute to stop.
    if [ "${#list[@]}" -gt 0 ]; then
        k delete pod "${list[@]/%/-0}" --ignore-not-found --wait=true >/dev/null
        for w in "${list[@]}"; do ready "$w"; say "restarted $w"; done
    fi
    # Anything else that has an identity open is the operator's to restart.
    k get pods -o go-template='{{range .items}}{{$p := .metadata.name}}{{$o := ""}}{{range .metadata.ownerReferences}}{{$o = .kind}}{{end}}{{if eq .status.phase "Running"}}{{if ne $o "StatefulSet"}}{{range .spec.volumes}}{{if .secret}}{{$p}} {{.secret.secretName}}{{"\n"}}{{end}}{{end}}{{end}}{{end}}{{end}}' \
        | while read -r p s; do
        case " ${SECRETS[*]} " in *" $s "*) say "restart $p yourself: it uses $s" ;; esac
    done
}

# --- the commands -----------------------------------------------------------------------

copies() { k get secrets -l "$LABEL=before" -o go-template='{{range .items}}{{.metadata.name}}{{"\n"}}{{end}}'; }

preflight
case "$command" in
check)
    find_admin
    helper nothing certs "${SECRETS[@]}"
    for s in "${SECRETS[@]}"; do
        for c in $(certs "$s"); do
            l="$(left "$s" "$c")"
            [ -n "$l" ] || die "cannot read $s/$c.cert"
            printf '%-12s %-20s %s\n' "$l" "$c" "$s"
        done
    done
    [ -z "$(copies)" ] || say "copies from a renewal are still here: \`finish\` deletes them, \`undo\` puts them back"
    ;;

renew)
    find_admin
    # Copies nobody finished, from a renewal that has itself expired since, would make this
    # look done. An expired copy is of no use to undo, so it makes way for a new one.
    mapfile -t old < <(copies)
    if [ "${#old[@]}" -gt 0 ]; then
        stale=()
        helper nothing certs "${SECRETS[@]}" "${old[@]}"
        for s in "${old[@]}"; do
            for c in $(certs "$s"); do
                now="$(left "${s%"$SUFFIX"}" "$c")" before="$(left "$s" "$c")"
                [ -n "$now" ] && [ -n "$before" ] || die "cannot read the certificates of $c; nothing changed"
                [ "$now" = expired ] && renewed "${s%"$SUFFIX"}" "$c" || continue
                [ "$before" = expired ] || die "the certificate of $c has expired and the one before it has not: run \`undo\`, then \`renew\`; nothing changed"
                stale+=("$s"); break
            done
        done
        helper_gone
        for s in "${stale[@]}"; do k delete secret "$s" >/dev/null; done
        [ "${#stale[@]}" -eq 0 ] || say "an earlier renewal has expired: starting a new one"
    fi
    todo=()
    for s in "${SECRETS[@]}"; do
        if ! exists secret "$s$SUFFIX"; then todo+=("$s"); continue; fi
        for c in $(certs "$s"); do
            if ! renewed "$s" "$c"; then todo+=("$s"); break; fi
        done
    done
    if [ "${#todo[@]}" -eq 0 ]; then
        say "every identity was already renewed. Restarting the services, in case that is what is left."
        say "To renew again, run \`finish\` first."
        STARTED=1
        restart_services
        exit 0
    fi
    # Settle everything that could refuse before the gateway stops: the tool, and the
    # clearances.
    helper nothing certs "${todo[@]}"
    if [ -z "$SHOWS" ] && [ -z "$CLEARANCE" ]; then
        die "this mg-admin would set every certificate's clearance to open without saying so. Give --clearance with the one the identities were issued with (open, unless you chose another), or use a later release's mg-admin; nothing changed"
    fi
    for s in "${todo[@]}"; do
        for c in $(certs "$s"); do
            l="$(left "$s" "$c")"
            [ -n "$l" ] || die "cannot read $s/$c.cert; nothing changed"
            say "$c: $l"
        done
    done
    helper_gone

    # Copy every identity first. Until the last copy is made nothing is renewed, so a copy
    # made by a run that stopped here is still what is in use.
    copied=0
    for s in "${todo[@]}"; do
        exists secret "$s$SUFFIX" && continue
        k get secret "$s" -o go-template='{"apiVersion":"v1","kind":"Secret","type":"Opaque","metadata":{"name":"{{.metadata.name}}'"$SUFFIX"'","labels":{"'"$LABEL"'":"before"}},"data":{ {{$sep := ""}}{{range $k, $v := .data}}{{$sep}}"{{$k}}":"{{$v}}"{{$sep = ","}}{{end}} }}' \
            | k create -f - >/dev/null || die "cannot copy $s; nothing renewed"
        STARTED=1 copied=$((copied + 1))
    done
    STARTED=1
    if [ "$copied" -gt 0 ]; then say "copied $copied identity Secrets, for undo"; else say "going on from an earlier run"; fi

    say "stopping the gateway"
    stop_gateway
    helper state keys "${todo[@]}"
    # shellcheck disable=SC2016 # expanded in the pod
    in_pod 'set -e; mkdir /work/pass /work/id; cat /state-pass/passphrase > /work/state-pass
            for s in "$@"; do
                mkdir "/work/id/$s"
                for f in "/src/$s"/*; do cat "$f" > "/work/id/$s/${f##*/}"; done
                cat "/pass/$s/passphrase" > "/work/pass/$s"
            done' "${todo[@]}" </dev/null
    for s in "${todo[@]}"; do
        args=(--state-dir /state --out "/work/id/$s" --days "$DAYS" --identity-passphrase-file "/work/pass/$s"
              --keystore-passphrase-file /work/state-pass)
        [ -z "$CLEARANCE" ] || args+=(--clearance "$CLEARANCE")
        for c in $(certs "$s"); do
            in_pod '/work/mg-admin mesh renew "$@" 2>&1' "${args[@]}" --service "$c" </dev/null \
                | sed -n '1p' | sed 's/^/mesh-renew: /; s/ *Restart the service.*//'
        done
        # One update carries every key and certificate of the Secret, so nobody can see a
        # key without its certificate. JSON on standard output, straight into kubectl.
        # shellcheck disable=SC2016 # expanded in the pod
        in_pod 'set -e; cd "/work/id/$1"; sep=
                printf "{\"data\":{"
                for f in *.cert; do for g in "$f" "${f%.cert}.keystore"; do
                    printf "%s\"%s\":\"" "$sep" "$g"; base64 "$g" | tr -d "\n"; printf "\""; sep=,
                done; done
                printf "}}"' "$s" </dev/null \
            | k patch secret "$s" --type=merge --patch-file=/dev/stdin >/dev/null || die "cannot update $s"
        for c in $(certs "$s"); do renewed "$s" "$c" || die "$s was not updated"; done
    done
    helper_gone
    restart_services
    say "done: ${#todo[@]} identity Secrets renewed for $DAYS days."
    say "Check that the services work, take a new backup, then run \`finish\`."
    ;;

undo)
    find_admin
    mapfile -t old < <(copies)
    [ "${#old[@]}" -gt 0 ] || die "there is nothing to undo; nothing changed"
    helper nothing certs "${old[@]}"
    for s in "${old[@]}"; do
        for c in $(certs "$s"); do
            l="$(left "$s" "$c")"
            [ -n "$l" ] && [ "$l" != expired ] || die "the old certificate of $c has expired, so going back would stop it; run \`renew\` again instead; nothing changed"
        done
    done
    helper_gone
    STARTED=1
    for s in "${old[@]}"; do
        k get secret "$s" -o go-template='{"data":{ {{$sep := ""}}{{range $k, $v := .data}}{{$sep}}"{{$k}}":"{{$v}}"{{$sep = ","}}{{end}} }}' \
            | k patch secret "${s%"$SUFFIX"}" --type=merge --patch-file=/dev/stdin >/dev/null || die "cannot restore ${s%"$SUFFIX"}; run undo again"
    done
    restart_services
    k delete secret -l "$LABEL=before" >/dev/null
    say "undone: ${#old[@]} identity Secrets are as they were. The ledger keeps the entries of the renewal."
    ;;

finish)
    mapfile -t old < <(copies)
    [ "${#old[@]}" -gt 0 ] || { say "nothing to finish"; exit 0; }
    for s in "${old[@]}"; do
        for c in $(certs "${s%"$SUFFIX"}"); do
            renewed "${s%"$SUFFIX"}" "$c" || die "$c has not been renewed: run \`renew\` again first; nothing deleted"
        done
    done
    for s in "${SECRETS[@]}"; do
        for w in $(users_of "$s"); do
            up="$(k get pod "$w-0" --ignore-not-found -o go-template='{{range .status.conditions}}{{if eq .type "Ready"}}{{.status}}{{end}}{{end}}')"
            [ "$up" = True ] || die "$w is not ready, so the copies stay; nothing deleted"
        done
    done
    k delete secret -l "$LABEL=before" >/dev/null
    say "deleted ${#old[@]} copies. The renewal is final."
    ;;
esac
