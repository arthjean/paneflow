#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -eq 0 ]; then
  echo "usage: require-secrets.sh <environment variable>..." >&2
  echo "  fails, and names them, when any of the variables is unset or empty" >&2
  exit 2
fi

missing=()
for name in "$@"; do
  [ -n "${!name:-}" ] || missing+=("$name")
done
if [ "${#missing[@]}" -ne 0 ]; then
  echo "::error::a release is always signed, and these secrets are missing: ${missing[*]}"
  exit 1
fi
echo "every one of the $# signing secrets is present"
