#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
FORBIDDEN="$ROOT/native/cef/forbidden-components.tsv"
GRAPH=""
LIBRARY=""

usage() {
  cat <<'USAGE'
usage: check-cef-build-graph.sh [--graph <build-graph.txt>] [--library <libcef.so>]
                                [--forbidden <tsv>]

Fails when a component that native/cef/forbidden-components.tsv forbids is in
the CEF engine. Each line of that file is "<source directory>\t<symbol ERE>".

  --graph     the source directories of the build graph of //cef:libcef, one
              per line, as scripts/build-cef.sh writes them from
              `gn desc <out> //cef:libcef deps --all --as=buildfile`; a
              forbidden directory or any directory under it fails the check
  --library   a libcef.so, or the DWARF file of the macOS framework's dSYM,
              that still has its symbol table; a symbol matching a forbidden
              component's expression fails the check (a Mach-O symbol is read
              without the leading underscore the C ABI adds)

examples:
  scripts/check-cef-build-graph.sh --graph out/build-graph.txt
  scripts/check-cef-build-graph.sh --library native/cef/sdk/156.0.31/cef_linux_x86_64/libcef.so
USAGE
}

while (($#)); do
  case "$1" in
    --graph) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; GRAPH="$2"; shift 2 ;;
    --library) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; LIBRARY="$2"; shift 2 ;;
    --forbidden) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; FORBIDDEN="$2"; shift 2 ;;
    -h | --help) usage; exit 0 ;;
    *) echo "unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done

[[ -n "$GRAPH" || -n "$LIBRARY" ]] || { usage >&2; exit 2; }
[[ -f "$FORBIDDEN" ]] || { echo "check-cef-build-graph: $FORBIDDEN does not exist" >&2; exit 1; }

dirs=()
patterns=()
while IFS=$'\t' read -r dir pattern || [[ -n "$dir" ]]; do
  [[ -z "$dir" ]] && continue
  [[ -n "$pattern" ]] || { echo "check-cef-build-graph: $FORBIDDEN gives no symbol expression for $dir" >&2; exit 1; }
  dirs+=("$dir")
  patterns+=("$pattern")
done < "$FORBIDDEN"
((${#dirs[@]})) || { echo "check-cef-build-graph: $FORBIDDEN forbids nothing" >&2; exit 1; }

status=0

if [[ -n "$GRAPH" ]]; then
  [[ -s "$GRAPH" ]] || { echo "check-cef-build-graph: $GRAPH is missing or empty" >&2; exit 1; }
  for dir in "${dirs[@]}"; do
    found="$(awk -v d="$dir" '$0 == d || index($0, d "/") == 1' "$GRAPH" | head -5)"
    if [[ -n "$found" ]]; then
      echo "::error::$dir is in the build graph of //cef:libcef: $(tr '\n' ' ' <<<"$found")" >&2
      status=1
    else
      echo "graph: no $dir among $(wc -l < "$GRAPH") source directories"
    fi
  done
fi

if [[ -n "$LIBRARY" ]]; then
  [[ -f "$LIBRARY" ]] || { echo "check-cef-build-graph: $LIBRARY does not exist" >&2; exit 1; }
  command -v nm >/dev/null || { echo "check-cef-build-graph: nm is required" >&2; exit 1; }
  symbols="$(mktemp)"
  trap 'rm -f "$symbols"' EXIT
  strip_prefix=""
  if [[ "$(head -c 4 "$LIBRARY" | od -An -tx1 | tr -d ' \n')" == "cffaedfe" ]]; then
    strip_prefix="_"
  fi
  nm "$LIBRARY" 2>/dev/null | awk -v prefix="$strip_prefix" 'NF >= 2 {
    name = $NF
    if (prefix != "" && index(name, prefix) == 1) name = substr(name, 2)
    print name
  }' > "$symbols" || true
  count="$(wc -l < "$symbols")"
  if ((count < 1000)); then
    echo "::error::$LIBRARY has $count symbols: the check needs a library that keeps its symbol table" >&2
    exit 1
  fi
  for i in "${!dirs[@]}"; do
    matches="$(grep -cE "${patterns[$i]}" "$symbols" || true)"
    if ((matches > 0)); then
      echo "::error::$LIBRARY holds $matches symbols of ${dirs[$i]}, for example $(grep -m1 -E "${patterns[$i]}" "$symbols")" >&2
      status=1
    else
      echo "symbols: none of ${dirs[$i]} among $count in $(basename "$LIBRARY")"
    fi
  done
fi

exit "$status"
