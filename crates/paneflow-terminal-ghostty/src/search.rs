use regex::Regex;

use crate::{GhosttyError, Point, Result, SearchMatch, SearchResult};

pub const MAX_QUERY_LEN: usize = 512;
const MAX_MATCHES: usize = 10_000;
pub const MAX_SEARCH_CELLS: usize = 12_000_000;
pub const SEARCH_CHUNK_CELLS: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InitialSelection {
    Newest,
    Unselected,
}

const REVEAL_MARGIN: usize = 2;

pub fn reveal_viewport_top(
    first_row: usize,
    last_row: usize,
    viewport_top: usize,
    viewport_rows: usize,
) -> Option<usize> {
    let margin = REVEAL_MARGIN.min(viewport_rows.saturating_sub(1) / 2);
    if first_row < viewport_top + margin {
        let top = first_row.saturating_sub(margin);
        (top != viewport_top).then_some(top)
    } else if last_row + margin >= viewport_top + viewport_rows {
        Some(last_row + margin + 1 - viewport_rows)
    } else {
        None
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NativeSearchSnapshot {
    pub total_matches: usize,
    pub viewport_matches: Vec<SearchMatch>,
    pub selected_match: Option<SearchMatch>,
    pub rail_offsets: std::sync::Arc<[usize]>,
    pub rail_pending: bool,
    pub selected: Option<usize>,
    pub complete: bool,
}

pub struct SearchLine {
    pub line: i32,
    pub text: String,
    pub char_to_column: Vec<usize>,
}

pub struct SearchChunk {
    pub lines: Vec<SearchLine>,
    pub next_row: usize,
    pub total_rows: usize,
    pub cols: usize,
}

pub struct SearchEngine {
    regex: Option<Regex>,
    plain_query: Vec<char>,
    result: SearchResult,
    done: bool,
}

impl SearchEngine {
    pub fn new(query: &str, regex_mode: bool) -> Result<Self> {
        if query.len() > MAX_QUERY_LEN {
            return Err(GhosttyError::LimitExceeded {
                resource: "search query",
                limit: MAX_QUERY_LEN,
            });
        }
        if query.is_empty() {
            return Ok(Self {
                regex: None,
                plain_query: Vec::new(),
                result: SearchResult::default(),
                done: true,
            });
        }
        let (regex, regex_error) = if regex_mode {
            match regex::RegexBuilder::new(query)
                .case_insensitive(true)
                .build()
            {
                Ok(regex) => (Some(regex), None),
                Err(error) => (None, Some(error.to_string())),
            }
        } else {
            (None, None)
        };
        let done = regex_error.is_some();
        Ok(Self {
            regex,
            plain_query: if regex_mode {
                Vec::new()
            } else {
                query.chars().collect()
            },
            result: SearchResult {
                matches: Vec::new(),
                regex_error,
                truncated: false,
            },
            done,
        })
    }

    pub fn push_line(&mut self, line: i32, text: &str, char_to_column: &[usize]) -> bool {
        if self.done {
            return false;
        }
        if let Some(regex) = &self.regex {
            for found in regex.find_iter(text) {
                let start = text[..found.start()].chars().count();
                let count = text[found.start()..found.end()].chars().count();
                push_match(line, char_to_column, start, count, &mut self.result.matches);
                if self.result.matches.len() == MAX_MATCHES {
                    self.result.truncated = true;
                    self.done = true;
                    return false;
                }
            }
        } else {
            let line_chars: Vec<char> = text.chars().collect();
            if line_chars.len() >= self.plain_query.len() {
                for start in 0..=line_chars.len() - self.plain_query.len() {
                    if line_chars[start..start + self.plain_query.len()]
                        .iter()
                        .zip(&self.plain_query)
                        .all(|(&actual, &expected)| {
                            actual.to_lowercase().eq(expected.to_lowercase())
                        })
                    {
                        push_match(
                            line,
                            char_to_column,
                            start,
                            self.plain_query.len(),
                            &mut self.result.matches,
                        );
                        if self.result.matches.len() == MAX_MATCHES {
                            self.result.truncated = true;
                            self.done = true;
                            return false;
                        }
                    }
                }
            }
        }
        true
    }

    pub fn is_done(&self) -> bool {
        self.done
    }

    pub fn finish(mut self, truncated: bool) -> SearchResult {
        self.result.truncated |= truncated;
        self.result
    }
}

fn push_match(
    line: i32,
    char_to_column: &[usize],
    start: usize,
    count: usize,
    matches: &mut Vec<SearchMatch>,
) {
    if count == 0 {
        return;
    }
    if let (Some(&start_column), Some(&end_column)) = (
        char_to_column.get(start),
        char_to_column.get(start + count - 1),
    ) {
        matches.push(SearchMatch {
            start: Point::new(line, start_column),
            end: Point::new(line, end_column),
        });
    }
}

#[cfg(ghostty_native)]
impl crate::engine::DisplayTerminal {
    pub fn search_chunk(&self, start_row: usize, max_cells: usize) -> Result<SearchChunk> {
        let geometry = self.grid_geometry()?;
        if start_row > geometry.total_rows {
            return Err(GhosttyError::AbiMismatch(
                "search start row is outside the grid".into(),
            ));
        }
        let rows = max_cells
            .min(MAX_SEARCH_CELLS)
            .checked_div(geometry.cols)
            .unwrap_or(0)
            .min(geometry.total_rows.saturating_sub(start_row));
        let next_row = start_row.saturating_add(rows);
        let lines = self
            .grid_lines(Some(start_row..next_row))?
            .into_iter()
            .map(|line| SearchLine {
                line: line.line,
                text: line.text,
                char_to_column: line.char_to_column,
            })
            .collect();
        Ok(SearchChunk {
            lines,
            next_row,
            total_rows: geometry.total_rows,
            cols: geometry.cols,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_match_two_rows_inside_the_viewport_leaves_it_where_it_is() {
        assert_eq!(reveal_viewport_top(102, 102, 100, 20), None);
        assert_eq!(reveal_viewport_top(117, 117, 100, 20), None);
        assert_eq!(reveal_viewport_top(101, 101, 100, 20), Some(99));
        assert_eq!(reveal_viewport_top(118, 118, 100, 20), Some(101));
        assert_eq!(reveal_viewport_top(40, 41, 100, 20), Some(38));
        assert_eq!(reveal_viewport_top(300, 301, 100, 20), Some(284));
        assert_eq!(reveal_viewport_top(0, 0, 0, 20), None);
        assert_eq!(reveal_viewport_top(7, 7, 3, 1), Some(7));
    }

    #[test]
    fn shared_engine_maps_wide_and_lowercase_expansion_columns() {
        let mut search = SearchEngine::new("abc", false).unwrap();
        assert!(search.push_line(7, "中İabc", &[0, 2, 3, 4, 5]));
        let result = search.finish(false);

        assert_eq!(result.matches.len(), 1);
        assert_eq!(result.matches[0].start, Point::new(7, 3));
        assert_eq!(result.matches[0].end, Point::new(7, 5));
        assert!(!result.truncated);
    }

    #[test]
    fn invalid_regex_is_a_result_not_a_scan_failure() {
        let search = SearchEngine::new("(", true).unwrap();
        assert!(search.is_done());
        assert!(search.finish(false).regex_error.is_some());
    }
}
