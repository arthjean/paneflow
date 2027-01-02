#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 0 ]; then
  echo "usage: plan-package-tests.sh" >&2
  echo "  writes version and msi_version to \$GITHUB_OUTPUT. The files of a release carry its version; an unsigned MSI" >&2
  echo "  gets a version above the latest release, which it has to upgrade" >&2
  echo "  environment: SOURCE_RUN_ID (the Release run to test, or empty), GITHUB_REF_TYPE, GITHUB_REF_NAME, GITHUB_REPOSITORY, GH_TOKEN" >&2
  exit 2
fi
: "${GITHUB_REPOSITORY:?GITHUB_REPOSITORY is required, as owner/name}"
SOURCE_RUN_ID="${SOURCE_RUN_ID:-}"
GITHUB_OUTPUT="${GITHUB_OUTPUT:-/dev/stdout}"

fail() {
  echo "::error::$1"
  exit 1
}

version="$(awk -F'"' '/^version = / { print $2; exit }' Cargo.toml)"
[[ "$version" =~ ^([0-9]+)\.([0-9]+)\.([0-9]+) ]] || fail "Cargo.toml has no workspace version, found '$version'"
core="${BASH_REMATCH[0]}"

if [ -n "$SOURCE_RUN_ID" ]; then
  [[ "$SOURCE_RUN_ID" =~ ^[0-9]+$ ]] || fail "source-run-id '$SOURCE_RUN_ID' is not a run id"
  [ "${GITHUB_REF_TYPE:-}" = tag ] && [ "${GITHUB_REF_NAME:-}" = "v$version" ] ||
    fail "the files of a release are tested from its own tag: dispatch on v$version, not on '${GITHUB_REF_NAME:-}'"
  msi_version="$version"
else
  latest="$(gh api "repos/$GITHUB_REPOSITORY/releases/latest" --jq .tag_name)" ||
    fail "could not read the latest release of $GITHUB_REPOSITORY"
  latest="${latest%$'\r'}"
  [[ "$latest" =~ ^v([0-9]+)\.([0-9]+)\.([0-9]+)$ ]] || fail "the latest release '$latest' is not a vX.Y.Z tag"
  msi_version="$core"
  if [ "$(printf '%s\n' "$core" "${latest#v}" | sort -V | tail -n 1)" = "${latest#v}" ]; then
    msi_version="${BASH_REMATCH[1]}.${BASH_REMATCH[2]}.$((BASH_REMATCH[3] + 1))"
  fi
fi
{
  echo "version=$version"
  echo "msi_version=$msi_version"
} >> "$GITHUB_OUTPUT"
