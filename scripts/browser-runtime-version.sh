#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 1 ]; then
  echo "usage: browser-runtime-version.sh <browser-runtime-v<semver> tag>" >&2
  echo "  prints RUNTIME_VERSION=<semver> for \$GITHUB_ENV, and fails on a tag that names no runtime version" >&2
  exit 2
fi
tag="$1"
version="${tag#browser-runtime-v}"
if [ "$version" = "$tag" ] || ! [[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
  echo "::error::$tag is not browser-runtime-v<major>.<minor>.<patch>" >&2
  exit 1
fi
echo "RUNTIME_VERSION=$version"
