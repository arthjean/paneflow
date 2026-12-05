#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
HOST_NAME="paneflow-browser-host"
BUNDLE_ID="io.github.arthurdev44.paneflow.browser-host"
FRAMEWORK="Chromium Embedded Framework.framework"
HELPERS=("Helper" "Helper (Alerts)" "Helper (GPU)" "Helper (Plugin)" "Helper (Renderer)")
HOST=""
HELPER=""
SDK=""
OUT=""
VERSION="0.0.0"

usage() {
  cat <<'USAGE'
usage: bundle-browser-host-macos.sh --host <binary> --helper <binary> --sdk <dir> --out <dir>
                                    [--version <semver>]

Assembles <out>/paneflow-browser-host.app, the macOS browser host bundle CEF
requires: the host in Contents/MacOS, the CEF framework of <sdk> in
Contents/Frameworks, and the five helper applications CEF starts its
subprocesses from (Helper, Helper (Alerts), Helper (GPU), Helper (Plugin),
Helper (Renderer)), each holding a copy of the paneflow-browser-helper binary
under the name CEF looks for. Every bundle is a background application
(LSUIElement). Signing is scripts/sign-browser-runtime-macos.sh's job.

example:
  scripts/bundle-browser-host-macos.sh \
    --host crates/paneflow-browser-host/target/release/paneflow-browser-host \
    --helper crates/paneflow-browser-host/target/release/paneflow-browser-helper \
    --sdk native/cef/sdk/156.0.31/cef_macos_aarch64 --out dist/browser-host
USAGE
}

fail() {
  echo "bundle-browser-host-macos: $*" >&2
  exit 1
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --host) HOST="${2:-}"; shift 2 ;;
    --helper) HELPER="${2:-}"; shift 2 ;;
    --sdk) SDK="${2:-}"; shift 2 ;;
    --out) OUT="${2:-}"; shift 2 ;;
    --version) VERSION="${2:-}"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; exit 2 ;;
  esac
done

[ -n "$HOST" ] && [ -n "$HELPER" ] && [ -n "$SDK" ] && [ -n "$OUT" ] || { usage >&2; exit 2; }
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || fail "$VERSION is not a version (major.minor.patch)"
[ -x "$HOST" ] || fail "$HOST is not an executable host binary"
[ -x "$HELPER" ] || fail "$HELPER is not an executable helper binary"
[ -d "$SDK/$FRAMEWORK" ] || fail "$SDK has no $FRAMEWORK: run scripts/fetch-cef.sh --target aarch64-apple-darwin"
[ -f "$SDK/$FRAMEWORK/Libraries/libcef_sandbox.dylib" ] || fail "$SDK/$FRAMEWORK has no Libraries/libcef_sandbox.dylib, which the helpers load first"
command -v plutil >/dev/null || fail "plutil is required"

info_plist() {
  local path="$1" executable="$2" identifier="$3" name="$4"
  cat > "$path" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>en</string>
	<key>CFBundleExecutable</key>
	<string>$executable</string>
	<key>CFBundleIdentifier</key>
	<string>$identifier</string>
	<key>CFBundleInfoDictionaryVersion</key>
	<string>6.0</string>
	<key>CFBundleName</key>
	<string>$name</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>${VERSION%%-*}</string>
	<key>CFBundleVersion</key>
	<string>$VERSION</string>
	<key>LSEnvironment</key>
	<dict>
		<key>MallocNanoZone</key>
		<string>0</string>
	</dict>
	<key>LSFileQuarantineEnabled</key>
	<true/>
	<key>LSMinimumSystemVersion</key>
	<string>13.0</string>
	<key>LSUIElement</key>
	<true/>
	<key>NSSupportsAutomaticGraphicsSwitching</key>
	<true/>
</dict>
</plist>
PLIST
  plutil -lint "$path" >/dev/null || fail "$path is not a valid property list"
}

mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd -P)"
APP="$OUT/$HOST_NAME.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Frameworks" "$APP/Contents/Resources"
install -m 0755 "$HOST" "$APP/Contents/MacOS/$HOST_NAME"
info_plist "$APP/Contents/Info.plist" "$HOST_NAME" "$BUNDLE_ID" "Paneflow Browser"
ditto "$SDK/$FRAMEWORK" "$APP/Contents/Frameworks/$FRAMEWORK"

for helper in "${HELPERS[@]}"; do
  name="$HOST_NAME $helper"
  suffix="$(tr '[:upper:]' '[:lower:]' <<<"$helper" | tr -cd 'a-z ' | tr ' ' '.')"
  helper_app="$APP/Contents/Frameworks/$name.app"
  mkdir -p "$helper_app/Contents/MacOS"
  install -m 0755 "$HELPER" "$helper_app/Contents/MacOS/$name"
  info_plist "$helper_app/Contents/Info.plist" "$name" "$BUNDLE_ID.$suffix" "Paneflow Browser $helper"
done

echo "$APP"
