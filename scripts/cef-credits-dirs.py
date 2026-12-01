#!/usr/bin/env python3
import argparse
import json
import sys
from pathlib import Path


def main():
    parser = argparse.ArgumentParser(
        description=(
            "Write the source directories of every component that Chromium's CREDITS.html lists, "
            "keyed by the component name the credits show, from the README.chromium metadata that "
            "tools/licenses/licenses.py reads. scripts/cef-license-audit.py uses it to tell whether "
            "a flagged component is in the build graph."
        ),
        epilog="example: scripts/cef-credits-dirs.py --chromium-src /work/chromium_git/chromium/src credits-dirs.json",
    )
    parser.add_argument("--chromium-src", required=True, help="root of the Chromium checkout")
    parser.add_argument("output", help="JSON file to write")
    args = parser.parse_args()

    src = Path(args.chromium_src).resolve()
    sys.path.insert(0, str(src / "tools" / "licenses"))
    sys.path.insert(0, str(src / "build"))
    import licenses

    options = argparse.Namespace(
        extra_third_party_dirs=[],
        extra_allowed_dirs=[],
        exclude_dirs=[],
        scan_root=str(src),
        target_os="linux",
        gn_out_dir=None,
        gn_target=None,
        enable_warnings=False,
        shipped_only=True,
    )
    metadatas, _ = licenses._DiscoverMetadatas(options)
    directories = {}
    for metadata in metadatas[1:]:
        directories.setdefault(metadata["Name"], set()).add(metadata["dir"].replace("\\", "/"))
    result = {name: sorted(dirs) for name, dirs in sorted(directories.items())}
    Path(args.output).write_text(json.dumps(result, indent=1, sort_keys=True) + "\n", encoding="utf-8")
    print(f"{len(result)} components with their directories in {args.output}")


if __name__ == "__main__":
    main()
