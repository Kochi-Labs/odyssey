#!/usr/bin/env bash
# Check the private evidence index. This does not authenticate reviewers,
# interpret test output, sign a release or grant publication authority.
set -euo pipefail
export LC_ALL=C
if [[ $# != 3 ]]; then
    echo "Usage: $0 pilot|promote|follow-up SHA256SUMS EVIDENCE_DIR" >&2
    exit 2
fi
case $1 in
    pilot) phases=A-E ;;
    promote) phases=A-G ;;
    follow-up) phases=A-H ;;
    *) exit 2 ;;
esac
regular() { [[ -f $1 && ! -L $1 && -s $1 ]]; }
regular "$2" && [[ -d $3 && ! -L $3 ]] || exit 2
manifest=$(sha256sum <"$2" | cut -d' ' -f1)
revision=$(git -C "$(dirname "$0")/.." rev-parse HEAD)
tracker=$(dirname "$0")/../docs/stable-1.0.csv
ids=$(sed -nE "s/^\"([$phases][0-9]{2})\",.*/\1/p" "$tracker")
[[ $ids == A01* ]] || exit 2
cd "$3"
regular index.json || { echo 'Missing index.json' >&2; exit 1; }
snapshot=$(mktemp)
trap 'rm -f -- "$snapshot"' EXIT
cp index.json "$snapshot"
# Use an array of decisions so a repeated ID cannot hide a failure.
jq -se --arg ids "$ids" --arg rev "$revision" --arg manifest "$manifest" --arg stage "$1" '
    def name: type == "string" and test("[^[:space:]]");
    def date: fromdateiso8601 as $t | $t <= now and ($t | todateiso8601) == .;
    def digest: type == "string" and test("^[0-9a-f]{64}$");
    length == 1 and (.[0] |
      type == "array" and
      (map(.id) | sort) == ($ids | split("\n") | sort) and
      all(.[];
        .status == "Pass" and (.owner | name) and (.reviewer | name) and
        .owner != .reviewer and (.utc | date) and (.report_sha256 | digest) and
        (.revision | test("^([0-9a-f]{40}|[0-9a-f]{64})$")) and (.manifest | digest) and
        (if (.id | test("^[GH]")) or ($stage == "pilot" and .id == "E01")
         then .revision == $rev and .manifest == $manifest else true end) and
        (if .id == "G06" then
           (.approvals | keys) == ["engineering","packaging","qa","release"] and
           ([.approvals[].reviewer] | unique | length) == 4 and
           all(.approvals[]; (.reviewer | name) and (.utc | date) and .decision == "Approve")
         else true end)
      ))
' "$snapshot" >/dev/null || { echo "Missing, failed, duplicate or mismatched decisions for $1" >&2; exit 1; }
while read -r id; do
    regular "$id.report" || { echo "Missing $id.report" >&2; exit 1; }
    wanted=$(jq -r --arg id "$id" '.[] | select(.id == $id) | .report_sha256' "$snapshot")
    [[ $(sha256sum <"$id.report" | cut -d' ' -f1) == "$wanted" ]] ||
        { echo "Changed $id.report" >&2; exit 1; }
done <<< "$ids"
cmp "$snapshot" index.json
echo "Evidence inventory consistent for $1. Review contents and authenticate all approvals separately."
