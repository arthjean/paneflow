#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 2 ]; then
  echo "usage: release-preflight.sh <tag> <full commit sha>" >&2
  echo "  fails unless <tag> is v followed by the Cargo.toml version at <commit sha>" >&2
  echo "  environment: GITHUB_REPOSITORY, GH_TOKEN" >&2
  exit 2
fi
TAG="$1"
SHA="$2"
: "${GITHUB_REPOSITORY:?GITHUB_REPOSITORY is required, as owner/name}"

SEMVER_RE='^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z]+([.-][0-9A-Za-z]+)*)?$'

fail() {
  echo "::error::$1"
  exit 1
}

[[ "$SHA" =~ ^[0-9a-f]{40}$ ]] || fail "'$SHA' is not a full commit SHA"
[[ "$TAG" == v* ]] && [[ "${TAG#v}" =~ $SEMVER_RE ]] || fail "tag '$TAG' is not v followed by a semver version"

manifest="$(gh api "repos/$GITHUB_REPOSITORY/contents/Cargo.toml?ref=$SHA" --jq .content | base64 -d)" ||
  fail "could not read Cargo.toml at $SHA"
version="$(awk '
  { sub(/\r$/, "") }
  /^\[/ { in_package = ($0 == "[workspace.package]"); next }
  in_package && /^version[[:space:]]*=/ { sub(/^version[[:space:]]*=[[:space:]]*"/, ""); sub(/".*$/, ""); print; exit }
' <<< "$manifest")"
[ -n "$version" ] || fail "Cargo.toml at $SHA has no [workspace.package] version"
[ "${TAG#v}" = "$version" ] ||
  fail "tag '$TAG' does not match Cargo.toml version $version at $SHA; tag v$version, or bump Cargo.toml first"
echo "tag $TAG matches Cargo.toml version $version"
