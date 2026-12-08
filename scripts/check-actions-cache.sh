#!/usr/bin/env bash
set -euo pipefail

HEADROOM_BYTES=$((512 * 1048576))
GIB=1073741824

if [ "$#" -eq 0 ]; then
  echo "usage: check-actions-cache.sh <cache key prefix of a pruned job, ending with '-'>..." >&2
  exit 2
fi
for prefix in "$@"; do
  if ! [[ "$prefix" =~ ^[A-Za-z0-9._-]+-$ ]]; then
    echo "::error::cache key prefix '$prefix' must end with '-' and hold only letters, digits, '.', '_' and '-'" >&2
    exit 2
  fi
done
repository="${GITHUB_REPOSITORY:?GITHUB_REPOSITORY must name the repository}"
run_id="${GITHUB_RUN_ID:?GITHUB_RUN_ID must name the workflow run}"
declared_gib="${ACTIONS_CACHE_LIMIT_GB:-}"
if [ -n "$declared_gib" ] && ! [[ "$declared_gib" =~ ^[1-9][0-9]*$ ]]; then
  echo "::error::ACTIONS_CACHE_LIMIT_GB reads '$declared_gib', not a positive number of GiB" >&2
  exit 2
fi

read_api() {
  local output endpoint="" argument
  for argument in "$@"; do
    case "$argument" in
      repos/*) endpoint="$argument" ;;
    esac
  done
  if ! output="$(gh api "$@" 2>&1)"; then
    echo "::error::could not read the Actions cache of $repository (gh api $endpoint): ${output//$'\n'/ }" >&2
    exit 1
  fi
  printf '%s' "${output//$'\r'/}"
}

limit_source="the Actions settings of the repository"
if [ -z "$declared_gib" ]; then
  limit_gib="$(read_api "repos/$repository/actions/cache/storage-limit" --jq .max_cache_size_gb)"
elif limit_gib="$(gh api "repos/$repository/actions/cache/storage-limit" --jq .max_cache_size_gb 2>&1)"; then
  limit_gib="${limit_gib//$'\r'/}"
  if [ "$limit_gib" != "$declared_gib" ]; then
    echo "::warning::the Actions settings of $repository set a cache limit of $limit_gib GiB, but ACTIONS_CACHE_LIMIT_GB declares $declared_gib: update the declaration in run_tests.yml"
  fi
else
  limit_source="ACTIONS_CACHE_LIMIT_GB, since gh api cannot read the Actions settings of the repository with this token: ${limit_gib//$'\n'/ }"
  limit_gib="$declared_gib"
fi
if ! [[ "$limit_gib" =~ ^[0-9]+$ ]] || ((limit_gib == 0)); then
  echo "::error::the cache storage limit of $repository reads '$limit_gib', not a positive number of GiB" >&2
  exit 1
fi
run_started_at="$(read_api "repos/$repository/actions/runs/$run_id" --jq .run_started_at)"
run_started_at="${run_started_at:0:19}"
listing="$(read_api --paginate "repos/$repository/actions/caches?per_page=100" --jq '.actions_caches[] | [.created_at[0:19], (.id | tostring), (.size_in_bytes | tostring), .ref, .key] | @tsv')"

limit_bytes=$((limit_gib * GIB))
budget_bytes=$((limit_bytes - HEADROOM_BYTES))
mib() {
  echo "$(($1 / 1048576)) MiB"
}

status=0
total=0
entries=0
superseded=0
report="| Owner | Key | Ref | Size | Saved |"$'\n'"|---|---|---|---|---|"$'\n'
declare -A newest_of=()
while IFS=$'\t' read -r created id size ref key; do
  [ -n "$id" ] || continue
  entries=$((entries + 1))
  total=$((total + size))
  owner="none"
  for prefix in "$@"; do
    if [ "$ref" = refs/heads/main ] && [[ "$key" == "$prefix"* ]]; then
      owner="$prefix"
      break
    fi
  done
  report+="| $owner | \`$key\` | $ref | $(mib "$size") | $created |"$'\n'
  if [ "$owner" = none ]; then
    echo "$key ($(mib "$size"), $ref) belongs to no pruned job"
    continue
  fi
  if [ -z "${newest_of[$owner]:-}" ]; then
    newest_of[$owner]="$key"
    echo "$key ($(mib "$size")) is the entry of $owner"
  elif [[ "$created" < "$run_started_at" ]]; then
    echo "::warning::$key ($(mib "$size"), id $id) is a superseded entry of $owner that survived its prune, next to ${newest_of[$owner]}; the next successful run of that job on main deletes it, or delete it now with: gh cache delete $id --repo $repository"
    superseded=$((superseded + 1))
  else
    echo "$key ($(mib "$size")) is an older entry of $owner that a concurrent run saved at $created; the next run of that job prunes it"
  fi
done < <(printf '%s\n' "$listing" | LC_ALL=C sort -r)

echo "the Actions cache holds $entries entry(ies), $(mib "$total") of its ${limit_gib} GiB limit; the budget is $(mib "$budget_bytes"), the limit minus $(mib "$HEADROOM_BYTES") of headroom for one entry to grow between two saves"
echo "the limit comes from $limit_source"
if ((total > budget_bytes)); then
  echo "::error::the Actions cache holds $(mib "$total"), above its budget of $(mib "$budget_bytes"). Past the ${limit_gib} GiB limit GitHub evicts the least recently used entry, which can be the one main just saved. Drop the cache of a job, or raise the cache size eviction limit in the Actions settings of the repository, whose storage past 10 GB is billed"
  status=1
fi

if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  {
    echo "### Actions cache"
    echo
    echo "$(mib "$total") of the ${limit_gib} GiB limit, budget $(mib "$budget_bytes")."
    echo
    printf '%s' "$report"
  } >> "$GITHUB_STEP_SUMMARY"
fi

if ((status == 0)); then
  if ((superseded == 0)); then
    echo "every pruned job holds one entry on main, and the cache stays within its budget"
  else
    echo "the cache stays within its budget, with $superseded superseded entry(ies) left for the next prune"
  fi
fi
exit "$status"
