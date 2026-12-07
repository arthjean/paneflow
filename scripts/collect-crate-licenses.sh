#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'USAGE'
usage: collect-crate-licenses.sh <Cargo.toml> <target> <out-dir>

Copies the license, copying and notice files of every crate the binary of
<Cargo.toml> links for <target> (normal dependencies, build scripts excluded)
into <out-dir>/<crate>-<version>/, and writes <out-dir>/CRATES.txt with each
crate's declared license. A crate that ships no license file is listed with
"no license file", so the gap is visible in the runtime archive.

example:
  scripts/collect-crate-licenses.sh crates/paneflow-browser-host/Cargo.toml x86_64-unknown-linux-gnu dist/crate-licenses
USAGE
}

[ "$#" -eq 3 ] || { usage >&2; exit 2; }
MANIFEST="$1"
TARGET="$2"
OUT="$3"
mkdir -p "$OUT"
metadata="$(cargo metadata --format-version 1 --locked --filter-platform "$TARGET" --manifest-path "$MANIFEST")"
root="$(jq -r '.resolve.root' <<<"$metadata" | tr -d '\r')"
ids="$(jq -r --arg root "$root" '
  (.resolve.nodes | map({key: .id, value: [.deps[] | select(any(.dep_kinds[]; .kind == null)) | .pkg]}) | from_entries) as $graph
  | def visit($queue; $seen):
      if ($queue | length) == 0 then $seen
      elif $seen[$queue[0]] then visit($queue[1:]; $seen)
      else visit($queue[1:] + $graph[$queue[0]]; $seen + {($queue[0]): true})
      end;
  visit([$root]; {}) | keys[] | select(. != $root)
' <<<"$metadata" | tr -d '\r')"
: > "$OUT/CRATES.txt"
while IFS= read -r id; do
  [ -n "$id" ] || continue
  read -r name version license dir < <(jq -r --arg id "$id" '
    .packages[] | select(.id == $id) | [.name, .version, (.license // "unspecified" | gsub(" "; "_")), (.manifest_path | sub("[/\\\\]Cargo.toml$"; ""))] | @tsv
  ' <<<"$metadata" | tr -d '\r')
  [ -n "${name:-}" ] || continue
  destination="$OUT/$name-$version"
  mkdir -p "$destination"
  found=0
  while IFS= read -r -d '' file; do
    cp "$file" "$destination/"
    found=1
  done < <(find "$dir" -maxdepth 1 -type f \( -iname 'LICEN[CS]E*' -o -iname 'COPYING*' -o -iname 'NOTICE*' -o -iname 'UNLICENSE*' \) -print0)
  if [ "$found" -eq 1 ]; then
    printf '%s %s %s\n' "$name" "$version" "${license//_/ }" >> "$OUT/CRATES.txt"
  else
    rmdir "$destination"
    printf '%s %s %s (no license file)\n' "$name" "$version" "${license//_/ }" >> "$OUT/CRATES.txt"
  fi
done <<<"$ids"
sort -o "$OUT/CRATES.txt" "$OUT/CRATES.txt"
echo "$(wc -l < "$OUT/CRATES.txt") crates listed in $OUT/CRATES.txt"
