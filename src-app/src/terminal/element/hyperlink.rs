use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use paneflow_git::user_open::OpenRefused;

pub use crate::terminal::types::{HyperlinkSource, HyperlinkZone};

pub use paneflow_terminal_ghostty::has_openable_scheme as is_url_scheme_openable;

pub fn detect_urls_on_line_mapped(
    line_text: &str,
    line: crate::terminal::types::Line,
    char_to_col: &[usize],
) -> Vec<HyperlinkZone> {
    paneflow_terminal_ghostty::web_links(line_text)
        .filter_map(|link| {
            let column = |character: usize| char_to_col.get(character).copied();
            Some(HyperlinkZone {
                uri: link.uri.to_owned(),
                start: crate::terminal::types::Point::new(line.0, column(link.first_char)?),
                end: crate::terminal::types::Point::new(line.0, column(link.last_char)?),
                is_openable: is_url_scheme_openable(link.uri),
                source: HyperlinkSource::Regex,
                line: None,
                col: None,
            })
        })
        .collect()
}

const OPENING_MARKS: &[char] = &['"', '\'', '(', '<', '['];
const WIDE_MARKS: &str = "：，、；。！？（）［］【】「」『』《》〈〉";

fn without_the_marks_around(token: &str) -> (usize, &str) {
    let kept = token.trim_start_matches(OPENING_MARKS);
    let start = token.len() - kept.len();
    let mut kept = kept;
    while let Some(last) = kept.chars().next_back() {
        let closes_nothing = |open: char| kept.matches(last).count() > kept.matches(open).count();
        let is_around = match last {
            '!' | '"' | '\'' | ',' | ':' | ';' | '>' | '?' | '.' | '`' => true,
            ')' => closes_nothing('('),
            ']' => closes_nothing('['),
            '}' => closes_nothing('{'),
            _ => false,
        };
        if !is_around {
            break;
        }
        kept = &kept[..kept.len() - last.len_utf8()];
    }
    (start, kept)
}

fn without_the_place_in_the_file(path: &str) -> &str {
    let is_a_number =
        |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    if let Some((file, place)) = path.rsplit_once("#L") {
        let first = place.split('-').next().unwrap_or(place);
        return if is_a_number(first) { file } else { path };
    }
    let mut file = path;
    for _ in 0..2 {
        match file.rsplit_once(':') {
            Some((before, number)) if before.len() > 1 && is_a_number(number) => file = before,
            _ => break,
        }
    }
    file
}

fn reads_as_a_path(path: &str) -> bool {
    let extension = path.rsplit_once('.').map_or("", |(_, extension)| extension);
    path.contains(['/', '\\'])
        && !path.contains("://")
        && !path.contains('$')
        && !path.starts_with("//")
        && !path.starts_with("\\\\")
        && !extension.is_empty()
        && extension.chars().all(char::is_alphanumeric)
}

fn remote_path_in(token: &str) -> Option<(usize, usize, &str)> {
    let (start, kept) = without_the_marks_around(token);
    let path = without_the_place_in_the_file(kept);
    reads_as_a_path(path).then_some((start, start + kept.len(), path))
}

pub fn detect_remote_paths(
    line_text: &str,
    line: crate::terminal::types::Line,
    char_to_col: &[usize],
) -> Vec<HyperlinkZone> {
    let mut zones = Vec::new();
    let offset_of = |part: &str| part.as_ptr().addr() - line_text.as_ptr().addr();
    for token in line_text.split_whitespace() {
        let pieces: Vec<_> = token
            .split(|letter| WIDE_MARKS.contains(letter))
            .filter_map(|piece| Some((offset_of(piece), remote_path_in(piece)?)))
            .collect();
        let found = if pieces.is_empty() {
            remote_path_in(token)
                .map(|found| (offset_of(token), found))
                .into_iter()
                .collect()
        } else {
            pieces
        };
        zones.extend(
            found
                .into_iter()
                .filter_map(|(offset, (start, end, path))| {
                    zone_for_candidate(
                        line_text,
                        line,
                        char_to_col,
                        PathBuf::from(path),
                        CandidateZoneSpec {
                            byte_start: offset + start,
                            byte_end: offset + end,
                            source: HyperlinkSource::RemotePath,
                            line_no: None,
                            col_no: None,
                        },
                    )
                }),
        );
    }
    zones
}

const MARKDOWN_EXTENSIONS: &[&str] = &["md", "markdown"];

pub fn files_named_on_line(line_text: &str, cwd: Option<&Path>) -> Vec<(usize, PathBuf)> {
    let offset_of = |part: &str| part.as_ptr().addr() - line_text.as_ptr().addr();
    line_text
        .split(|letter: char| letter.is_whitespace() || WIDE_MARKS.contains(letter))
        .filter_map(|token| {
            let (start, kept) = without_the_marks_around(token);
            let path = without_the_place_in_the_file(kept);
            let is_named = has_path_separator(path) || Path::new(path).extension().is_some();
            let leads_away =
                path.contains("://") || path.starts_with("//") || path.starts_with("\\\\");
            if !is_named || leads_away || contains_control_char(path) {
                return None;
            }
            let found = existing_file(&named_path(path, cwd)?)?;
            Some((offset_of(token) + start, found))
        })
        .collect()
}

pub fn file_of_a_local_url(url: &str) -> Option<PathBuf> {
    let path = paneflow_terminal_ghostty::osc7::path_of_a_file_url(url)?;
    let path = path
        .strip_prefix('/')
        .filter(|rest| is_windows_absolute(rest))
        .unwrap_or(&path);
    if path.starts_with("//") || path.starts_with("\\\\") || contains_control_char(path) {
        return None;
    }
    let path = Path::new(path);
    existing_file(path).or_else(|| {
        let _shares = paneflow_git::user_open::refuse_a_hidden_share(path).ok()?;
        path.is_dir().then(|| path.to_path_buf())
    })
}

pub fn opens_in_the_app(path: &Path) -> Option<HyperlinkSource> {
    if canonical_has_md_extension(path) {
        return Some(HyperlinkSource::FilePath);
    }
    canonical_has_code_extension(path).then_some(HyperlinkSource::CodePath)
}

fn markdown_extension_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"(?i)\.(?:md|markdown)\b")
            .expect("markdown-extension regex compilation failed")
    })
}

const CODE_EXTENSIONS: &[&str] = &[
    "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "go", "rb", "java", "kt", "swift", "c",
    "cpp", "cc", "cxx", "h", "hpp", "cs", "php", "sh", "bash", "zsh", "fish", "lua", "sql", "toml",
    "yaml", "yml", "json", "jsonc", "html", "htm", "css", "scss", "sass", "vue", "svelte", "dart",
    "scala", "clj", "cljs", "hs", "ml", "ex", "exs", "erl", "nim", "zig", "sol", "xml", "gradle",
    "vim", "conf", "ini", "env",
];

fn code_extension_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        let extensions = CODE_EXTENSIONS.join("|");
        regex::Regex::new(&format!(r"(?i)\.(?:{extensions})\b"))
            .expect("code-extension regex compilation failed")
    })
}

fn is_path_start_boundary(c: char) -> bool {
    c.is_whitespace() || matches!(c, '(' | '[' | '<' | '\'' | '"' | '`' | '{')
}

fn candidate_start_positions(line_text: &str, ext_start: usize) -> Vec<usize> {
    let mut starts = vec![0];
    for (idx, ch) in line_text[..ext_start].char_indices() {
        if is_path_start_boundary(ch) {
            let next = idx + ch.len_utf8();
            if next < ext_start {
                starts.push(next);
            }
        }
    }
    starts
}

fn extension_tail_ok(line_text: &str, ext_end: usize) -> bool {
    !line_text[ext_end..].starts_with('.')
}

const MIN_BARE_STEM_LEN: usize = 4;

fn is_windows_absolute(path_str: &str) -> bool {
    let bytes = path_str.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    if path_str.starts_with("\\\\?\\") || path_str.starts_with("\\\\.\\") {
        return true;
    }
    if path_str.starts_with("\\\\") || path_str.starts_with("//") {
        let normalized = path_str.replace('\\', "/");
        let mut parts = normalized.trim_start_matches('/').split('/');
        return parts.next().is_some_and(|p| !p.is_empty())
            && parts.next().is_some_and(|p| !p.is_empty());
    }
    false
}

fn is_posix_absolute(path_str: &str) -> bool {
    path_str.starts_with('/')
}

fn contains_control_char(s: &str) -> bool {
    s.chars()
        .any(|c| (c as u32) < 0x20 || (0x7f..=0x9f).contains(&(c as u32)))
}

fn stem_len(path_str: &str) -> usize {
    let basename = path_str
        .rsplit_once(['/', '\\'])
        .map(|(_, name)| name)
        .unwrap_or(path_str);
    let stem = basename
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or(basename);
    stem.chars().count()
}

fn has_url_scheme_prefix(candidate: &str) -> bool {
    let Some(colon_idx) = candidate.find(':') else {
        return false;
    };
    let prefix = &candidate[..colon_idx];
    prefix.len() >= 2 && prefix.chars().all(|c| c.is_ascii_alphabetic())
}

fn expand_tilde_path(path_str: &str) -> Option<PathBuf> {
    if path_str == "~" {
        return dirs::home_dir();
    }
    let rest = path_str
        .strip_prefix("~/")
        .or_else(|| path_str.strip_prefix("~\\"))?;
    dirs::home_dir().map(|home| home.join(rest))
}

fn named_path(path_str: &str, cwd: Option<&Path>) -> Option<PathBuf> {
    let candidate = if let Some(expanded) = expand_tilde_path(path_str) {
        expanded
    } else if is_posix_absolute(path_str) || is_windows_absolute(path_str) {
        PathBuf::from(path_str)
    } else {
        let cwd = cwd?;
        cwd.join(path_str)
    };
    Some(candidate)
}

fn has_an_impossible_name(path: &Path) -> bool {
    cfg!(windows)
        && path.components().any(|component| match component {
            Component::Normal(name) => name.to_string_lossy().trim_matches([' ', '.']).is_empty(),
            _ => false,
        })
}

fn existing_file(candidate: &Path) -> Option<PathBuf> {
    if has_an_impossible_name(candidate) {
        return None;
    }
    let _shares = match paneflow_git::user_open::refuse_a_hidden_share(candidate) {
        Ok(shares) => shares,
        Err(error) => {
            let is_refused = OpenRefused::behind(&error) == Some(&OpenRefused::LeadsToAShare);
            return is_refused
                .then(|| std::path::absolute(candidate).ok())
                .flatten();
        }
    };
    let found = candidate.canonicalize().ok()?;
    found
        .is_file()
        .then(|| paneflow_git::user_open::in_its_usual_form(found))
}

fn canonical_has_md_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| MARKDOWN_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

fn has_path_separator(path_str: &str) -> bool {
    path_str.contains('/') || path_str.contains('\\')
}

fn validated_path_candidate(
    path_str: &str,
    cwd: Option<&Path>,
    extension_ok: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    if path_str.is_empty() || contains_control_char(path_str) {
        return None;
    }
    if has_url_scheme_prefix(path_str) && !is_windows_absolute(path_str) {
        return None;
    }
    if !has_path_separator(path_str) && stem_len(path_str) < MIN_BARE_STEM_LEN {
        return None;
    }
    let resolved = existing_file(&named_path(path_str, cwd)?)?;
    if !extension_ok(&resolved) {
        return None;
    }
    Some(resolved)
}

fn char_span_for_bytes(
    line_text: &str,
    byte_start: usize,
    byte_end: usize,
) -> Option<(usize, usize)> {
    if byte_end <= byte_start {
        return None;
    }
    let char_start = line_text[..byte_start].chars().count();
    let char_end = line_text[..byte_end].chars().count().checked_sub(1)?;
    Some((char_start, char_end))
}

struct CandidateZoneSpec {
    byte_start: usize,
    byte_end: usize,
    source: HyperlinkSource,
    line_no: Option<u32>,
    col_no: Option<u32>,
}

fn zone_for_candidate(
    line_text: &str,
    line: crate::terminal::types::Line,
    char_to_col: &[usize],
    resolved: PathBuf,
    spec: CandidateZoneSpec,
) -> Option<HyperlinkZone> {
    let (char_start, char_end) = char_span_for_bytes(line_text, spec.byte_start, spec.byte_end)?;
    let col_start = char_to_col.get(char_start)?;
    let col_end = char_to_col.get(char_end)?;
    Some(HyperlinkZone {
        uri: resolved.to_string_lossy().into_owned(),
        start: crate::terminal::types::Point::new(line.0, *col_start),
        end: crate::terminal::types::Point::new(line.0, *col_end),
        is_openable: true,
        source: spec.source,
        line: spec.line_no,
        col: spec.col_no,
    })
}

pub fn detect_file_paths_on_line_mapped(
    line_text: &str,
    line: crate::terminal::types::Line,
    char_to_col: &[usize],
    cwd: Option<&Path>,
) -> Vec<HyperlinkZone> {
    let mut zones = Vec::new();
    for ext_match in markdown_extension_regex().find_iter(line_text) {
        let path_end = ext_match.end();
        if !extension_tail_ok(line_text, path_end) {
            continue;
        }
        for start in candidate_start_positions(line_text, ext_match.start()) {
            let candidate = &line_text[start..path_end];
            let Some(resolved) =
                validated_path_candidate(candidate, cwd, canonical_has_md_extension)
            else {
                continue;
            };
            if let Some(zone) = zone_for_candidate(
                line_text,
                line,
                char_to_col,
                resolved,
                CandidateZoneSpec {
                    byte_start: start,
                    byte_end: path_end,
                    source: HyperlinkSource::FilePath,
                    line_no: None,
                    col_no: None,
                },
            ) {
                zones.push(zone);
                break;
            }
        }
    }
    zones
}

const PYTHON_TRACEBACK_REGEX_PATTERN: &str = r#"File "(?P<path>[^"]+)", line (?P<line>\d+)"#;

fn python_traceback_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(PYTHON_TRACEBACK_REGEX_PATTERN)
            .expect("python-traceback regex compilation failed")
    })
}

fn split_path_and_location(matched: &str) -> (&str, Option<u32>, Option<u32>) {
    if let Some(without_close) = matched.strip_suffix(')')
        && let Some(open) = without_close.rfind('(')
    {
        let inner = &without_close[open + 1..];
        let mut parts = inner.splitn(2, [',', ':']);
        if let (Some(l), Some(c)) = (parts.next(), parts.next())
            && let (Ok(line), Ok(col)) = (l.parse::<u32>(), c.parse::<u32>())
        {
            let mut path_end = open;
            if without_close[..path_end].ends_with(':') {
                path_end -= 1;
            }
            return (&matched[..path_end], Some(line), Some(col));
        }
    }

    let mut end = matched.len();
    let mut nums: Vec<u32> = Vec::with_capacity(2);
    while nums.len() < 2 {
        let Some(colon_pos) = matched[..end].rfind(':') else {
            break;
        };
        let suffix = &matched[colon_pos + 1..end];
        if let Ok(n) = suffix.parse::<u32>() {
            nums.push(n);
            end = colon_pos;
        } else {
            break;
        }
    }
    let path = &matched[..end];
    match nums.as_slice() {
        [] => (path, None, None),
        [line] => (path, Some(*line), None),
        [col, line] => (path, Some(*line), Some(*col)),
        _ => (path, None, None),
    }
}

fn parse_u32_at(text: &str, start: usize) -> Option<(u32, usize)> {
    let mut end = start;
    for (idx, ch) in text[start..].char_indices() {
        if !ch.is_ascii_digit() {
            break;
        }
        end = start + idx + ch.len_utf8();
    }
    if end == start {
        return None;
    }
    text[start..end].parse::<u32>().ok().map(|n| (n, end))
}

fn location_suffix_tail_is_clean(text: &str, end: usize) -> bool {
    !text[end..]
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn code_candidate_display_end(line_text: &str, path_end: usize) -> usize {
    let suffix = &line_text[path_end..];

    let paren_digits_start = if suffix.starts_with(":(") {
        Some(path_end + 2)
    } else if suffix.starts_with('(') {
        Some(path_end + 1)
    } else {
        None
    };
    if let Some(digits_start) = paren_digits_start
        && let Some((_, after_line)) = parse_u32_at(line_text, digits_start)
        && let Some(separator) = line_text[after_line..].chars().next()
        && matches!(separator, ',' | ':')
    {
        let col_start = after_line + separator.len_utf8();
        if let Some((_, after_col)) = parse_u32_at(line_text, col_start)
            && line_text[after_col..].starts_with(')')
        {
            let display_end = after_col + 1;
            if location_suffix_tail_is_clean(line_text, display_end) {
                return display_end;
            }
        }
    }

    if !suffix.starts_with(':') {
        return path_end;
    }
    let Some((_, after_line)) = parse_u32_at(line_text, path_end + 1) else {
        return path_end;
    };
    let mut display_end = after_line;
    if line_text[display_end..].starts_with(':') {
        let Some((_, after_col)) = parse_u32_at(line_text, display_end + 1) else {
            return path_end;
        };
        display_end = after_col;
    }
    if location_suffix_tail_is_clean(line_text, display_end) {
        display_end
    } else {
        path_end
    }
}

fn canonical_has_code_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
        return false;
    };
    let lower = ext.to_ascii_lowercase();
    CODE_EXTENSIONS.contains(&lower.as_str())
}

pub fn detect_code_paths_on_line_mapped(
    line_text: &str,
    line: crate::terminal::types::Line,
    char_to_col: &[usize],
    cwd: Option<&Path>,
) -> Vec<HyperlinkZone> {
    let mut zones: Vec<HyperlinkZone> = python_traceback_regex()
        .captures_iter(line_text)
        .filter_map(|cap| {
            let path_m = cap.name("path")?;
            let path_str = path_m.as_str();
            let line_no = cap.name("line")?.as_str().parse::<u32>().ok()?;
            let resolved = validated_path_candidate(path_str, cwd, canonical_has_code_extension)?;
            zone_for_candidate(
                line_text,
                line,
                char_to_col,
                resolved,
                CandidateZoneSpec {
                    byte_start: path_m.start(),
                    byte_end: path_m.end(),
                    source: HyperlinkSource::CodePath,
                    line_no: Some(line_no),
                    col_no: None,
                },
            )
        })
        .collect();

    for ext_match in code_extension_regex().find_iter(line_text) {
        let path_end = ext_match.end();
        if !extension_tail_ok(line_text, path_end) {
            continue;
        }
        let display_end = code_candidate_display_end(line_text, path_end);
        for start in candidate_start_positions(line_text, ext_match.start()) {
            let matched = &line_text[start..display_end];
            let (path_str, line_no, col_no) = split_path_and_location(matched);
            let Some(resolved) =
                validated_path_candidate(path_str, cwd, canonical_has_code_extension)
            else {
                continue;
            };
            if let Some(zone) = zone_for_candidate(
                line_text,
                line,
                char_to_col,
                resolved,
                CandidateZoneSpec {
                    byte_start: start,
                    byte_end: display_end,
                    source: HyperlinkSource::CodePath,
                    line_no,
                    col_no,
                },
            ) {
                zones.push(zone);
                break;
            }
        }
    }
    zones
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LooseCodePath {
    pub path: String,
    pub byte_start: usize,
    pub byte_end: usize,
    pub line: Option<u32>,
    pub col: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LooseMatch {
    Unique(PathBuf),
    Ambiguous,
}

fn is_loose_candidate(path_str: &str) -> bool {
    !path_str.is_empty()
        && !contains_control_char(path_str)
        && !path_str.chars().any(char::is_whitespace)
        && !path_str.starts_with('~')
        && !is_posix_absolute(path_str)
        && !is_windows_absolute(path_str)
        && !has_url_scheme_prefix(path_str)
        && (has_path_separator(path_str) || stem_len(path_str) >= MIN_BARE_STEM_LEN)
}

pub fn loose_code_paths(line_text: &str, cwd: Option<&Path>) -> Vec<LooseCodePath> {
    let mut found = Vec::new();
    for ext_match in code_extension_regex().find_iter(line_text) {
        let path_end = ext_match.end();
        if !extension_tail_ok(line_text, path_end) {
            continue;
        }
        let display_end = code_candidate_display_end(line_text, path_end);
        let starts = candidate_start_positions(line_text, ext_match.start());
        let resolves = starts.iter().any(|start| {
            let (path_str, _, _) = split_path_and_location(&line_text[*start..display_end]);
            validated_path_candidate(path_str, cwd, canonical_has_code_extension).is_some()
        });
        if resolves {
            continue;
        }
        let Some(start) = starts.last().copied() else {
            continue;
        };
        let (path_str, line, col) = split_path_and_location(&line_text[start..display_end]);
        if is_loose_candidate(path_str) {
            found.push(LooseCodePath {
                path: path_str.to_owned(),
                byte_start: start,
                byte_end: display_end,
                line,
                col,
            });
        }
    }
    found
}

fn forward_slashes(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let mut rest = normalized.as_str();
    while let Some(stripped) = rest.strip_prefix("./") {
        rest = stripped;
    }
    rest.to_owned()
}

pub fn match_loose_path(
    path: &str,
    root: Option<&Path>,
    project: Option<(&Path, &[String])>,
) -> Option<LooseMatch> {
    if let Some(root) = root
        && let Some(found) = existing_file(&root.join(path))
    {
        return Some(LooseMatch::Unique(found));
    }
    let wanted = forward_slashes(path);
    if wanted.is_empty() || wanted.split('/').any(|part| part == "..") {
        return None;
    }
    let (project_root, files) = project?;
    let tail = format!("/{wanted}");
    let mut matches = files.iter().filter(|file| {
        let file = forward_slashes(file);
        file == wanted || file.ends_with(&tail)
    });
    let first = matches.next()?;
    if matches.next().is_some() {
        return Some(LooseMatch::Ambiguous);
    }
    Some(LooseMatch::Unique(project_root.join(first)))
}

pub fn loose_code_zone(
    line_text: &str,
    line: crate::terminal::types::Line,
    char_to_col: &[usize],
    loose: &LooseCodePath,
    found: &LooseMatch,
) -> Option<HyperlinkZone> {
    let target = match found {
        LooseMatch::Unique(path) => path.clone(),
        LooseMatch::Ambiguous => PathBuf::from(&loose.path),
    };
    zone_for_candidate(
        line_text,
        line,
        char_to_col,
        target,
        CandidateZoneSpec {
            byte_start: loose.byte_start,
            byte_end: loose.byte_end,
            source: HyperlinkSource::CodePath,
            line_no: loose.line,
            col_no: loose.col,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn line0() -> crate::terminal::types::Line {
        crate::terminal::types::Line(0)
    }

    #[test]
    fn a_path_of_another_machine_is_read_from_its_form_alone() {
        let found = |text: &str| -> Vec<(String, usize, usize)> {
            let columns: Vec<usize> = (0..text.chars().count()).collect();
            detect_remote_paths(text, line0(), &columns)
                .into_iter()
                .map(|zone| (zone.uri, zone.start.column.0, zone.end.column.0))
                .collect()
        };
        let one = |path: &str, first, last| vec![(path.to_owned(), first, last)];
        assert_eq!(found("saved out/plot.png."), one("out/plot.png", 6, 17));
        assert_eq!(found("at src/main.rs:12:5"), one("src/main.rs", 3, 18));
        assert_eq!(found("see (~/a/b.md#L3-L9)"), one("~/a/b.md", 5, 18));
        assert_eq!(found("C:\\out\\a.txt:3"), one("C:\\out\\a.txt", 0, 13));
        assert_eq!(found("见：/srv/é.txt。"), one("/srv/é.txt", 2, 11));
        assert_eq!(found("/a（1）.txt"), one("/a（1）.txt", 0, 8));
        assert_eq!(found("a/b(1).txt)"), one("a/b(1).txt", 0, 9));
        for text in [
            "main.rs",
            "src/bin",
            "https://example.com/a.png",
            "//cdn/a.js",
            "\\\\server\\a.txt",
            "$HOME/a.txt",
            "/srv/",
            "",
        ] {
            assert_eq!(found(text), [], "{text}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_link_to_a_name_windows_shortens_keeps_naming_the_checked_file() {
        let planted = paneflow_git::fixture::LinkToAShare::planted();
        let folder = planted.folder();
        fs::create_dir(folder.join("plain")).unwrap();
        fs::rename(planted.at("moved"), folder.join("plain").join("file.txt")).unwrap();
        let dotted = PathBuf::from(format!(r"\\?\{}\plain.", folder.display()));
        fs::create_dir(&dotted).unwrap();
        fs::write(dotted.join("file.txt"), "checked").unwrap();
        fs::create_dir(folder.join("real")).unwrap();
        let spaced = PathBuf::from(format!(r"\\?\{}\real ", folder.display()));
        std::os::windows::fs::symlink_dir(&dotted, &spaced).unwrap();
        let link = folder.join("notes.txt");
        std::os::windows::fs::symlink_file(folder.join("real ").join("file.txt"), &link).unwrap();

        let mut read = None;
        let visits = planted.share.visits_during(|| {
            read = existing_file(&link).and_then(|found| fs::read_to_string(found).ok());
        });
        fs::remove_dir(&spaced).unwrap();
        fs::remove_dir_all(&dotted).unwrap();
        assert_eq!((visits, read.as_deref()), (0, Some("checked")));
    }

    fn ascii_map(text: &str) -> Vec<usize> {
        (0..text.chars().count()).collect()
    }

    #[test]
    fn detect_urls_trims_trailing_paren_dot_end_to_end() {
        let line = "see https://example.com/path). for details";
        let map = ascii_map(line);
        let zones = detect_urls_on_line_mapped(line, line0(), &map);
        assert_eq!(zones.len(), 1, "expected exactly one URL zone");
        assert_eq!(zones[0].uri, "https://example.com/path");
    }

    #[test]
    fn detect_urls_preserves_wikipedia_disambiguation_end_to_end() {
        let url = "https://en.wikipedia.org/wiki/Example_(disambiguation)";
        let line = format!("see {url}.");
        let map = ascii_map(&line);
        let zones = detect_urls_on_line_mapped(&line, line0(), &map);
        assert_eq!(zones.len(), 1);
        assert_eq!(
            zones[0].uri, url,
            "balanced parens kept; only the trailing . stripped"
        );
    }

    #[test]
    fn file_urls_are_not_generic_openable_links() {
        let line = "see file:///tmp/README.md and https://example.com";
        let map = ascii_map(line);
        let zones = detect_urls_on_line_mapped(line, line0(), &map);

        assert_eq!(zones.len(), 1);
        assert_eq!(zones[0].uri, "https://example.com");
        assert!(!is_url_scheme_openable("file:///tmp/README.md"));
        assert!(!is_url_scheme_openable("file://localhost/tmp/README.md"));
    }

    fn write_md(dir: &Path, name: &str) -> PathBuf {
        let p = dir.join(name);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).expect("create dir");
        }
        fs::write(&p, b"# test").expect("write md");
        p
    }

    fn canonical_display(p: &Path) -> String {
        let canonical = p.canonicalize().expect("canonicalize");
        let s = canonical.to_string_lossy().into_owned();
        s.strip_prefix(r"\\?\").map(str::to_owned).unwrap_or(s)
    }

    #[cfg(unix)]
    #[test]
    fn linux_absolute_path_existing_matches() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let md = write_md(tmp.path(), "doc.md");
        let canonical = md.canonicalize().expect("canonicalize");
        let line_text = format!("see {}", md.to_string_lossy());
        let map = ascii_map(&line_text);
        let zones = detect_file_paths_on_line_mapped(&line_text, line0(), &map, None);
        assert_eq!(zones.len(), 1);
        assert_eq!(PathBuf::from(&zones[0].uri), canonical);
        assert_eq!(zones[0].source, HyperlinkSource::FilePath);
        assert!(zones[0].is_openable);
    }

    #[test]
    fn windows_absolute_path_classified_correctly() {
        assert!(is_windows_absolute("C:\\Users\\arthur\\doc.md"));
        assert!(is_windows_absolute("D:/repo/README.md"));
        assert!(is_windows_absolute(r"\\server\share\README.md"));
        assert!(is_windows_absolute(r"\\?\C:\repo\README.md"));
        assert!(!is_windows_absolute("/etc/foo.md"));
        assert!(!is_windows_absolute("foo.md"));
        assert!(!is_windows_absolute("C:foo"));
    }

    #[test]
    fn relative_with_dot_prefix_resolves_against_cwd() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_md(tmp.path(), "rel.md");
        let line_text = "open ./rel.md now";
        let map = ascii_map(line_text);
        let zones = detect_file_paths_on_line_mapped(line_text, line0(), &map, Some(tmp.path()));
        assert_eq!(zones.len(), 1);
        let resolved = PathBuf::from(&zones[0].uri);
        assert!(resolved.exists());
    }

    #[test]
    fn relative_bare_resolves_against_cwd() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_md(tmp.path(), "README.md");
        let line_text = "edit README.md please";
        let map = ascii_map(line_text);
        let zones = detect_file_paths_on_line_mapped(line_text, line0(), &map, Some(tmp.path()));
        assert_eq!(zones.len(), 1);
    }

    #[test]
    fn quoted_markdown_path_with_spaces_resolves_against_cwd() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_md(tmp.path(), "My Project/README.md");
        let line_text = "open \"My Project/README.md\"";
        let map = ascii_map(line_text);
        let zones = detect_file_paths_on_line_mapped(line_text, line0(), &map, Some(tmp.path()));
        assert_eq!(zones.len(), 1);
        assert!(zones[0].uri.ends_with("README.md"));
    }

    #[test]
    fn unicode_markdown_path_resolves_against_cwd() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_md(tmp.path(), "café.md");
        let line_text = "open café.md";
        let map = ascii_map(line_text);
        let zones = detect_file_paths_on_line_mapped(line_text, line0(), &map, Some(tmp.path()));
        assert_eq!(zones.len(), 1);
        assert!(zones[0].uri.ends_with("café.md"));
    }

    #[test]
    fn markdown_prefix_of_longer_extension_is_rejected() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_md(tmp.path(), "README.md");
        let line_text = "open README.md.old";
        let map = ascii_map(line_text);
        let zones = detect_file_paths_on_line_mapped(line_text, line0(), &map, Some(tmp.path()));
        assert!(zones.is_empty());
    }

    #[test]
    fn missing_file_is_rejected() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let line_text = format!("ghost {}/nope.md", tmp.path().to_string_lossy());
        let map = ascii_map(&line_text);
        let zones = detect_file_paths_on_line_mapped(&line_text, line0(), &map, None);
        assert!(zones.is_empty());
    }

    #[test]
    fn short_numeric_stem_is_rejected() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_md(tmp.path(), "123.md");
        let line_text = "open 123.md";
        let map = ascii_map(line_text);
        let zones = detect_file_paths_on_line_mapped(line_text, line0(), &map, Some(tmp.path()));
        assert!(zones.is_empty(), "short bare stem must be rejected");
    }

    #[test]
    fn short_stem_with_path_separator_is_accepted() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_md(tmp.path(), "os.md");
        let line_text = "open ./os.md";
        let map = ascii_map(line_text);
        let zones = detect_file_paths_on_line_mapped(line_text, line0(), &map, Some(tmp.path()));
        assert_eq!(zones.len(), 1);
    }

    #[test]
    fn case_insensitive_extension() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_md(tmp.path(), "guide.MD");
        let line_text = "see ./guide.MD";
        let map = ascii_map(line_text);
        let zones = detect_file_paths_on_line_mapped(line_text, line0(), &map, Some(tmp.path()));
        assert_eq!(zones.len(), 1);
    }

    #[test]
    fn markdown_long_extension() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_md(tmp.path(), "guide.markdown");
        let line_text = "see ./guide.markdown";
        let map = ascii_map(line_text);
        let zones = detect_file_paths_on_line_mapped(line_text, line0(), &map, Some(tmp.path()));
        assert_eq!(zones.len(), 1);
    }

    #[test]
    fn control_chars_disqualify_match() {
        assert!(contains_control_char("\x1b[31m/foo.md"));
        assert!(!contains_control_char("/foo/bar.md"));
    }

    #[test]
    fn boundary_rejects_mid_token_match() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let md_path = write_md(tmp.path(), "foo.md");
        let display = canonical_display(&md_path);
        let line_text = format!("ok {display}");
        let map = ascii_map(&line_text);
        let zones = detect_file_paths_on_line_mapped(&line_text, line0(), &map, None);
        assert_eq!(zones.len(), 1);

        let line_text2 = "blob/junk.md";
        let map2 = ascii_map(line_text2);
        let zones2 = detect_file_paths_on_line_mapped(line_text2, line0(), &map2, Some(tmp.path()));
        assert!(zones2.is_empty());
    }

    #[test]
    fn relative_without_cwd_is_rejected() {
        let line_text = "see ./foo.md";
        let map = ascii_map(line_text);
        let zones = detect_file_paths_on_line_mapped(line_text, line0(), &map, None);
        assert!(zones.is_empty());
    }

    #[test]
    fn url_scheme_prefix_is_rejected() {
        assert!(has_url_scheme_prefix("file:///etc/shadow.md"));
        assert!(has_url_scheme_prefix("http://evil.example/x.md"));
        assert!(has_url_scheme_prefix("ssh:host.md"));
        assert!(!has_url_scheme_prefix("C:/repo/README.md"));
        assert!(!has_url_scheme_prefix("D:\\proj\\readme.md"));
        assert!(!has_url_scheme_prefix("README.md"));
        assert!(!has_url_scheme_prefix("./foo.md"));

        let line_text = "open file:///tmp/doc.md please";
        let map = ascii_map(line_text);
        let zones = detect_file_paths_on_line_mapped(line_text, line0(), &map, None);
        assert!(zones.is_empty());
    }

    #[test]
    fn canonicalize_resolves_dot_dot_traversal() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let nested = tmp.path().join("nested");
        fs::create_dir_all(&nested).expect("create nested");
        let md = write_md(tmp.path(), "real.md");
        let canonical = PathBuf::from(canonical_display(&md));

        let line_text = "see ../real.md";
        let map = ascii_map(line_text);
        let zones = detect_file_paths_on_line_mapped(line_text, line0(), &map, Some(&nested));
        assert_eq!(zones.len(), 1);
        assert_eq!(PathBuf::from(&zones[0].uri), canonical);
        assert!(!zones[0].uri.contains(".."));
    }

    #[test]
    fn split_location_bare_path_no_location() {
        let (p, l, c) = split_path_and_location("foo.rs");
        assert_eq!(p, "foo.rs");
        assert_eq!(l, None);
        assert_eq!(c, None);
    }

    #[test]
    fn split_location_with_line() {
        let (p, l, c) = split_path_and_location("foo.rs:42");
        assert_eq!(p, "foo.rs");
        assert_eq!(l, Some(42));
        assert_eq!(c, None);
    }

    #[test]
    fn split_location_with_line_and_col() {
        let (p, l, c) = split_path_and_location("src/foo.rs:42:7");
        assert_eq!(p, "src/foo.rs");
        assert_eq!(l, Some(42));
        assert_eq!(c, Some(7));
    }

    #[test]
    fn split_location_preserves_windows_drive_letter() {
        let (p, l, c) = split_path_and_location(r"C:\foo\bar.rs");
        assert_eq!(p, r"C:\foo\bar.rs");
        assert_eq!(l, None);
        assert_eq!(c, None);
    }

    #[test]
    fn split_location_windows_drive_with_line_col() {
        let (p, l, c) = split_path_and_location(r"C:\foo\bar.rs:42:7");
        assert_eq!(p, r"C:\foo\bar.rs");
        assert_eq!(l, Some(42));
        assert_eq!(c, Some(7));
    }

    #[test]
    fn split_location_stops_at_non_digit_segment() {
        let (p, l, c) = split_path_and_location("path.rs:42:notnum:7");
        assert_eq!(p, "path.rs:42:notnum");
        assert_eq!(l, Some(7));
        assert_eq!(c, None);
    }

    #[test]
    fn split_location_paren_form_tsc() {
        let (p, l, c) = split_path_and_location("src/app.ts(42,7)");
        assert_eq!(p, "src/app.ts");
        assert_eq!(l, Some(42));
        assert_eq!(c, Some(7));
    }

    #[test]
    fn split_location_paren_form_with_colon_prefix() {
        let (p, l, c) = split_path_and_location("file.ts:(12,3)");
        assert_eq!(p, "file.ts");
        assert_eq!(l, Some(12));
        assert_eq!(c, Some(3));
    }

    #[test]
    fn split_location_paren_colon_separator() {
        let (p, l, c) = split_path_and_location("Program.cs(10:5)");
        assert_eq!(p, "Program.cs");
        assert_eq!(l, Some(10));
        assert_eq!(c, Some(5));
    }

    #[test]
    fn split_location_non_numeric_paren_is_not_a_location() {
        let (p, l, c) = split_path_and_location("foo.rs(copy)");
        assert_eq!(p, "foo.rs(copy)");
        assert_eq!(l, None);
        assert_eq!(c, None);
    }

    #[test]
    fn code_path_scanner_matches_paren_location() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ts_path = write_md(tmp.path(), "app.ts");
        let display = canonical_display(&ts_path);
        let line_text = format!("{display}(42,7): error TS2345");
        let map = ascii_map(&line_text);
        let zones = detect_code_paths_on_line_mapped(&line_text, line0(), &map, None);
        assert!(
            zones
                .iter()
                .any(|z| z.line == Some(42) && z.col == Some(7) && z.uri.ends_with("app.ts")),
            "US-013: tsc paren-location must resolve line+col; got {zones:?} zones",
            zones = zones.len()
        );
    }

    #[test]
    fn code_path_scanner_matches_python_traceback() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let py_path = write_md(tmp.path(), "main.py");
        let display = canonical_display(&py_path);
        let line_text = format!("  File \"{display}\", line 10, in <module>");
        let map = ascii_map(&line_text);
        let zones = detect_code_paths_on_line_mapped(&line_text, line0(), &map, None);
        assert!(
            zones
                .iter()
                .any(|z| z.line == Some(10) && z.uri.ends_with("main.py")),
            "US-013: Python traceback frame must resolve the line number"
        );
    }

    #[test]
    fn code_path_scanner_still_matches_update_paren_wrap() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let rs_path = write_md(tmp.path(), "cool.rs");
        let display = canonical_display(&rs_path);
        let line_text = format!("Update({display})");
        let map = ascii_map(&line_text);
        let zones = detect_code_paths_on_line_mapped(&line_text, line0(), &map, None);
        assert!(
            zones
                .iter()
                .any(|z| z.uri.ends_with("cool.rs") && z.line.is_none()),
            "US-013: Update(path) must still match the inner path with no location"
        );
    }

    #[test]
    fn code_path_scanner_matches_rust_at_line_col() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let rs_path = write_md(tmp.path(), "lib.rs");
        let display = canonical_display(&rs_path);
        let line_text = format!("error at {display}:42:7");
        let map = ascii_map(&line_text);
        let zones = detect_code_paths_on_line_mapped(&line_text, line0(), &map, None);
        assert_eq!(zones.len(), 1);
        assert_eq!(zones[0].source, HyperlinkSource::CodePath);
        assert_eq!(zones[0].line, Some(42));
        assert_eq!(zones[0].col, Some(7));
        assert!(zones[0].uri.ends_with("lib.rs"));
    }

    #[test]
    fn code_path_scanner_quoted_path_with_spaces_and_line_col() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_md(tmp.path(), "My Project/src/lib.rs");
        let line_text = "\"My Project/src/lib.rs:12:3\"";
        let map = ascii_map(line_text);
        let zones = detect_code_paths_on_line_mapped(line_text, line0(), &map, Some(tmp.path()));
        assert_eq!(zones.len(), 1);
        assert_eq!(zones[0].line, Some(12));
        assert_eq!(zones[0].col, Some(3));
        assert!(zones[0].uri.ends_with("lib.rs"));
    }

    #[test]
    fn code_path_scanner_unicode_path_resolves_against_cwd() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_md(tmp.path(), "src/café.rs");
        let line_text = "error at src/café.rs:9";
        let map = ascii_map(line_text);
        let zones = detect_code_paths_on_line_mapped(line_text, line0(), &map, Some(tmp.path()));
        assert_eq!(zones.len(), 1);
        assert_eq!(zones[0].line, Some(9));
        assert!(zones[0].uri.ends_with("café.rs"));
    }

    #[test]
    fn code_path_prefix_of_backup_extension_is_rejected() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_md(tmp.path(), "lib.rs");
        let line_text = "error at lib.rs.bak";
        let map = ascii_map(line_text);
        let zones = detect_code_paths_on_line_mapped(line_text, line0(), &map, Some(tmp.path()));
        assert!(zones.is_empty());
    }

    #[test]
    fn code_path_scanner_matches_python_no_location() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let py_path = write_md(tmp.path(), "main.py");
        let display = canonical_display(&py_path);
        let line_text = format!("traceback: {display}");
        let map = ascii_map(&line_text);
        let zones = detect_code_paths_on_line_mapped(&line_text, line0(), &map, None);
        assert_eq!(zones.len(), 1);
        assert_eq!(zones[0].source, HyperlinkSource::CodePath);
        assert_eq!(zones[0].line, None);
        assert_eq!(zones[0].col, None);
    }

    #[test]
    fn code_path_scanner_skips_markdown() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_md(tmp.path(), "README.md");
        let line_text = format!("see {}/README.md", tmp.path().to_string_lossy());
        let map = ascii_map(&line_text);
        let zones = detect_code_paths_on_line_mapped(&line_text, line0(), &map, None);
        assert!(
            zones.is_empty(),
            "markdown must not match code-path scanner"
        );
    }

    #[test]
    fn code_path_scanner_relative_resolves_against_cwd() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_md(tmp.path(), "config.toml");
        let line_text = "see ./config.toml:5";
        let map = ascii_map(line_text);
        let zones = detect_code_paths_on_line_mapped(line_text, line0(), &map, Some(tmp.path()));
        assert_eq!(zones.len(), 1);
        assert_eq!(zones[0].line, Some(5));
    }

    #[test]
    fn code_path_scanner_rejects_missing_file() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let line_text = format!("error at {}/nope.rs:42:7", tmp.path().to_string_lossy());
        let map = ascii_map(&line_text);
        let zones = detect_code_paths_on_line_mapped(&line_text, line0(), &map, None);
        assert!(zones.is_empty());
    }

    #[test]
    fn code_path_scanner_url_scheme_rejected() {
        let line_text = "open file:///tmp/x.rs:42";
        let map = ascii_map(line_text);
        let zones = detect_code_paths_on_line_mapped(line_text, line0(), &map, None);
        assert!(zones.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn a_drive_letter_path_with_backslashes_and_a_line_suffix_is_a_code_link() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let rs_path = write_md(tmp.path(), "main.rs");
        let display = canonical_display(&rs_path);
        assert!(
            display.as_bytes()[1] == b':' && display.contains('\\'),
            "{display}"
        );
        let line_text = format!("error[E0308]: mismatched types at {display}:12:3, see above");
        let map = ascii_map(&line_text);
        let zones = detect_code_paths_on_line_mapped(&line_text, line0(), &map, None);
        let zone = zones
            .iter()
            .find(|zone| zone.uri.ends_with("main.rs"))
            .expect("the Windows path is a link");
        assert_eq!((zone.line, zone.col), (Some(12), Some(3)));
        assert_eq!(
            zone.uri, display,
            "the link carries the plain drive path, never the verbatim \\\\?\\ form"
        );
    }
}
