#!/usr/bin/env bash
# Export the merged pull requests of a period, each with its author and approvers, as
# evidence that every change was approved by someone other than its author.
# [AMN-SOC-011] [VLD-ANB-MIDGARD-0069]
#
#   bash tools/ci/pr-reviews.sh --repo veldris-ltd/midgard-app --since 2026-10-01 --until 2026-12-31
#   bash tools/ci/pr-reviews.sh --repo ... --since ... --base main,dev --out docs/compliance/evidence
#
# The quarterly review export docs/dev/CHANGE_APPROVAL.md describes. It reads, with gh's
# own authentication and read access only, every closed pull request into each base
# branch (default main and dev), keeps those merged between --since and --until
# (inclusive, by the UTC date of the merge), reads each one's reviews, and writes
# OUT/pr-reviews-<date>.json (default docs/compliance/evidence, date today in UTC or
# --date): per pull request its number, title, base, author, merge time, merge commit,
# head commit and every approving review with its reviewer, time and the commit it
# approved; and a summary. A pull request counts as independently approved when someone
# other than its author approved it, and as approved after its last push when such an
# approval names the head commit.
#
# Exit status: 0 when every merged pull request was independently approved; 1 when the
# export was written but at least one was not (it names them; the file is still the
# evidence, exceptions included); 2 on a usage error or a missing tool. Nothing is
# written to GitHub. Needs gh and python3.
set -uo pipefail

repo="" since="" until="" bases="main,dev" out="docs/compliance/evidence" date=""
while [ "$#" -gt 0 ]; do
    case "$1" in
        --repo) repo="${2:-}"; shift 2 ;;
        --since) since="${2:-}"; shift 2 ;;
        --until) until="${2:-}"; shift 2 ;;
        --base) bases="${2:-}"; shift 2 ;;
        --out) out="${2:-}"; shift 2 ;;
        --date) date="${2:-}"; shift 2 ;;
        -h | --help) sed -n '2,23p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "pr-reviews: unknown argument '$1'" >&2; exit 2 ;;
    esac
done

usage() { echo "pr-reviews: $*" >&2; exit 2; }
is_date() { [[ "$1" =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}$ ]]; }
today="$(date -u +%Y-%m-%d)"
[ -n "$until" ] || until="$today"
[ -n "$date" ] || date="$today"
[[ "$repo" =~ ^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$ ]] || usage "--repo owner/name is required"
is_date "$since" || usage "--since YYYY-MM-DD is required"
is_date "$until" || usage "--until must be YYYY-MM-DD"
is_date "$date" || usage "--date must be YYYY-MM-DD"
[[ "$since" < "$until" || "$since" == "$until" ]] || usage "--until ($until) is before --since ($since)"
[[ "$bases" =~ ^[A-Za-z0-9_./-]+(,[A-Za-z0-9_./-]+)*$ ]] || usage "--base takes branch names separated by commas"
[ -n "$out" ] || usage "--out needs a directory"
command -v gh >/dev/null 2>&1 || usage "the gh CLI is needed"
command -v python3 >/dev/null 2>&1 || usage "python3 is needed"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# gh --paginate prints one JSON array per page, back to back; the Python below reads
# them as a stream.
IFS=',' read -r -a base_list <<<"$bases"
for base in "${base_list[@]}"; do
    gh api "repos/$repo/pulls?state=closed&base=$base&per_page=100" --paginate > "$work/pulls-$base.json" ||
        { echo "pr-reviews: could not list the pull requests into $base" >&2; exit 2; }
done

read_merged() {
    python3 -I - "$work" "$since" "$until" "${base_list[@]}" <<'PY'
import json, sys
work, since, until, bases = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4:]
def stream(path):
    text, dec, i, out = open(path, encoding="utf-8").read(), json.JSONDecoder(), 0, []
    while True:
        while i < len(text) and text[i].isspace(): i += 1
        if i >= len(text): return out
        value, i = dec.raw_decode(text, i)
        out.extend(value if isinstance(value, list) else [value])
seen = set()
for base in bases:
    for pr in stream(f"{work}/pulls-{base}.json"):
        merged = pr.get("merged_at")
        if merged and since <= merged[:10] <= until and pr["number"] not in seen:
            seen.add(pr["number"]); print(pr["number"])
PY
}
merged="$(read_merged)" || { echo "pr-reviews: the pull request list did not parse" >&2; exit 2; }
merged="$(tr -d '\r' <<<"$merged")"

for n in $merged; do
    gh api "repos/$repo/pulls/$n/reviews?per_page=100" --paginate > "$work/reviews-$n.json" ||
        { echo "pr-reviews: could not read the reviews of #$n" >&2; exit 2; }
done

mkdir -p "$out" || usage "cannot create $out"
file="$out/pr-reviews-$date.json"
python3 -I - "$work" "$since" "$until" "$repo" "$date" "$file" "${base_list[@]}" <<'PY'
import json, sys
work, since, until, repo, date, file, bases = (*sys.argv[1:7], sys.argv[7:])
def stream(path):
    try: text = open(path, encoding="utf-8").read()
    except FileNotFoundError: return []
    dec, i, out = json.JSONDecoder(), 0, []
    while True:
        while i < len(text) and text[i].isspace(): i += 1
        if i >= len(text): return out
        value, i = dec.raw_decode(text, i)
        out.extend(value if isinstance(value, list) else [value])
prs, seen = [], set()
for base in bases:
    for pr in stream(f"{work}/pulls-{base}.json"):
        merged = pr.get("merged_at")
        if not merged or not (since <= merged[:10] <= until) or pr["number"] in seen:
            continue
        seen.add(pr["number"])
        author = (pr.get("user") or {}).get("login")
        head = (pr.get("head") or {}).get("sha")
        approvals = []
        for r in stream(f"{work}/reviews-{pr['number']}.json"):
            if r.get("state") != "APPROVED":
                continue
            approvals.append({
                "reviewer": (r.get("user") or {}).get("login"),
                "submitted_at": r.get("submitted_at"),
                "commit_id": r.get("commit_id"),
                "on_head_commit": r.get("commit_id") == head,
            })
        independent = [a for a in approvals if a["reviewer"] and a["reviewer"] != author]
        prs.append({
            "number": pr["number"],
            "title": pr.get("title"),
            "base": (pr.get("base") or {}).get("ref", base),
            "author": author,
            "merged_at": merged,
            "merge_commit_sha": pr.get("merge_commit_sha"),
            "head_sha": head,
            "approvals": sorted(approvals, key=lambda a: (a["submitted_at"] or "", a["reviewer"] or "")),
            "independently_approved": bool(independent),
            "independently_approved_on_head_commit": any(a["on_head_commit"] for a in independent),
        })
prs.sort(key=lambda p: p["number"])
missing = [p["number"] for p in prs if not p["independently_approved"]]
doc = {
    "repository": repo,
    "exported_on": date,
    "period": {"since": since, "until": until},
    "bases": bases,
    "pull_requests": prs,
    "summary": {
        "merged": len(prs),
        "independently_approved": len(prs) - len(missing),
        "independently_approved_on_head_commit": sum(p["independently_approved_on_head_commit"] for p in prs),
        "not_independently_approved": missing,
    },
}
with open(file, "w", encoding="utf-8", newline="\n") as f:
    json.dump(doc, f, indent=2, sort_keys=True, ensure_ascii=False)
    f.write("\n")
print(f"pr-reviews: {len(prs)} merged pull request(s) from {since} to {until} into {', '.join(bases)}; "
      f"{len(prs) - len(missing)} approved by someone other than the author")
print(f"pr-reviews: wrote {file}")
if missing:
    print("pr-reviews: not approved by anyone but the author: " + ", ".join(f"#{n}" for n in missing), file=sys.stderr)
    sys.exit(1)
PY
