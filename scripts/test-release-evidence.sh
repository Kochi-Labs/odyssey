#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
dir=$(mktemp -d)
trap 'rm -rf -- "$dir"' EXIT
printf 'test manifest\n' >"$dir/list"
sha=$(sha256sum <"$dir/list" | cut -d' ' -f1)
sed -nE 's/^"([A-H][0-9]{2})",.*/\1/p' docs/stable-1.0.csv >"$dir/ids"
[[ $(wc -l <"$dir/ids") == 26 ]]
while read -r id; do cp "$dir/list" "$dir/$id.report"; done <"$dir/ids"
jq -Rn --arg rev "$(git rev-parse HEAD)" --arg sha "$sha" '
  "2020-01-01T00:00:00Z" as $time |
  [inputs | {id:., status:"Pass", owner:"fixture", reviewer:"other", utc:$time,
      report_sha256:$sha, manifest:$sha, revision:$rev,
      approvals:(["qa","engineering","packaging","release"] |
        map({key:., value:{reviewer:., decision:"Approve", utc:$time}}) | from_entries)}]
' <"$dir/ids" >"$dir/all"
check() { scripts/check-release-evidence.sh "$1" "$dir/list" "$dir"; }
reject() {
    jq "$1" "$dir/promote" >"$dir/index.json"
    if check promote >"$dir/log" 2>&1; then echo "Accepted $1" >&2; exit 1; fi
}
cp "$dir/all" "$dir/index.json"
check follow-up
jq 'map(select(.id < "F"))' "$dir/all" >"$dir/index.json"
check pilot
jq 'map(select(.id < "H"))' "$dir/all" >"$dir/promote"
cp "$dir/promote" "$dir/index.json"
check promote
reject '.[1:]'
reject '. + [.[0]]'
reject '.[0].status = "Blocked"'
reject '.[-1].approvals.qa.reviewer = "release"'
reject '.[-1].approvals.qa.decision = "Hold"'
reject '.[-1].revision = ("0" * 40)'
reject '.[-1].manifest = ("0" * 64)'
reject '.[0].utc = "2020-02-31T00:00:00Z"'
printf 'changed\n' >>"$dir/C01.report"
reject '.'
grep -q "Changed C01.report" "$dir/log"
