#!/usr/bin/env bash
set -euo pipefail

GH="${GH:-gh}"
RUNNER="${CEF_RUNNER:-$(dirname "$0")/cef-runner.sh}"
POLL="${CEF_REAPER_POLL_SECONDS:-60}"

usage() {
  cat <<USAGE
usage: cef-reaper.sh --run-tag <tag> --job <name> --start-minutes <minutes> --deadline-minutes <minutes>

Watches the job named <name> in the current workflow run and deletes the
Scaleway instance tagged <tag> as soon as that job has completed, whatever its
result. When the job has not started after --start-minutes, or is still
running after --deadline-minutes, it deletes the instance and cancels the run,
so no build waits on a runner that is gone and no instance outlives the
deadline. Exits once the instance is deleted: 0 when the job succeeded, 1
otherwise. Reads GITHUB_REPOSITORY, GITHUB_RUN_ID and GITHUB_RUN_ATTEMPT, and
the Scaleway credentials scripts/cef-runner.sh needs.

examples:
  scripts/cef-reaper.sh --run-tag run-123-1 --job "Build CEF for both Linux targets" --start-minutes 20 --deadline-minutes 345
USAGE
}

RUN_TAG=""
JOB=""
START=""
DEADLINE=""
while (($#)); do
  case "$1" in
    --run-tag) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; RUN_TAG="$2"; shift 2 ;;
    --job) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; JOB="$2"; shift 2 ;;
    --start-minutes) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; START="$2"; shift 2 ;;
    --deadline-minutes) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; DEADLINE="$2"; shift 2 ;;
    -h | --help) usage; exit 0 ;;
    *) echo "unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done
[[ -n "$RUN_TAG" && -n "$JOB" && "$START" =~ ^[0-9]+$ && "$DEADLINE" =~ ^[0-9]+$ && "$POLL" =~ ^[0-9]+$ ]] || { usage >&2; exit 2; }
: "${GITHUB_REPOSITORY:?}" "${GITHUB_RUN_ID:?}" "${GITHUB_RUN_ATTEMPT:?}"

started="$(date +%s)"
outcome=0
cancelled=0

reap() {
  echo "$JOB: $1; deleting the build instance"
  if "$RUNNER" delete --run-tag "$RUN_TAG"; then
    echo "the build instance is deleted"
    exit "$outcome"
  fi
  echo "::warning::cef-reaper: the build instance is not deleted yet; trying again"
}

cancel_run() {
  outcome=1
  ((cancelled)) && return 0
  cancelled=1
  echo "::error::cef-reaper: $1; cancelling the run"
  "$GH" api --method POST "repos/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID/cancel" > /dev/null \
    || echo "::warning::cef-reaper: the run could not be cancelled"
}

while :; do
  elapsed=$((($(date +%s) - started) / 60))
  if jobs="$("$GH" api --paginate "repos/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID/attempts/$GITHUB_RUN_ATTEMPT/jobs" \
    --jq '.jobs[] | [.name, .status, (.conclusion // "")] | @tsv')"; then
    line="$(awk -F'\t' -v name="$JOB" '$1 == name' <<<"$jobs" | tail -1)"
    status="$(cut -f2 <<<"$line")"
    conclusion="$(cut -f3 <<<"$line")"
    if [[ "$status" == "completed" ]]; then
      [[ "$conclusion" == "success" ]] || outcome=1
      reap "the job completed (${conclusion:-no conclusion})"
    elif [[ "$status" != "in_progress" && "$elapsed" -ge "$START" ]]; then
      cancel_run "the build never reached its runner"
      reap "the job has not started after $elapsed minutes (${status:-not listed})"
    fi
  else
    echo "::warning::cef-reaper: cannot read the run's jobs; trying again"
  fi
  if [[ "$elapsed" -ge "$DEADLINE" ]]; then
    cancel_run "the build passed its $DEADLINE minute deadline"
    reap "the run passed its $DEADLINE minute deadline"
  fi
  sleep "$POLL"
done
