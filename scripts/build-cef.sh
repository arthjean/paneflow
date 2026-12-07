#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
MANIFEST="$ROOT/native/cef/manifest.toml"
DEPOT_TOOLS_URL="${CEF_DEPOT_TOOLS_URL:-https://chromium.googlesource.com/chromium/tools/depot_tools.git}"
STEPS=(fetch patch configure graph compile check metadata package)
TARGET=""
WORK=""
OUT=""
FROM="fetch"
TO="package"

usage() {
  cat <<'USAGE'
usage: build-cef.sh --target <triple> --work <dir> --out <dir>
                    [--from <step>] [--to <step>] [--manifest <path>]

Builds the minimal CEF distribution of one target from the CEF commit pinned
by native/cef/manifest.toml, with the GN arguments of
native/cef/gn-defines/<target>.txt and the patches of native/cef/patches/series.
A Linux target builds inside the Ubuntu 22.04 build container; the macOS
target builds on an Apple silicon Mac with Xcode. Either needs about 200 GB in
<work>. Steps, in order:

  fetch      depot_tools, bootstrapped without updating it, then CEF and
             Chromium at the pinned commit (automate-git.py, no build)
  patch      native/cef/patches, all checked before any is applied
  configure  cef_create_projects.sh with the tracked GN arguments
  graph      the source directories of //cef:libcef, checked against
             native/cef/forbidden-components.tsv before anything compiles
  compile    libcef and chrome_sandbox (Linux), cefclient and with it the
             framework and libcef_sandbox.dylib (macOS)
  check      the engine's symbols (libcef.so, or the framework's dSYM on
             macOS) against the same forbidden components
  metadata   paneflow/: the build graph, the credits' directories, the SPDX
             document of the build graph and build-info.json
  package    make_distrib.py --minimal, then <out>/<asset>.tar.bz2 and .sha256

The archive's top directory keeps CEF's own name,
cef_binary_<cef version>_<platform>_minimal, which the cef-dll-sys build script
parses; the file is named with every + of that name turned into -, since a
GitHub release renames special characters in asset names.

example:
  scripts/build-cef.sh --target x86_64-unknown-linux-gnu --work /work --out "$PWD/cef-dist"
USAGE
}

fail() {
  echo "::error::build-cef: $*" >&2
  exit 1
}

while (($#)); do
  case "$1" in
    --target) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; TARGET="$2"; shift 2 ;;
    --work) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; WORK="$2"; shift 2 ;;
    --out) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; OUT="$2"; shift 2 ;;
    --from) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; FROM="$2"; shift 2 ;;
    --to) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; TO="$2"; shift 2 ;;
    --manifest) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; MANIFEST="$2"; shift 2 ;;
    -h | --help) usage; exit 0 ;;
    *) echo "unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done

[[ -n "$TARGET" && -n "$WORK" && -n "$OUT" ]] || { usage >&2; exit 2; }
[[ -f "$MANIFEST" ]] || fail "$MANIFEST does not exist"

step_index() {
  local i
  for i in "${!STEPS[@]}"; do
    [[ "${STEPS[$i]}" == "$1" ]] && { echo "$i"; return; }
  done
  fail "unknown step $1 (one of ${STEPS[*]})"
}
FIRST="$(step_index "$FROM")"
LAST="$(step_index "$TO")"
((FIRST <= LAST)) || fail "--from $FROM comes after --to $TO"

manifest_string() {
  sed -n "s/^$1 = \"\(.*\)\"$/\1/p" "$MANIFEST" | head -1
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

OS=linux
case "$TARGET" in
  x86_64-unknown-linux-gnu) ARCH=x64; ARCH_FLAG=--x64-build; PGO=(--with-pgo-profiles); SYSROOT="" ;;
  aarch64-unknown-linux-gnu) ARCH=arm64; ARCH_FLAG=--arm64-build; PGO=(); SYSROOT=arm64 ;;
  aarch64-apple-darwin) OS=mac; ARCH=arm64; ARCH_FLAG=--arm64-build; PGO=(--with-pgo-profiles); SYSROOT="" ;;
  *) fail "$TARGET is not a target this build knows" ;;
esac

CEF_VERSION="$(manifest_string cef_version)"
CEF_COMMIT="$(manifest_string cef_commit)"
CEF_BRANCH="$(manifest_string cef_branch)"
PLATFORM="$(target_value cef_platform)"
[[ -n "$CEF_VERSION" && -n "$PLATFORM" ]] || fail "$MANIFEST pins no CEF version or platform for $TARGET"
[[ "$CEF_COMMIT" =~ ^[0-9a-f]{40}$ ]] || fail "cef_commit in $MANIFEST is not a full commit id"
[[ "$CEF_BRANCH" =~ ^[0-9]+$ ]] || fail "cef_branch in $MANIFEST is not a CEF branch number"
[[ "$CEF_VERSION" == *"+g${CEF_COMMIT:0:7}+"* ]] || fail "cef_version $CEF_VERSION does not name cef_commit $CEF_COMMIT"
DEFINES_FILE="$ROOT/native/cef/gn-defines/$TARGET.txt"
[[ -f "$DEFINES_FILE" ]] || fail "$DEFINES_FILE does not exist"
GN_DEFINES="$(grep -v '^[[:space:]]*$' "$DEFINES_FILE" | tr '\n' ' ')"
GN_DEFINES="${GN_DEFINES% }"
[[ "$GN_DEFINES" == *safe_browsing_use_unrar=false* ]] || fail "$DEFINES_FILE does not turn off UnRAR"

DIST_NAME="cef_binary_${CEF_VERSION}_${PLATFORM}_minimal"
ASSET_STEM="${DIST_NAME//+/-}"
DOWNLOAD="$WORK/chromium_git"
SRC="$DOWNLOAD/chromium/src"
OUT_DIR="out/Release_GN_$ARCH"
META="$WORK/paneflow-$TARGET"
if [[ "$OS" == mac ]]; then
  COMPILE_TARGETS=(cefclient)
  GRAPH_TARGET=//cef:cef_framework
  ENGINE_SYMBOLS="$SRC/$OUT_DIR/Chromium Embedded Framework.dSYM/Contents/Resources/DWARF/Chromium Embedded Framework"
  STAGED_ENGINE="Release/Chromium Embedded Framework.framework/Chromium Embedded Framework"
  export DEVELOPER_DIR="${DEVELOPER_DIR:-$(xcode-select -p)}"
else
  COMPILE_TARGETS=(cefsimple chrome_sandbox)
  GRAPH_TARGET=//cef:libcef
  ENGINE_SYMBOLS="$SRC/$OUT_DIR/libcef.so"
  STAGED_ENGINE="Release/libcef.so"
fi
mkdir -p "$WORK" "$OUT"
OUT="$(cd "$OUT" && pwd -P)"
export PATH="$WORK/depot_tools:$PATH" DEPOT_TOOLS_UPDATE=0 GN_DEFINES
[[ -n "$SYSROOT" ]] && export CEF_INSTALL_SYSROOT="$SYSROOT"

run_step() {
  local index
  index="$(step_index "$1")"
  ((index >= FIRST && index <= LAST))
}

if run_step fetch; then
  echo "== fetch CEF $CEF_VERSION ($CEF_COMMIT, branch $CEF_BRANCH)"
  if [[ ! -d "$WORK/depot_tools/.git" ]]; then
    git clone --quiet "$DEPOT_TOOLS_URL" "$WORK/depot_tools"
  fi
  "$WORK/depot_tools/ensure_bootstrap"
  [[ -s "$WORK/depot_tools/python3_bin_reldir.txt" ]] \
    || fail "depot_tools did not bootstrap its Python, which gn needs (DEPOT_TOOLS_UPDATE=0 skips it in update_depot_tools)"
  automate="$WORK/automate-git.py"
  curl --fail --silent --show-error --location --retry 5 --retry-all-errors \
    --output "$automate" \
    "https://raw.githubusercontent.com/chromiumembedded/cef/$CEF_COMMIT/tools/automate/automate-git.py"
  python3 "$automate" --download-dir="$DOWNLOAD" --depot-tools-dir="$WORK/depot_tools" \
    --branch="$CEF_BRANCH" --checkout="$CEF_COMMIT" --no-build --no-distrib \
    --no-chromium-history "${PGO[@]}" "$ARCH_FLAG"
  actual="$(git -C "$SRC/cef" rev-parse HEAD)"
  [[ "$actual" == "$CEF_COMMIT" ]] || fail "automate-git checked out CEF $actual, not $CEF_COMMIT"
fi

if run_step patch; then
  echo "== patch"
  "$ROOT/scripts/cef-apply-patches.sh" "$SRC"
fi

if run_step configure; then
  echo "== configure $OUT_DIR with: $GN_DEFINES"
  (cd "$SRC/cef" && ./cef_create_projects.sh)
  grep -q '^safe_browsing_use_unrar = false' "$SRC/$OUT_DIR/args.gn" \
    || grep -q '^safe_browsing_use_unrar=false' "$SRC/$OUT_DIR/args.gn" \
    || fail "$OUT_DIR/args.gn does not carry safe_browsing_use_unrar=false"
fi

if run_step graph; then
  echo "== graph of $GRAPH_TARGET"
  mkdir -p "$META"
  (cd "$SRC" && gn desc "$OUT_DIR" "$GRAPH_TARGET" deps --all --as=buildfile) > "$META/deps.txt"
  awk -v root="$SRC/" '
    index($0, root) == 1 && $0 ~ /\/BUILD\.gn$/ {
      path = substr($0, length(root) + 1)
      sub(/\/BUILD\.gn$/, "", path)
      print path
    }
  ' "$META/deps.txt" | LC_ALL=C sort -u > "$META/build-graph.txt"
  [[ -s "$META/build-graph.txt" ]] || fail "gn desc listed no source directory for $GRAPH_TARGET"
  "$ROOT/scripts/check-cef-build-graph.sh" --graph "$META/build-graph.txt"
fi

if run_step compile; then
  echo "== compile"
  (cd "$SRC" && autoninja -C "$OUT_DIR" "${COMPILE_TARGETS[@]}")
fi

if run_step check; then
  echo "== symbols of $(basename "$ENGINE_SYMBOLS")"
  "$ROOT/scripts/check-cef-build-graph.sh" --library "$ENGINE_SYMBOLS"
fi

if run_step metadata; then
  echo "== metadata"
  mkdir -p "$META"
  [[ -s "$META/build-graph.txt" ]] || fail "$META/build-graph.txt is missing: run the graph step first"
  python3 "$ROOT/scripts/cef-credits-dirs.py" --chromium-src "$SRC" "$META/credits-dirs.json"
  (cd "$SRC" && python3 tools/licenses/licenses.py license_file --format spdx \
    --target-os="$OS" --gn-out-dir "$OUT_DIR" --gn-target "$GRAPH_TARGET" \
    --spdx-doc-name "CEF $CEF_VERSION libcef $TARGET" "$META/libcef.spdx.json")
  jq -e '.packages | length > 0' "$META/libcef.spdx.json" >/dev/null || fail "the SPDX document lists no package"
  jq -n \
    --arg cef_version "$CEF_VERSION" \
    --arg cef_commit "$CEF_COMMIT" \
    --arg target "$TARGET" \
    --arg platform "$PLATFORM" \
    --arg gn_defines "$GN_DEFINES" \
    --arg patches "$(cd "$ROOT/native/cef/patches" && sha256sum series ./*.patch)" \
    --arg run "${GITHUB_SERVER_URL:-}/${GITHUB_REPOSITORY:-}/actions/runs/${GITHUB_RUN_ID:-local}" \
    '{schema: 1, built_by: "paneflow", cef_version: $cef_version, cef_commit: $cef_commit, target: $target, cef_platform: $platform, gn_defines: $gn_defines, patches: $patches, run: $run}' \
    > "$META/build-info.json"
fi

if run_step package; then
  echo "== package $DIST_NAME as $ASSET_STEM.tar.bz2"
  [[ -f "$META/build-info.json" ]] || fail "$META/build-info.json is missing: run the metadata step first"
  distrib="$WORK/distrib-$TARGET"
  rm -rf "$distrib"
  (cd "$SRC/cef/tools" && python3 make_distrib.py --output-dir "$distrib" --minimal --ninja-build \
    "$ARCH_FLAG" --allow-partial --no-archive --no-docs)
  staged="$distrib/$DIST_NAME"
  [[ -d "$staged" ]] || fail "make_distrib.py produced no $DIST_NAME in $distrib"
  [[ -f "$staged/$STAGED_ENGINE" && -f "$staged/CREDITS.html" ]] || fail "$staged has no $STAGED_ENGINE or CREDITS.html"
  "$ROOT/scripts/check-cef-build-graph.sh" --library "$ENGINE_SYMBOLS"
  mkdir -p "$staged/paneflow"
  cp "$META/build-graph.txt" "$META/credits-dirs.json" "$META/libcef.spdx.json" "$META/build-info.json" "$staged/paneflow/"
  archive="$OUT/$ASSET_STEM.tar.bz2"
  rm -f "$archive" "$archive.sha256"
  compressor=bzip2
  command -v lbzip2 >/dev/null && compressor=lbzip2
  if tar --version 2>/dev/null | grep -q 'GNU tar'; then
    tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@${SOURCE_DATE_EPOCH:-0}" \
      -I "$compressor" -C "$distrib" -cf "$archive" "$DIST_NAME"
  else
    find "$distrib/$DIST_NAME" -exec touch -h -t 197001010000.00 {} +
    (cd "$distrib" && find "$DIST_NAME" | LC_ALL=C sort \
      | tar --uid 0 --gid 0 --numeric-owner -n -cf - -T - | "$compressor" -c > "$archive")
  fi
  (cd "$OUT" && sha256sum "$ASSET_STEM.tar.bz2" > "$ASSET_STEM.tar.bz2.sha256")
  cp "$META/build-graph.txt" "$OUT/$ASSET_STEM.build-graph.txt"
  cp "$META/libcef.spdx.json" "$OUT/$ASSET_STEM.spdx.json"
  echo "$ASSET_STEM.tar.bz2: $(wc -c < "$archive" | tr -d ' ') bytes, sha256 $(cut -d' ' -f1 "$archive.sha256")"
fi
