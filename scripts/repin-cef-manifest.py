#!/usr/bin/env python3
import argparse
import re
import sys
from pathlib import Path

INTEGER_KEYS = {"archive_bytes", "schema_version"}
KEY = re.compile(r"^[a-z0-9_]+$")


def render(key, value):
    if key in INTEGER_KEYS:
        if not value.isdigit():
            sys.exit(f"{key} takes a whole number, not {value!r}")
        return f"{key} = {value}"
    if '"' in value or "\n" in value or "\\" in value:
        sys.exit(f"the value of {key} must not contain a quote, a backslash or a newline")
    return f'{key} = "{value}"'


def apply(lines, section, key, value):
    current = None
    matches = []
    for index, line in enumerate(lines):
        if line.startswith("["):
            current = line.strip()
            continue
        if current == section and line.startswith(f"{key} = "):
            matches.append(index)
    if len(matches) > 1:
        sys.exit(f"{key} appears {len(matches)} times in {section or 'the preamble'}")
    if matches:
        lines[matches[0]] = render(key, value)
        return
    insert_at = None
    current = None
    for index, line in enumerate(lines):
        if line.startswith("["):
            if current == section and (section is not None or insert_at is not None):
                break
            current = line.strip()
            if current == section:
                insert_at = index + 1
            continue
        if current == section and line.strip():
            insert_at = index + 1
    if insert_at is None:
        if section is None:
            sys.exit("the manifest has no preamble")
        if section not in [line.strip() for line in lines]:
            sys.exit(f"the manifest has no {section} section")
        insert_at = len(lines)
        while insert_at > 0 and not lines[insert_at - 1].strip():
            insert_at -= 1
    lines.insert(insert_at, render(key, value))


def split_pair(text, flag):
    if "=" not in text:
        sys.exit(f"{flag} expects <key>=<value>, got {text!r}")
    key, value = text.split("=", 1)
    if not KEY.match(key):
        sys.exit(f"{key!r} is not a manifest key")
    return key, value


def main():
    parser = argparse.ArgumentParser(
        description=(
            "Re-pin keys of native/cef/manifest.toml in place, keeping its layout. A key that is "
            "missing from its section is added at the end of that section."
        ),
        epilog=(
            "example: scripts/repin-cef-manifest.py --set cef_version=157.0.1+gabc1234+chromium-157.0.8100.10 "
            "--set-target x86_64-unknown-linux-gnu:built_by=paneflow"
        ),
    )
    parser.add_argument("--manifest", default="native/cef/manifest.toml")
    parser.add_argument("--set", action="append", default=[], metavar="KEY=VALUE", help="re-pin a preamble key")
    parser.add_argument(
        "--set-target",
        action="append",
        default=[],
        metavar="TARGET:KEY=VALUE",
        help='re-pin a key inside [targets."<target>"]',
    )
    args = parser.parse_args()
    if not args.set and not args.set_target:
        parser.error("no edit requested")

    path = Path(args.manifest)
    lines = path.read_text(encoding="utf-8").splitlines()
    for pair in args.set:
        key, value = split_pair(pair, "--set")
        apply(lines, None, key, value)
    for edit in args.set_target:
        if ":" not in edit:
            sys.exit(f"--set-target expects <target>:<key>=<value>, got {edit!r}")
        target, pair = edit.split(":", 1)
        key, value = split_pair(pair, "--set-target")
        apply(lines, f'[targets."{target}"]', key, value)
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
