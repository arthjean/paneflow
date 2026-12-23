#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "usage: $0 <version> <arch> <target>" >&2
  echo "example: $0 0.20.0 x86_64 x86_64-unknown-linux-gnu" >&2
  exit 2
fi

version="$1"
arch="$2"
target="$3"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
release="$root/target/$target/release"
out="$root/target/headless"
name="paneflow-headless-$version-$arch"
licenses="$("$root/scripts/require-crate-licenses.sh" "$target")"

libraries="$(readelf -d "$release/paneflow-cli")"
if grep -Eiq 'NEEDED.*lib(X11|xcb|xkbcommon|wayland|vulkan|GL|EGL|fontconfig|freetype)' <<< "$libraries"; then
  echo "error: paneflow-cli links a graphics library, so it cannot run on a machine without a screen:" >&2
  grep NEEDED <<< "$libraries" >&2
  exit 1
fi

rm -rf "$out"
mkdir -p "$out/$name/bin"
install -m 755 "$release/paneflow-cli" "$out/$name/bin/paneflow"
install -m 755 "$release/paneflow-server" "$out/$name/bin/paneflow-server"
install -m 644 "$root/LICENSE" "$out/$name/LICENSE"
install -m 644 "$root/native/libghostty/THIRD_PARTY_NOTICES.md" "$out/$name/THIRD_PARTY_NOTICES.md"
install -m 644 "$root/THIRD_PARTY_NOTICES.md" "$out/$name/APP_THIRD_PARTY_NOTICES.md"
install -m 644 "$licenses" "$out/$name/CRATE_LICENSES.md"

reported="$("$out/$name/bin/paneflow" --version)"
case "$reported" in
  *"$version"*) ;;
  *)
    echo "error: the packaged paneflow reports '$reported', expected version $version" >&2
    exit 1
    ;;
esac

tar --sort=name --owner=0 --group=0 --numeric-owner -C "$out" -czf "$out/$name.tar.gz" "$name"
rm -rf "${out:?}/$name"
echo "$out/$name.tar.gz"
