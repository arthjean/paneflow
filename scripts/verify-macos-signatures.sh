#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'USAGE'
usage: verify-macos-signatures.sh [--team-id <id>] <bundle.app>

Fails unless every Mach-O file inside <bundle.app> carries a valid code
signature and the bundle as a whole passes `codesign --verify --deep --strict`.
A Mach-O is found by its magic number, not its name, so a helper, a dylib or a
framework binary under any name is checked. With --team-id, every signature
must also chain to Apple and name that team in its leaf certificate.

example:
  scripts/verify-macos-signatures.sh --team-id 228F9H5P95 dist/paneflow-browser-host.app
USAGE
}

TEAM_ID=""
BUNDLE=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    --team-id)
      TEAM_ID="${2:-}"
      [ -n "$TEAM_ID" ] || { echo "verify-macos-signatures: --team-id needs a team" >&2; exit 2; }
      shift 2 ;;
    -h|--help) usage; exit 0 ;;
    -*) usage >&2; exit 2 ;;
    *) [ -z "$BUNDLE" ] || { usage >&2; exit 2; }; BUNDLE="$1"; shift ;;
  esac
done
[ -n "$BUNDLE" ] || { usage >&2; exit 2; }
[ -d "$BUNDLE" ] || { echo "verify-macos-signatures: $BUNDLE is not a bundle" >&2; exit 1; }
command -v codesign >/dev/null || { echo "verify-macos-signatures: codesign is required" >&2; exit 1; }

is_macho() {
  local magic
  magic="$(head -c 4 "$1" 2>/dev/null | od -An -tx1 | tr -d ' \n')"
  case "$magic" in
    cffaedfe|cefaedfe|feedfacf|feedface|cafebabe|bebafeca) return 0 ;;
    *) return 1 ;;
  esac
}

requirement=()
if [ -n "$TEAM_ID" ]; then
  requirement=("-R=anchor apple generic and certificate leaf[subject.OU] = \"$TEAM_ID\"")
fi

checked=0
unsigned=0
while IFS= read -r -d '' file; do
  is_macho "$file" || continue
  checked=$((checked + 1))
  if ! codesign --verify --strict ${requirement[@]+"${requirement[@]}"} "$file" 2>/dev/null; then
    echo "::error::unsigned or invalidly signed Mach-O: ${file#"$BUNDLE"/}" >&2
    unsigned=$((unsigned + 1))
  fi
done < <(find "$BUNDLE" -type f -print0)

[ "$checked" -gt 0 ] || { echo "::error::$BUNDLE holds no Mach-O file" >&2; exit 1; }
if [ "$unsigned" -gt 0 ]; then
  echo "verify-macos-signatures: $unsigned of $checked Mach-O files are not validly signed" >&2
  exit 1
fi
codesign --verify --deep --strict ${requirement[@]+"${requirement[@]}"} "$BUNDLE"
echo "verify-macos-signatures: $checked Mach-O files signed in $(basename "$BUNDLE")"
