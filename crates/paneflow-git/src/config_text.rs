#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub key: String,
    pub value: Option<String>,
}

impl Entry {
    pub(crate) fn text(&self) -> &str {
        self.value.as_deref().unwrap_or_default()
    }

    pub(crate) fn written(&self) -> String {
        let (section, name) = self.key.rsplit_once('.').unwrap_or(("", &self.key));
        let section = match section.split_once('.') {
            Some((section, subsection)) => {
                let subsection = subsection.replace('\\', r"\\").replace('"', "\\\"");
                format!("{section} \"{subsection}\"")
            }
            None => section.to_string(),
        };
        let value = self.value.as_ref().map_or_else(String::new, |value| {
            let value = value
                .replace('\\', r"\\")
                .replace('"', "\\\"")
                .replace('\n', r"\n")
                .replace('\t', r"\t")
                .replace('\u{8}', r"\b");
            format!(" = \"{value}\"")
        });
        format!("[{section}]\n\t{name}{value}\n")
    }

    pub(crate) fn names_another_file(&self) -> bool {
        self.key == "include.path"
            || (self.key.starts_with("includeif.") && self.key.ends_with(".path"))
    }
}

pub(crate) fn entries(text: &str) -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut section = String::new();
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut rest = text.trim_start_matches(is_a_space);
    while let Some(first) = rest.chars().next() {
        rest = match first {
            '#' | ';' => after_the_line(rest),
            '[' => match section_in(&rest[1..]) {
                Some((name, after)) => {
                    section = name;
                    after
                }
                None => after_the_line(rest),
            },
            _ => {
                let (entry, after) = entry_in(rest);
                if !entry.key.is_empty() {
                    entries.push(Entry {
                        key: format!("{section}.{}", entry.key),
                        ..entry
                    });
                }
                after
            }
        }
        .trim_start_matches(is_a_space);
    }
    entries
}

pub(crate) fn given_as_parameters(text: &str) -> Vec<(String, Option<String>)> {
    let mut settings = Vec::new();
    let mut rest = text.trim_start();
    while let Some((given, after)) = dequoted(rest) {
        let (setting, after) = match (after.strip_prefix('='), given.split_once('=')) {
            (Some(after), _) => match dequoted(after) {
                Some((value, after)) => ((given, Some(value)), after),
                None => ((given, None), after),
            },
            (None, Some((key, value))) => ((key.to_string(), Some(value.to_string())), after),
            (None, None) => ((given, None), after),
        };
        settings.push(setting);
        rest = after.trim_start();
    }
    settings
}

fn dequoted(text: &str) -> Option<(String, &str)> {
    let mut read = String::new();
    let mut rest = text.strip_prefix('\'')?;
    loop {
        let (inside, after) = rest.split_once('\'')?;
        read += inside;
        let escaped = ["\\''", "\\!'"]
            .iter()
            .find_map(|escaped| Some((&escaped[1..2], after.strip_prefix(escaped)?)));
        let Some((letter, after)) = escaped else {
            return Some((read, after));
        };
        read += letter;
        rest = after;
    }
}

fn is_a_space(letter: char) -> bool {
    matches!(letter, ' ' | '\t' | '\r' | '\n')
}

fn after_the_line(text: &str) -> &str {
    text.split_once('\n').map_or("", |(_, after)| after)
}

fn section_in(text: &str) -> Option<(String, &str)> {
    let end = text.find(['"', ']', '\n'])?;
    let name = text[..end].trim_matches(is_a_space).to_lowercase();
    match text.as_bytes()[end] {
        b']' => Some((name, &text[end + 1..])),
        b'"' => {
            let mut subsection = String::new();
            let mut letters = text[end + 1..].char_indices();
            while let Some((at, letter)) = letters.next() {
                match letter {
                    '"' => {
                        let after = &text[end + 1 + at + 1..];
                        let after = after.trim_start_matches(is_a_space).strip_prefix(']')?;
                        return Some((format!("{name}.{subsection}"), after));
                    }
                    '\\' => subsection.push(letters.next()?.1),
                    '\n' => return None,
                    letter => subsection.push(letter),
                }
            }
            None
        }
        _ => None,
    }
}

fn entry_in(text: &str) -> (Entry, &str) {
    let end = text.find(['=', '\n', '#', ';']).unwrap_or(text.len());
    let key = text[..end].trim_matches(is_a_space).to_lowercase();
    let Some(assigned) = text[end..].strip_prefix('=') else {
        let entry = Entry { key, value: None };
        return (entry, after_the_line(&text[end..]));
    };
    let (value, after) = value_in(assigned);
    let value = Some(value);
    (Entry { key, value }, after)
}

fn value_in(text: &str) -> (String, &str) {
    let mut value = String::new();
    let mut spaces = String::new();
    let mut is_quoted = false;
    let mut letters = text.char_indices();
    while let Some((at, letter)) = letters.next() {
        let escaped = match letter {
            '\n' => return (value, &text[at + 1..]),
            '#' | ';' if !is_quoted => return (value, after_the_line(&text[at..])),
            '"' => {
                is_quoted = !is_quoted;
                value.push_str(&std::mem::take(&mut spaces));
                continue;
            }
            '\\' => match letters.next().map(|(_, escaped)| escaped) {
                Some('\r') => {
                    letters.next();
                    continue;
                }
                Some('\n') | None => continue,
                Some('n') => '\n',
                Some('t') => '\t',
                Some('b') => '\u{8}',
                Some(escaped) => escaped,
            },
            letter if is_a_space(letter) && !is_quoted => {
                if !value.is_empty() {
                    spaces.push(letter);
                }
                continue;
            }
            letter => letter,
        };
        value.push_str(&std::mem::take(&mut spaces));
        value.push(escaped);
    }
    (value, "")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;

    const SETTINGS: &str = r#"
; a remark
[core]
	bare
	hooksPath = C:\\work\\a pane\\hooks ; another remark
	editor = "a \"quoted\" one"   
	pager = one\
two
[Filter "Large \"Files\" \\ x"]
	Clean = sh -c 'x; y' # cut
	smudge = "sh -c 'x; y' # kept"
[remote.origin] url = \t\"x\"
[include]
	path = ../other
[includeIf "gitdir/i:C:/work/"] path = "C:/a b/c"
[empty]
	value =
[one] two = 1
"#;

    fn read_by_git(file: &std::path::Path) -> Vec<(String, Option<String>)> {
        let folder = file.parent().unwrap();
        let listed = fixture::output(folder, &["config", "--file", "config", "--list", "-z"]);
        assert!(listed.status.success(), "{listed:?}");
        let listed = String::from_utf8(listed.stdout).unwrap();
        listed
            .split_terminator('\0')
            .map(|entry| match entry.split_once('\n') {
                Some((key, value)) => (key.to_string(), Some(value.to_string())),
                None => (entry.to_string(), None),
            })
            .collect()
    }

    #[test]
    fn the_settings_git_gives_its_children_are_read_whole() {
        let folder = tempfile::tempdir().unwrap();
        let given = [
            ("alias.a=b.x", Some("!sh 'it''s' = \"x\"!")),
            ("core.bare", None),
            ("user.name", Some("")),
        ];
        let mut arguments = Vec::new();
        for (key, value) in given {
            let value = value.map_or_else(String::new, |value| format!("={value}"));
            arguments.extend(["-c".to_string(), format!("{key}{value}")]);
        }
        let tell = "alias.tell=!printf %s \"$GIT_CONFIG_PARAMETERS\"";
        arguments.extend(["-c", tell, "tell"].map(String::from));
        let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
        let told = fixture::output(folder.path(), &arguments).stdout;
        let told = given_as_parameters(std::str::from_utf8(&told).unwrap());
        for (key, value) in &given[1..] {
            let value = value.map(str::to_string);
            assert!(told.contains(&(key.to_string(), value)), "{told:?}");
        }
        assert!(told.last().is_some_and(|(key, _)| key == "alias.tell"));

        let read = given_as_parameters(r"'url.a=b.x'='it'\''s'\!'' 'core.bare'= 'old.form=a=b'");
        let read: Vec<_> = read
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_deref()))
            .collect();
        let expected = [
            ("url.a=b.x", Some("it's!")),
            ("core.bare", None),
            ("old.form", Some("a=b")),
        ];
        assert_eq!(read, expected);
    }

    #[test]
    fn every_setting_reads_as_git_reads_it_and_is_written_back_whole() {
        let settings = format!("{SETTINGS}[wide] space = \u{a0}kept\u{a0}\n");
        for text in [settings.clone(), settings.replace('\n', "\r\n")] {
            let folder = tempfile::tempdir().unwrap();
            let file = folder.path().join("config");
            std::fs::write(&file, &text).unwrap();
            let read = read_by_git(&file);
            let ours: Vec<_> = entries(&text)
                .into_iter()
                .map(|entry| (entry.key, entry.value))
                .collect();
            assert_eq!(ours, read);

            let written: String = entries(&text).iter().map(Entry::written).collect();
            std::fs::write(&file, &written).unwrap();
            assert_eq!(read_by_git(&file), read, "{written}");
        }
    }
}
