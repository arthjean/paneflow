#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'USAGE'
usage: assemble-browser-runtime-index.sh <version> <asset-directory>

Merges the <stem>.index.json fragments that build-browser-runtime.sh wrote for
each target into paneflow-browser-runtime-<version>.json, the signed index the
window reads, and removes the fragments. Every fragment must name the same
runtime version, CEF version and protocol versions.

example:
  scripts/assemble-browser-runtime-index.sh 1.0.0 release-assets
USAGE
}

[ "$#" -eq 2 ] || { usage >&2; exit 2; }
VERSION="$1"
DIR="$2"
shopt -s nullglob
fragments=("$DIR"/paneflow-browser-runtime-"$VERSION"-*.index.json)
[ "${#fragments[@]}" -gt 0 ] || { echo "assemble-browser-runtime-index: no index fragment for $VERSION in $DIR" >&2; exit 1; }
INDEX="$DIR/paneflow-browser-runtime-$VERSION.json"
jq -s --arg version "$VERSION" '
  if (map(.runtime_version) | unique) != [$version] then error("the fragments name another runtime version")
  elif (map(.cef_version) | unique | length) != 1 then error("the fragments name different CEF versions")
  elif (map(.protocol_versions) | unique | length) != 1 then error("the fragments speak different protocol versions")
  else {schema: 1, runtime_version: $version, cef_version: .[0].cef_version, protocol_versions: .[0].protocol_versions, assets: (map(.assets) | add)}
  end
' "${fragments[@]}" > "$INDEX.tmp"
mv "$INDEX.tmp" "$INDEX"
rm -f "${fragments[@]}"
echo "$(basename "$INDEX"): $(jq -r '.assets | keys | join(", ")' "$INDEX")"
