#!/usr/bin/env bash
set -euo pipefail

allow_skipped=false
if [ "${1:-}" = --allow-skipped ]; then
  allow_skipped=true
  shift
fi
if [ "$#" -ne 0 ]; then
  echo "usage: require-jobs-success.sh [--allow-skipped]" >&2
  echo "  fails unless every job of the needs context in JOBS succeeded; --allow-skipped also accepts a job that had nothing to do" >&2
  exit 2
fi

if ! results="$(jq -er 'to_entries[] | [.key, .value.result] | @tsv' <<< "${JOBS:-}")"; then
  echo "::error::JOBS must hold the needs context of the job, as JSON"
  exit 2
fi

status=0
while IFS=$'\t' read -r job result; do
  result="${result%$'\r'}"
  echo "* $job: $result"
  if [ "$result" = skipped ] && [ "$allow_skipped" = true ]; then
    continue
  fi
  if [ "$result" != success ]; then
    echo "::error::$job is $result, so this check is incomplete"
    status=1
  fi
done <<< "$results"
exit "$status"
