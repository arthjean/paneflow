#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
VERIFY="$ROOT/scripts/verify-macos-signatures.sh"
WORK="$(mktemp -d -t macos-signature-check.XXXXXX)"
trap 'rm -rf "$WORK"' EXIT

[ "$(uname -s)" = Darwin ] || { echo "test-macos-signature-check: runs on macOS only" >&2; exit 2; }

APP="$WORK/Fixture.app"
HELPER="$APP/Contents/Frameworks/Fixture Helper.app"
mkdir -p "$APP/Contents/MacOS" "$HELPER/Contents/MacOS" "$APP/Contents/Frameworks/Libraries"
plist() {
  cat > "$1" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>CFBundleExecutable</key><string>$2</string><key>CFBundleIdentifier</key><string>dev.paneflow.fixture.$3</string></dict></plist>
PLIST
}
cp /usr/bin/true "$APP/Contents/MacOS/Fixture"
cp /usr/bin/true "$HELPER/Contents/MacOS/Fixture Helper"
cp /usr/lib/libz.dylib "$APP/Contents/Frameworks/Libraries/libfixture.dylib" 2>/dev/null \
  || cp /usr/bin/true "$APP/Contents/Frameworks/Libraries/libfixture.dylib"
plist "$APP/Contents/Info.plist" Fixture host
plist "$HELPER/Contents/Info.plist" "Fixture Helper" helper

codesign --force --sign - "$APP/Contents/Frameworks/Libraries/libfixture.dylib"
codesign --force --sign - "$HELPER"
codesign --force --sign - "$APP"
"$VERIFY" "$APP" >/dev/null || { echo "FAIL: a fully signed bundle was refused" >&2; exit 1; }

if "$VERIFY" --team-id "" "$APP" 2>/dev/null; then
  echo "FAIL: an empty team passed, which drops the team requirement" >&2
  exit 1
fi
if "$VERIFY" --team-id 228F9H5P95 "$APP" 2>/dev/null; then
  echo "FAIL: an ad hoc signature passed the team requirement" >&2
  exit 1
fi

codesign --remove-signature "$HELPER/Contents/MacOS/Fixture Helper"
if "$VERIFY" "$APP" 2>"$WORK/refused.log"; then
  echo "FAIL: a bundle with an unsigned helper passed the verification" >&2
  exit 1
fi
grep -q 'Fixture Helper.app/Contents/MacOS/Fixture Helper' "$WORK/refused.log" \
  || { echo "FAIL: the refusal does not name the unsigned Mach-O" >&2; cat "$WORK/refused.log" >&2; exit 1; }

codesign --force --sign - "$HELPER"
codesign --force --sign - "$APP"
codesign --remove-signature "$APP/Contents/Frameworks/Libraries/libfixture.dylib"
if "$VERIFY" "$APP" 2>/dev/null; then
  echo "FAIL: a bundle with an unsigned library passed the verification" >&2
  exit 1
fi

echo "test-macos-signature-check: an unsigned helper or library, or another team, fails the verification"
