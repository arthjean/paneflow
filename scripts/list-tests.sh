#!/usr/bin/env bash
set -euo pipefail

"$@"

case " $* " in
  *" --ignored "*) ;;
  *) exit 0 ;;
esac
if [ -n "${CI:-}" ] || [ "${PANEFLOW_SANDBOX_REQUIRED:-}" = 1 ] || bwrap --die-with-parent \
  --unshare-user --unshare-pid --unshare-cgroup --bind / / --proc /proc -- true \
  >/dev/null 2>&1; then
  exit 0
fi

needs_sandbox="$(dirname "${BASH_SOURCE[0]}")/tests-that-need-a-sandbox.txt"
"$1" --list --format terse | { grep -Fx -f "$needs_sandbox" || [ "$?" = 1 ]; }
