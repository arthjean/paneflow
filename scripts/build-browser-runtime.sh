#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
MANIFEST="$ROOT/native/cef/manifest.toml"
NOTICES="$ROOT/native/cef/THIRD_PARTY_NOTICES.md"
APP_NOTICES="$ROOT/THIRD_PARTY_NOTICES.md"
LICENSE_FILE="$ROOT/LICENSE"
HOST_NAME="paneflow-browser-host"
VERSION=""
TARGET=""
HOST=""
OUT=""
SDK=""
PREBUILT=""
CRATE_LICENSES=""
BUNDLE=""

usage() {
  cat <<'USAGE'
usage: build-browser-runtime.sh --version <semver> --target <triple> --out <dir>
                                (--host <binary> | --bundle <paneflow-browser-host.app | dir>)
                                [--sdk <dir>] [--prebuilt <archive>] [--crate-licenses <dir>]
                                [--manifest <path>]

Builds the browser runtime archive of one target from a release build of
crates/paneflow-browser-host and the CEF SDK that scripts/fetch-cef.sh unpacked.
A Linux target takes the host binary (--host) and copies the CEF libraries
beside it. aarch64-apple-darwin takes the host bundle (--bundle) that
scripts/bundle-browser-host-macos.sh assembled and
scripts/sign-browser-runtime-macos.sh signed, and copies it unchanged, so its
signatures survive. x86_64-pc-windows-msvc takes the host directory (--bundle)
that scripts/bundle-browser-host-windows.ps1 assembled and
scripts/sign-browser-runtime-windows.ps1 signed, and copies it unchanged too:

  <out>/paneflow-browser-runtime-<version>-<target>.tar.zst
  <out>/paneflow-browser-runtime-<version>-<target>.tar.zst.sha256
  <out>/paneflow-browser-runtime-<version>-<target>.index.json

The archive holds one directory with the host and the CEF libraries and
resources (or the host bundle on macOS), runtime.json (runtime version, CEF
version, protocol versions) and licenses/.
It fails before anything is written when the host was not built against the
CEF archive the manifest pins. Signing is the caller's job.

examples:
  scripts/build-browser-runtime.sh --version 1.0.0 --target x86_64-unknown-linux-gnu \
    --host crates/paneflow-browser-host/target/x86_64-unknown-linux-gnu/release/paneflow-browser-host \
    --out dist/browser-runtime
USAGE
}

fail() {
  echo "build-browser-runtime: $*" >&2
  exit 1
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --version) VERSION="${2:-}"; shift 2 ;;
    --target) TARGET="${2:-}"; shift 2 ;;
    --host) HOST="${2:-}"; shift 2 ;;
    --bundle) BUNDLE="${2:-}"; shift 2 ;;
    --out) OUT="${2:-}"; shift 2 ;;
    --sdk) SDK="${2:-}"; shift 2 ;;
    --prebuilt) PREBUILT="${2:-}"; shift 2 ;;
    --crate-licenses) CRATE_LICENSES="${2:-}"; shift 2 ;;
    --manifest) MANIFEST="${2:-}"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; exit 2 ;;
  esac
done

[ -n "$VERSION" ] && [ -n "$TARGET" ] && [ -n "$OUT" ] || { usage >&2; exit 2; }
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || fail "$VERSION is not a runtime version (major.minor.patch)"
case "$TARGET" in
  x86_64-unknown-linux-gnu) LAYOUT=cef_linux_x86_64; OS=linux ;;
  aarch64-unknown-linux-gnu) LAYOUT=cef_linux_aarch64; OS=linux ;;
  aarch64-apple-darwin) LAYOUT=cef_macos_aarch64; OS=macos ;;
  x86_64-pc-windows-msvc) LAYOUT=cef_windows_x86_64; OS=windows ;;
  *) fail "$TARGET is not a runtime target" ;;
esac
if [ "$OS" = windows ]; then
  [ -n "$BUNDLE" ] && [ -z "$HOST" ] || fail "x86_64-pc-windows-msvc takes --bundle <host directory>, not --host"
  [ -f "$BUNDLE/$HOST_NAME.dll" ] && [ -f "$BUNDLE/libcef.dll" ] || fail "$BUNDLE is not a browser host directory"
  HOST="$BUNDLE/$HOST_NAME.exe"
  TOOLS=(jq zstd tar sha256sum)
elif [ "$OS" = macos ]; then
  [ -n "$BUNDLE" ] && [ -z "$HOST" ] || fail "aarch64-apple-darwin takes --bundle <paneflow-browser-host.app>, not --host"
  [ -d "$BUNDLE/Contents/Frameworks" ] || fail "$BUNDLE is not a browser host bundle"
  HOST="$BUNDLE/Contents/MacOS/$HOST_NAME"
  TOOLS=(jq zstd tar ditto)
else
  [ -n "$HOST" ] && [ -z "$BUNDLE" ] || fail "$TARGET takes --host <binary>, not --bundle"
  TOOLS=(jq zstd tar sha256sum strip)
fi
for tool in "${TOOLS[@]}"; do
  command -v "$tool" >/dev/null || fail "$tool is required"
done
[ -x "$HOST" ] || fail "$HOST is not an executable host binary"
[ -f "$MANIFEST" ] || fail "$MANIFEST does not exist"

manifest_string() {
  sed -n "s/^$1 = \"\(.*\)\"$/\1/p" "$MANIFEST"
}

target_value() {
  awk -v target="$TARGET" -v key="$1" '
    $0 == "[targets.\"" target "\"]" { in_target = 1; next }
    in_target && /^\[/ { exit }
    in_target && index($0, key " = ") == 1 {
      value = substr($0, length(key) + 4)
      gsub(/^"|"$/, "", value)
      print value
      exit
    }
  ' "$MANIFEST"
}

CEF_VERSION="$(manifest_string cef_version)"
CHROMIUM_VERSION="$(manifest_string chromium_version)"
PINNED_SHA1="$(target_value archive_sha1)"
PINNED_SHA256="$(target_value archive_sha256)"
ARCHIVE_NAME="$(target_value archive_name)"
[ -n "$CEF_VERSION" ] && [ -n "$PINNED_SHA1" ] && [ -n "$PINNED_SHA256" ] || fail "$MANIFEST pins no CEF archive for $TARGET"

SDK="${SDK:-$(dirname "$MANIFEST")/sdk/${CEF_VERSION%%+*}/$LAYOUT}"
PREBUILT="${PREBUILT:-$(dirname "$MANIFEST")/prebuilt/$TARGET/$ARCHIVE_NAME}"
[ -f "$SDK/archive.json" ] || fail "$SDK is not an unpacked CEF SDK: run scripts/fetch-cef.sh --target $TARGET"
SDK_SHA1="$(jq -r .sha1 "$SDK/archive.json")"
[ "$SDK_SHA1" = "$PINNED_SHA1" ] || fail "the CEF SDK in $SDK was unpacked from archive $SDK_SHA1, not the pinned $PINNED_SHA1"

INFO="$("$HOST" --paneflow-runtime-info)" || fail "$HOST --paneflow-runtime-info failed"
HOST_SHA1="$(jq -r .cef_archive_sha1 <<<"$INFO")"
HOST_CEF="$(jq -r .cef_version <<<"$INFO")"
PROTOCOLS="$(jq -c .protocol_versions <<<"$INFO")"
[ "$HOST_SHA1" = "$PINNED_SHA1" ] || fail "the host binary was built against CEF archive $HOST_SHA1, which does not match the pinned CEF hash $PINNED_SHA1 for $TARGET"
[ "$HOST_CEF" = "$CEF_VERSION" ] || fail "the host binary reports CEF $HOST_CEF and the manifest pins $CEF_VERSION"
jq -e 'type == "array" and length > 0 and all(type == "number")' >/dev/null <<<"$PROTOCOLS" || fail "the host reports no protocol version"

STEM="paneflow-browser-runtime-$VERSION-$TARGET"
mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd -P)"
STAGE="$OUT/.stage-$TARGET"
rm -rf "$STAGE"
DIR="$STAGE/$STEM"
mkdir -p "$DIR/licenses"
trap 'rm -rf "$STAGE"' EXIT

if [ "$OS" = macos ]; then
  [ -z "$(find "$BUNDLE" -type l -print -quit)" ] || fail "$BUNDLE holds a symbolic link, which the runtime unpacker refuses"
  ditto --norsrc --noextattr "$BUNDLE" "$DIR/$HOST_NAME.app"
elif [ "$OS" = windows ]; then
  cp -R "$BUNDLE"/. "$DIR/"
  rm -f "$DIR/.lock"
else
  install -m 0755 "$HOST" "$DIR/$HOST_NAME"
  strip --strip-unneeded "$DIR/$HOST_NAME" 2>/dev/null || true
  for file in libcef.so libvk_swiftshader.so libvulkan.so.1; do
    [ -f "$SDK/$file" ] || fail "$SDK has no $file"
    install -m 0755 "$SDK/$file" "$DIR/$file"
  done
  strip --strip-debug "$DIR/libcef.so" 2>/dev/null || true
  install -m 0755 "$SDK/chrome-sandbox" "$DIR/chrome-sandbox"
  for file in vk_swiftshader_icd.json v8_context_snapshot.bin icudtl.dat resources.pak chrome_100_percent.pak chrome_200_percent.pak; do
    [ -f "$SDK/$file" ] || fail "$SDK has no $file"
    install -m 0644 "$SDK/$file" "$DIR/$file"
  done
  [ -d "$SDK/locales" ] || fail "$SDK has no locales"
  mkdir -p "$DIR/locales"
  cp -L "$SDK"/locales/*.pak "$DIR/locales/"
  chmod 0644 "$DIR"/locales/*.pak
fi

install -m 0644 "$LICENSE_FILE" "$DIR/licenses/LICENSE"
install -m 0644 "$SDK/CREDITS.html" "$DIR/licenses/CREDITS.html"
install -m 0644 "$NOTICES" "$DIR/licenses/THIRD_PARTY_NOTICES.md"
install -m 0644 "$APP_NOTICES" "$DIR/licenses/PANEFLOW_THIRD_PARTY_NOTICES.md"
if [ -f "$SDK/LICENSE.txt" ]; then
  install -m 0644 "$SDK/LICENSE.txt" "$DIR/licenses/CEF-LICENSE.txt"
elif [ -f "$PREBUILT" ]; then
  wildcards=()
  tar --version 2>/dev/null | grep -q 'GNU tar' && wildcards=(--wildcards)
  tar -xjOf "$PREBUILT" ${wildcards[@]+"${wildcards[@]}"} '*/LICENSE.txt' > "$DIR/licenses/CEF-LICENSE.txt" \
    || fail "$PREBUILT has no LICENSE.txt"
else
  fail "neither $SDK/LICENSE.txt nor the pinned archive $PREBUILT is available for CEF's license"
fi
[ -s "$DIR/licenses/CEF-LICENSE.txt" ] || fail "CEF's LICENSE.txt is empty"
BUILT_BY="$(target_value built_by)"
if [ -f "$SDK/paneflow/libcef.spdx.json" ]; then
  install -m 0644 "$SDK/paneflow/libcef.spdx.json" "$DIR/licenses/libcef.spdx.json"
elif [ "$BUILT_BY" = paneflow ]; then
  fail "$SDK has no paneflow/libcef.spdx.json, which a Paneflow-built CEF carries"
fi
if [ -n "$CRATE_LICENSES" ]; then
  [ -d "$CRATE_LICENSES" ] || fail "$CRATE_LICENSES is not a directory"
  mkdir -p "$DIR/licenses/rust"
  cp -R "$CRATE_LICENSES"/. "$DIR/licenses/rust/"
fi

jq -n \
  --arg version "$VERSION" \
  --arg target "$TARGET" \
  --arg cef "$CEF_VERSION" \
  --arg chromium "$CHROMIUM_VERSION" \
  --arg sha256 "$PINNED_SHA256" \
  --arg host "$HOST_NAME" \
  --argjson protocols "$PROTOCOLS" \
  '{schema: 1, runtime_version: $version, target: $target, cef_version: $cef, chromium_version: $chromium, cef_archive_sha256: $sha256, protocol_versions: $protocols, host_binary: $host}' \
  > "$DIR/runtime.json"

ARCHIVE="$OUT/$STEM.tar.zst"
rm -f "$ARCHIVE" "$ARCHIVE.sha256"
if tar --version 2>/dev/null | grep -q 'GNU tar'; then
  tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@${SOURCE_DATE_EPOCH:-0}" \
    -C "$STAGE" -cf - "$STEM" | zstd -q -12 -T0 -o "$ARCHIVE"
else
  (cd "$STAGE" && find "$STEM" | LC_ALL=C sort \
    | COPYFILE_DISABLE=1 tar --uid 0 --gid 0 --numeric-owner --no-mac-metadata -n -cf - -T - \
    | zstd -q -12 -T0 -o "$ARCHIVE")
fi
BYTES="$(wc -c < "$ARCHIVE" | tr -d ' ')"
if command -v sha256sum >/dev/null; then
  SHA256="$(sha256sum "$ARCHIVE" | awk '{print $1}')"
else
  SHA256="$(shasum -a 256 "$ARCHIVE" | awk '{print $1}')"
fi
printf '%s  %s\n' "$SHA256" "$STEM.tar.zst" > "$ARCHIVE.sha256"
jq -n \
  --arg target "$TARGET" \
  --arg name "$STEM.tar.zst" \
  --argjson bytes "$BYTES" \
  --arg sha256 "$SHA256" \
  --arg version "$VERSION" \
  --arg cef "$CEF_VERSION" \
  --argjson protocols "$PROTOCOLS" \
  '{runtime_version: $version, cef_version: $cef, protocol_versions: $protocols, assets: {($target): {name: $name, bytes: $bytes, sha256: $sha256}}}' \
  > "$OUT/$STEM.index.json"
echo "$STEM.tar.zst: $BYTES bytes, sha256 $SHA256, protocol $PROTOCOLS"
