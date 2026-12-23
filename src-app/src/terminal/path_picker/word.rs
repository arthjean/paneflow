use std::path::{MAIN_SEPARATOR, Path, is_separator};

use super::folder::{Places, after_home, is_posix, shell_separators};
use crate::terminal::input::quote_path_for_shell;
use crate::terminal::types::ShellQuoting;

const SEPARATORS: &[char] = &[
    ' ', '\t', '"', '\'', '`', '|', ';', '&', '<', '>', '(', ')', '=',
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Word {
    pub(super) raw: String,
    pub(super) plain: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Insertion {
    pub(crate) erased: usize,
    pub(crate) text: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct HasControlCharacters;

impl Word {
    pub(super) fn ending(line: &str, quoting: ShellQuoting) -> Self {
        let posix = is_posix(quoting);
        let start = line
            .char_indices()
            .rev()
            .find(|&(index, ch)| SEPARATORS.contains(&ch) && !(posix && is_escaped(&line[..index])))
            .map_or(0, |(index, ch)| index + ch.len_utf8());
        let raw = line[start..].to_owned();
        let plain = if posix { unescape(&raw) } else { raw.clone() };
        Self { raw, plain }
    }
}

pub(super) fn insertion(
    value: &str,
    typed: &str,
    quoting: ShellQuoting,
    places: &Places,
) -> Result<Insertion, HasControlCharacters> {
    if value.chars().any(char::is_control) {
        return Err(HasControlCharacters);
    }
    let text = quote(&for_shell(value, quoting, places), quoting);
    Ok(match text.strip_prefix(typed) {
        Some(rest) => Insertion {
            erased: 0,
            text: rest.to_owned(),
        },
        None => Insertion {
            erased: typed.chars().count(),
            text,
        },
    })
}

fn for_shell(value: &str, quoting: ShellQuoting, places: &Places) -> String {
    if let Some(wsl) = &places.wsl
        && let Some(linux) = wsl.to_linux(Path::new(value))
    {
        return if value.ends_with(is_separator) && !linux.ends_with('/') {
            format!("{linux}/")
        } else {
            linux
        };
    }
    if quoting == ShellQuoting::Cmd
        && let Some(rest) = after_home(value)
        && let Some(home) = places.home.as_deref().and_then(Path::to_str)
    {
        return format!("{home}{MAIN_SEPARATOR}{rest}");
    }
    let value = if value.starts_with('-') {
        format!("./{value}")
    } else {
        value.to_owned()
    };
    shell_separators(value, quoting)
}

fn quote(path: &str, quoting: ShellQuoting) -> String {
    let Some(rest) = after_home(path) else {
        return quote_path_for_shell(path, quoting);
    };
    let quoted = quote_path_for_shell(rest, quoting);
    if rest.is_empty() || quoted == rest {
        path.to_owned()
    } else if is_posix(quoting) {
        format!("{}{quoted}", &path[..path.len() - rest.len()])
    } else {
        quote_path_for_shell(path, quoting)
    }
}

fn is_escaped(before: &str) -> bool {
    before.chars().rev().take_while(|ch| *ch == '\\').count() % 2 == 1
}

fn unescape(raw: &str) -> String {
    let mut plain = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            plain.push(ch);
        } else if let Some(escaped) = chars.next() {
            plain.push(escaped);
        }
    }
    plain
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn places() -> Places {
        Places {
            base: None,
            home: Some(PathBuf::from("/home/me")),
            wsl: None,
        }
    }

    fn inserted(value: &str, typed: &str, quoting: ShellQuoting) -> (usize, String) {
        let insertion = insertion(value, typed, quoting, &places()).expect("insertable");
        (insertion.erased, insertion.text)
    }

    #[test]
    fn the_word_starts_after_the_last_unescaped_separator() {
        let word = Word::ending;
        assert_eq!(word("$ cat src/ma", ShellQuoting::Posix).raw, "src/ma");
        assert_eq!(word("$ cat ", ShellQuoting::Posix), Word::default());
        assert_eq!(word("a --out=dist/", ShellQuoting::Posix).raw, "dist/");
        assert_eq!(
            word(r"$ cat my\ do", ShellQuoting::Posix),
            Word {
                raw: r"my\ do".to_owned(),
                plain: "my do".to_owned(),
            }
        );
        assert_eq!(word(r"$ cat a\\ b", ShellQuoting::Posix).raw, "b");
        assert_eq!(
            word(r"PS C:\> cat src\ma", ShellQuoting::PowerShell).plain,
            r"src\ma"
        );
    }

    #[test]
    fn a_path_continuing_the_typed_word_only_adds_its_end() {
        assert_eq!(
            inserted("src/main.rs", "src/ma", ShellQuoting::Posix),
            (0, "in.rs".to_owned())
        );
        assert_eq!(
            inserted("Src/main.rs", "src/ma", ShellQuoting::Posix),
            (6, "Src/main.rs".to_owned())
        );
    }

    #[test]
    fn a_path_that_needs_quotes_replaces_the_typed_word() {
        assert_eq!(
            inserted("my docs/a", "my", ShellQuoting::Posix),
            (2, "'my docs/a'".to_owned())
        );
        assert_eq!(
            inserted("~/my docs/", "~/my", ShellQuoting::Posix),
            (4, "~/'my docs/'".to_owned()),
            "quotes around the tilde would stop the shell from expanding it"
        );
        assert_eq!(
            inserted("~/notes", "", ShellQuoting::PowerShell),
            (0, "~/notes".to_owned())
        );
    }

    #[test]
    fn an_option_like_name_is_inserted_as_a_path() {
        assert_eq!(
            inserted("-rf", "", ShellQuoting::Posix),
            (0, "./-rf".to_owned())
        );
    }

    #[test]
    fn a_name_with_control_characters_is_refused() {
        assert_eq!(
            insertion("evil\rname", "", ShellQuoting::Posix, &places()),
            Err(HasControlCharacters)
        );
    }
}
