#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'USAGE'
usage: generate-crate-licenses.sh <target> <out-file> [--relay] [--metadata <cargo-metadata.json>]

Writes <out-file>, the license notice of every third-party Rust crate that the
shipped binaries link for <target>: paneflow, paneflow-server, the
paneflow-cli executable without a window, and the paneflow-shim,
paneflow-ai-hook and paneflow-resume helpers that both command lines embed.
Normal dependencies only: build and dev dependencies are excluded, and so are the
workspace's own crates, which Paneflow's LICENSE covers.

Each crate's LICENSE, COPYING, NOTICE and UNLICENSE files are copied as
published, and identical texts are written once with the crates that ship
them. A crate that publishes no license file, or only the BSD notice of code it
borrowed, also gets the text of a license its manifest offers, from
packaging/licenses/: MIT under the authors the manifest names, otherwise
Apache-2.0. Any other crate without a license file fails the run and is listed.

--relay covers the paneflow-relay executable instead, which ships on its own.

--metadata reads the output of `cargo metadata --format-version 1` from a file
instead of running cargo, for tests.

example:
  scripts/generate-crate-licenses.sh x86_64-unknown-linux-gnu target/licenses/CRATE_LICENSES.md
USAGE
}

TARGET=""
OUT=""
METADATA=""
ROOTS='["paneflow-app","paneflow-server","paneflow-cli","paneflow-shim","paneflow-ai-hook","paneflow-resume"]'
PRODUCT=Paneflow
while [ "$#" -gt 0 ]; do
  case "$1" in
    --relay) ROOTS='["paneflow-relay"]'; PRODUCT="the Paneflow relay"; shift ;;
    --metadata) METADATA="${2:-}"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    -*) usage >&2; exit 2 ;;
    *)
      if [ -z "$TARGET" ]; then TARGET="$1"
      elif [ -z "$OUT" ]; then OUT="$1"
      else usage >&2; exit 2
      fi
      shift ;;
  esac
done
[ -n "$TARGET" ] && [ -n "$OUT" ] || { usage >&2; exit 2; }

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MIT_TEXT="$REPO_ROOT/packaging/licenses/MIT.txt"
APACHE_TEXT="$REPO_ROOT/packaging/licenses/Apache-2.0.txt"
TAB="$(printf '\t')"
export LC_ALL=C

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

if [ -n "$METADATA" ]; then
  cp "$METADATA" "$work/metadata.json"
else
  cargo metadata --format-version 1 --locked --filter-platform "$TARGET" \
    --manifest-path "$REPO_ROOT/Cargo.toml" > "$work/metadata.json"
fi

jq -r --argjson roots "$ROOTS" '
  (.workspace_members) as $members
  | (.packages | map({key: .id, value: .}) | from_entries) as $pkgs
  | (.resolve.nodes | map({key: .id, value: [.deps[] | select(any(.dep_kinds[]; .kind == null)) | .pkg]}) | from_entries) as $graph
  | [$members[] | select($pkgs[.].name | IN($roots[]))] as $start
  | if ($start | length) != ($roots | length) then error("missing root package: \($roots - [$start[] | $pkgs[.].name])") else . end
  | def visit($queue; $seen):
      if ($queue | length) == 0 then $seen
      elif $seen[$queue[0]] then visit($queue[1:]; $seen)
      else visit($queue[1:] + $graph[$queue[0]]; $seen + {($queue[0]): true})
      end;
    visit($start; {}) | keys[]
  | select(IN($members[]) | not)
  | $pkgs[.]
  | [.name, .version, (.license // "unspecified"),
     (.manifest_path | rtrimstr("Cargo.toml") | rtrimstr("/") | rtrimstr("\\")),
     ((.authors // []) | map(sub(" <[^>]*>$"; "")) | join(", "))]
  | join("\t")
' "$work/metadata.json" | tr -d '\r' | sort -t "$TAB" -k1,1 -k2,2V > "$work/crates.tsv"

offers() {
  printf '%s' "$1" | grep -Eq "(^|[^A-Za-z0-9.-])$2([^A-Za-z0-9.-]|\$)"
}

mkdir -p "$work/fallback"
: > "$work/files.tsv"
: > "$work/list.md"
: > "$work/missing.txt"

while IFS="$TAB" read -r name version license dir authors; do
  [ -n "$name" ] || continue
  found=0
  own=0
  while IFS= read -r -d '' file; do
    printf '%s %s\t%s\t%s\n' "$name" "$version" "${file##*[/\\]}" "$file" >> "$work/files.tsv"
    found=1
    case "${file##*[/\\]}" in
      *[Bb][Ss][Dd]*) ;;
      *) own=1 ;;
    esac
  done < <(find -L "$dir" -maxdepth 1 -type f \( -iname 'LICEN[CS]E*' -o -iname 'COPYING*' -o -iname 'NOTICE*' -o -iname 'UNLICENSE*' \) -print0 | sort -z)
  lacks="no license file published"
  if [ "$found" -eq 1 ]; then
    lacks="only a BSD notice published"
    if offers "$license" 'BSD-[0-9]-Clause'; then own=1; fi
  fi
  if [ "$own" -eq 1 ]; then
    printf -- '- `%s` %s: %s\n' "$name" "$version" "$license" >> "$work/list.md"
  elif offers "$license" 'MIT'; then
    fallback="$work/fallback/$name-$version"
    { printf 'MIT License\n\nCopyright (c) %s\n\n' "${authors:-the $name authors}"; cat "$MIT_TEXT"; } > "$fallback"
    printf '%s %s\t%s\t%s\n' "$name" "$version" "MIT text, $lacks" "$fallback" >> "$work/files.tsv"
    printf -- '- `%s` %s: %s (%s; MIT text under its manifest authors)\n' "$name" "$version" "$license" "$lacks" >> "$work/list.md"
  elif offers "$license" 'Apache-2\.0'; then
    printf '%s %s\t%s\t%s\n' "$name" "$version" "Apache-2.0 text, $lacks" "$APACHE_TEXT" >> "$work/files.tsv"
    printf -- '- `%s` %s: %s (%s; Apache-2.0 text)\n' "$name" "$version" "$license" "$lacks" >> "$work/list.md"
  else
    printf '%s %s (%s): %s\n' "$name" "$version" "$license" "$dir" >> "$work/missing.txt"
  fi
done < "$work/crates.tsv"

if [ -s "$work/missing.txt" ]; then
  echo "error: these crates publish no license file and offer neither MIT nor Apache-2.0, so their notice cannot be written:" >&2
  cat "$work/missing.txt" >&2
  echo "Add the crate's license text under packaging/licenses/ and teach this script to use it, or replace the crate." >&2
  exit 1
fi

cut -f3 "$work/files.tsv" | tr '\n' '\0' | xargs -0 sha256sum -- | sed -E 's/^\\?([0-9a-f]{64}).*/\1/' > "$work/hashes.txt"
[ "$(wc -l < "$work/hashes.txt")" -eq "$(wc -l < "$work/files.tsv")" ] || { echo "error: hashing lost a license file" >&2; exit 1; }
paste "$work/hashes.txt" "$work/files.tsv" > "$work/uses.tsv"

crate_count="$(wc -l < "$work/crates.tsv" | tr -d ' ')"
text_count="$(cut -f1 "$work/uses.tsv" | sort -u | wc -l | tr -d ' ')"
mkdir -p "$(dirname "$OUT")"
{
  printf '# Rust crate licenses\n\n'
  printf 'The %s third-party Rust crates linked into %s for `%s`, as resolved\n' "$crate_count" "$PRODUCT" "$TARGET"
  printf 'by `Cargo.lock`, and the %s distinct license texts they publish.\n' "$text_count"
  printf 'Paneflow'"'"'s own crates are covered by its LICENSE (GPL-3.0-or-later) and\n'
  printf 'are not listed. Generated by `scripts/generate-crate-licenses.sh`.\n\n'
  printf '## Crates\n\n'
  cat "$work/list.md"
  printf '\n## License texts\n'
  awk -F "$TAB" '
    !($1 in first) { first[$1] = $4; order[++n] = $1 }
    { users[$1] = users[$1] sep[$1] $2 " (`" $3 "`)"; sep[$1] = ", " }
    END { for (i = 1; i <= n; i++) print order[i] "\t" first[order[i]] "\t" users[order[i]] }
  ' "$work/uses.tsv" | while IFS="$TAB" read -r _ source users; do
    printf '\n---\n\nUsed by %s.\n\n````text\n' "$users"
    tr -d '\r' < "$source"
    [ -z "$(tail -c 1 "$source")" ] || printf '\n'
    printf '````\n'
  done
} > "$OUT"

echo "$crate_count crates, $text_count license texts written to $OUT"
