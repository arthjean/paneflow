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

if ! refusal="$(bwrap --unshare-user --dev-bind / / --tmpfs /mnt -- true 2>&1)"; then
  echo "::error::bwrap cannot create a user namespace, so the test of a full disk would fail: ${refusal//$'\n'/ }"
  exit 1
fi
echo "bwrap can create user namespaces (apparmor_restrict_unprivileged_userns=$restricted)"
