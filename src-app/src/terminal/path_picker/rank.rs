use std::cmp::Reverse;
use std::ops::Range;

const EXACT: i32 = 10_000;
const PREFIX: i32 = 7_000;
const WORD_START: i32 = 6_000;
const INITIALS: i32 = 4_000;
const INSIDE: i32 = 3_500;
const WHOLE_WORD_BONUS: i32 = 1_500;
const OFFSET_COST: i32 = 10;
const SCATTERED_CONSECUTIVE: i32 = 16;
const SCATTERED_WORD_START: i32 = 30;

struct Match {
    score: i32,
    highlights: Vec<Range<usize>>,
}

struct Label {
    chars: Vec<char>,
    folded: Vec<char>,
}

impl Label {
    fn new(text: &str) -> Self {
        let chars: Vec<char> = text.chars().collect();
        let folded = chars.iter().copied().map(fold).collect();
        Self { chars, folded }
    }

    fn starts_word(&self, index: usize) -> bool {
        let Some(&before) = index.checked_sub(1).and_then(|last| self.chars.get(last)) else {
            return true;
        };
        let Some(&current) = self.chars.get(index) else {
            return true;
        };
        if splits_words(before) {
            !splits_words(current)
        } else {
            before.is_lowercase() && current.is_uppercase()
        }
    }

    fn ends_word(&self, end: usize) -> bool {
        self.chars.get(end).is_none_or(|&next| splits_words(next)) || self.starts_word(end)
    }

    fn cost(&self, index: usize) -> i32 {
        index as i32 * OFFSET_COST + self.chars.len() as i32
    }
}

pub(super) fn rank(
    labels: impl IntoIterator<Item = String>,
    query: &str,
) -> Vec<(String, Vec<Range<usize>>)> {
    let words: Vec<Vec<char>> = query
        .split_whitespace()
        .map(|word| word.chars().map(fold).collect())
        .collect();
    let mut found: Vec<(String, Match)> = labels
        .into_iter()
        .filter_map(|label| {
            let found = match_label(&label, &words)?;
            Some((label, found))
        })
        .collect();
    found.sort_by_key(|(_, found)| Reverse(found.score));
    found
        .into_iter()
        .map(|(label, found)| (label, found.highlights))
        .collect()
}

fn match_label(text: &str, words: &[Vec<char>]) -> Option<Match> {
    if words.is_empty() {
        return Some(Match {
            score: 0,
            highlights: Vec::new(),
        });
    }
    let label = Label::new(text);
    let mut matched = vec![false; label.chars.len()];
    let mut lowest = EXACT;
    for word in words {
        let (score, positions) = match_word(&label, word)?;
        for position in positions {
            matched[position] = true;
        }
        lowest = lowest.min(score);
    }
    Some(Match {
        score: lowest,
        highlights: ranges(text, &matched),
    })
}

fn match_word(label: &Label, word: &[char]) -> Option<(i32, Vec<usize>)> {
    if label.folded == word {
        return Some((EXACT, (0..word.len()).collect()));
    }
    let occurrences: Vec<usize> = label
        .folded
        .windows(word.len())
        .enumerate()
        .filter_map(|(index, window)| (window == word).then_some(index))
        .collect();
    let at_word = occurrences
        .iter()
        .copied()
        .find(|&index| label.starts_word(index));
    if let Some(index) = at_word {
        let base = if index == 0 { PREFIX } else { WORD_START };
        let end = index + word.len();
        let bonus = if label.ends_word(end) {
            WHOLE_WORD_BONUS
        } else {
            0
        };
        return Some((base - label.cost(index) + bonus, (index..end).collect()));
    }
    if let Some(positions) = initials(label, word) {
        return Some((INITIALS - label.cost(positions[0]), positions));
    }
    if let Some(&index) = occurrences.first() {
        return Some((
            INSIDE - label.cost(index),
            (index..index + word.len()).collect(),
        ));
    }
    scattered(label, word)
}

fn initials(label: &Label, word: &[char]) -> Option<Vec<usize>> {
    let mut wanted = word.iter().peekable();
    let mut positions = Vec::with_capacity(word.len());
    for (index, folded) in label.folded.iter().enumerate() {
        if label.starts_word(index) && wanted.next_if_eq(&folded).is_some() {
            positions.push(index);
        }
    }
    (wanted.peek().is_none() && !positions.is_empty()).then_some(positions)
}

fn scattered(label: &Label, word: &[char]) -> Option<(i32, Vec<usize>)> {
    let mut wanted = word.iter().peekable();
    let mut positions: Vec<usize> = Vec::with_capacity(word.len());
    let mut score = 0;
    for (index, folded) in label.folded.iter().enumerate() {
        if wanted.next_if_eq(&folded).is_none() {
            continue;
        }
        score += 1;
        if positions.last().is_some_and(|last| last + 1 == index) {
            score += SCATTERED_CONSECUTIVE;
        }
        if label.starts_word(index) {
            score += SCATTERED_WORD_START;
        }
        positions.push(index);
    }
    if wanted.peek().is_some() {
        return None;
    }
    let first = *positions.first()? as i32;
    Some((
        score - (label.chars.len() as i32 / 2 + first * 2),
        positions,
    ))
}

fn ranges(text: &str, matched: &[bool]) -> Vec<Range<usize>> {
    let mut merged: Vec<Range<usize>> = Vec::new();
    for ((start, ch), _) in text
        .char_indices()
        .zip(matched)
        .filter(|(_, matched)| **matched)
    {
        let end = start + ch.len_utf8();
        match merged.last_mut() {
            Some(last) if last.end == start => last.end = end,
            _ => merged.push(start..end),
        }
    }
    merged
}

fn splits_words(ch: char) -> bool {
    matches!(ch, ' ' | '(' | '-' | '.' | '/' | ':' | '[' | '\\' | '_')
}

fn fold(ch: char) -> char {
    ch.to_lowercase().next().unwrap_or(ch)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranked(labels: &[&str], query: &str) -> Vec<String> {
        rank(labels.iter().map(|label| (*label).to_owned()), query)
            .into_iter()
            .map(|(label, _)| label)
            .collect()
    }

    #[test]
    fn the_kind_of_match_decides_the_order() {
        assert_eq!(
            ranked(
                &[
                    "xmain",
                    "m_a_i_n",
                    "my_main.rs",
                    "mxaxixn",
                    "main.rs",
                    "main"
                ],
                "main"
            ),
            [
                "main",
                "main.rs",
                "my_main.rs",
                "m_a_i_n",
                "xmain",
                "mxaxixn"
            ]
        );
        assert!(ranked(&["src/", "docs/"], "xyz").is_empty());
    }

    #[test]
    fn equal_scores_keep_the_order_of_the_folder() {
        assert_eq!(ranked(&["ab1", "ab2", "ab3"], "ab"), ["ab1", "ab2", "ab3"]);
        assert_eq!(ranked(&["b", "a"], ""), ["b", "a"]);
    }

    #[test]
    fn every_word_of_the_query_must_match() {
        assert_eq!(
            ranked(&["my main file.rs", "main.rs"], "main my"),
            ["my main file.rs"]
        );
    }

    #[test]
    fn highlights_cover_the_matched_characters() {
        let found = rank(["Été.md".to_owned()], "été");
        assert_eq!(found[0].1, vec![0.."Été".len()]);
        let found = rank(["path_picker".to_owned()], "pp");
        assert_eq!(found[0].1, vec![0..1, 5..6]);
    }
}
