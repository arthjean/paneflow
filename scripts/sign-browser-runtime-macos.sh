#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
RETRY="$ROOT/scripts/retry-with-backoff.sh"
ENTITLEMENTS="$ROOT/packaging/browser-runtime/macos"
HOST_NAME="paneflow-browser-host"
FRAMEWORK="Chromium Embedded Framework.framework"
IDENTITY=""
APP=""

usage() {
  cat <<'USAGE'
usage: sign-browser-runtime-macos.sh [--identity <name>|-] <paneflow-browser-host.app>

Signs the browser host bundle inside-out with the hardened runtime: every
dylib of the CEF framework, the framework, each helper application with the
entitlements of packaging/browser-runtime/macos/helper*.entitlements, then the
host with host.entitlements, then verifies every Mach-O with
scripts/verify-macos-signatures.sh.

Without --identity, the Developer ID identity comes from the
APPLE_DEVELOPER_CERT_P12, APPLE_DEVELOPER_CERT_PASSWORD and APPLE_TEAM_ID
environment, imported into a throwaway keychain, and every signature carries a
secure timestamp, as notarization requires. --identity - signs ad hoc, for a
local bundle only. Notarize afterwards with scripts/notarize-macos.sh.

example:
  scripts/sign-browser-runtime-macos.sh dist/browser-host/paneflow-browser-host.app
USAGE
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --identity) IDENTITY="${2:-}"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    -*) usage >&2; exit 2 ;;
    *) [ -z "$APP" ] || { usage >&2; exit 2; }; APP="$1"; shift ;;
  esac
done
[ -n "$APP" ] || { usage >&2; exit 2; }
[ -d "$APP/Contents/Frameworks/$FRAMEWORK" ] || { echo "error: $APP is not a browser host bundle" >&2; exit 1; }

TIMESTAMP=(--timestamp)
TEAM_ARGS=()
if [ -z "$IDENTITY" ]; then
  : "${APPLE_DEVELOPER_CERT_P12:?APPLE_DEVELOPER_CERT_P12 env var is required}"
  : "${APPLE_DEVELOPER_CERT_PASSWORD:?APPLE_DEVELOPER_CERT_PASSWORD env var is required}"
  : "${APPLE_TEAM_ID:?APPLE_TEAM_ID env var is required}"
  KEYCHAIN="browser-runtime.keychain"
  KEYCHAIN_PASSWORD="$(openssl rand -hex 32)"
  CERT_P12="$(mktemp -t browser-runtime-cert.XXXXXX).p12"
  cleanup() {
    security delete-keychain "$KEYCHAIN" 2>/dev/null || true
    rm -f "$CERT_P12"
  }
  trap cleanup EXIT
  base64 -D > "$CERT_P12" <<< "$APPLE_DEVELOPER_CERT_P12"
  security create-keychain -p "$KEYCHAIN_PASSWORD" "$KEYCHAIN"
  security set-keychain-settings -lut 3600 "$KEYCHAIN"
  security unlock-keychain -p "$KEYCHAIN_PASSWORD" "$KEYCHAIN"
  # shellcheck disable=SC2046
  security list-keychains -d user -s "$KEYCHAIN" $(security list-keychains -d user | tr -d '"')
  security import "$CERT_P12" -k "$KEYCHAIN" -P "$APPLE_DEVELOPER_CERT_PASSWORD" -T /usr/bin/codesign
  security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$KEYCHAIN_PASSWORD" "$KEYCHAIN" >/dev/null
  IDENTITY="$(security find-identity -v -p codesigning "$KEYCHAIN" \
    | awk -F'"' '/Developer ID Application/ { print $2; exit }')"
  [ -n "$IDENTITY" ] || { echo "error: no Developer ID Application identity in the keychain" >&2; exit 1; }
  [[ "$IDENTITY" == *"($APPLE_TEAM_ID)"* ]] || { echo "error: the signing identity is not team $APPLE_TEAM_ID" >&2; exit 1; }
  TEAM_ARGS=(--team-id "$APPLE_TEAM_ID")
elif [ "$IDENTITY" = "-" ]; then
  TIMESTAMP=(--timestamp=none)
fi

sign() {
  local entitlements="$1"
  shift
  local extra=()
  [ -n "$entitlements" ] && extra=(--entitlements "$ENTITLEMENTS/$entitlements")
  "$RETRY" codesign --force --options runtime "${TIMESTAMP[@]}" ${extra[@]+"${extra[@]}"} --sign "$IDENTITY" "$@"
}

framework="$APP/Contents/Frameworks/$FRAMEWORK"
while IFS= read -r -d '' library; do
  sign "" "$library"
done < <(find "$framework" -type f -name '*.dylib' -print0)
sign "" "$framework"

for helper in "Helper" "Helper (Alerts)" "Helper (GPU)" "Helper (Plugin)" "Helper (Renderer)"; do
  helper_app="$APP/Contents/Frameworks/$HOST_NAME $helper.app"
  [ -d "$helper_app" ] || { echo "error: $helper_app is missing" >&2; exit 1; }
  suffix="$(tr '[:upper:]' '[:lower:]' <<<"$helper" | tr -cd 'a-z ' | tr ' ' '-')"
  sign "$suffix.entitlements" "$helper_app"
done

sign host.entitlements "$APP"

"$ROOT/scripts/verify-macos-signatures.sh" ${TEAM_ARGS[@]+"${TEAM_ARGS[@]}"} "$APP"
echo "Signed: $APP ($IDENTITY)"
