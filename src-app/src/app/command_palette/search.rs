use std::ops::Range;

pub(super) struct Hit {
    pub score: i64,
    pub highlights: Vec<Range<usize>>,
}

pub(super) fn search(
    label: &str,
    aliases: &str,
    description: &str,
    section: &str,
    query: &str,
) -> Option<Hit> {
    let query = query.trim();
    if query.is_empty() {
        return Some(Hit {
            score: 0,
            highlights: Vec::new(),
        });
    }
    let lower = label.to_lowercase();
    let word = query.to_lowercase();
    let (label_score, positions) = score_label(label, &lower, &word);
    let fields = |text: &str| {
        let term = |term: &str| {
            let word = term.to_lowercase();
            let title = if term == query {
                label_score
            } else {
                score_label(label, &lower, &word).0
            };
            let alias = aliases
                .split('|')
                .filter_map(|alias| {
                    let alias = alias.trim().to_lowercase();
                    let matched = if let Some(prefix) = alias.strip_prefix('=') {
                        prefix.starts_with(&word).then_some(prefix)?
                    } else {
                        alias.contains(&word).then_some(alias.as_str())?
                    };
                    Some(if matched == word {
                        3400
                    } else {
                        3000 - matched.len() as i64
                    })
                })
                .max();
            title.max(alias)
        };
        term(text)
            .or_else(|| {
                if !text.contains(' ') {
                    return None;
                }
                text.split(' ')
                    .filter(|s| !s.is_empty())
                    .try_fold(i64::MAX, |score, word| Some(score.min(term(word)?)))
            })
            .or_else(|| {
                (text.len() >= 3 && description.to_lowercase().contains(&text.to_lowercase()))
                    .then_some(1)
            })
    };
    let prefix = |text: &str| {
        text.len() >= 3
            && section
                .get(..text.len())
                .is_some_and(|s| s.to_lowercase() == text.to_lowercase())
    };
    let mut score = fields(query);
    if let Some((head, tail)) = query.split_once([' ', ':'])
        && prefix(head)
    {
        let tail = tail.trim();
        score = score.max(if tail.is_empty() {
            Some(0)
        } else {
            fields(tail)
        });
    }
    if prefix(query) {
        score = score.max(score_label(section, &section.to_lowercase(), &word).0);
    }
    let score = score?;
    Some(Hit {
        score,
        highlights: ranges(label, positions),
    })
}

fn separator(byte: u8) -> bool {
    b" (-./:[\\_".contains(&byte)
}

fn boundary(label: &[u8], i: usize) -> bool {
    i == 0
        || (separator(label[i - 1]) && label[i] != b' ')
        || (label[i - 1].is_ascii_lowercase() && label[i].is_ascii_uppercase())
}

fn score_label(label: &str, lower: &str, word: &str) -> (Option<i64>, Vec<usize>) {
    let original = label.as_bytes();
    let n = label.len() as i64;
    let bytes = if lower.len() == label.len() {
        original
    } else {
        lower.as_bytes()
    };
    let literal = lower.find(word);
    if let Some(i) = literal
        && boundary(bytes, i)
    {
        let end = i + word.len();
        let whole =
            end == bytes.len() || !bytes[end].is_ascii_alphanumeric() || boundary(bytes, end);
        let base = if i == 0 { 7000 } else { 6000 };
        let score = if lower == word {
            10000
        } else {
            base + if whole { 1500 } else { 0 } - 10 * i as i64 - n
        };
        return (Some(score), (i..end).collect());
    }
    let compact = word.replace(' ', "");
    if !compact.is_empty()
        && let Some(path) = initials(bytes, lower.as_bytes(), compact.as_bytes())
    {
        return (Some(4000 - 10 * path[0] as i64 - n), path);
    }
    if let Some(i) = literal {
        return (
            Some(3500 - 10 * i as i64 - n),
            (i..i + word.len()).collect(),
        );
    }
    let mut path = Vec::new();
    let mut points = 0;
    for (i, byte) in lower.bytes().enumerate() {
        if word.as_bytes().get(path.len()) == Some(&byte) {
            points += if path.last().is_some_and(|&prev| prev + 1 == i) {
                16
            } else {
                1
            };
            if boundary(bytes, i) {
                points += 30;
            }
            path.push(i);
            if path.len() == word.len() {
                return (Some(points - 2 * path[0] as i64 - n / 2), path);
            }
        }
    }
    (None, path)
}

fn initials(original: &[u8], lower: &[u8], query: &[u8]) -> Option<Vec<usize>> {
    if query.len() > lower.len() {
        return None;
    }
    let mut paths = vec![None; query.len() + 1];
    paths[query.len()] = Some(Vec::new());
    for i in (0..lower.len()).rev().filter(|&i| boundary(original, i)) {
        for j in 0..query.len() {
            if lower[i] != query[j] {
                continue;
            }
            let common = lower[i..]
                .iter()
                .zip(&query[j..])
                .take_while(|(a, b)| a == b)
                .count();
            for len in (1..=common).rev() {
                if let Some(rest) = &paths[j + len]
                    && rest.first().is_none_or(|&next| next >= i + len)
                {
                    paths[j] = Some((i..i + len).chain(rest.iter().copied()).collect());
                    break;
                }
            }
        }
    }
    paths[0].take()
}

fn ranges(label: &str, positions: Vec<usize>) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    let mut offset = 0;
    let mut positions = positions.into_iter().peekable();
    for (i, ch) in label.char_indices() {
        offset += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
        if positions.peek().is_some_and(|&p| p < offset) {
            while positions.peek().is_some_and(|&p| p < offset) {
                positions.next();
            }
            if let Some(last) = ranges.last_mut()
                && last.end == i
            {
                last.end += ch.len_utf8();
            } else {
                ranges.push(i..i + ch.len_utf8());
            }
        }
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scores_follow_the_matching_path() {
        for (query, expected) in [
            ("split vertical", 10000),
            ("split", 8486),
            ("spl", 6986),
            ("vert", 5926),
            ("lit", 3466),
            ("sv", 3986),
            ("splv", 3986),
            ("sit", 41),
            ("te", -13),
            ("pan:split", 8486),
            ("pan", 6995),
            ("descr", 1),
            ("ri", 2995),
            ("split pane", 3400),
            ("ve spl", 5926),
            ("s v", 3986),
            ("right", 3400),
            ("iv", 2994),
        ] {
            let result = search(
                "Split vertical",
                "pane|divide|=right",
                "test description",
                "Panes",
                query,
            );
            assert_eq!(result.map(|hit| hit.score), Some(expected), "{query}");
        }
        for query in ["igh", "foo", "pa:split", "es"] {
            assert!(
                search(
                    "Split vertical",
                    "pane|divide|=right",
                    "test description",
                    "Panes",
                    query
                )
                .is_none(),
                "{query}"
            );
        }
    }

    #[test]
    fn highlights_follow_the_first_match_at_character_boundaries() {
        let find = |label, word| search(label, "", "", "", word).unwrap().highlights;
        assert_eq!(find("Split vertical", "splv"), vec![0..3, 6..7]);
        assert_eq!(find("Split vertical", "sit"), vec![0..1, 3..5]);
        assert_eq!(
            find("Tab: new tab", "tab"),
            std::iter::once(0..3).collect::<Vec<_>>()
        );
        assert_eq!(find("Éditer fenêtre", "éf"), vec![0..2, 8..9]);
        assert_eq!(
            search("ChangeTheme", "", "", "", "theme").unwrap().score,
            7429
        );
    }
}
