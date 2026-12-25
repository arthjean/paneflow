#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "usage: stage-linux-assets.sh <version> <arch> <rust-target-triple>" >&2
  echo "  copies the tarball, AppImage, .deb and .rpm of one Linux leg, and the server and relay packages, into release-assets/ under their release names, with a .sha256 each" >&2
  exit 2
fi
VERSION="${1#v}"
ARCH="$2"
TARGET="$3"
SCRIPTS="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
PACKAGE_ARCH="$("$SCRIPTS/server-package-arch.sh" "$ARCH")"

mkdir -p release-assets
cp "target/bundle/paneflow-${VERSION}-${ARCH}.tar.gz"            "release-assets/"
cp "target/appimage/paneflow-${VERSION}-${ARCH}.AppImage"        "release-assets/"
cp "target/appimage/paneflow-${VERSION}-${ARCH}.AppImage.zsync"  "release-assets/"
cp target/"${TARGET}"/debian/paneflow_*.deb \
   "release-assets/paneflow-${VERSION}-${ARCH}.deb"
cp target/"${TARGET}"/generate-rpm/paneflow-[0-9]*.rpm \
   "release-assets/paneflow-${VERSION}-${ARCH}.rpm"
for package in paneflow-server paneflow-relay; do
    name="${package}-${VERSION}-linux-${PACKAGE_ARCH}"
    cp "target/server-bundle/${name}.tar.gz"                  "release-assets/"
    cp target/"${TARGET}"/debian/"${package}"_*.deb           "release-assets/${name}.deb"
    cp target/"${TARGET}"/generate-rpm/"${package}"-*.rpm     "release-assets/${name}.rpm"
done
hashed=()
for format in tar.gz AppImage deb rpm; do
    hashed+=("paneflow-${VERSION}-${ARCH}.${format}")
done
for package in paneflow-server paneflow-relay; do
    for format in tar.gz deb rpm; do
        hashed+=("${package}-${VERSION}-linux-${PACKAGE_ARCH}.${format}")
    done
done
for art in "${hashed[@]}"; do
    if [ ! -s "release-assets/${art}" ]; then
        echo "::error::release-assets/${art} is missing or empty, refusing to hash." >&2
        exit 1
    fi
done
for art in "${hashed[@]}"; do
    ( cd release-assets && sha256sum "${art}" > "${art}.sha256" )
done
ls -la release-assets/
