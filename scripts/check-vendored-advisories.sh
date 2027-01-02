#!/usr/bin/env bash
set -euo pipefail

if [ "${1:-}" = "-h" ] || [ "${1:-}" = "--help" ] || [ "$#" -gt 1 ]; then
  cat <<'USAGE'
usage: scripts/check-vendored-advisories.sh [<repository>]

cargo-deny matches an advisory only to a crate that comes from a registry, so it
never reports the copies in vendor/. This check audits the published version of
each copy that a [patch.crates-io] entry of the root Cargo.toml replaces, with
the exceptions of deny-vendored.toml. The copies that GIT_COPIES names come from
Git: they are listed as not audited. Any other crate in vendor/ fails.

cargo-deny also skips a crate that [patch] takes from a Git revision, such as
async-task or calloop. This check does not cover those.
USAGE
  [ "$#" -le 1 ] && exit 0
  exit 2
fi

ROOT="$(cd "${1:-$(dirname "${BASH_SOURCE[0]}")/..}" && pwd -P)"

python=""
for candidate in python3 python; do
  if command -v "$candidate" >/dev/null 2>&1 && "$candidate" -c 'import tomllib' 2>/dev/null; then
    python="$candidate"
    break
  fi
done
if [ -z "$python" ]; then
  echo "::error::scripts/check-vendored-advisories.sh needs Python 3.11 or later on PATH" >&2
  exit 1
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir "$work/src"
touch "$work/src/lib.rs"
cp "$ROOT/Cargo.lock" "$work/Cargo.lock"

"$python" - "$ROOT" "$work/Cargo.toml" <<'PY'
import pathlib
import sys
import tomllib

CRATES_IO = {
    "crates-io",
    "https://github.com/rust-lang/crates.io-index",
    "sparse+https://index.crates.io",
}
GIT_COPIES = {
    "gpui_platform_linux": "https://github.com/zed-industries/gpui",
    "gpui_renderer_wgpu": "https://github.com/zed-industries/gpui",
}

root = pathlib.Path(sys.argv[1]).resolve()


def load(path):
    return tomllib.loads(path.read_text(encoding="utf-8"))


def normalized(source):
    return source.lower().rstrip("/").removesuffix(".git")


origins = {}
for source, entries in load(root / "Cargo.toml").get("patch", {}).items():
    for entry in entries.values():
        if isinstance(entry, dict) and "path" in entry:
            origins.setdefault((root / entry["path"]).resolve(), set()).add(normalized(source))
copies = {manifest.parent.resolve() for manifest in root.glob("vendor/**/Cargo.toml")} | origins.keys()

pins = []
refused = False
for copy in sorted(copies):
    package = load(copy / "Cargo.toml").get("package")
    if package is None:
        continue
    where = copy.relative_to(root).as_posix()
    crate = f"{package['name']} {package['version']}"
    declared = origins.get(copy, set())
    if declared & CRATES_IO:
        pins.append(f'{package["name"]} = "={package["version"]}"')
        print(f"{where}: auditing {crate} from crates.io")
    elif declared and declared == {GIT_COPIES.get(package["name"])}:
        print(f"{where}: NOT audited, {crate} is copied from Git ({GIT_COPIES[package['name']]}) and RustSec lists crates.io releases")
    else:
        refused = True
        print(
            f"::error file={where}/Cargo.toml::{where}: no advisory check knows where {crate} comes from; "
            "name its path under [patch.crates-io] in the root Cargo.toml, or, for a copy from Git, "
            "add it to GIT_COPIES in scripts/check-vendored-advisories.sh"
        )
if refused:
    sys.exit(1)

manifest = ["[package]", 'name = "vendored-advisories"', 'version = "0.0.0"', 'edition = "2024"', "", "[dependencies]", *pins, ""]
pathlib.Path(sys.argv[2]).write_text("\n".join(manifest), encoding="utf-8")
PY

cargo deny --manifest-path "$work/Cargo.toml" check --config "$ROOT/deny-vendored.toml" advisories
