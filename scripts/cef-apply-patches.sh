#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
SERIES="$ROOT/native/cef/patches/series"
CHECK_ONLY=0
SRC=""

usage() {
  cat <<'USAGE'
usage: cef-apply-patches.sh [--series <file>] [--check] <chromium-src>

Applies the patches listed in native/cef/patches/series to a Chromium
checkout. Each series line is "<patch file>\t<directory>", the directory
relative to <chromium-src>, the root of the git checkout the patch targets.

Every patch is checked with `git apply --check` before any is applied, so a
patch that no longer applies fails the build before anything is compiled or
changed, and the error names that patch. --check stops after the checks.

examples:
  scripts/cef-apply-patches.sh /work/chromium_git/chromium/src
  scripts/cef-apply-patches.sh --check /work/chromium_git/chromium/src
USAGE
}

while (($#)); do
  case "$1" in
    --series)
      [[ $# -ge 2 ]] || { echo "--series requires a path" >&2; exit 2; }
      SERIES="$2"
      shift 2
      ;;
    --check)
      CHECK_ONLY=1
      shift
      ;;
    -h | --help)
      usage
      exit 0
      ;;
    -*)
      echo "unknown argument: $1" >&2
      usage >&2
      exit 2
      ;;
    *)
      [[ -z "$SRC" ]] || { echo "only one Chromium source directory is accepted" >&2; exit 2; }
      SRC="$1"
      shift
      ;;
  esac
done

[[ -n "$SRC" ]] || { usage >&2; exit 2; }
[[ -d "$SRC" ]] || { echo "cef-apply-patches: $SRC is not a directory" >&2; exit 1; }
[[ -f "$SERIES" ]] || { echo "cef-apply-patches: $SERIES does not exist" >&2; exit 1; }
PATCH_DIR="$(cd "$(dirname "$SERIES")" && pwd -P)"

patches=()
dirs=()
while IFS=$'\t' read -r patch dir || [[ -n "$patch" ]]; do
  [[ -z "$patch" ]] && continue
  [[ -n "$dir" ]] || { echo "cef-apply-patches: $SERIES names no directory for $patch" >&2; exit 1; }
  [[ -f "$PATCH_DIR/$patch" ]] || { echo "cef-apply-patches: $SERIES names $patch, which does not exist" >&2; exit 1; }
  [[ -d "$SRC/$dir" ]] || { echo "cef-apply-patches: $patch targets $dir, which is not a directory of $SRC" >&2; exit 1; }
  toplevel="$(git -C "$SRC/$dir" rev-parse --show-toplevel 2>/dev/null || true)"
  if [[ "$toplevel" != "$(cd "$SRC/$dir" && pwd -P)" ]]; then
    echo "cef-apply-patches: $patch targets $dir, which is not the root of a git checkout" >&2
    exit 1
  fi
  patches+=("$patch")
  dirs+=("$dir")
done < "$SERIES"
((${#patches[@]})) || { echo "cef-apply-patches: $SERIES lists no patch" >&2; exit 1; }

for i in "${!patches[@]}"; do
  if ! git -C "$SRC/${dirs[$i]}" apply --check "$PATCH_DIR/${patches[$i]}"; then
    echo "::error::cef-apply-patches: ${patches[$i]} no longer applies to ${dirs[$i]}; rebase it on the pinned CEF commit before building" >&2
    exit 1
  fi
  echo "${patches[$i]} applies to ${dirs[$i]}"
done
((CHECK_ONLY)) && exit 0

for i in "${!patches[@]}"; do
  git -C "$SRC/${dirs[$i]}" apply "$PATCH_DIR/${patches[$i]}"
  echo "applied ${patches[$i]} to ${dirs[$i]}"
done
