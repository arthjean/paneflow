#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd -P)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd -P)"

VERSION=""
ARCH=""
TARGET_DIR=""

usage() {
    cat >&2 <<EOF
Usage: $0 --version <ver> --arch {aarch64|x86_64} [--target-dir <path>]
EOF
}

die() {
    echo "error: $*" >&2
    exit 1
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --version)
            [ "$#" -ge 2 ] || die "--version requires an argument"
            VERSION="$2"
            shift 2
            ;;
        --arch)
            [ "$#" -ge 2 ] || die "--arch requires an argument"
            ARCH="$2"
            shift 2
            ;;
        --target-dir)
            [ "$#" -ge 2 ] || die "--target-dir requires an argument"
            TARGET_DIR="$2"
            shift 2
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            usage
            die "unknown argument: $1"
            ;;
    esac
done

[ -n "$VERSION" ] || { usage; die "--version is required"; }
[ -n "$ARCH" ]    || { usage; die "--arch is required"; }

case "$ARCH" in
    aarch64) TRIPLE="aarch64-apple-darwin" ;;
    x86_64)  TRIPLE="x86_64-apple-darwin"  ;;
    *)       die "--arch must be 'aarch64' or 'x86_64' (got '$ARCH')" ;;
esac

if [ -z "$TARGET_DIR" ]; then
    TARGET_DIR="$REPO_ROOT/target/$TRIPLE/release"
fi

BIN="$TARGET_DIR/paneflow"
HOST_BIN="$TARGET_DIR/paneflow-server"
INFO_PLIST_SRC="$REPO_ROOT/assets/Info.plist"
ICNS_SRC="$REPO_ROOT/assets/PaneFlow.icns"

[ -f "$BIN" ]              || die "release binary not found at $BIN (did you run 'cargo build --release --target $TRIPLE -p paneflow-app -p paneflow-server'?)"
[ -f "$HOST_BIN" ]         || die "host binary not found at $HOST_BIN (did you run 'cargo build --release --target $TRIPLE -p paneflow-app -p paneflow-server'?)"
[ -f "$INFO_PLIST_SRC" ]   || die "Info.plist template not found at $INFO_PLIST_SRC"
[ -f "$ICNS_SRC" ]         || die "PaneFlow.icns not found at $ICNS_SRC (scripts/build-icons.sh generates it from the macOS icon master)"
CRATE_LICENSES="$("$SCRIPT_DIR/require-crate-licenses.sh" "$TRIPLE")" || die "crate licenses for $TRIPLE are missing"

for binary in "$BIN" "$HOST_BIN"; do
    name="$(basename "$binary")"
    reported="$("$binary" --version)" || die "$binary --version failed"
    [ "$reported" = "$name $VERSION" ] \
        || die "$binary reports '$reported', expected '$name $VERSION': rebuild it from the tagged source before bundling"
done

APP="$REPO_ROOT/dist/PaneFlow.app"
CONTENTS="$APP/Contents"
MACOS_DIR="$CONTENTS/MacOS"
RESOURCES_DIR="$CONTENTS/Resources"

rm -rf "$APP"
mkdir -p "$MACOS_DIR" "$RESOURCES_DIR"

install -m 0755 "$BIN" "$MACOS_DIR/paneflow"
install -m 0755 "$HOST_BIN" "$MACOS_DIR/paneflow-server"
install -m 0755 "$TARGET_DIR/paneflow-net-tailscale" "$MACOS_DIR/paneflow-net-tailscale"
install -m 0644 "$TARGET_DIR/NET_TAILSCALE_LICENSES.txt" "$RESOURCES_DIR/NET_TAILSCALE_LICENSES.txt"
install -m 0644 "$ICNS_SRC" "$RESOURCES_DIR/PaneFlow.icns"
install -m 0644 "$REPO_ROOT/LICENSE" "$RESOURCES_DIR/LICENSE"
install -m 0644 "$REPO_ROOT/THIRD_PARTY_NOTICES.md" "$RESOURCES_DIR/APP_THIRD_PARTY_NOTICES.md"
install -m 0644 "$REPO_ROOT/native/libghostty/THIRD_PARTY_NOTICES.md" "$RESOURCES_DIR/THIRD_PARTY_NOTICES.md"
install -m 0644 "$CRATE_LICENSES" "$RESOURCES_DIR/CRATE_LICENSES.md"

sed -e "s/@VERSION@/$VERSION/g" "$INFO_PLIST_SRC" > "$CONTENTS/Info.plist"
chmod 0644 "$CONTENTS/Info.plist"

bash "$SCRIPT_DIR/build-dock-tile-plugin.sh" \
    --target "$TRIPLE" \
    --version "$VERSION" \
    --out "$CONTENTS/PlugIns"

echo "Built bundle: $APP ($ARCH, v$VERSION)"
