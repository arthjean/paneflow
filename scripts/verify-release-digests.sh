#!/usr/bin/env bash
set -euo pipefail

if (($# != 2)); then
  echo "usage: $0 <release-id> <asset-dir or sha256sum file>" >&2
  echo "  compares the digest GitHub computed for every asset of the release with the SHA-256 of the local file," >&2
  echo "  and the uploaded asset names with the local ones. Reads GITHUB_REPOSITORY" >&2
  exit 2
fi
release_id="$1"
expected_from="$2"
: "${GITHUB_REPOSITORY:?GITHUB_REPOSITORY is required}"
[[ "$release_id" =~ ^[0-9]+$ ]] || { echo "::error::release id '$release_id' is not numeric"; exit 2; }
[ -e "$expected_from" ] || { echo "::error::$expected_from does not exist"; exit 2; }

sha256_of() {
  if command -v sha256sum >/dev/null; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}

expected_digests() {
  if [ -f "$expected_from" ]; then
    awk '{ digest = $1; sub(/^[0-9a-f]+ [ *]/, ""); print digest "\t" $0 }' "$expected_from"
    return
  fi
  local file
  while IFS= read -r -d '' file; do
    printf '%s\t%s\n' "$(sha256_of "$file")" "$(basename "$file")"
  done < <(find "$expected_from" -maxdepth 1 -type f -print0 | sort -z)
}

remote="$(gh api --paginate "repos/$GITHUB_REPOSITORY/releases/$release_id/assets?per_page=100" --jq '.[] | "\(.name)\t\(.digest // "")"')"
declare -A remote_digest=()
while IFS=$'\t' read -r name digest; do
  [ -n "$name" ] || continue
  remote_digest["$name"]="$digest"
done <<<"$remote"

status=0
local_count=0
declare -A seen=()
while IFS=$'\t' read -r digest name; do
  [ -n "$name" ] || continue
  local_count=$((local_count + 1))
  seen["$name"]=1
  expected="sha256:$digest"
  if [ -z "${remote_digest[$name]+set}" ]; then
    echo "::error::Digest check failed for $name: the asset is missing from release $release_id"
    status=1
  elif [ -z "${remote_digest[$name]}" ]; then
    echo "::error::Digest check failed for $name: GitHub reports no digest for the uploaded asset"
    status=1
  elif [ "${remote_digest[$name]}" != "$expected" ]; then
    echo "::error::Digest check failed for $name: uploaded ${remote_digest[$name]}, built $expected"
    status=1
  fi
done < <(expected_digests)

for name in "${!remote_digest[@]}"; do
  if [ -z "${seen[$name]+set}" ]; then
    echo "::error::Digest check failed for $name: release $release_id carries an asset this run did not build"
    status=1
  fi
done

if ((local_count == 0)); then
  echo "::error::$expected_from holds no asset to compare"
  exit 1
fi
if ((status == 0)); then
  echo "every one of the $local_count uploaded assets matches the SHA-256 of the file this run built"
else
  echo "::error::The draft release $release_id stays in place for inspection; nothing was published."
fi
exit "$status"
