#!/usr/bin/env bash
set -euo pipefail

SCW_VERSION=2.68.0
LINUX_AMD64_SHA256=ccae8d0b4701a8e32f0808b72372c5b8a27fd3a87e268b27bed1b3d02ab9cdf7

if (($# != 1)); then
  echo "usage: $0 <install-dir>" >&2
  echo "  installs the Scaleway CLI $SCW_VERSION as <install-dir>/scw, checked against a pinned SHA-256," >&2
  echo "  and appends <install-dir> to \$GITHUB_PATH when it is set" >&2
  exit 2
fi
install_dir="$1"

[[ "$(uname -s)-$(uname -m)" == Linux-x86_64 ]] || {
  echo "::error::install-scw.sh pins the linux_amd64 build only; this host is $(uname -s) $(uname -m)" >&2
  exit 1
}

mkdir -p "$install_dir"
partial="$install_dir/scw.part"
rm -f "$partial"
curl --fail --silent --show-error --location --retry 5 --retry-all-errors --max-time 300 \
  --output "$partial" \
  "https://github.com/scaleway/scaleway-cli/releases/download/v$SCW_VERSION/scaleway-cli_${SCW_VERSION}_linux_amd64"
actual="$(sha256sum "$partial" | awk '{print $1}')"
if [[ "$actual" != "$LINUX_AMD64_SHA256" ]]; then
  rm -f "$partial"
  echo "::error::scaleway-cli $SCW_VERSION linux_amd64 hashes to $actual, not the pinned $LINUX_AMD64_SHA256" >&2
  exit 1
fi
chmod 0755 "$partial"
mv -f "$partial" "$install_dir/scw"
echo "installed scw $SCW_VERSION in $install_dir"
if [[ -n "${GITHUB_PATH:-}" ]]; then
  echo "$install_dir" >> "$GITHUB_PATH"
fi
