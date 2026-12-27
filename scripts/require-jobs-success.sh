#!/usr/bin/env bash
set -euo pipefail

if ! results="$(jq -er 'to_entries[] | [.key, .value.result] | @tsv' <<< "${JOBS:-}")"; then
  echo "::error::JOBS must hold the needs context of the job, as JSON"
  exit 2
fi

status=0
while IFS=$'\t' read -r job result; do
  result="${result%$'\r'}"
  echo "* $job: $result"
  if [ "$result" != success ]; then
    echo "::error::$job is $result, so this check is incomplete"
    status=1
  fi
done <<< "$results"
exit "$status"
