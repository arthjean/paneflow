#!/usr/bin/env bash
set -euo pipefail

usage() {
  echo "usage: prune-rust-cache.sh <cache key prefix of the job, ending with '-'> <cache-hit output of Swatinem/rust-cache: true, false or empty>" >&2
  exit 2
}

warn() {
  echo "::warning::$1"
}

[ "$#" -eq 2 ] || usage
prefix="$1"
cache_hit="$2"
if ! [[ "$prefix" =~ ^[A-Za-z0-9._-]+-$ ]]; then
  echo "::error::cache key prefix '$prefix' must end with '-' and hold only letters, digits, '.', '_' and '-'" >&2
  exit 2
fi
case "$cache_hit" in
  true | false | "") ;;
  *) echo "::error::cache-hit is '$cache_hit', expected true, false or empty" >&2; exit 2 ;;
esac
repository="${GITHUB_REPOSITORY:?GITHUB_REPOSITORY must name the repository}"
run_id="${GITHUB_RUN_ID:?GITHUB_RUN_ID must name the workflow run}"

if ! run_started_at="$(gh api "repos/$repository/actions/runs/$run_id" --jq .run_started_at 2>&1)"; then
  warn "could not read when run $run_id started, so no cache entry of $prefix was pruned: ${run_started_at//$'\n'/ }"
  exit 0
fi
run_started_at="${run_started_at:0:19}"

filter='.actions_caches[] | select(.ref == "refs/heads/main" and (.key | startswith("'"$prefix"'"))) | [.created_at[0:19], (.id | tostring), (.size_in_bytes | tostring), .key] | @tsv'
if ! listing="$(gh api --paginate "repos/$repository/actions/caches?ref=refs/heads/main&key=$prefix&per_page=100" --jq "$filter" 2>&1)"; then
  warn "could not list the cache entries of $prefix, so none was pruned: ${listing//$'\n'/ }"
  exit 0
fi
listing="${listing//$'\r'/}"

if [ "$cache_hit" = true ]; then
  echo "rust-cache restored this job's exact key, so the newest entry saved before run $run_id started ($run_started_at) stays"
else
  echo "rust-cache will save a new key for this job, so every entry saved before run $run_id started ($run_started_at) goes"
fi

newest_before_run=""
while IFS=$'\t' read -r created id _; do
  [ -n "$id" ] || continue
  if [[ "$created" < "$run_started_at" ]] && [[ "$created" > "$newest_before_run" ]]; then
    newest_before_run="$created"
  fi
done <<< "$listing"

kept_newest=0
deleted=0
deleted_bytes=0
failed=0
while IFS=$'\t' read -r created id size key; do
  [ -n "$id" ] || continue
  if [[ ! "$created" < "$run_started_at" ]]; then
    echo "keep $key ($((size / 1048576)) MiB): a concurrent run saved it at $created"
    continue
  fi
  if [ "$cache_hit" = true ] && ((kept_newest == 0)) && [ "$created" = "$newest_before_run" ]; then
    kept_newest=1
    echo "keep $key ($((size / 1048576)) MiB): the newest entry, the one this job restored"
    continue
  fi
  if output="$(gh api -X DELETE "repos/$repository/actions/caches/$id" 2>&1)"; then
    deleted=$((deleted + 1))
    deleted_bytes=$((deleted_bytes + size))
    echo "deleted $key ($((size / 1048576)) MiB), saved at $created"
  else
    failed=$((failed + 1))
    warn "could not delete the superseded cache entry $key (id $id): ${output//$'\n'/ }"
  fi
done <<< "$listing"

echo "pruned $deleted superseded entry(ies) of $prefix ($((deleted_bytes / 1048576)) MiB)"
if ((failed > 0)); then
  warn "$failed superseded entry(ies) of $prefix survived; the Actions cache budget job of run_tests names them"
fi
