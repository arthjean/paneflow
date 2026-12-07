#!/usr/bin/env bash
set -euo pipefail

ROOT="${HYGIENE_ROOT:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)}"

if [ "$#" -ne 0 ]; then
  echo "usage: scripts/check-source-hygiene.sh (HYGIENE_ROOT=<dir> scans another tree)" >&2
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
  echo "::error::scripts/check-source-hygiene.sh needs Python 3.8 or later on PATH" >&2
  exit 1
fi

exec "$python" - "$ROOT" <<'PY'
import os
import re
import subprocess
import sys

root = sys.argv[1]
skipped_prefixes = ("vendor/", "native/", "target/")
shell_shebang = re.compile(r"^#!\s*(?:/usr)?/bin/(?:env\s+)?(?:ba|da|z)?sh\b")
shellcheck_directive = re.compile(r"#\s*shellcheck\s")
heredoc_start = re.compile(r"(?<!<)<<(?!<)(-?)\s*(['\"]?)([A-Za-z_][A-Za-z0-9_]*)\2")
help_keyword = re.compile(r"^\s*\.(?:SYNOPSIS|DESCRIPTION|PARAMETER|EXAMPLE|NOTES|INPUTS|OUTPUTS|LINK)\b", re.M)
raw_string_start = re.compile(r"(?:b|c)?r(#*)\"")
char_literal = re.compile(r"'(?:\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]{1,6}\}|['\"\\nrt0])|[^'\\\n])'")
test_cfg = re.compile(r"#\[\s*cfg\s*\([^\]]*\btest\b")
module_head = re.compile(r"(?:^|\s)(?:pub(?:\s*\([^)]*\))?\s+)?mod\s+[A-Za-z_][A-Za-z0-9_]*\s*$")

errors = []


def report(path, line, message):
    errors.append((path, line, message))


def tracked_files():
    listed = subprocess.run(
        ["git", "-C", root, "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
        check=True,
        capture_output=True,
    ).stdout.decode("utf-8", "replace")
    for relative in sorted(set(filter(None, listed.split("\0")))):
        if relative.startswith(skipped_prefixes) or "/vendor/" in relative or "/node_modules/" in relative:
            continue
        if os.path.isfile(os.path.join(root, relative)):
            yield relative


def read(relative):
    with open(os.path.join(root, relative), encoding="utf-8", errors="replace", newline=None) as handle:
        return handle.read()


def is_ident(char):
    return char.isalnum() or char == "_"


def blank(chars, start, end):
    for index in range(start, end):
        if chars[index] != "\n":
            chars[index] = " "


def lex_rust(text):
    chars = list(text)
    comments = []
    index = 0
    length = len(text)
    line = 1
    while index < length:
        char = text[index]
        if char == "\n":
            line += 1
            index += 1
            continue
        if text.startswith("//", index):
            end = text.find("\n", index)
            end = length if end < 0 else end
            comments.append(line)
            blank(chars, index, end)
            index = end
            continue
        if text.startswith("/*", index):
            depth = 1
            end = index + 2
            while end < length and depth:
                if text.startswith("/*", end):
                    depth += 1
                    end += 2
                elif text.startswith("*/", end):
                    depth -= 1
                    end += 2
                else:
                    end += 1
            comments.append(line)
            line += text.count("\n", index, end)
            blank(chars, index, end)
            index = end
            continue
        starts_token = index == 0 or not is_ident(text[index - 1])
        raw = raw_string_start.match(text, index) if starts_token else None
        if raw:
            closing = '"' + raw.group(1)
            end = text.find(closing, raw.end())
            end = length if end < 0 else end + len(closing)
            line += text.count("\n", index, end)
            blank(chars, raw.end(), max(raw.end(), end - len(closing)))
            index = end
            continue
        if char == '"' or (starts_token and char in "bc" and text.startswith('"', index + 1)):
            start = index + 1 if char == '"' else index + 2
            end = start
            while end < length and text[end] != '"':
                end += 2 if text[end] == "\\" else 1
            line += text.count("\n", index, end)
            blank(chars, start, min(end, length))
            index = end + 1
            continue
        if char == "'" or (starts_token and char == "b" and text.startswith("'", index + 1)):
            quote = index if char == "'" else index + 1
            literal = char_literal.match(text, quote)
            if literal:
                blank(chars, quote + 1, literal.end() - 1)
                index = literal.end()
                continue
            index = quote + 1
            continue
        if is_ident(char):
            while index < length and is_ident(text[index]):
                index += 1
            continue
        index += 1
    return comments, "".join(chars)


def skip_attribute(code, index):
    depth = 0
    length = len(code)
    while index < length:
        if code[index] == "[":
            depth += 1
        elif code[index] == "]":
            depth -= 1
            if depth == 0:
                return index + 1
        index += 1
    return length


def declares_test_module(head):
    attributes_end = head.rfind("]") + 1
    return bool(test_cfg.search(head[:attributes_end])) and bool(module_head.search(head[attributes_end:]))


def items_after_test_modules(relative, code):
    line_starts = [0]
    for position, char in enumerate(code):
        if char == "\n":
            line_starts.append(position + 1)

    def line_of(position):
        low, high = 0, len(line_starts) - 1
        while low < high:
            middle = (low + high + 1) // 2
            if line_starts[middle] <= position:
                low = middle
            else:
                high = middle - 1
        return low + 1

    depth = 0
    closed_test = {}
    open_items = []
    at_boundary = True
    head_start = None
    index = 0
    length = len(code)
    while index < length:
        char = code[index]
        if char.isspace():
            index += 1
            continue
        if at_boundary:
            head_start = index
            at_boundary = False
        if char == "#" and code.startswith("[", index + 1) or code.startswith("#![", index):
            index = skip_attribute(code, index)
            continue
        if char == "{":
            is_test_module = declares_test_module(code[head_start:index] if head_start is not None else "")
            if depth in closed_test and not is_test_module:
                report(relative, line_of(head_start), f"an item follows the test module that ends on line {closed_test[depth]} (RULES.md R6.3)")
                closed_test.pop(depth)
            open_items.append(is_test_module)
            depth += 1
            at_boundary = True
            head_start = None
            index += 1
            continue
        if char == "}":
            for deeper in [held for held in closed_test if held >= depth]:
                closed_test.pop(deeper)
            depth = max(depth - 1, 0)
            was_test_module = open_items.pop() if open_items else False
            if was_test_module:
                closed_test.setdefault(depth, line_of(index))
            at_boundary = True
            head_start = None
            index += 1
            continue
        if char == ";":
            if depth in closed_test and head_start is not None and not declares_test_module(code[head_start:index]):
                report(relative, line_of(head_start), f"an item follows the test module that ends on line {closed_test[depth]} (RULES.md R6.3)")
                closed_test.pop(depth)
            at_boundary = True
            head_start = None
            index += 1
            continue
        index += 1


def check_rust(relative):
    comments, code = lex_rust(read(relative))
    for line in comments:
        report(relative, line, "a comment in Rust code (RULES.md R6.1)")
    items_after_test_modules(relative, code)


def trailing_comment(line, state, quotes, escape):
    index = 0
    length = len(line)
    previous = " "
    while index < length:
        char = line[index]
        if state["quote"]:
            if escape and char == escape and state["quote"] == '"':
                index += 2
                previous = "x"
                continue
            if char == state["quote"]:
                if state["quote"] == "'" and escape is None and line.startswith("''", index):
                    index += 2
                    continue
                state["quote"] = None
            index += 1
            previous = char
            continue
        if escape and char == escape:
            index += 2
            previous = "x"
            continue
        if char in quotes:
            state["quote"] = char
        elif char == "#" and previous.isspace():
            return index
        previous = char
        index += 1
    return None


def check_shell(relative, text):
    state = {"quote": None}
    terminator = None
    strip_tabs = False
    for number, line in enumerate(text.split("\n"), 1):
        if terminator is not None:
            candidate = line.lstrip("\t") if strip_tabs else line
            if candidate == terminator:
                terminator = None
            continue
        if number == 1 and line.startswith("#!"):
            continue
        quoted_at_start = state["quote"] is not None
        position = trailing_comment(line, state, "'\"", "\\")
        if position is not None and not quoted_at_start:
            if not shellcheck_directive.match(line[position:]):
                report(relative, number, "a comment in a shell script (RULES.md R6.1)")
        elif position is not None:
            report(relative, number, "a comment in a shell script (RULES.md R6.1)")
        if state["quote"] is None:
            heredoc = heredoc_start.search(line)
            if heredoc:
                strip_tabs = heredoc.group(1) == "-"
                terminator = heredoc.group(3)


def check_powershell(relative, text):
    state = {"quote": None}
    here_string = None
    block = None
    for number, line in enumerate(text.split("\n"), 1):
        stripped = line.strip()
        if here_string is not None:
            if line.startswith(here_string):
                here_string = None
            continue
        if block is not None:
            block[1].append(line)
            if "#>" in line:
                if not help_keyword.search("\n".join(block[1])):
                    report(relative, block[0], "a block comment that is not comment-based help (RULES.md R6.1)")
                block = None
            continue
        if state["quote"] is None and stripped.startswith("<#"):
            if "#>" in stripped[2:]:
                if not help_keyword.search(stripped):
                    report(relative, number, "a block comment that is not comment-based help (RULES.md R6.1)")
            else:
                block = (number, [line])
            continue
        if state["quote"] is None and stripped.startswith("#Requires"):
            continue
        position = trailing_comment(line, state, "'\"", "`")
        if position is not None:
            report(relative, number, "a comment in a PowerShell script (RULES.md R6.1)")
        if state["quote"] is None and re.search(r"@['\"]\s*$", line):
            here_string = "'@" if line.rstrip().endswith("'") else '"@'


rust_files = shell_files = powershell_files = 0
for relative in tracked_files():
    if relative.endswith(".rs"):
        rust_files += 1
        check_rust(relative)
        continue
    if relative.endswith((".ps1", ".psm1")):
        powershell_files += 1
        check_powershell(relative, read(relative))
        continue
    name = relative.rsplit("/", 1)[-1]
    if relative.endswith(".sh") or "." not in name:
        text = read(relative)
        if relative.endswith(".sh") or shell_shebang.match(text):
            shell_files += 1
            check_shell(relative, text)

for path, line, message in errors:
    print(f"::error file={path},line={line}::{path}:{line}: {message}")
if errors:
    print(f"{len(errors)} source hygiene error(s); vendored code under vendor/ and generated code under native/ are exempt")
    sys.exit(1)
print(f"no comment and no item after a test module in {rust_files} Rust, {shell_files} shell and {powershell_files} PowerShell file(s)")
PY
