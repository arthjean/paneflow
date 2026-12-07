#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'USAGE'
usage: require-crate-licenses.sh <target>

Prints the path of target/licenses/CRATE_LICENSES.md after checking that it
exists and was generated for <target>. A package script calls it before it
copies the notice, so no package ships without its crate licenses or with the
licenses of another target.

example:
  scripts/require-crate-licenses.sh x86_64-unknown-linux-gnu
USAGE
}

[ "$#" -eq 1 ] || { usage >&2; exit 2; }
TARGET="$1"
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
NOTICE="$REPO_ROOT/target/licenses/CRATE_LICENSES.md"

if [ ! -f "$NOTICE" ]; then
  echo "error: $NOTICE is missing, and every package installs it (RULES.md R8.4)" >&2
  echo "hint:  run 'scripts/generate-crate-licenses.sh $TARGET target/licenses/CRATE_LICENSES.md' first" >&2
  exit 1
fi
if ! head -n 4 "$NOTICE" | grep -Fq "for \`$TARGET\`"; then
  echo "error: $NOTICE was not generated for $TARGET (RULES.md R8.4)" >&2
  echo "hint:  run 'scripts/generate-crate-licenses.sh $TARGET target/licenses/CRATE_LICENSES.md' again" >&2
  exit 1
fi
printf '%s\n' "$NOTICE"
