#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
AUDIT="${1:-$ROOT/native/cef/license-audit.toml}"
MANIFEST="${2:-$ROOT/native/cef/manifest.toml}"

if [ "${1:-}" = "-h" ] || [ "${1:-}" = "--help" ]; then
  cat <<'USAGE'
usage: require-cef-license-audit.sh [<license-audit.toml> [<manifest.toml>]]

Fails unless the CEF license audit written by scripts/cef-license-audit.py
covers the pinned CEF version and its Linux verdict is "compatible". The
runtime release runs it before signing, so a runtime whose CEF distribution
carries a component that is not GPL-compatible is never published.

example:
  scripts/require-cef-license-audit.sh
USAGE
  exit 0
fi

value() {
  sed -n "s/^$1 = \"\(.*\)\"$/\1/p" "$2"
}

[ -f "$AUDIT" ] || { echo "::error::$AUDIT does not exist: run scripts/cef-license-audit.py" >&2; exit 1; }
pinned="$(value cef_version "$MANIFEST")"
audited="$(value cef_version "$AUDIT")"
if [ "$pinned" != "$audited" ]; then
  echo "::error::the license audit covers CEF $audited and the manifest pins $pinned: rerun scripts/cef-license-audit.py" >&2
  exit 1
fi
verdict="$(value verdict "$AUDIT")"
if [ "$verdict" != "compatible" ]; then
  echo "::error::the CEF license audit verdict is $verdict: $(sed -n 's/^linux_incompatible = //p; s/^linux_unclear = //p' "$AUDIT" | tr '\n' ' ')" >&2
  exit 1
fi
echo "CEF $pinned: license audit verdict compatible"
