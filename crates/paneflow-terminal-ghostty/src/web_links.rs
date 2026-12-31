use std::sync::OnceLock;

const WEB_LINK: &str = r#"(mailto:|gemini://|gopher://|https://|http://|news:|git://|ssh:|ftp://|ipfs:|ipns:|magnet:|paneflow://workspace/)[^\x00-\x1f\x7f-\x9f<>"\s{}\^⟨⟩`']+"#;

const OPENABLE_SCHEMES: [&str; 13] = [
    "http://",
    "https://",
    "mailto:",
    "gemini://",
    "gopher://",
    "news:",
    "git://",
    "ssh:",
    "ftp://",
    "ipfs:",
    "ipns:",
    "magnet:",
    "paneflow://workspace/",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WebLink<'a> {
    pub uri: &'a str,
    pub first_char: usize,
    pub last_char: usize,
}

pub fn web_links(line: &str) -> impl Iterator<Item = WebLink<'_>> {
    static PATTERN: OnceLock<Option<regex::Regex>> = OnceLock::new();
    PATTERN
        .get_or_init(|| regex::Regex::new(WEB_LINK).ok())
        .iter()
        .flat_map(|pattern| pattern.find_iter(line))
        .map(|found| {
            let uri = without_trailing_punctuation(found.as_str());
            let first_char = line[..found.start()].chars().count();
            WebLink {
                uri,
                first_char,
                last_char: (first_char + uri.chars().count()).saturating_sub(1),
            }
        })
}

pub fn has_openable_scheme(uri: &str) -> bool {
    OPENABLE_SCHEMES
        .iter()
        .any(|scheme| uri.starts_with(scheme))
}

fn without_trailing_punctuation(url: &str) -> &str {
    let count = |wanted: char| url.chars().filter(|found| *found == wanted).count();
    let (open_parens, mut close_parens) = (count('('), count(')'));
    let (open_brackets, mut close_brackets) = (count('['), count(']'));

    let mut end = url.len();
    while let Some(last) = url[..end].chars().next_back() {
        let strip = match last {
            '.' | ',' | ':' | ';' | '!' | '?' | '(' | '[' => true,
            ')' if close_parens > open_parens => {
                close_parens -= 1;
                true
            }
            ']' if close_brackets > open_brackets => {
                close_brackets -= 1;
                true
            }
            _ => false,
        };
        if !strip {
            break;
        }
        end -= last.len_utf8();
    }
    &url[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trailing_punctuation_stays_out_of_a_link_and_balanced_brackets_stay_in() {
        for (written, expected) in [
            ("https://example.com/path.", "https://example.com/path"),
            ("https://example.com/path,", "https://example.com/path"),
            ("https://example.com/path).", "https://example.com/path"),
            ("https://example.com/a(b))", "https://example.com/a(b)"),
            ("https://example.com/a[b]", "https://example.com/a[b]"),
            ("https://example.com/a]", "https://example.com/a"),
            ("https://example.com/p!?;:", "https://example.com/p"),
            (
                "https://en.wikipedia.org/wiki/Example_(disambiguation)",
                "https://en.wikipedia.org/wiki/Example_(disambiguation)",
            ),
            (
                "https://example.com/path?q=1&r=2#anchor",
                "https://example.com/path?q=1&r=2#anchor",
            ),
        ] {
            assert_eq!(without_trailing_punctuation(written), expected);
        }
    }

    #[test]
    fn a_link_knows_its_first_and_last_characters() {
        let found: Vec<_> = web_links("é https://a.b/c. et mailto:x@y").collect();
        assert_eq!(
            found,
            [
                WebLink {
                    uri: "https://a.b/c",
                    first_char: 2,
                    last_char: 14
                },
                WebLink {
                    uri: "mailto:x@y",
                    first_char: 20,
                    last_char: 29
                }
            ]
        );
        assert_eq!(web_links("see file:///tmp/README.md").count(), 0);
        assert!(!has_openable_scheme("file:///tmp/README.md"));
    }
}
