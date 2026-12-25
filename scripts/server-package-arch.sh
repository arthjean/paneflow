#!/usr/bin/env bash
set -euo pipefail

case "${1:-}" in
  x86_64) echo amd64 ;;
  aarch64) echo arm64 ;;
  *)
    echo "usage: server-package-arch.sh <x86_64|aarch64>" >&2
    echo "  prints the architecture in the names of the server and relay packages; Paneflow 0.20 and earlier" >&2
    echo "  install the first asset whose name ends in -x86_64 or -aarch64 and their format" >&2
    exit 2
    ;;
esac
