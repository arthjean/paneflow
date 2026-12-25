#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 1 ]; then
  echo "usage: stage-server-installer.sh <version>" >&2
  echo "  writes release-assets/paneflow-server-install.sh with the public keys of the release, and" >&2
  echo "  release-assets/paneflow-server-latest.txt, which names the version the script installs" >&2
  echo "  environment: PANEFLOW_MINISIGN_PUBKEY, PANEFLOW_MINISIGN_PUBKEY_NEXT (may be empty)" >&2
  exit 2
fi
version="${1#v}"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
"$root/scripts/check-minisign-pubkeys.sh"

read -r keys <<< "$(printf '%s %s' "$PANEFLOW_MINISIGN_PUBKEY" "${PANEFLOW_MINISIGN_PUBKEY_NEXT:-}" | tr -s '[:space:]' ' ')"
mkdir -p release-assets
script="$(< "$root/packaging/server/install.sh")"
placeholder="PUBLIC_KEYS='@PANEFLOW_PUBLIC_KEYS@'"
if [[ "$script" != *"$placeholder"* ]]; then
  echo "::error::packaging/server/install.sh no longer holds $placeholder"
  exit 1
fi
printf '%s\n' "${script/"$placeholder"/"PUBLIC_KEYS='$keys'"}" > release-assets/paneflow-server-install.sh
chmod 755 release-assets/paneflow-server-install.sh
printf '%s\n' "$version" > release-assets/paneflow-server-latest.txt
for asset in paneflow-server-install.sh paneflow-server-latest.txt; do
  ( cd release-assets && sha256sum "$asset" > "$asset.sha256" )
done
