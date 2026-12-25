use crate::problem::{Problem, Reason};

const LONGEST_NAME: usize = 1024;
const LONGEST_QUOTE: usize = 200;
const DEVICES: &[&str] = &["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];

pub(crate) fn quoted(text: &str) -> String {
    let shown = &text[..text.floor_char_boundary(LONGEST_QUOTE)];
    let cut = if shown.len() < text.len() { "..." } else { "" };
    format!("{shown:?}{cut}")
}

fn is_a_device(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end_matches(' ')
        .to_uppercase();
    if DEVICES.contains(&stem.as_str()) {
        return true;
    }
    let Some(port) = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
    else {
        return false;
    };
    let mut digits = port.chars();
    matches!(
        (digits.next(), digits.next()),
        (Some('0'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}'), None)
    )
}

pub fn windows_refuses(name: &str) -> Option<&'static str> {
    if name
        .chars()
        .any(|letter| letter < ' ' || r#"<>:"/\|?*"#.contains(letter))
    {
        return Some("has a character Windows refuses in a name");
    }
    if name.ends_with(['.', ' ']) {
        return Some("ends with a dot or a space, which Windows drops");
    }
    if is_a_device(name) {
        return Some("is the name of a Windows device");
    }
    None
}

pub fn check_name(name: &str) -> Result<(), Problem> {
    let refused = if name.is_empty() || name == "." || name == ".." {
        Some("is not a file name")
    } else if name.len() > LONGEST_NAME {
        Some("is too long for a name")
    } else if name.contains(['/', '\0']) {
        Some("has a character that cannot be in a name")
    } else if cfg!(windows) {
        windows_refuses(name)
    } else {
        None
    };
    match refused {
        Some(why) => Err(Problem::new(
            Reason::BadName,
            format!("{} {why}", quoted(name)),
        )),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_mean_something_else_on_windows_are_refused_there() {
        for name in [
            "nul",
            "NUL.txt",
            "con",
            "Aux.c",
            "com1",
            "LPT9.log",
            "COM\u{b9}",
            "conin$",
            "nul .txt",
            "a:b",
            "c:",
            "..\\up",
            "a\\b",
            "a.",
            "a ",
            "what?",
            "a\u{7}b",
            "a/b",
        ] {
            assert!(windows_refuses(name).is_some(), "{name:?}");
        }
        for name in [
            "null",
            "com",
            "com10",
            "console",
            "a.b",
            ".hidden",
            "été",
            "a b",
            "auxiliary.c",
            "日本語",
            "com1x",
        ] {
            assert_eq!(windows_refuses(name), None, "{name:?}");
        }
        for name in ["", ".", "..", "a/b", "a\0b"] {
            assert_eq!(check_name(name).unwrap_err().reason, Reason::BadName);
        }
        assert_eq!(check_name("aux").is_err(), cfg!(windows));
    }
}
