#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -lt 3 ]; then
  echo "usage: require-green-run.sh <workflow file> <full commit sha> <event>[:<branch or tag>]..." >&2
  echo "  fails unless the newest run of the workflow on the commit, among the runs started by one of the events, is a" >&2
  echo "  success; writes its run_id to \$GITHUB_OUTPUT. Environment: GITHUB_REPOSITORY, GH_TOKEN" >&2
  exit 2
fi
WORKFLOW="$1"
SHA="$2"
shift 2
: "${GITHUB_REPOSITORY:?GITHUB_REPOSITORY is required, as owner/name}"
GITHUB_OUTPUT="${GITHUB_OUTPUT:-/dev/stdout}"
[[ "$SHA" =~ ^[0-9a-f]{40}$ ]] || { echo "::error::'$SHA' is not a full commit SHA"; exit 2; }

if ! runs="$(gh api --paginate "repos/$GITHUB_REPOSITORY/actions/workflows/$WORKFLOW/runs?head_sha=$SHA&per_page=100" \
  --jq '.workflow_runs[] | [.created_at, (.id | tostring), .event, .head_branch, .status, .conclusion // "none", .html_url] | @tsv' 2>&1)"; then
  echo "::error::could not read the runs of $WORKFLOW on $SHA: $runs"
  exit 1
fi

while IFS=$'\t' read -r _ id event branch state conclusion url; do
  [ -n "$id" ] || continue
  for wanted in "$@"; do
    [ "$wanted" = "$event" ] || [ "$wanted" = "$event:$branch" ] || continue
    if [ "$state" != completed ]; then
      echo "::error::$WORKFLOW is still $state on $SHA: $url. Publish once it is green"
      exit 1
    fi
    if [ "$conclusion" != success ]; then
      echo "::error::$WORKFLOW ended in $conclusion on $SHA: $url"
      exit 1
    fi
    echo "$WORKFLOW is green on $SHA: $url"
    echo "run_id=$id" >> "$GITHUB_OUTPUT"
    exit 0
  done
done < <(printf '%s\n' "${runs//$'\r'/}" | LC_ALL=C sort -r)

echo "::error::$WORKFLOW has no run on $SHA started by: $*"
exit 1
