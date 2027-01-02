#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 1 ]; then
  echo "usage: resolve-draft-release.sh <tag>" >&2
  echo "  writes the release_id and prerelease flag of the draft release of <tag>, and the sha <tag> points to, to" >&2
  echo "  \$GITHUB_OUTPUT; fails when the release is missing or already published. Environment: GITHUB_REPOSITORY, and" >&2
  echo "  GH_TOKEN with write access to contents, without which GitHub hides drafts" >&2
  exit 2
fi
TAG="$1"
: "${GITHUB_REPOSITORY:?GITHUB_REPOSITORY is required, as owner/name}"
GITHUB_OUTPUT="${GITHUB_OUTPUT:-/dev/stdout}"

fail() {
  echo "::error::$1"
  exit 1
}

[[ "$TAG" =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-[A-Za-z0-9.]+)?$ ]] || fail "'$TAG' is not a release tag, expected vX.Y.Z[-qualifier]"
releases="$(gh api --paginate "repos/$GITHUB_REPOSITORY/releases?per_page=100" \
  --jq '.[] | [.tag_name, (.draft | tostring), (.prerelease | tostring), (.id | tostring)] | @tsv')" ||
  fail "could not list the releases of $GITHUB_REPOSITORY"
matches="$(awk -F'\t' -v tag="$TAG" '$1 == tag' <<< "${releases//$'\r'/}")"
[ -n "$matches" ] || fail "$TAG has no draft release: the Release workflow has not finished for this tag"
[ "$(wc -l <<< "$matches")" -eq 1 ] || fail "$TAG has several releases; delete the drafts that are not the one to publish"
IFS=$'\t' read -r _ draft prerelease id <<< "$matches"
[ "$draft" = true ] || fail "$TAG is already published"

listing="$(git ls-remote "https://github.com/$GITHUB_REPOSITORY.git" "refs/tags/$TAG" "refs/tags/$TAG^{}")" ||
  fail "could not read the tag $TAG"
sha="$(awk -v tag="refs/tags/$TAG" '$2 == tag { direct = $1 } $2 == tag "^{}" { peeled = $1 } END { print peeled ? peeled : direct }' <<< "$listing")"
[[ "$sha" =~ ^[0-9a-f]{40}$ ]] || fail "$TAG resolves to '$sha', not to a commit"
{
  echo "release_id=$id"
  echo "prerelease=$prerelease"
  echo "sha=$sha"
} | tee -a "$GITHUB_OUTPUT"
