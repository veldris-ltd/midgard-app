#!/usr/bin/env bash
# Apply the repository rules to the GitHub repository. [AC-RF-CA-6d] [AC-RF-CA-6e]
# [VLD-ANB-MIDGARD-0035] [VLD-ANB-MIDGARD-0069] [AC-P1.2]
#
#   bash tools/ci/github-rules.sh --repo veldris-ltd/midgard-app
#   bash tools/ci/github-rules.sh --repo ... --dry-run          print what would be sent, change nothing
#   bash tools/ci/github-rules.sh --repo ... --export DIR       also write DIR/rulesets-<date>.json
#
# The rulesets docs/dev/CI.md ("Repository rules") documents, as code; the GitLab
# equivalent is tools/ci/gitlab-rules.sh. Each is created, or updated in place when a
# ruleset of that name exists, so running it again converges:
#
#   - "signed history" on main and dev: signed commits, no force push, no deletion, and
#     a change only through a pull request with an approving review from a code owner
#     (.github/CODEOWNERS), merged with a merge commit. No one may bypass it: an
#     emergency change goes through the second maintainer (VLD-ANB-MIDGARD-0069);
#   - "ci gates" on main and dev: the CI jobs a change must pass before it merges, the
#     air-gapped acceptance suite among them only with --require-acceptance (AMN-SOC-002);
#   - "release tags are immutable" on v* tags: signed, no deletion, no move, no update. No one
#     may bypass it;
#   - "release tags are created by release managers" on v* tags: only the
#     release-managers team (--team) may create one. It is a ruleset of its own because
#     a bypass actor bypasses every rule in its ruleset, and a release manager must not
#     be able to move or delete a published tag.
#
# A v* tag starts the release pipeline on the signing runners, so who may push one is
# part of the release's trust (VLD-ANB-MIDGARD-0035). The team must exist in the
# repository's organisation; the script looks it up and stops if it does not, rather
# than apply a creation rule nobody may bypass, which would stop every release.
#
# gh does the talking, with its own authentication (GH_TOKEN, or `gh auth login`) as a
# repository administrator; the token is never printed. --dry-run makes only reads (the
# team, the existing rulesets). --export writes the live rulesets, each in full, as one
# JSON array sorted by name with sorted keys and the volatile fields dropped, so a
# reviewer can diff what is enforced against docs/dev/CI.md; it needs jq.
set -uo pipefail

repo="" dry=0 export_dir="" team=release-managers require_acceptance=0
while [ "$#" -gt 0 ]; do
    case "$1" in
        --repo) repo="${2:?--repo needs owner/name}"; shift 2 ;;
        --team) team="${2:?--team needs a team slug}"; shift 2 ;;
        --dry-run) dry=1; shift ;;
        --require-acceptance) require_acceptance=1; shift ;;
        --export) export_dir="${2:?--export needs a directory}"; shift 2 ;;
        -h | --help) sed -n '2,36p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "github-rules: unknown argument '$1'" >&2; exit 2 ;;
    esac
done
[[ "$repo" =~ ^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$ ]] || { echo "github-rules: --repo owner/name is required" >&2; exit 2; }
[[ "$team" =~ ^[a-z0-9_-]+$ ]] || { echo "github-rules: --team must be a team slug" >&2; exit 2; }
command -v gh >/dev/null 2>&1 || { echo "github-rules: the gh CLI is needed" >&2; exit 2; }
org="${repo%%/*}"
failures=0

ok() { echo "github-rules: ok — $*"; }
bad() { echo "github-rules: FAILED — $*" >&2; failures=$((failures + 1)); }

# The team that may create release tags, by id.
team_id="$(gh api "orgs/$org/teams/$team" --jq .id 2>/dev/null)"
if ! [[ "$team_id" =~ ^[0-9]+$ ]]; then
    echo "github-rules: there is no team $org/$team; create it, with the release managers in it, first" >&2
    echo "github-rules: nothing was changed" >&2
    exit 1
fi

# ruleset NAME TARGET REF_PATTERNS RULES BYPASS — one ruleset's payload.
ruleset() {
    printf '{ "name": "%s", "target": "%s", "enforcement": "active",\n' "$1" "$2"
    printf '  "conditions": { "ref_name": { "include": [%s], "exclude": [] } },\n' "$3"
    printf '  "rules": [%s],\n' "$4"
    printf '  "bypass_actors": [%s] }\n' "$5"
}

# apply NAME PAYLOAD — create the ruleset, or update the one of that name.
apply() {
    local name="$1" payload="$2" id method path
    id="$(gh api "repos/$repo/rulesets" --paginate --jq ".[] | select(.name == \"$name\") | .id" 2>/dev/null | head -n 1)"
    if [ -n "$id" ]; then method=PUT path="repos/$repo/rulesets/$id"; else method=POST path="repos/$repo/rulesets"; fi
    if [ "$dry" = 1 ]; then
        echo "$method $path"
        echo "$payload"
        return
    fi
    if gh api -X "$method" "$path" --input - <<<"$payload" >/dev/null; then
        ok "\"$name\" $([ "$method" = PUT ] && echo updated || echo created)"
    else
        bad "could not apply \"$name\" ($method $path)"
    fi
}

# A change reaches main or dev through a pull request: one approval, from a code owner,
# given after the last push and not by whoever pushed it; merged as a merge commit,
# which GitHub signs and the CodeLab mirror's `commits` job can verify.
pull_request='{ "type": "pull_request", "parameters": { "required_approving_review_count": 1,
    "require_code_owner_review": true, "dismiss_stale_reviews_on_push": true,
    "require_last_push_approval": true, "required_review_thread_resolution": false,
    "allowed_merge_methods": ["merge"] } }'
apply "signed history" "$(ruleset "signed history" branch '"refs/heads/main", "refs/heads/dev"' \
    "{ \"type\": \"required_signatures\" }, { \"type\": \"non_fast_forward\" }, { \"type\": \"deletion\" }, $pull_request" '')"
# The CI jobs a change must pass before it merges into main or dev, by their check
# names in .github/workflows/ci.yml, reported by GitHub Actions (app id 15368). The
# air-gapped acceptance suite is added with --require-acceptance, an owner decision
# (docs/compliance/isms/OWNER_DECISIONS.md): it takes the longest of the jobs.
# [AMN-SOC-002]
checks='"scripts, provenance, secrets, manifests", "format and lint", "build and test", "reproducible build", "advisory and licence scan"'
[ "$require_acceptance" = 1 ] && checks="$checks, \"acceptance suite, air-gapped\""
status_checks="$(printf '%s\n' "$checks" | sed 's/", "/"\n"/g' |
    sed 's/.*/{ "context": &, "integration_id": 15368 }/' | paste -sd, -)"
apply "ci gates" "$(ruleset "ci gates" branch '"refs/heads/main", "refs/heads/dev"' \
    "{ \"type\": \"required_status_checks\", \"parameters\": { \"strict_required_status_checks_policy\": false, \"do_not_enforce_on_create\": false, \"required_status_checks\": [$status_checks] } }" '')"
apply "release tags are immutable" "$(ruleset "release tags are immutable" tag '"refs/tags/v*"' \
    '{ "type": "required_signatures" }, { "type": "deletion" }, { "type": "non_fast_forward" }, { "type": "update" }' '')"
apply "release tags are created by release managers" "$(ruleset "release tags are created by release managers" tag '"refs/tags/v*"' \
    '{ "type": "creation" }' "{ \"actor_id\": $team_id, \"actor_type\": \"Team\", \"bypass_mode\": \"always\" }")"

if [ -n "$export_dir" ] && [ "$dry" = 0 ]; then
    if ! command -v jq >/dev/null 2>&1; then
        bad "--export needs jq"
    else
        mkdir -p "$export_dir"
        out="$export_dir/rulesets-$(date -u +%F).json"
        if gh api "repos/$repo/rulesets" --paginate --jq '.[].id' | while read -r id; do
            gh api "repos/$repo/rulesets/$id" || exit 1
        done | jq -S -s 'map(del(.node_id, ._links, .created_at, .updated_at, .current_user_can_bypass)) | sort_by(.name)' > "$out.tmp"; then
            mv "$out.tmp" "$out"
            ok "the live rulesets are in $out"
        else
            rm -f "$out.tmp"
            bad "could not export the rulesets"
        fi
    fi
fi

if [ "$failures" -gt 0 ]; then
    echo "github-rules: $failures step(s) failed"
    exit 1
fi
[ "$dry" = 1 ] && { echo "github-rules: dry run; nothing was changed on $repo"; exit 0; }
echo "github-rules: every ruleset applied to $repo"
