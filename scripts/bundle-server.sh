#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "usage: bundle-server.sh <version> <arch> <rust-target-triple>" >&2
  echo "  packs the server with the command line, and the relay on its own, into target/server-bundle/" >&2
  echo "  example: bundle-server.sh 0.20.0 x86_64 x86_64-unknown-linux-gnu" >&2
  exit 2
fi

version="${1#v}"
target="$3"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
arch="$("$root/scripts/server-package-arch.sh" "$2")"
release="$root/target/$target/release"
out="$root/target/server-bundle"
licenses="$("$root/scripts/require-crate-licenses.sh" "$target")"
relay_licenses="$("$root/scripts/require-crate-licenses.sh" "$target" --relay)"

for binary in paneflow-cli paneflow-server paneflow-relay; do
  libraries="$(readelf -d "$release/$binary")"
  if grep -Eiq 'NEEDED.*lib(X11|xcb|xkbcommon|wayland|vulkan|GL|EGL|fontconfig|freetype)' <<< "$libraries"; then
    echo "error: $binary links a graphics library, so it cannot run on a machine without a screen:" >&2
    grep NEEDED <<< "$libraries" >&2
    exit 1
  fi
done

pack() {
  local name="$1" program="$2" reported
  reported="$("$out/$name/bin/$program" --version)"
  if [ "$reported" != "$program $version" ]; then
    echo "error: the packaged $program reports '$reported', expected '$program $version'" >&2
    exit 1
  fi
  tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@${SOURCE_DATE_EPOCH:-$(date +%s)}" \
    -C "$out" -cf - "$name" | gzip -n -9 > "$out/$name.tar.gz"
  rm -rf "${out:?}/$name"
  echo "$out/$name.tar.gz"
}

rm -rf "$out"

server="paneflow-server-$version-linux-$arch"
mkdir -p "$out/$server/bin"
install -m 755 "$release/paneflow-cli" "$out/$server/bin/paneflow"
install -m 755 "$release/paneflow-server" "$out/$server/bin/paneflow-server"
install -m 755 "$release/paneflow-net-tailscale" "$out/$server/bin/paneflow-net-tailscale"
install -m 644 "$release/NET_TAILSCALE_LICENSES.txt" "$out/$server/NET_TAILSCALE_LICENSES.txt"
install -m 755 "$root/packaging/server/launch.sh" "$out/$server/launch"
install -m 644 "$root/LICENSE" "$out/$server/LICENSE"
install -m 644 "$root/native/libghostty/THIRD_PARTY_NOTICES.md" "$out/$server/THIRD_PARTY_NOTICES.md"
install -m 644 "$root/THIRD_PARTY_NOTICES.md" "$out/$server/APP_THIRD_PARTY_NOTICES.md"
install -m 644 "$licenses" "$out/$server/CRATE_LICENSES.md"
pack "$server" paneflow

relay="paneflow-relay-$version-linux-$arch"
mkdir -p "$out/$relay/bin"
install -m 755 "$release/paneflow-relay" "$out/$relay/bin/paneflow-relay"
install -m 644 "$root/packaging/relay/paneflow-relay.service" "$out/$relay/paneflow-relay.service"
install -m 644 "$root/packaging/relay/paneflow-relay.sysusers.conf" "$out/$relay/paneflow-relay.sysusers.conf"
install -m 644 "$root/packaging/relay/relay.toml" "$out/$relay/relay.toml"
install -m 644 "$root/LICENSE" "$out/$relay/LICENSE"
install -m 644 "$relay_licenses" "$out/$relay/CRATE_LICENSES.md"
pack "$relay" paneflow-relay
