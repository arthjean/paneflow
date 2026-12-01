#!/usr/bin/env bash
set -euo pipefail

GH="${GH:-gh}"
RUNNER="${CEF_RUNNER:-$(dirname "$0")/cef-runner.sh}"
POLL="${CEF_REAPER_POLL_SECONDS:-60}"
TARGETS=(x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu)

usage() {
  cat <<USAGE
usage: cef-reaper.sh --run-tag <tag> --start-minutes <minutes> --deadline-minutes <minutes>

Watches the "Build CEF for <target>" jobs of the current workflow run and
deletes each target's Scaleway instance (tagged <tag>-<arch>) as soon as its
job has completed, whatever its result. An instance whose job has not started
after --start-minutes, or any instance still there after --deadline-minutes,
is deleted and the run is cancelled, so no build can wait on a runner that is
gone. Exits once both instances are deleted: 0 when every job completed, 1
otherwise. Reads GITHUB_REPOSITORY, GITHUB_RUN_ID and GITHUB_RUN_ATTEMPT, and
the Scaleway credentials scripts/cef-runner.sh needs.

examples:
  scripts/cef-reaper.sh --run-tag run-123-1 --start-minutes 20 --deadline-minutes 345
USAGE
}

RUN_TAG=""
START=""
DEADLINE=""
while (($#)); do
  case "$1" in
    --run-tag) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; RUN_TAG="$2"; shift 2 ;;
    --start-minutes) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; START="$2"; shift 2 ;;
    --deadline-minutes) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; DEADLINE="$2"; shift 2 ;;
    -h | --help) usage; exit 0 ;;
    *) echo "unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done
[[ -n "$RUN_TAG" && "$START" =~ ^[0-9]+$ && "$DEADLINE" =~ ^[0-9]+$ && "$POLL" =~ ^[0-9]+$ ]] || { usage >&2; exit 2; }
: "${GITHUB_REPOSITORY:?}" "${GITHUB_RUN_ID:?}" "${GITHUB_RUN_ATTEMPT:?}"

started="$(date +%s)"
declare -A reaped=()
outcome=0

reap() {
  local target="$1" why="$2" arch="${1%%-*}"
  echo "$target: $why; deleting its instance"
  if "$RUNNER" delete --run-tag "$RUN_TAG-$arch"; then
    reaped[$target]=1
  else
    echo "::warning::cef-reaper: the instance of $target is not deleted yet; trying again"
  fi
}

cancel_run() {
  echo "::error::cef-reaper: $1; cancelling the run"
  outcome=1
  "$GH" api --method POST "repos/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID/cancel" > /dev/null \
    || echo "::warning::cef-reaper: the run could not be cancelled"
}

cancelled=0
while :; do
  elapsed=$((($(date +%s) - started) / 60))
  if jobs="$("$GH" api --paginate "repos/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID/attempts/$GITHUB_RUN_ATTEMPT/jobs" \
    --jq '.jobs[] | [.name, .status, (.conclusion // "")] | @tsv')"; then
    for target in "${TARGETS[@]}"; do
      [[ -z "${reaped[$target]:-}" ]] || continue
      line="$(awk -F'\t' -v name="Build CEF for $target" '$1 == name' <<<"$jobs" | tail -1)"
      status="$(cut -f2 <<<"$line")"
      conclusion="$(cut -f3 <<<"$line")"
      if [[ "$status" == "completed" ]]; then
        [[ "$conclusion" == "success" ]] || outcome=1
        reap "$target" "its build job completed ($conclusion)"
      elif [[ "$status" != "in_progress" && "$elapsed" -ge "$START" ]]; then
        reap "$target" "its build job has not started after $elapsed minutes (${status:-not listed})"
        ((cancelled)) || { cancel_run "the build of $target never reached its runner"; cancelled=1; }
      fi
    done
  else
    echo "::warning::cef-reaper: cannot read the run's jobs; trying again"
  fi
  if [[ "$elapsed" -ge "$DEADLINE" ]]; then
    for target in "${TARGETS[@]}"; do
      [[ -n "${reaped[$target]:-}" ]] || reap "$target" "the run passed its $DEADLINE minute deadline"
    done
    ((cancelled)) || { cancel_run "the builds passed their $DEADLINE minute deadline"; cancelled=1; }
  fi
  if [[ -n "${reaped[${TARGETS[0]}]:-}" && -n "${reaped[${TARGETS[1]}]:-}" ]]; then
    echo "both build instances are deleted"
    exit "$outcome"
  fi
  sleep "$POLL"
done
