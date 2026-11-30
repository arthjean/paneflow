#!/usr/bin/env python3
import argparse
import html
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

LINUX_RUNTIME = {
    "UnRAR source for decompressing .RAR and other files.": "third_party/unrar",
    "2-dim General Purpose FFT (Fast Fourier/Cosine/Sine Transform) Package": "third_party/fft2d",
    "CF": None,
    "Darwin": None,
    "Darwin configd": None,
    "xnu": None,
    "Windows Template Library (WTL)": None,
    "Android NDK": None,
    "ScreenAI Library": None,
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


def main():
    parser = argparse.ArgumentParser(
        description="Classify every component license of a CEF distribution against GPL-3.0-or-later and write the notices and the audit verdict.",
        epilog="example: scripts/cef-license-audit.py native/cef/sdk/156.0.31/cef_linux_x86_64/CREDITS.html",
    )
    parser.add_argument("credits", help="CREDITS.html of the unpacked CEF distribution")
    parser.add_argument("--manifest", default="native/cef/manifest.toml")
    parser.add_argument("--notices", default="native/cef/THIRD_PARTY_NOTICES.md")
    parser.add_argument("--audit", default="native/cef/license-audit.toml")
    parser.add_argument("--check", action="store_true", help="fail when the written files differ from what this run produces")
    args = parser.parse_args()

    cef_version = manifest_value(args.manifest, "cef_version")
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
    linux_blockers = [title for title, _, verdict in flagged if verdict == INCOMPATIBLE and LINUX_RUNTIME.get(title)]
    linux_unclear = [title for title, _, verdict in flagged if verdict == UNCLEAR and LINUX_RUNTIME.get(title)]
    verdict = "blocked" if linux_blockers or linux_unclear else "compatible"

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
        "component), CEF's `LICENSE.txt` and this file under `licenses/`.",
        "",
        f"Linux runtime verdict: **{verdict}**.",
        "",
        "## Components that are not GPL-compatible or are unclear",
        "",
        "Presence in the Linux runtime was read from the source paths compiled into",
        "`libcef.so` (x86_64), which ships with its debug information.",
        "",
        "| Component | License | Compatibility | In the Linux runtime |",
        "|-----------|---------|---------------|----------------------|",
    ]
    for title, label, compatibility in flagged:
        directory = LINUX_RUNTIME.get(title)
        presence = f"yes (`{directory}`)" if directory else "no"
        lines.append(f"| {cell(title)} | {cell(label)} | {compatibility} | {presence} |")
    lines += [
        "",
        "## Media codecs",
        "",
        "The official CEF builds are built without proprietary codecs. The decoders",
        "compiled into `libcef.so` (read from its symbols) are: VP8 and VP9 (libvpx),",
        "AV1 (dav1d), Opus, Vorbis, FLAC, MP3 and PCM (FFmpeg). The containers are",
        "WebM/Matroska, MP4, Ogg, MP3, FLAC and WAV. H.264, H.265 and AAC are not",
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
    print(f"{len(rows)} components, {len(flagged)} flagged, Linux verdict {verdict}")


if __name__ == "__main__":
    main()
