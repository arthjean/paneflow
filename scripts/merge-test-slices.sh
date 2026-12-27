#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "usage: scripts/merge-test-slices.sh <artifact prefix, such as windows-tests> <directory of the downloaded artifacts> <output directory>" >&2
  exit 2
fi

python=""
for candidate in python3 python; do
  if command -v "$candidate" >/dev/null 2>&1 && "$candidate" -c 'import sys; sys.exit(sys.version_info < (3, 8))' 2>/dev/null; then
    python="$candidate"
    break
  fi
done
if [ -z "$python" ]; then
  echo "::error::scripts/merge-test-slices.sh needs Python 3.8 or later on PATH" >&2
  exit 1
fi

exec "$python" - "$1" "$2" "$3" <<'PY'
import collections
import json
import pathlib
import shutil
import sys
import xml.etree.ElementTree as ET

SHOWN = 20
COUNTS = ("tests", "skipped", "failures", "errors")
prefix, downloads, output = sys.argv[1], pathlib.Path(sys.argv[2]), pathlib.Path(sys.argv[3])
output.mkdir(parents=True, exist_ok=True)
problems = []


def named(problem, tests):
    shown = "".join(f"%0A{binary} {name}" for binary, name in sorted(tests)[:SHOWN])
    more = f"%0Aand {len(tests) - SHOWN} more" if len(tests) > SHOWN else ""
    problems.append(f"{len(tests)} test(s) {problem}:{shown}{more}")


reports = sorted(downloads.glob(f"{prefix}-results-*/junit.xml"))
merged = ET.Element("testsuites", name="nextest-run")
totals = collections.Counter()
suites = {}
runs = collections.Counter()
longest = 0.0
for report in reports:
    root = ET.parse(report).getroot()
    longest = max(longest, float(root.get("time") or 0))
    totals.update({key: int(root.get(key) or 0) for key in COUNTS})
    for suite in root.iter("testsuite"):
        name = suite.get("name", "")
        if name not in suites:
            suites[name] = (ET.SubElement(merged, "testsuite", name=name), collections.Counter())
        target, counts = suites[name]
        counts.update({key: int(suite.get(key) or 0) for key in COUNTS})
        for case in suite.iter("testcase"):
            target.append(case)
            if not name.startswith("@setup-script:"):
                runs[(name, case.get("name", ""))] += 1
for element, counts in suites.values():
    element.attrib.update({key: str(counts[key]) for key in COUNTS})
merged.attrib.update({key: str(totals[key]) for key in COUNTS}, time=f"{longest:.3f}")
if reports:
    ET.ElementTree(merged).write(output / "junit.xml", encoding="utf-8", xml_declaration=True)
else:
    problems.append("no slice left a report, so no test result can be read")

listing = downloads / f"{prefix}-list" / "tests.json"
expected = set()
if listing.is_file():
    shutil.copyfile(listing, output / "tests.json")
    expected = {
        (binary, name)
        for binary, suite in json.loads(listing.read_text(encoding="utf-8"))["rust-suites"].items()
        for name, case in suite["testcases"].items()
        if case["filter-match"]["status"] == "matches"
    }
if not expected:
    problems.append("the test build left no list of tests, so nothing shows that every test ran")
elif expected - set(runs):
    named("of the list ran in no slice", expected - set(runs))
if {test for test, count in runs.items() if count > 1}:
    named("ran in more than one slice", {test for test, count in runs.items() if count > 1})

for problem in problems:
    print(f"::error::{problem}")
if problems:
    sys.exit(1)
print(f"every one of the {len(expected)} listed tests ran in exactly one of {len(reports)} slices")
PY
