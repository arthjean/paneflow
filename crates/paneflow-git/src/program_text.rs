pub(crate) const UNKNOWN: char = '\0';

const THE_PATH_IT_HAD: char = '\u{e001}';

const MOST_NESTED_TEXTS: usize = 8;

const COME_BEFORE_A_PROGRAM: &[&str] = &[
    "!", "do", "elif", "else", "if", "then", "time", "until", "while", "{",
];

const SET_BY_GIT_OR_THE_SHELL: &[&str] = &["PATH", "PWD", "OLDPWD"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Word {
    pub text: String,
    pub is_run: bool,
    pub is_one_place: bool,
    pub holds_words: bool,
}

pub(crate) struct ProgramText {
    pub words: Vec<Word>,
    pub is_plain: bool,
}

type Variable<'a> = &'a dyn Fn(&str) -> Option<String>;

type IsAPlace<'a> = &'a dyn Fn(&str) -> bool;

pub(crate) fn read(text: &str, variable: Variable<'_>, is_a_place: IsAPlace<'_>) -> ProgramText {
    let mut reader = Reader {
        whole: text,
        variable,
        is_a_place,
        words: Vec::new(),
        is_plain: true,
        nesting: 0,
    };
    reader.read(text);
    ProgramText {
        words: reader.words,
        is_plain: reader.is_plain,
    }
}

pub(crate) fn places_in(word: &str) -> Vec<&str> {
    let separates = |letter: char| letter.is_whitespace() || "'\"`;|&()<>=,{}".contains(letter);
    word.split(separates)
        .flat_map(|part| match part.split_once("://") {
            Some((_, below)) => vec![below],
            None => listed_in(part),
        })
        .filter_map(without_its_option)
        .filter(|place| !place.is_empty())
        .collect()
}

pub(crate) fn path_set_by(word: &str) -> Option<&str> {
    let after = word.strip_prefix("PATH")?;
    match after.strip_prefix("+=") {
        Some(added) => Some(added.trim_start_matches(':')),
        None => after.strip_prefix('='),
    }
}

pub(crate) fn is_an_assignment(text: &str) -> bool {
    text.split_once('=').is_some_and(|(name, _)| {
        name.starts_with(|first: char| first.is_ascii_alphabetic() || first == '_')
            && name
                .chars()
                .all(|letter| letter.is_ascii_alphanumeric() || letter == '_')
    })
}

fn without_its_option(part: &str) -> Option<&str> {
    if !part.starts_with('-') {
        return Some(part);
    }
    let at = part.find(['/', '\\', '~', '.', UNKNOWN])?;
    match &part.as_bytes()[..at] {
        [.., letter, b':'] if letter.is_ascii_alphabetic() => Some(&part[at - 2..]),
        _ => Some(&part[at..]),
    }
}

fn listed_in(part: &str) -> Vec<&str> {
    let mut listed = Vec::new();
    let mut start = 0;
    for (at, _) in part.match_indices(':') {
        let before = &part[start..at];
        let is_a_letter = before.len() == 1 || before.len() == 3 && before.starts_with('-');
        let is_a_drive = is_a_letter
            && before.ends_with(|letter: char| letter.is_ascii_alphabetic())
            && part[at + 1..].starts_with(['/', '\\']);
        if !is_a_drive {
            listed.push(&part[start..at]);
            start = at + 1;
        }
    }
    listed.push(&part[start..]);
    listed
}

struct Reader<'a> {
    whole: &'a str,
    variable: Variable<'a>,
    is_a_place: IsAPlace<'a>,
    words: Vec<Word>,
    is_plain: bool,
    nesting: usize,
}

struct Letters<'t>(std::iter::Peekable<std::str::Chars<'t>>);

impl Letters<'_> {
    fn follows(&mut self, letter: char) -> bool {
        self.0.next_if_eq(&letter).is_some()
    }

    fn name(&mut self) -> String {
        let is_of_a_name = |letter: &char| letter.is_ascii_alphanumeric() || *letter == '_';
        std::iter::from_fn(|| self.0.next_if(is_of_a_name)).collect()
    }

    fn is_the_path_itself(&mut self) -> bool {
        let mut ahead = Letters(self.0.clone());
        let is_in_braces = ahead.follows('{');
        let is_it = ahead.name() == "PATH" && (!is_in_braces || ahead.follows('}'));
        if is_it {
            self.0 = ahead.0;
        }
        is_it
    }

    fn until(&mut self, end: char) -> String {
        self.0
            .by_ref()
            .take_while(|letter| *letter != end)
            .collect()
    }

    fn until_closed(&mut self, open: char, close: char) -> String {
        let mut depth = 1;
        self.0
            .by_ref()
            .take_while(|letter| {
                depth += i32::from(*letter == open) - i32::from(*letter == close);
                depth > 0
            })
            .collect()
    }
}

impl Reader<'_> {
    fn read(&mut self, text: &str) {
        let mut letters = Letters(text.chars().peekable());
        let mut word: Option<String> = None;
        let mut is_run = true;
        let mut quote = None;
        while let Some(letter) = letters.0.next() {
            let is_quoted = quote.is_some();
            match letter {
                '\'' | '"' if quote == Some(letter) => quote = None,
                '\'' | '"' if !is_quoted => {
                    quote = Some(letter);
                    word.get_or_insert_default();
                }
                _ if quote == Some('\'') => word.get_or_insert_default().push(letter),
                '\\' => {
                    let is_kept = |next: &char| {
                        next.is_alphanumeric() || is_quoted && !"$`\"\\".contains(*next)
                    };
                    let word = word.get_or_insert_default();
                    if letters.0.peek().is_some_and(is_kept) {
                        word.push('\\');
                    } else {
                        word.extend(letters.0.next());
                    }
                }
                '$' | '`' | '%' => {
                    let sets_the_path = word.as_deref().and_then(path_set_by).is_some();
                    let known = if sets_the_path && letters.is_the_path_itself() {
                        THE_PATH_IT_HAD.to_string()
                    } else {
                        self.expanded(letter, &mut letters)
                    };
                    *word.get_or_insert_default() += &known;
                }
                _ if is_quoted => word.get_or_insert_default().push(letter),
                ';' | '&' | '|' | '(' | ')' | '\n' => {
                    self.is_plain = false;
                    self.end(&mut word, &mut is_run);
                    is_run = true;
                }
                '<' | '>' => self.end(&mut word, &mut is_run),
                _ if letter.is_whitespace() => self.end(&mut word, &mut is_run),
                _ => word.get_or_insert_default().push(letter),
            }
        }
        self.end(&mut word, &mut is_run);
    }

    fn end(&mut self, word: &mut Option<String>, is_run: &mut bool) {
        let Some(text) = word.take() else {
            return;
        };
        let is_one_place = (self.is_a_place)(&text);
        let holds_words = self.nesting < MOST_NESTED_TEXTS
            && text
                .contains(|letter: char| letter.is_whitespace() || "'\"`$;&|()<>".contains(letter))
            && !is_one_place;
        self.words.push(Word {
            text: text.clone(),
            is_run: *is_run,
            is_one_place,
            holds_words,
        });
        *is_run &= is_an_assignment(&text) || COME_BEFORE_A_PROGRAM.contains(&text.as_str());
        if holds_words {
            self.read_inside(&text);
        }
    }

    fn read_inside(&mut self, text: &str) {
        self.is_plain = false;
        if self.nesting < MOST_NESTED_TEXTS {
            self.nesting += 1;
            self.read(text);
            self.nesting -= 1;
        }
    }

    fn expanded(&mut self, sign: char, letters: &mut Letters<'_>) -> String {
        let mut ahead = Letters(letters.0.clone());
        let asked = match (sign, ahead.0.peek()) {
            ('%', _) => {
                let name = ahead.name();
                let value = ahead.follows('%').then(|| self.value_of(&name)).flatten();
                if value.is_some() {
                    letters.0 = ahead.0;
                }
                return value.unwrap_or_else(|| sign.to_string());
            }
            ('`', _) => ahead.until('`'),
            (_, Some('(')) => {
                ahead.0.next();
                ahead.until_closed('(', ')')
            }
            (_, Some('{')) => {
                ahead.0.next();
                let inside = ahead.until_closed('{', '}');
                letters.0 = ahead.0;
                let mut named = Letters(inside.chars().peekable());
                let name = named.name();
                let rest: String = named.0.collect();
                let value = self.value_of(&name).filter(|_| rest.is_empty());
                return value.unwrap_or_else(|| {
                    self.read_inside(&rest);
                    UNKNOWN.to_string()
                });
            }
            (_, Some(next)) if next.is_ascii_alphabetic() || *next == '_' => {
                let mut name = ahead.name();
                if name.eq_ignore_ascii_case("env") && ahead.follows(':') {
                    name = ahead.name();
                }
                letters.0 = ahead.0;
                return self.value_of(&name).unwrap_or_else(|| {
                    self.is_plain = false;
                    let is_here = name == "PWD" && !self.whole.contains("PWD=");
                    if is_here { '.' } else { UNKNOWN }.to_string()
                });
            }
            (_, Some(next)) if next.is_ascii_digit() || "@*#?!-$".contains(*next) => {
                letters.0.next();
                self.is_plain = false;
                return UNKNOWN.to_string();
            }
            _ => return sign.to_string(),
        };
        letters.0 = ahead.0;
        self.read_inside(&asked);
        if asked.trim() == "pwd" { '.' } else { UNKNOWN }.to_string()
    }

    fn value_of(&self, name: &str) -> Option<String> {
        let is_changed = SET_BY_GIT_OR_THE_SHELL.contains(&name)
            || name.starts_with("GIT_")
            || self.whole.match_indices(name).any(|(at, _)| {
                let is_of_a_name = |letter: char| letter.is_ascii_alphanumeric() || letter == '_';
                let before = &self.whole[..at];
                let after = &self.whole[at + name.len()..];
                !before.ends_with(['$', '{', '%'])
                    && !before.ends_with("$env:")
                    && !before.ends_with(is_of_a_name)
                    && !after.starts_with(is_of_a_name)
            });
        (!name.is_empty() && !is_changed)
            .then(|| (self.variable)(name))
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> (Vec<String>, bool) {
        let variable = |name: &str| (name == "HOME").then(|| "/home/me".to_string());
        let program = read(text, &variable, &|place| place == "C:/a b/tool");
        let words = program.words.into_iter();
        let words = words.map(|word| word.text.replace(UNKNOWN, "<?>"));
        (words.collect(), program.is_plain)
    }

    #[test]
    fn plain_words_are_read_as_the_shell_reads_them() {
        for (text, expected) in [
            ("git-lfs clean -- %f", &["git-lfs", "clean", "--", "%f"][..]),
            ("\"$HOME\"/pane/tool", &["/home/me/pane/tool"]),
            ("${HOME}'/a'\\ b/tool x", &["/home/me/a b/tool", "x"]),
            ("'C:/a b/tool' --wait", &["C:/a b/tool", "--wait"]),
            ("%HOME%/tool", &["/home/me/tool"]),
        ] {
            let (words, is_plain) = words(text);
            let is_read = words.iter().any(|word| word == expected[0]);
            assert!(is_read, "{text}: {words:?}");
            assert_eq!(is_plain, !text.contains("\\ "), "{text}");
            if is_plain {
                assert_eq!(words, expected, "{text}");
            }
        }
    }

    #[test]
    fn what_only_running_the_text_would_tell_is_left_unknown() {
        for (text, expected) in [
            ("$(whoami)/tool", "<?>/tool"),
            ("`whoami`/tool", "<?>/tool"),
            ("\"$1\"", "<?>"),
            ("$NONE/tool", "<?>/tool"),
            ("${HOME%/me}/tool", "<?>/tool"),
            ("HOME=/x; $HOME/tool", "<?>/tool"),
            ("read HOME; $HOME/tool", "<?>/tool"),
            ("sh -c '$HOME/tool'", "/home/me/tool"),
            ("echo \"$(cat $HOME/file)\"", "/home/me/file"),
        ] {
            let (words, is_plain) = words(text);
            assert!(words.iter().any(|word| word == expected), "{words:?}");
            assert!(!is_plain, "{text}");
        }
    }

    #[test]
    fn a_word_is_split_into_the_places_it_can_hold() {
        for (word, places) in [
            ("--file=C:/a/b", &["C:/a/b"][..]),
            ("PATH=/a:/b", &["PATH", "/a", "/b"]),
            ("C:/a:D:\\b", &["C:/a", "D:\\b"]),
            ("-I/a", &["/a"]),
            ("-IC:/a", &["C:/a"]),
            ("file:///a", &["/a"]),
            ("--flag", &[]),
        ] {
            assert_eq!(places_in(word), places, "{word}");
        }
    }
}
