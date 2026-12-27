#!/usr/bin/env bash
set -euo pipefail

PROFILE=/usr/share/apparmor/extra-profiles/bwrap-userns-restrict

restricted="$(sysctl -n kernel.apparmor_restrict_unprivileged_userns 2>/dev/null || echo 0)"
if [ "$restricted" = 1 ]; then
  if [ ! -f "$PROFILE" ]; then
    echo "::error::AppArmor refuses user namespaces to programs without a profile, and $PROFILE is absent: install apparmor-profiles"
    exit 1
  fi
  sudo apparmor_parser --replace "$PROFILE"
fi

if ! refusal="$(bwrap --die-with-parent --unshare-user --unshare-pid --unshare-cgroup --bind / / --proc /proc -- true 2>&1)"; then
  echo "::error::bwrap cannot create the sandbox of a pane, so every test of a sandboxed pane would fail: ${refusal//$'\n'/ }"
  exit 1
fi
echo "bwrap creates the sandbox of a pane (apparmor_restrict_unprivileged_userns=$restricted)"
