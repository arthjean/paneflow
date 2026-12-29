use std::path::Path;

pub(in crate::leads) const TOKEN: char = '\u{e000}';

const MOST_WHOLE_TOKENS: u32 = 4;

pub(super) fn with_tokens(text: &str, home: &Path) -> String {
    let home = home.display().to_string();
    let home = if cfg!(windows) {
        home.replace('\\', "/")
    } else {
        home
    };
    let mut known = String::new();
    let mut letters = text.chars();
    while let Some(letter) = letters.next() {
        match (letter, letter == '%') {
            (_, true) => match letters.next() {
                Some('d') => known += &home,
                Some('%') | None => known.push('%'),
                Some(_) => known.push(TOKEN),
            },
            _ => known.push(letter),
        }
    }
    known
}

pub(super) fn with_variables(text: &str, variable: &dyn Fn(&str) -> Option<String>) -> String {
    let mut known = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("${") {
        known += before;
        let Some((name, after)) = after.split_once('}') else {
            known += "${";
            rest = after;
            continue;
        };
        match variable(name) {
            Some(value) => known += &value,
            None => known.push(TOKEN),
        }
        rest = after;
    }
    known + rest
}

pub(super) fn readings_of(text: &str) -> Vec<String> {
    let mut readings = vec![text.to_string()];
    let mut read = String::new();
    let mut letters = text.chars().peekable();
    while let Some(letter) = letters.next() {
        if letter != '\\' || read.ends_with(':') {
            read.push(letter);
        } else if let Some(escaped) = letters.next_if_eq(&'\\') {
            read.extend([letter, escaped]);
        } else if letters.peek().is_none_or(|next| !next.is_alphanumeric()) {
            read.push(letter);
        }
    }
    if read != text {
        readings.push(read);
    }
    readings
}

pub(super) fn patterns_of(path: &str) -> Option<Vec<String>> {
    let is_a_whole_name =
        |part: &str| !part.is_empty() && part.chars().all(|letter| letter == TOKEN);
    let is_a_separator = |letter: char| letter == '/' || cfg!(windows) && letter == '\\';
    let whole = path
        .split(is_a_separator)
        .filter(|part| is_a_whole_name(part));
    let whole = u32::try_from(whole.count()).ok()?;
    if whole > MOST_WHOLE_TOKENS {
        return None;
    }
    let choices = 3usize.pow(whole);
    let patterns = (0..choices).map(|choice| {
        let mut choice = choice;
        let parts = path.split_inclusive(is_a_separator).map(|part| {
            let name = part.trim_end_matches(is_a_separator);
            if !is_a_whole_name(name) {
                return part.replace(TOKEN, "*");
            }
            let is = ["*", "..", "."][choice % 3];
            choice /= 3;
            format!("{is}{}", &part[name.len()..])
        });
        parts.collect()
    });
    Some(patterns.collect())
}

pub(super) fn depends_on_the_process_that_opens(path: &str) -> bool {
    let path = path.replace('\\', "/");
    let is_of_a_device =
        path.starts_with("//?/") || path.starts_with("//./") && !path.starts_with("//./pipe/");
    let parts: Vec<&str> = path
        .split('/')
        .filter(|part| !["", "."].contains(part))
        .collect();
    let is_a_process = |part: &str| {
        ["self", "thread-self", "*", ".."].contains(&part)
            || part.contains(TOKEN)
            || part.bytes().all(|byte| byte.is_ascii_digit())
    };
    is_of_a_device
        || path.starts_with('/')
            && parts.windows(2).any(|parts| match parts {
                ["proc", process] => is_a_process(process),
                ["dev", "fd"] => true,
                _ => false,
            })
}

pub(in crate::leads) fn without_addresses(text: &str) -> String {
    let mut kept = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("://") {
        let is_of_a_scheme =
            |letter: char| letter.is_ascii_alphanumeric() || "+-.".contains(letter);
        let start = before.trim_end_matches(is_of_a_scheme).len();
        kept += &before[..start];
        let ends = |letter: char| letter.is_whitespace() || "'\"".contains(letter);
        let end = after.find(ends).unwrap_or(after.len());
        if before[start..]
            .trim_start_matches('-')
            .eq_ignore_ascii_case("file")
        {
            kept += &after[..end];
        }
        kept.push(' ');
        rest = &after[end..];
    }
    kept + rest
}

pub(super) fn keyword_and_value(line: &str) -> (String, &str) {
    let line = line.trim_start_matches('\u{feff}').trim();
    let (keyword, rest) = match line.strip_prefix('"') {
        Some(quoted) => quoted.split_once('"').unwrap_or((quoted, "")),
        None => line.split_at(
            line.find(|letter: char| letter.is_whitespace() || "=\"".contains(letter))
                .unwrap_or(line.len()),
        ),
    };
    let value = rest.trim_start_matches(|letter: char| letter.is_whitespace() || letter == '=');
    (keyword.to_lowercase(), value)
}

pub(super) fn arguments(text: &str) -> Vec<String> {
    let mut arguments = Vec::new();
    let mut argument: Option<String> = None;
    let mut quote = None;
    let mut letters = text.chars().peekable();
    while let Some(letter) = letters.next() {
        match letter {
            '\\' => {
                let is_escaped = |next: &char| {
                    "'\"\\".contains(*next) || quote.is_none() && next.is_whitespace()
                };
                let escaped = letters.next_if(is_escaped).unwrap_or(letter);
                argument.get_or_insert_default().push(escaped);
            }
            _ if quote == Some(letter) => quote = None,
            '\'' | '"' if quote.is_none() => {
                quote = Some(letter);
                argument.get_or_insert_default();
            }
            '#' if quote.is_none() && argument.is_none() => break,
            _ if quote.is_none() && letter.is_whitespace() => arguments.extend(argument.take()),
            _ => argument.get_or_insert_default().push(letter),
        }
    }
    arguments.extend(argument);
    arguments
}

fn arguments_before_openssh_9_9(text: &str) -> Vec<String> {
    let mut arguments = Vec::new();
    let mut rest = text.trim_start();
    while !rest.is_empty() {
        let ends = |letter: char| letter.is_whitespace() || "\"=".contains(letter);
        let (before, after) = rest.split_at(rest.find(ends).unwrap_or(rest.len()));
        if let Some(quoted) = after.strip_prefix('"') {
            let Some((quoted, after)) = quoted.split_once('"') else {
                break;
            };
            arguments.push(format!("{before}{quoted}"));
            rest = after.trim_start();
        } else {
            arguments.push(before.to_string());
            let after = after.trim_start();
            rest = after.strip_prefix('=').unwrap_or(after).trim_start();
        }
    }
    arguments
}

pub(super) fn commands_of_a_match(criteria: &str) -> Vec<String> {
    let mut commands = commands_among(arguments(criteria));
    for command in commands_among(arguments_before_openssh_9_9(criteria)) {
        if !commands.contains(&command) {
            commands.push(command);
        }
    }
    commands
}

fn commands_among(criteria: Vec<String>) -> Vec<String> {
    let mut commands = Vec::new();
    let mut criteria = criteria.into_iter();
    while let Some(criterion) = criteria.next() {
        let criterion = criterion.trim_start_matches('!');
        let (name, value) = match criterion.split_once('=') {
            Some((name, value)) => (name, Some(value.to_string())),
            None => (criterion, None),
        };
        if name.eq_ignore_ascii_case("exec") {
            commands.extend(
                value
                    .filter(|value| !value.is_empty())
                    .or_else(|| criteria.next()),
            );
        }
    }
    commands
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_read_in_every_way_a_program_may_read_it() {
        for (text, readings) in [
            ("sh ~/pane/run", &["sh ~/pane/run"][..]),
            ("sh ~/pa\\ne/run", &["sh ~/pa\\ne/run", "sh ~/pane/run"]),
            ("a\\ b", &["a\\ b"]),
            (r"C:\a\b.exe", &[r"C:\a\b.exe", r"C:\ab.exe"]),
            (r"\\.\pipe", &[r"\\.\pipe", r"\\.pipe"]),
        ] {
            assert_eq!(readings_of(text), readings);
        }
    }

    #[test]
    fn what_only_connecting_tells_may_be_any_name() {
        let home = Path::new("/home/me");
        let patterns = |text| patterns_of(&with_tokens(text, home));
        for (text, expected) in [
            ("%d/a%%b", &["/home/me/a%b"][..]),
            ("/a/%h-%p/b", &["/a/*-*/b"]),
            ("/a/%h/b", &["/a/*/b", "/a/../b", "/a/./b"]),
        ] {
            let expected: Vec<String> = expected.iter().map(|text| text.to_string()).collect();
            assert_eq!(patterns(text), Some(expected), "{text}");
        }
        assert_eq!(patterns("%h/%h/%h/%h/%h"), None);
        let variable = |name: &str| (name == "A").then(|| "/x".to_string());
        assert_eq!(
            with_variables("${A}/${B}/${C", &variable),
            format!("/x/{TOKEN}/${{C")
        );
    }

    #[test]
    fn a_line_is_read_as_ssh_reads_it() {
        for (line, keyword, value) in [
            ("ProxyCommand nc %h %p", "proxycommand", "nc %h %p"),
            (
                "  proxycommand = nc -x a=b %h",
                "proxycommand",
                "nc -x a=b %h",
            ),
            ("\"Include\" a b", "include", "a b"),
            ("LocalCommand\t\"a b\"\r", "localcommand", "\"a b\""),
            ("# ProxyCommand x", "#", "ProxyCommand x"),
            ("", "", ""),
        ] {
            assert_eq!(keyword_and_value(line), (keyword.to_string(), value));
        }
    }

    #[test]
    fn the_commands_of_a_match_are_found_wherever_they_are() {
        for (criteria, commands) in [
            (
                "host a exec \"test -f \\\"b c\\\"\" user d",
                &["test -f \"b c\"", "test -f \\"][..],
            ),
            (
                "exec \"cd \\\" exec = \"sh a/b\" # \"",
                &["cd \" exec = sh", "cd \\", "sh a/b"],
            ),
            (
                "exec=C:\\a\\b.exe !exec 'c d' # exec e",
                &["C:\\a\\b.exe", "c d", "'c", "e"],
            ),
            ("host exec.example.com user exec-er", &[]),
            ("all", &[]),
        ] {
            assert_eq!(commands_of_a_match(criteria), commands, "{criteria}");
        }
    }
}
