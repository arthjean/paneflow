#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "usage: smoke-macos-dmg.sh <version> <asset-directory> <signed|unsigned>" >&2
  echo "  installs PaneFlow.app from the aarch64 .dmg of <asset-directory> into /Applications, checks what it holds, and" >&2
  echo "  removes it; signed also requires Gatekeeper to accept the app as a download. Use a throwaway Mac" >&2
  exit 2
fi
VERSION="${1#v}"
ASSETS="$(cd "$2" && pwd -P)"
TRUST="$3"
DMG="paneflow-$VERSION-aarch64-apple-darwin.dmg"
APP=/Applications/PaneFlow.app

die() {
  echo "::error::$*"
  exit 1
}

stage() {
  echo "== $*"
}

case "$TRUST" in
  signed | unsigned) ;;
  *) die "the last argument must be signed or unsigned, not '$TRUST'" ;;
esac
[ -s "$ASSETS/$DMG" ] || die "$DMG is missing from $ASSETS"
[ ! -e "$APP" ] || die "$APP already exists; this check installs and removes it"

stage "Check the .dmg against its SHA-256"
(cd "$ASSETS" && shasum -a 256 -c "$DMG.sha256")

MOUNT="$(mktemp -d)"
cleanup() {
  hdiutil detach "$MOUNT" -quiet 2>/dev/null || hdiutil detach "$MOUNT" -force 2>/dev/null || true
  rm -rf "$APP"
}
trap cleanup EXIT

stage "Install the app as a user does"
hdiutil attach "$ASSETS/$DMG" -nobrowse -readonly -noautoopen -mountpoint "$MOUNT" > /dev/null
[ "$(readlink "$MOUNT/Applications")" = /Applications ] || die "the .dmg does not link to /Applications"
ditto "$MOUNT/PaneFlow.app" "$APP"

if [ "$TRUST" = signed ]; then
  stage "Gatekeeper accepts the app as a download"
  xattr -w com.apple.quarantine "0081;$(printf '%x' "$(date +%s)");Safari;" "$APP"
  codesign --verify --deep --strict "$APP"
  xcrun stapler validate "$APP"
  spctl --assess --type execute --verbose "$APP"
  xattr -d com.apple.quarantine "$APP"
fi

stage "The installed executables report the version"
for name in paneflow paneflow-server; do
  reported="$("$APP/Contents/MacOS/$name" --version)"
  [ "$reported" = "$name $VERSION" ] || die "$name --version returned '$reported', expected '$name $VERSION'"
  echo "$reported"
done

stage "The app holds its provider, its version, and its licenses"
[ -x "$APP/Contents/MacOS/paneflow-net-tailscale" ] || die "paneflow-net-tailscale is missing from the app"
bundled="$(plutil -extract CFBundleShortVersionString raw "$APP/Contents/Info.plist")"
[ "$bundled" = "$VERSION" ] || die "Info.plist names version '$bundled', expected '$VERSION'"
for file in LICENSE APP_THIRD_PARTY_NOTICES.md THIRD_PARTY_NOTICES.md CRATE_LICENSES.md NET_TAILSCALE_LICENSES.txt; do
  [ -s "$APP/Contents/Resources/$file" ] || die "$file is missing from the app"
done
echo "macOS package smoke passed for paneflow $VERSION ($TRUST)"
