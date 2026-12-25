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
import json
import os
import re
import subprocess
import sys

root = sys.argv[1]
skipped_prefixes = ("vendor/", "native/", "target/")
shell_shebang = re.compile(r"^#!\s*(?:/usr)?/bin/(?:env\s+)?(?:ba|da|z)?sh\b")
shellcheck_directive = re.compile(r"#\s*shellcheck\s")
heredoc_start = re.compile(r"(?<!<)<<(?!<)(-?)\s*(['\"]?)([A-Za-z_][A-Za-z0-9_]*)\2")
yaml_block = re.compile(r"^(\s*)(?:-\s+)?([A-Za-z0-9_.\-]+)\s*:\s*[|>][-+0-9]*\s*$")
tool_comment = re.compile(r"#\s*(?:shellcheck\s|zizmor:)")
pinned_version = re.compile(r"\buses:\s*\S+@[0-9a-f]{40}\s+#\s*\S+\s*$")
config_names = (".gitignore", ".gitattributes", ".git-blame-ignore-revs", "CODEOWNERS")
markup_suffixes = (".xml", ".wxs", ".plist", ".entitlements")
prose_suffixes = (".md", ".mdx", ".markdown", ".rst", ".adoc", ".org")
prose_files = {
    "README.md",
    "CHANGELOG.md",
    "DESIGN.md",
    "CONTRIBUTING.md",
    "CODE_OF_CONDUCT.md",
    "AGENTS.md",
    "RULES.md",
    "THIRD_PARTY_NOTICES.md",
    ".github/SECURITY.md",
    ".github/PULL_REQUEST_TEMPLATE.md",
}
prose_prefixes = (".agents/skills/", ".claude/skills/", "skills/")
raw_string_start = re.compile(r"(?:b|c)?r(#*)\"")
char_literal = re.compile(r"'(?:\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]{1,6}\}|['\"\\nrt0])|[^'\\\n])'")
test_cfg = re.compile(r"#\[\s*cfg\s*\([^\]]*\btest\b")
module_head = re.compile(r"(?:^|\s)(?:pub(?:\s*\([^)]*\))?\s+)?mod\s+[A-Za-z_][A-Za-z0-9_]*\s*$")

errors = []


def report(path, line, message):
    errors.append((path, line, message))


def listed_paths():
    listed = subprocess.run(
        ["git", "-C", root, "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
        check=True,
        capture_output=True,
    ).stdout.decode("utf-8", "replace")
    for relative in sorted(set(filter(None, listed.split("\0")))):
        if os.path.isfile(os.path.join(root, relative)):
            yield relative


def is_exempt(relative):
    return relative.startswith(skipped_prefixes) or "/vendor/" in relative or "/node_modules/" in relative


loaded = {"path": None, "raw": b""}


def read_bytes(relative):
    if loaded["path"] != relative:
        with open(os.path.join(root, relative), "rb") as handle:
            loaded["raw"] = handle.read()
        loaded["path"] = relative
    return loaded["raw"]


def read(relative):
    return read_bytes(relative).decode("utf-8", "replace").replace("\r\n", "\n").replace("\r", "\n")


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
                report(relative, line_of(head_start), f"an item follows the test module that ends on line {closed_test[depth]}")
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
                report(relative, line_of(head_start), f"an item follows the test module that ends on line {closed_test[depth]}")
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


def check_shell(relative, text, offset=0):
    state = {"quote": None}
    terminator = None
    strip_tabs = False
    for number, line in enumerate(text.split("\n"), 1 + offset):
        if terminator is not None:
            candidate = line.lstrip("\t") if strip_tabs else line
            if candidate == terminator:
                terminator = None
            continue
        if number == 1 + offset and line.startswith("#!"):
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
            if "#>" in line:
                block = None
            continue
        if state["quote"] is None and stripped.startswith("<#"):
            report(relative, number, "a block comment in a PowerShell script, comment-based help included (RULES.md R6.1)")
            if "#>" not in stripped[2:]:
                block = number
            continue
        if state["quote"] is None and stripped.startswith("#Requires"):
            continue
        position = trailing_comment(line, state, "'\"", "`")
        if position is not None:
            report(relative, number, "a comment in a PowerShell script (RULES.md R6.1)")
        if state["quote"] is None and re.search(r"@['\"]\s*$", line):
            here_string = "'@" if line.rstrip().endswith("'") else '"@'


def check_hash_comments(relative, text, carry_quotes):
    state = {"quote": None}
    for number, line in enumerate(text.split("\n"), 1):
        if not carry_quotes:
            state = {"quote": None}
        if line.lstrip().startswith("#") and state["quote"] is None:
            position = len(line) - len(line.lstrip())
        else:
            position = trailing_comment(line, state, "'\"", "\\")
        if position is None or tool_comment.match(line[position:]) or pinned_version.search(line):
            continue
        report(relative, number, "a comment in a configuration file (RULES.md R6.1)")


def check_yaml(relative, text):
    lines = text.split("\n")
    outside = []
    index = 0
    while index < len(lines):
        line = lines[index]
        outside.append(line)
        index += 1
        block = yaml_block.match(line)
        if not block:
            continue
        indent = len(block.group(1))
        start = index
        while index < len(lines) and (not lines[index].strip() or len(lines[index]) - len(lines[index].lstrip(" ")) > indent):
            index += 1
        body = lines[start:index]
        outside.extend("" for _ in body)
        if block.group(2) == "run":
            margin = min((len(item) - len(item.lstrip(" ")) for item in body if item.strip()), default=0)
            check_shell(relative, "\n".join(item[margin:] for item in body), offset=start)
    check_hash_comments(relative, "\n".join(outside), carry_quotes=False)


def check_prose(relative):
    name = relative.rsplit("/", 1)[-1]
    if not (relative.lower().endswith(prose_suffixes) or name.lower().startswith("readme") or relative.startswith("docs/")):
        return
    if relative in prose_files or relative.startswith(prose_prefixes):
        return
    report(relative, 1, "a documentation file outside the prose files RULES.md R6.4 allows")


app_root = "src-app/src/"
paneflow_marker = "src-app/src/main.rs"
git_builder = "crates/paneflow-git/src/command.rs"
raw_git_spawn = 'Command::new("git")'
crate_source = re.compile(r"^crates/[^/]+/src/")
git_fixture_roots = (
    "src-app/src/",
    "src-app/tests/",
    "crates/paneflow-agents/src/",
    "crates/paneflow-bootstrap/src/",
    "crates/paneflow-cli/src/",
    "crates/paneflow-cli/tests/",
    "crates/paneflow-git/src/",
    "crates/paneflow-git/tests/",
)
legacy_keys_source = "crates/paneflow-config/src/schema/config.rs"
public_schema = "schemas/paneflow.schema.json"
declared_status = "app/declared_status.rs"
dispatch_module = "app/ipc_handler/mod.rs"
grok_identity_source = "crates/paneflow-agent-config/src/usage/grok_identity.rs"
status_line_source = "crates/paneflow-ai-hook/src/status_line.rs"
usage_directories = ("crates/paneflow-agent-config/src/usage", "crates/paneflow-serve/src/usage", "src-app/src/app/usage")
resume_failure_fixture = re.compile(r"^runtimes/[^/]+/fixtures/(?:resume-failure\.txt$|screens/)")
shown_workspace_needles = (
    "workspaces[self.active_idx]",
    "workspaces.get(self.active_idx)",
    "workspaces.get_mut(self.active_idx)",
    "workspaces.get(app.active_idx)",
    "workspaces.get_mut(app.active_idx)",
)
click_only_handlers = {
    "ui_primitives.rs": (2, "on_activate registers the click it pairs with an accessibility press, and on_press takes only keyboard clicks there because on_pointer_press already answers the press"),
    "window_chrome/title_bar.rs": (1, "a double click on the empty title bar zooms the window"),
    "app/diff_dock/mod.rs": (1, "the diff body hit-tests the pointer against the scrollbar, the revert gutter and the row under it"),
    "widgets/editor_scrollbar.rs": (1, "the scrollbar track only stops a click from reaching the editor below"),
    "app/diff_dock/file_chrome.rs": (1, "the breadcrumb chevron anchors its folder menu at the pointer"),
    "pane_group.rs": (1, "a double-click on the pane header maximizes or restores the pane; the header is a drag surface, not a control"),
}
pty_writers = (
    "write_program_injected_text",
    "send_text",
    "write_text",
    "write_program_text",
    "send_command",
    "send_keystroke",
    "write_to_pty",
    "write_program_input",
    "write_conversation_resume",
    "submit",
    "paste",
    "input(",
)
credential_stores = (".credentials.json", "auth.json", "find-generic-password", "Claude Code-credentials")
grok_identity_file = "auth.json"
bridge_name = "MCP" + " bridge"
bridge_patterns = ("paneflow" + "-mcp", "paneflow mcp" + " install", "mcp" + " bridge", "mcp" + "_config")
bridge_unbounded = (
    "CHANGELOG.md",
    "assets/io.github.arthurdev44.paneflow.metainfo.xml",
    "docs/release/qualification/",
)
bridge_budgets = {
    "crates/paneflow-agent-integrations/src/legacy_mcp.rs": 13,
    "crates/paneflow-agent-integrations/src/integrations.rs": 4,
    "crates/paneflow-agent-integrations/tests/cli_without_bridge.rs": 5,
    "crates/paneflow-serve/tests/legacy_mcp_upgrade.rs": 4,
    "crates/paneflow-bootstrap/src/extract.rs": 2,
    "src-app/src/launch.rs": 1,
    "src-app/src/settings/tabs/spaces.rs": 1,
    "crates/paneflow-agent-integrations/src/cli.rs": 1,
    "crates/paneflow-cli/tests/cli_mcp_tombstone.rs": 2,
    "crates/paneflow-agent-config/build_support.rs": 3,
}
rule_sources = (
    "AGENTS.md",
    "CHANGELOG.md",
    app_root + declared_status,
    app_root + dispatch_module,
    git_builder,
    legacy_keys_source,
    public_schema,
    grok_identity_source,
    status_line_source,
)
tally = {"pickers": 0, "spawn_sources": 0, "fixture_sources": 0, "usage_sources": 0, "bridge_files": 0}
click_handlers = {}
bridge_counts = {}


def line_at(text, index):
    return text.count("\n", 0, index) + 1


def compact_hits(text, needles):
    compact = "".join(text.split())
    found = [needle for needle in needles if needle in compact]
    if not found:
        return []
    positions = [index for index, char in enumerate(text) if not char.isspace()]
    hits = []
    for needle in found:
        start = compact.find(needle)
        while start >= 0:
            hits.append((line_at(text, positions[start]), needle))
            start = compact.find(needle, start + 1)
    return sorted(hits)


def substring_positions(text, needle):
    positions = []
    start = text.find(needle)
    while start >= 0:
        positions.append(start)
        start = text.find(needle, start + len(needle))
    return positions


def substring_lines(text, needle):
    return [line_at(text, start) for start in substring_positions(text, needle)]


def ascii_ident(char):
    return bool(char) and char.isascii() and (char.isalnum() or char == "_")


def before_test_module(text):
    return text.split("#[cfg(test)]\nmod tests", 1)[0]


def before_first_test_cfg(text):
    return text.split("#[cfg(test)]", 1)[0]


def lines_before_test_block(text):
    lines = text.split("\n")
    for index in range(len(lines) - 1):
        module = lines[index + 1].strip()
        if lines[index].strip() == "#[cfg(test)]" and module.endswith("{") and "mod" in module.split():
            return lines[:index]
    return lines


def before_mod_tests(text):
    start = text.find("#[cfg(test)]")
    while start >= 0:
        for line in text[start:].split("\n")[1:]:
            stripped = line.strip()
            if stripped and not stripped.startswith("#["):
                if stripped.startswith("mod tests"):
                    return text[:start]
                break
        start = text.find("#[cfg(test)]", start + 1)
    return text


def before_test_cfg_module(text):
    start = text.find("#[cfg(")
    while start >= 0:
        rest = text[start:]
        close = rest.find("]")
        if close >= 0 and "test" in rest[:close] and rest[close + 1:].lstrip().startswith("mod "):
            return text[:start]
        start = text.find("#[cfg(", start + 1)
    return text


def svg_chain_end(text, start):
    depth = 0
    for offset in range(start, len(text)):
        char = text[offset]
        if char in "([{":
            depth += 1
        elif char in ")]}":
            if depth == 0:
                return offset
            depth -= 1
        elif char in ",;" and depth == 0:
            return offset
    return len(text)


def compares_a_method_name(line):
    trimmed = line.lstrip()
    if not trimmed.startswith('"'):
        return 'starts_with("surface.' in trimmed or 'starts_with("workspace.' in trimmed
    name, quote, after = trimmed[1:].partition('"')
    if not quote:
        return False
    after = after.lstrip()
    return "." in name and all("a" <= char <= "z" or char in "._" for char in name) and after.startswith(("=>", "|"))


def whole_name_lines(text, key):
    lines = []
    for number, line in enumerate(text.split("\n"), 1):
        start = line.find(key)
        while start >= 0:
            end = start + len(key)
            if not ascii_ident(line[start - 1:start]) and not ascii_ident(line[end:end + 1]):
                lines.append(number)
                break
            start = line.find(key, end)
    return lines


def legacy_background_keys(listed):
    if legacy_keys_source not in listed:
        return ()
    text = read(legacy_keys_source)
    single = re.search(r"LEGACY_WINDOW_BACKDROP_KEY:\s*&'static\s+str\s*=\s*\"([^\"]*)\"", text)
    block = re.search(r"LEGACY_BACKGROUND_STYLE_KEYS:[^=]*=\s*\[(.*?)\];", text, re.S)
    if not single or not block:
        report(legacy_keys_source, 1, "scripts/check-source-hygiene.sh reads the legacy background keys from LEGACY_WINDOW_BACKDROP_KEY and LEGACY_BACKGROUND_STYLE_KEYS here; keep both constants or update the rule (IC105)")
        return ()
    keys = re.findall(r"\"([^\"]*)\"", block.group(1))
    if "Self::LEGACY_WINDOW_BACKDROP_KEY" in block.group(1):
        keys.append(single.group(1))
    return tuple(keys)


def check_app_source(relative, text, legacy_keys):
    rel = relative[len(app_root):]
    directories, name = rel.split("/")[:-1], rel.split("/")[-1]
    for number, needle in compact_hits(text, shown_workspace_needles):
        report(relative, number, f"'{needle}' reads the shown workspace by index; read it through active_workspace() or shown_workspace_idx() (AU-079)")
    production = before_test_module(text)
    if not rel.endswith("/tests.rs"):
        for start in substring_positions(production, "svg()"):
            before = production[start - 1:start]
            if before.isalnum() or before == "_":
                continue
            if "text_color" not in production[start:svg_chain_end(production, start)]:
                report(relative, line_at(production, start), "an svg() glyph without its own text_color paints transparent, since GPUI does not inherit the parent's color; set text_color on the glyph, or group_hover to follow a parent (AU-081)")
        if rel != "ui_primitives/view_cache.rs":
            for number, line in enumerate(production.split("\n"), 1):
                if ".cached(" in line:
                    report(relative, number, "a view cached outside ui_primitives::view_cache drops out of the accessibility tree on every frame that reuses it; cache it through view_cache (AU-082)")
    if "tests" not in directories and name != "tests.rs":
        clicks = [number for number, line in enumerate(lines_before_test_block(text), 1) if ".on_click(" in line]
        if clicks:
            click_handlers[rel] = (relative, clicks)
    if not ("/" + rel).endswith(("/ui_primitives/quick_pick.rs", "/ui_primitives/compact_pick.rs")):
        picker = before_first_test_cfg(text)
        marker = next((marker for marker in ("row_colors(", "expose_option(", "compact_pick::row(") if marker in picker), None)
        if marker:
            tally["pickers"] += 1
            exposed = "expose_option(" in picker or "compact_pick::row(" in picker
            if not exposed or not ("list_box(" in picker or "Role::ListBox" in picker):
                report(relative, line_at(picker, picker.find(marker)), "a quick pick row must be a list box option inside a list box; expose each row through expose_option or compact_pick::row and the list through list_box (AU-083)")
    if rel == declared_status:
        production_part = before_first_test_cfg(text)
        for writer in pty_writers:
            for number in substring_lines(production_part, writer):
                report(relative, number, f"the declared status path must never write to a PTY: found {writer}; declared status only updates the window's state (AU-084)")
    if rel == dispatch_module:
        for number, line in enumerate(text.split("\n"), 1):
            if compares_a_method_name(line):
                report(relative, number, "the dispatch module compares a method name by hand; route the method through the registry declaration instead (AU-085)")
    if not any(part in ("layout_pins", "layout_bridge") for part in directories) and not name.endswith("_tests.rs"):
        production_part = before_test_cfg_module(text)
        for needle in ("HostClient::connect(", "HostControl::connect("):
            for number in substring_lines(production_part, needle):
                report(relative, number, f"the desktop reaches the server outside its control link with {needle}; go through control_link (CR-86)")
    for key in legacy_keys:
        for number in whole_name_lines(text, key):
            report(relative, number, f"the app reads background_style only; the legacy key {key} is named here (IC105)")
    if rel != "terminal/host_link.rs":
        for number, line in enumerate(text.split("\n"), 1):
            if '"session.stop"' in line or "client.stop(" in line:
                report(relative, number, "the quit dialog and every close path stop sessions through host_link::stop_session; call it instead (TD-069)")


def check_git_spawns(relative, text):
    if not relative.endswith(".rs"):
        return
    crate = crate_source.match(relative)
    root = app_root if relative.startswith(app_root) else crate.group(0) if crate else None
    if root is not None:
        below = relative[len(root):].split("/")
        if "tests" not in below[:-1] and "target" not in below[:-1] and not below[-1].endswith("tests.rs"):
            tally["spawn_sources"] += 1
            production = before_mod_tests(text)
            if relative == git_builder:
                if raw_git_spawn not in production:
                    report(relative, 1, f"the git builder no longer spawns {raw_git_spawn}; update the rule in scripts/check-source-hygiene.sh to its new spawn (CR-86)")
            else:
                for number, _ in compact_hits(production, (raw_git_spawn,)):
                    report(relative, number, "spawn git through paneflow_git::command::git, not directly (CR-86)")
    if relative.startswith(git_fixture_roots):
        tally["fixture_sources"] += 1
        if relative != git_builder:
            for number, _ in compact_hits(text, (raw_git_spawn,)):
                report(relative, number, "spawn test git through paneflow_git::fixture, which isolates it from the user's git config (CR-86)")


def check_removed_bridge(relative, raw):
    if b"\0" in raw[:8000]:
        return
    tally["bridge_files"] += 1
    if any(relative == allowed or (allowed.endswith("/") and relative.startswith(allowed)) for allowed in bridge_unbounded):
        return
    text = raw.decode("utf-8", "replace").replace("\r\n", "\n").replace("\r", "\n")
    hits = [number for number, line in enumerate(text.split("\n"), 1) if any(pattern in line.lower() for pattern in bridge_patterns)]
    bridge_counts[relative] = len(hits)
    budget = bridge_budgets.get(relative, 0)
    if len(hits) > budget:
        for number in hits:
            report(relative, number, f"{len(hits)} line(s) name the removed {bridge_name}, {budget} allowed; describe the paneflow CLI instead (CR-87)")


def check_usage(relative, text):
    directory, _, name = relative.rpartition("/")
    if not ((directory in usage_directories and name.endswith(".rs")) or relative == status_line_source):
        return
    tally["usage_sources"] += 1
    for needle in credential_stores:
        allowed = 1 if needle == grok_identity_file and relative == grok_identity_source else 0
        lines = substring_lines(text, needle)
        if len(lines) != allowed:
            report(relative, lines[0] if lines else 1, f"names the credential store `{needle}` {len(lines)} time(s), {allowed} allowed; usage reads no credential store (IC107)")
    if relative == grok_identity_source:
        for field in ('"email"', '"subscription_tier"', '"oidc_issuer"'):
            if field not in text:
                report(relative, 1, f"the Grok identity reader must keep the field {field} (IC107)")
        for token in ('"key"', "refresh_token", "access_token", "id_token"):
            for number in substring_lines(text, token):
                report(relative, number, f"the Grok identity reader names the token field {token}; read the two identity fields only (IC107)")


def check_public_schema(relative, text):
    for number in substring_lines(text, "tab_auto_naming"):
        report(relative, number, "the public schema no longer offers tab_auto_naming; remove it (IC108)")
    try:
        schema = json.loads(text)
    except ValueError as error:
        report(relative, 1, f"the public schema is not valid JSON: {error}")
        return
    properties = schema.get("properties") if isinstance(schema, dict) else None
    if isinstance(properties, dict) and "automation" in properties:
        lines = substring_lines(text, '"automation"')
        report(relative, lines[0] if lines else 1, "the public schema no longer offers an automation section; remove it (IC108)")


def has_server_migration_note(notes):
    paragraphs = re.split(r"\n[ \t]*\n|(?m:^[ \t]*[-*] )", notes)
    phrases = (
        r"\bone-time\s+(?:server\s+)?restart\b",
        r"\b(?:legacy|previous|old)\s+(?:session\s+)?host\b",
        r"\bpaneflow[-\s]+server\b",
    )
    return any(all(re.search(phrase, paragraph, re.I) for phrase in phrases) for paragraph in paragraphs)


def has_released_server_migration(text):
    pre_migration = (0, 20, 0)
    last_old_release = re.search(r"(?m)^## \[0\.20\.0\](?: - .+)?$", text)
    if not last_old_release or "Cargo.toml" not in listed:
        return False
    package = re.search(r"(?ms)^\[workspace\.package\][ \t]*\n(.*?)(?=^\[|\Z)", read("Cargo.toml"))
    version_digits = r"(\d+)\.(\d+)\.(\d+)"
    workspace = re.search(rf'(?m)^version\s*=\s*"{version_digits}"', package[1]) if package else None
    if not workspace:
        return False
    workspace_version = tuple(map(int, workspace.groups()))
    for section in re.split(r"(?m)^## ", text[:last_old_release.start()]):
        release = re.match(rf"\[{version_digits}\] - \d{{4}}-\d{{2}}-\d{{2}}[ \t]*\n", section)
        if release and pre_migration < tuple(map(int, release.groups())) <= workspace_version:
            if has_server_migration_note(section[release.end():]):
                return True
    return False


def check_server_guidance(relative, text):
    if relative == "CHANGELOG.md":
        unreleased = re.search(r"(?ms)^## \[Unreleased\][ \t]*\n(.*?)(?=^## |\Z)", text)
        if unreleased and not (has_server_migration_note(unreleased[1]) or has_released_server_migration(text)):
            report(relative, line_at(text, unreleased.start()),
                   "announce the one-time restart for the Paneflow server migration in Unreleased. "
                   "When bumping the workspace version, move the note to that dated release (T42)")
        elif not unreleased:
            report(relative, 1, "keep an Unreleased section for the Paneflow server upgrade (T42)")
        return

    for endpoint in ("/api/help", "/llms.txt"):
        if f"`{endpoint}`" not in text and f"`GET {endpoint}`" not in text:
            report(relative, 1, f"document server discovery via `{endpoint}` (T42)")

    client_change = (
        r"\b(?:windows?|clients?|desktop)\s+(?:appl(?:y|ies)|mutat\w*|writ\w*|updat\w*)\b"
        r"[^.!?]*\b(?:layout|gesture|split|model)\b"
    )
    request = r"(?:asks?|asking|sends?|sending|forwards?|forwarding|submits?|submitting|calls?|calling)"
    before_request = rf"\bbefore\s+(?:it\s+)?{request}\b"
    obsolete = (
        (r"\blayout\.lease_ids\b", "the retired layout ID lease"),
        (r"\bpaneflow\s+(?:serve\s+(?:run|stop)|host\s+stop)\b", "a retired management command"),
        (r"\bPANEFLOW_SOCKET_PATH\b", "the retired window endpoint variable"),
        (r"\btasks[/\\][\w.-]+", "a private task path"),
        (
            rf"{client_change}[^.!?]*(?:{before_request}|\bthen\s+{request}\b)[^.!?]*\bserver\b"
            rf"|{before_request}[^,.!?]*\bserver\b[^,.!?]*,\s*(?:the\s+)?{client_change}"
            rf"|{client_change}[^.!?]*\b(?:optimistically|locally\s+first)\b"
            r"|\bwindow\s+(?:applies\s+each\s+gesture\s+at\s+once|keeps\s+the\s+layout\s+and\s+writes)"
            r"|\bapplied\s+to\s+the\s+window's\s+own\s+model\s+first\b",
            "a client-first layout mutation",
        ),
    )
    normalized = text.replace("\n", " ")
    for pattern, description in obsolete:
        for match in re.finditer(pattern, normalized, re.I):
            report(relative, line_at(text, match.start()), f"server guidance names {description} (T42)")


def check_source_rules(relative, legacy_keys):
    if relative in ("AGENTS.md", "CHANGELOG.md"):
        check_server_guidance(relative, read(relative))
    if resume_failure_fixture.match(relative):
        report(relative, 1, "a runtime keeps no captured resume failure or screen capture; delete this fixture (IC106)")
    in_app = relative.startswith(app_root)
    if not (in_app or relative.startswith(("crates/", "src-app/tests/")) or relative == public_schema):
        return
    text = read(relative)
    if in_app and relative.startswith(app_root + "app/"):
        for number, line in enumerate(text.split("\n"), 1):
            if "METHOD_AGENT" + "_FOLLOW" in line or ("follow(" in line and "agent" + ".follow" in line):
                report(relative, number, "the window never follows the agent stream; remove this agent.follow call (AU-080)")
    if in_app and relative.endswith(".rs"):
        check_app_source(relative, text, legacy_keys)
    check_git_spawns(relative, text)
    check_usage(relative, text)
    if relative == public_schema:
        check_public_schema(relative, text)


def check_rule_totals(listed):
    for rel, (relative, clicks) in sorted(click_handlers.items()):
        budget = click_only_handlers.get(rel, (0, ""))[0]
        if len(clicks) > budget:
            for number in clicks:
                report(relative, number, f"{len(clicks)} click-only handlers, {budget} allowed: GPUI answers an accessibility press on a bare on_click with a synthetic mouse click at the control's center, which misses a control scrolled out of view; register the handler with on_activate, or for a pure pointer gesture add it to click_only_handlers in scripts/check-source-hygiene.sh with the reason (the list may only shrink) (AU-081)")
    if paneflow_marker not in listed:
        return
    for rel, (budget, _) in sorted(click_only_handlers.items()):
        count = len(click_handlers.get(rel, ("", []))[1])
        if count < budget:
            report(app_root + rel, 1, f"{count} click-only handlers left; lower its click_only_handlers entry in scripts/check-source-hygiene.sh from {budget} (AU-081)")
    for relative, budget in sorted(bridge_budgets.items()):
        if relative not in listed:
            report(relative, 1, f"allowlisted in scripts/check-source-hygiene.sh for the removed {bridge_name} but absent; remove it from bridge_budgets (CR-87)")
        elif bridge_counts.get(relative, 0) == 0:
            report(relative, 1, f"no longer names the removed {bridge_name}; remove it from bridge_budgets in scripts/check-source-hygiene.sh (CR-87)")
    for relative in rule_sources:
        if relative not in listed:
            report(relative, 1, "a source rule of scripts/check-source-hygiene.sh reads this file, which is gone; update the rule to its new location")
    floors = (
        ("pickers", 5, app_root + "ui_primitives/quick_pick.rs", "quick pick list(s) found; the AU-083 scan must see at least 5"),
        ("spawn_sources", 101, git_builder, "production source(s) scanned; the CR-86 git spawn scan must see more than 100"),
        ("fixture_sources", 101, git_builder, "source(s) scanned; the CR-86 test git fixture scan must see more than 100"),
        ("usage_sources", 8, grok_identity_source, "usage source(s) scanned; the IC107 scan must see at least 8"),
        ("bridge_files", 101, "CHANGELOG.md", "text file(s) scanned; the CR-87 scan must see more than 100"),
    )
    for key, floor, relative, message in floors:
        if tally[key] < floor:
            report(relative, 1, f"{tally[key]} {message}")


listed_files = list(listed_paths())
listed = set(listed_files)
legacy_keys = legacy_background_keys(listed)
rust_files = shell_files = powershell_files = config_files = 0
for relative in listed_files:
    check_removed_bridge(relative, read_bytes(relative))
    if is_exempt(relative):
        continue
    check_prose(relative)
    check_source_rules(relative, legacy_keys)
    if relative.endswith(".rs"):
        rust_files += 1
        check_rust(relative)
        continue
    if relative.endswith((".ps1", ".psm1")):
        powershell_files += 1
        check_powershell(relative, read(relative))
        continue
    name = relative.rsplit("/", 1)[-1]
    if relative.endswith((".yml", ".yaml")):
        config_files += 1
        check_yaml(relative, read(relative))
        continue
    if relative.endswith((".toml", ".rb")) or name in config_names:
        config_files += 1
        check_hash_comments(relative, read(relative), carry_quotes=relative.endswith(".toml"))
        continue
    if relative.endswith(markup_suffixes):
        config_files += 1
        for number, line in enumerate(read(relative).split("\n"), 1):
            if "<!--" in line:
                report(relative, number, "a comment in a configuration file (RULES.md R6.1)")
        continue
    if relative.endswith(".sh") or "." not in name:
        text = read(relative)
        if relative.endswith(".sh") or shell_shebang.match(text):
            shell_files += 1
            check_shell(relative, text)

check_rule_totals(listed)
for path, line, message in errors:
    print(f"::error file={path},line={line}::{path}:{line}: {message}")
if errors:
    print(f"{len(errors)} source hygiene error(s); vendored code under vendor/ and generated code under native/ are exempt")
    sys.exit(1)
print(f"no comment and no item after a test module in {rust_files} Rust, {shell_files} shell, {powershell_files} PowerShell and {config_files} configuration file(s), no documentation outside RULES.md R6.4, and every source rule holds")
PY
