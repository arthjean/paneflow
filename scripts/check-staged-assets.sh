#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 0 ]; then
  echo "usage: check-staged-assets.sh" >&2
  echo "  fails when release-assets/ holds no file" >&2
  exit 2
fi
RUNNER_OS="${RUNNER_OS:-$(uname -s)}"

if [ ! -d release-assets ] || ! find release-assets -maxdepth 1 -type f | grep -q .; then
  echo "::error::No release artifacts were staged for ${RUNNER_OS}."
  exit 1
fi
