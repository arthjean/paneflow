pub const MAX_IPC_TEXT_BYTES: usize = 240 * 1024;

const TRUNCATION_MARKER: &str = "\n[paneflow: output truncated to fit IPC frame]\n";

pub fn paginate_scrollback(
    full: &str,
    lines: usize,
    offset: usize,
) -> (String, usize, usize, bool) {
    if full.is_empty() {
        return (String::new(), 0, 0, true);
    }
    let all: Vec<&str> = full.split('\n').collect();
    let total = all.len();
    let end = total.saturating_sub(offset);
    if end == 0 {
        return (String::new(), 0, total, true);
    }
    let start = end.saturating_sub(lines);
    let window = &all[start..end];
    (window.join("\n"), window.len(), total, start == 0)
}

const MATCH_ENVELOPE_BYTES: usize = r#"{"line":-2147483648,"text":""},"#.len();

fn json_escaped_char_len(character: char) -> usize {
    match character {
        '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
        control if u32::from(control) < 0x20 => 6,
        other => other.len_utf8(),
    }
}

fn json_escaped_len(text: &str) -> usize {
    text.chars().map(json_escaped_char_len).sum()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadPage {
    pub text: String,
    pub lines: usize,
    pub eof: bool,
    pub truncated: bool,
}

pub fn fit_read_to_ipc_frame(window: String, lines: usize, eof: bool) -> ReadPage {
    if json_escaped_len(&window) <= MAX_IPC_TEXT_BYTES {
        return ReadPage {
            text: window,
            lines,
            eof,
            truncated: false,
        };
    }

    let budget = MAX_IPC_TEXT_BYTES.saturating_sub(json_escaped_len(TRUNCATION_MARKER));
    let mut used = 0usize;
    let mut fitting = window.len();
    let mut first_whole_line = None;
    for (index, character) in window.char_indices().rev() {
        used += json_escaped_char_len(character);
        if used > budget {
            if character == '\n' {
                first_whole_line = Some(fitting);
            }
            break;
        }
        if character == '\n' {
            first_whole_line = Some(fitting);
        }
        fitting = index;
    }

    let kept = &window[first_whole_line.unwrap_or(fitting)..];
    let kept_lines = kept.split('\n').count();
    ReadPage {
        text: format!("{TRUNCATION_MARKER}{kept}"),
        lines: kept_lines,
        eof: eof && kept_lines == lines,
        truncated: true,
    }
}

pub fn fit_matches_to_ipc_frame(matches: Vec<(i32, String)>) -> (Vec<(i32, String)>, bool) {
    let mut used = 0usize;
    let mut kept = Vec::with_capacity(matches.len());
    for (line, text) in matches {
        used += MATCH_ENVELOPE_BYTES + json_escaped_len(&text);
        if used > MAX_IPC_TEXT_BYTES {
            return (kept, true);
        }
        kept.push((line, text));
    }
    (kept, false)
}

pub fn search_text(full: &str, pattern: &str, max_matches: usize) -> (Vec<(i32, String)>, bool) {
    if pattern.is_empty() || max_matches == 0 {
        return (Vec::new(), false);
    }
    let needle = pattern.to_lowercase();
    let mut matches = Vec::new();
    let mut truncated = false;
    for (index, line) in full.split('\n').enumerate() {
        if !line.to_lowercase().contains(&needle) {
            continue;
        }
        if matches.len() == max_matches {
            truncated = true;
            break;
        }
        let line_number = i32::try_from(index).unwrap_or(i32::MAX);
        matches.push((line_number, line.to_string()));
    }
    (matches, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pagination_returns_the_trailing_window_and_reports_eof_at_the_top() {
        let full = "a\nb\nc\nd";
        assert_eq!(
            paginate_scrollback(full, 2, 0),
            ("c\nd".to_string(), 2, 4, false)
        );
        assert_eq!(
            paginate_scrollback(full, 10, 0),
            ("a\nb\nc\nd".to_string(), 4, 4, true)
        );
        assert_eq!(
            paginate_scrollback(full, 2, 2),
            ("a\nb".to_string(), 2, 4, true)
        );
        assert_eq!(paginate_scrollback(full, 2, 4), (String::new(), 0, 4, true));
        assert_eq!(paginate_scrollback("", 2, 0), (String::new(), 0, 0, true));
    }

    fn pages_of(full: &str) -> Vec<ReadPage> {
        let mut pages = Vec::new();
        let mut offset = 0;
        loop {
            let (window, lines, _, eof) = paginate_scrollback(full, 4_000, offset);
            let page = fit_read_to_ipc_frame(window, lines, eof);
            assert!(page.lines > 0, "a page always moves on");
            offset += page.lines;
            let last = page.eof;
            pages.push(page);
            if last {
                return pages;
            }
        }
    }

    #[test]
    fn a_window_that_fits_is_returned_whole() {
        let page = fit_read_to_ipc_frame("a\nb".to_string(), 2, true);
        assert_eq!(
            page,
            ReadPage {
                text: "a\nb".to_string(),
                lines: 2,
                eof: true,
                truncated: false,
            }
        );
    }

    #[test]
    fn oversized_pages_hold_whole_lines_and_join_into_the_full_text() {
        for (width, count) in [(1, 4_000), (60, 5_000), (97, 5_000), (5_000, 50)] {
            let rows: Vec<String> = (0..count)
                .map(|row| format!("{row} {}", "\"é".repeat(width)))
                .collect();
            let full = rows.join("\n");
            let pages = pages_of(&full);
            let joined: Vec<&str> = pages
                .iter()
                .rev()
                .map(|page| {
                    let text = page.text.strip_prefix(TRUNCATION_MARKER);
                    assert_eq!(text.is_some(), page.truncated);
                    let text = text.unwrap_or(&page.text);
                    assert_eq!(text.split('\n').count(), page.lines);
                    assert!(json_escaped_len(&page.text) <= MAX_IPC_TEXT_BYTES);
                    text
                })
                .collect();
            assert!(joined.join("\n") == full, "rows of width {width}");
        }
    }

    #[test]
    fn a_line_longer_than_a_reply_gives_its_end_and_lets_paging_go_on() {
        let long = format!("oldest{}latest", "é".repeat(MAX_IPC_TEXT_BYTES));
        let pages = pages_of(&format!("first\n{long}\n\nlast"));
        let shown: Vec<(usize, bool, bool)> = pages
            .iter()
            .map(|page| (page.lines, page.eof, page.truncated))
            .collect();
        assert_eq!(
            shown,
            [(2, false, true), (1, false, true), (1, true, false)]
        );
        assert!(pages[0].text.ends_with("]\n\nlast"));
        assert!(pages[1].text.starts_with(TRUNCATION_MARKER));
        assert!(pages[1].text.ends_with("élatest"));
        assert_eq!(pages[2].text, "first");

        let alone = pages_of(&long);
        assert_eq!(alone.len(), 1);
        assert_eq!((alone[0].lines, alone[0].truncated), (1, true));
    }

    #[test]
    fn the_text_budget_counts_json_escapes() {
        let hostile = "\"\\".repeat(MAX_IPC_TEXT_BYTES / 2);
        assert_eq!(hostile.len(), MAX_IPC_TEXT_BYTES);

        let page = fit_read_to_ipc_frame(hostile, 1, true);

        assert!(page.truncated);
        let serialized = serde_json::to_string(&page.text).expect("serialize");
        assert!(
            serialized.len() <= MAX_IPC_TEXT_BYTES + 2,
            "escaped text is {} bytes",
            serialized.len()
        );
        assert!(page.text.starts_with(TRUNCATION_MARKER));
    }

    #[test]
    fn matches_are_dropped_once_their_serialized_size_leaves_the_frame() {
        let row = "\"".repeat(1_000);
        let matches: Vec<(i32, String)> = (0..400).map(|line| (-line, row.clone())).collect();

        let (kept, truncated) = fit_matches_to_ipc_frame(matches);

        assert!(truncated);
        assert!(!kept.is_empty());
        let serialized = serde_json::to_string(
            &kept
                .iter()
                .map(|(line, text)| serde_json::json!({"line": line, "text": text}))
                .collect::<Vec<_>>(),
        )
        .expect("serialize");
        assert!(serialized.len() <= MAX_IPC_TEXT_BYTES);

        let (all, truncated) = fit_matches_to_ipc_frame(vec![(0, "short".to_owned())]);
        assert_eq!(all.len(), 1);
        assert!(!truncated);
    }

    #[test]
    fn text_search_is_case_insensitive_and_capped() {
        let full = "first needle\nsecond NEEDLE\nthird\nfourth needle";
        let (matches, truncated) = search_text(full, "needle", 2);
        assert_eq!(matches.len(), 2);
        assert!(truncated);
        assert_eq!(matches[0], (0, "first needle".to_string()));
        assert_eq!(matches[1], (1, "second NEEDLE".to_string()));

        let (matches, truncated) = search_text(full, "needle", 10);
        assert_eq!(matches.len(), 3);
        assert!(!truncated);
        assert_eq!(matches[2].0, 3);

        assert_eq!(search_text(full, "", 10), (Vec::new(), false));
        assert_eq!(search_text(full, "needle", 0), (Vec::new(), false));
    }
}
