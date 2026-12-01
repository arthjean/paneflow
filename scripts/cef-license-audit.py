#!/usr/bin/env python3
import argparse
import html
import json
import re
import sys
from pathlib import Path

COMPATIBLE = "compatible"
INCOMPATIBLE = "incompatible"
UNCLEAR = "unclear"

FSF = "https://www.gnu.org/licenses/license-list.html"

OVERRIDES = {
    "2-dim General Purpose FFT (Fast Fourier/Cosine/Sine Transform) Package": (
        "Ooura 2-D FFT notice (use, copy and modify for any purpose; distribution granted for the original package only)",
        UNCLEAR,
    ),
    "Anti-Grain Geometry": ("AGG 2.3 permissive notice", COMPATIBLE),
    "better_any": ("Apache-2.0 OR MIT (the entry points at the crate's LICENCE-Apache)", COMPATIBLE),
    "C++ Big Interger Library": ("Public domain", COMPATIBLE),
    "CF": ("APSL-2.0", INCOMPATIBLE),
    "Darwin": ("APSL-2.0", INCOMPATIBLE),
    "Darwin configd": ("APSL-2.0", INCOMPATIBLE),
    "xnu": ("APSL-2.0", INCOMPATIBLE),
    "Windows Template Library (WTL)": ("MS-PL", INCOMPATIBLE),
    "UnRAR source for decompressing .RAR and other files.": (
        "UnRAR license (freeware; forbids using the code to re-create the RAR compression algorithm)",
        INCOMPATIBLE,
    ),
    "EasyList": ("GPL-3.0-or-later OR CC-BY-SA-3.0-or-later", COMPATIBLE),
    "ffmpeg": ("LGPL-2.1-or-later (built without --enable-gpl)", COMPATIBLE),
    "fft": ("Permissive notice (Mark Olesen)", COMPATIBLE),
    "General Purpose FFT (Fast Fourier/Cosine/Sine Transform) Package": (
        "Ooura FFT permissive notice (use, copy, modify and distribute for any purpose)",
        COMPATIBLE,
    ),
    "getopt": ("Public domain", COMPATIBLE),
    "Gregory Pietsch getopt": ("Public domain", COMPATIBLE),
    "gtk": ("LGPL-2.0-or-later", COMPATIBLE),
    "harfbuzz": ("Old MIT", COMPATIBLE),
    "hunspell": ("MPL-1.1 OR GPL-2.0-or-later OR LGPL-2.1-or-later (upstream tri-license)", COMPATIBLE),
    "Mozilla Personal Security Manager": ("MPL-1.1 OR GPL-2.0-or-later OR LGPL-2.1-or-later", COMPATIBLE),
    "ISimpleDOM COM interfaces for accessibility": ("MPL-1.1 OR GPL-2.0-or-later OR LGPL-2.1-or-later", COMPATIBLE),
    "url_parse": ("BSD-3-Clause, with MPL-1.1 OR GPL-2.0-or-later OR LGPL-2.1-or-later parts", COMPATIBLE),
    "In line A-law and u-law conversion routines": ("Public domain", COMPATIBLE),
    "The ITU G.722 codec, encode and decode part.": ("Public domain", COMPATIBLE),
    "intl-messageformat": ("BSD-3-Clause", COMPATIBLE),
    "LibTIFF": ("libtiff permissive notice", COMPATIBLE),
    "libx11": ("X11", COMPATIBLE),
    "x11proto": ("X11", COMPATIBLE),
    "LZMA SDK": ("Public domain", COMPATIBLE),
    "PFFFT: a pretty fast FFT.": ("FFTPACK BSD-style notice", COMPATIBLE),
    "spl sqrt floor": ("Public domain", COMPATIBLE),
    "sqlite": ("Public domain", COMPATIBLE),
    "V8 fork of fdlibm": ("Sun fdlibm permissive notice", COMPATIBLE),
    "Braille Translation Library": ("LGPL-3.0-or-later", COMPATIBLE),
    "Android NDK": ("Apache-2.0, BSD-3-Clause, BSD-4-Clause and others", INCOMPATIBLE),
    "ScreenAI Library": ("Apache-2.0, BSD-4-Clause and others (a library downloaded at run time)", INCOMPATIBLE),
    "DirectX-Shader-Compiler": ("NCSA, MIT and others", COMPATIBLE),
    "JSZip": ("MIT OR GPL-3.0-or-later", COMPATIBLE),
    "hyphenation-patterns": ("MIT, LGPL, MPL and others, per pattern file", COMPATIBLE),
    "WebKit": ("BSD-2-Clause, LGPL-2.0-or-later", COMPATIBLE),
}

def classify(text):
    lowered = re.sub(r"\s+", " ", text).lower()
    labels = []

    def has(*needles):
        return all(needle in lowered for needle in needles)

    if has("apache license", "version 2.0"):
        labels.append("Apache-2.0")
    if "gnu lesser general public license" in lowered:
        labels.append("LGPL-3.0-or-later" if "version 3" in lowered else "LGPL-2.1-or-later")
    elif "gnu library general public license" in lowered:
        labels.append("LGPL-2.0-or-later")
    if "mozilla public license" in lowered and "2.0" in lowered:
        labels.append("MPL-2.0")
    if "redistribution and use in source and binary forms" in lowered:
        if "all advertising materials mentioning" in lowered:
            labels.append("BSD-4-Clause")
        elif "neither the name" in lowered or "endorse or promote" in lowered:
            labels.append("BSD-3-Clause")
        else:
            labels.append("BSD-2-Clause")
    if "permission is hereby granted, free of charge" in lowered:
        labels.append("MIT")
    if "permission to use, copy, modify, and/or distribute" in lowered or (
        "permission to use, copy, modify, and distribute this software for any purpose" in lowered
    ):
        labels.append("ISC")
    if "this software is provided 'as-is'" in lowered and "altered source versions" in lowered:
        labels.append("Zlib")
    if "boost software license" in lowered:
        labels.append("BSL-1.0")
    if "unicode" in lowered and ("data files" in lowered or "unicode, inc" in lowered):
        labels.append("Unicode-3.0")
    if "independent jpeg group" in lowered:
        labels.append("IJG")
    if "creative commons attribution" in lowered:
        labels.append("CC-BY-4.0")
    if "public domain" in lowered or "cc0" in lowered:
        labels.append("Public domain")
    if not labels:
        return None
    verdict = INCOMPATIBLE if "BSD-4-Clause" in labels else COMPATIBLE
    return ", ".join(dict.fromkeys(labels)), verdict


def components(credits):
    text = Path(credits).read_text(encoding="utf-8")
    pattern = re.compile(
        r'<div class="product">\s*<span class="title">(.*?)</span>.*?<div class="license">\s*<pre>(.*?)</pre>',
        re.S,
    )
    for title, body in pattern.findall(text):
        yield html.unescape(title).strip(), html.unescape(body)


def cell(value):
    return value.replace("|", "\\|")


def manifest_value(manifest, key):
    match = re.search(rf'^{key} = "(.*)"$', Path(manifest).read_text(encoding="utf-8"), re.M)
    if not match:
        sys.exit(f"{manifest} has no {key}")
    return match.group(1)


def read_graph(paths):
    graph = set()
    for path in paths:
        for line in Path(path).read_text(encoding="utf-8").splitlines():
            line = line.strip()
            if line:
                graph.add(line)
    if not graph:
        sys.exit("the build graph lists no source directory: " + ", ".join(paths))
    return graph


def in_graph(directories, graph):
    if directories is None:
        return True
    return any(
        entry == directory or entry.startswith(directory + "/")
        for directory in directories
        for entry in graph
    )


def presence(title, directories, graph):
    if directories is None:
        return "unknown (no directory recorded, counted as present)"
    shown = ", ".join(f"`{d}`" for d in directories)
    return f"yes ({shown})" if in_graph(directories, graph) else f"no ({shown})"


def main():
    parser = argparse.ArgumentParser(
        description=(
            "Classify every component license of a CEF distribution against GPL-3.0-or-later, "
            "write the notices for every component the distribution's CREDITS.html lists, and judge "
            "the verdict only on the flagged components whose source directory is in the build graph "
            "of //cef:libcef."
        ),
        epilog=(
            "example: scripts/cef-license-audit.py native/cef/sdk/156.0.31/cef_linux_x86_64/CREDITS.html "
            "--graph native/cef/sdk/156.0.31/cef_linux_x86_64/paneflow/build-graph.txt "
            "--credits-dirs native/cef/sdk/156.0.31/cef_linux_x86_64/paneflow/credits-dirs.json"
        ),
    )
    parser.add_argument("credits", help="CREDITS.html of the unpacked CEF distribution")
    parser.add_argument(
        "--graph",
        action="append",
        required=True,
        help="build-graph.txt of a target's distribution (repeat for each target; the union is used)",
    )
    parser.add_argument(
        "--credits-dirs",
        required=True,
        help="credits-dirs.json of the distribution: the source directories of each credited component",
    )
    parser.add_argument("--manifest", default="native/cef/manifest.toml")
    parser.add_argument("--notices", default="native/cef/THIRD_PARTY_NOTICES.md")
    parser.add_argument("--audit", default="native/cef/license-audit.toml")
    parser.add_argument("--check", action="store_true", help="fail when the written files differ from what this run produces")
    parser.add_argument(
        "--verdict-only",
        action="store_true",
        help="print the verdict and fail when it is not compatible, writing nothing",
    )
    args = parser.parse_args()

    cef_version = manifest_value(args.manifest, "cef_version")
    graph = read_graph(args.graph)
    credits_dirs = json.loads(Path(args.credits_dirs).read_text(encoding="utf-8"))
    rows = []
    unclassified = []
    for title, body in components(args.credits):
        if title in OVERRIDES:
            label, verdict = OVERRIDES[title]
        else:
            found = classify(body)
            if found is None:
                unclassified.append(title)
                continue
            label, verdict = found
        rows.append((title, label, verdict))
    if unclassified:
        sys.exit("no license rule matches: " + ", ".join(unclassified))

    flagged = [row for row in rows if row[2] != COMPATIBLE]
    built = [row for row in flagged if in_graph(credits_dirs.get(row[0]), graph)]
    linux_blockers = [title for title, _, verdict in built if verdict == INCOMPATIBLE]
    linux_unclear = [title for title, _, verdict in built if verdict == UNCLEAR]
    verdict = "blocked" if linux_blockers or linux_unclear else "compatible"

    if args.verdict_only:
        if verdict != "compatible":
            sys.exit(
                f"CEF {cef_version}: license verdict blocked by components in the build graph: "
                + ", ".join(linux_blockers + linux_unclear)
            )
        print(f"CEF {cef_version}: {len(flagged)} flagged components, none in the build graph; verdict compatible")
        return

    lines = [
        "# CEF runtime third-party notices",
        "",
        f"The browser runtime ships the Chromium Embedded Framework {cef_version}, the",
        "`minimal` distribution pinned by [manifest.toml](manifest.toml). This file lists",
        "every component of that distribution's `CREDITS.html` with its license and its",
        f"compatibility with GPL-3.0-or-later per the FSF license list ({FSF}).",
        "It is written by `scripts/cef-license-audit.py`; rerun it after a CEF bump.",
        "",
        "The runtime archive carries `CREDITS.html` (the full license text of every",
        "component), CEF's `LICENSE.txt`, the SPDX document of the build graph",
        "(`libcef.spdx.json`) and this file under `licenses/`.",
        "",
        f"Linux runtime verdict: **{verdict}**.",
        "",
        "## Components that are not GPL-compatible or are unclear",
        "",
        "`CREDITS.html` lists every component of the Chromium source tree, built or not.",
        "A flagged component counts toward the verdict only when its source directory is",
        "in the build graph of `//cef:libcef` (`paneflow/build-graph.txt` of the",
        "distribution, written by `scripts/build-cef.sh`), and `scripts/check-cef-build-graph.sh`",
        "also refuses a `libcef.so` that holds the symbols of a forbidden component.",
        "",
        "| Component | License | Compatibility | In the build graph |",
        "|-----------|---------|---------------|--------------------|",
    ]
    for title, label, compatibility in flagged:
        lines.append(
            f"| {cell(title)} | {cell(label)} | {compatibility} | {cell(presence(title, credits_dirs.get(title), graph))} |"
        )
    lines += [
        "",
        "## Media codecs",
        "",
        "The engine is built with CEF's official Linux arguments, which leave out",
        "proprietary codecs. The decoders compiled into `libcef.so` are: VP8 and VP9",
        "(libvpx), AV1 (dav1d), Opus, Vorbis, FLAC, MP3 and PCM (FFmpeg). The containers",
        "are WebM/Matroska, MP4, Ogg, MP3, FLAC and WAV. H.264, H.265 and AAC are not",
        "included, so MP4 files that use them do not play.",
        "",
        f"## All components ({len(rows)})",
        "",
        "| Component | License | Compatibility |",
        "|-----------|---------|---------------|",
    ]
    for title, label, compatibility in rows:
        lines.append(f"| {cell(title)} | {cell(label)} | {compatibility} |")
    notices = "\n".join(lines) + "\n"

    audit_lines = [
        f'cef_version = "{cef_version}"',
        f'verdict = "{verdict}"',
        "linux_incompatible = [" + ", ".join(f'"{t}"' for t in linux_blockers) + "]",
        "linux_unclear = [" + ", ".join(f'"{t}"' for t in linux_unclear) + "]",
    ]
    audit = "\n".join(audit_lines) + "\n"

    if args.check:
        stale = [
            path
            for path, content in ((args.notices, notices), (args.audit, audit))
            if not Path(path).is_file() or Path(path).read_text(encoding="utf-8") != content
        ]
        if stale:
            sys.exit("out of date: " + ", ".join(stale))
        return
    Path(args.notices).write_text(notices, encoding="utf-8")
    Path(args.audit).write_text(audit, encoding="utf-8")
    print(f"{len(rows)} components, {len(flagged)} flagged, {len(built)} in the build graph, Linux verdict {verdict}")

if __name__ == "__main__":
    main()
