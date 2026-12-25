use crate::program_status::is_format_character;

const LONGEST_NAME: usize = 247;
const LONGEST_EXTENSION: usize = 32;
const JOINERS: [char; 2] = ['\u{200c}', '\u{200d}'];

fn is_hidden(character: char) -> bool {
    character.is_control() || (is_format_character(character) && !JOINERS.contains(&character))
}

pub(super) fn check_shown(what: &str, text: &str) -> Result<(), String> {
    match text.chars().find(|character| is_hidden(*character)) {
        Some(found) => Err(format!(
            "{what} {text:?} has a control or invisible character (U+{:04X}), so its path cannot be pasted; rename it first",
            u32::from(found)
        )),
        None => Ok(()),
    }
}

pub(super) fn check_typed(path: &str) -> Result<(), String> {
    if path.contains(char::is_control) {
        return Err(format!(
            "the path {path:?} has a control character, so it cannot be pasted; rename it first"
        ));
    }
    Ok(())
}

pub(super) fn check_item(name: &str) -> Result<(), String> {
    check_shown("the name", name)?;
    if name.len() > LONGEST_NAME {
        return Err(format!(
            "the name {name:?} takes {} bytes, and at most {LONGEST_NAME} fit",
            name.len()
        ));
    }
    paneflow_files::check_name(name).map_err(|problem| problem.message)
}

fn cut(text: &str, most: usize) -> &str {
    &text[..text.floor_char_boundary(most)]
}

pub(super) fn of_an_upload(given: &str) -> Result<String, String> {
    let last = given.rsplit(['/', '\\']).next().unwrap_or(given);
    check_shown("the name", last)?;
    let name = match last {
        "" => return Ok("upload".into()),
        name if name.len() <= LONGEST_NAME => name.to_owned(),
        name => match name.rsplit_once('.') {
            Some((stem, extension)) if extension.len() <= LONGEST_EXTENSION => {
                let stem = cut(stem, LONGEST_NAME - extension.len() - 1);
                format!("{stem}.{extension}")
            }
            _ => cut(name, LONGEST_NAME).to_owned(),
        },
    };
    paneflow_files::check_name(&name).map_err(|problem| problem.message)?;
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_with_a_hidden_character_is_refused_and_told() {
        for hidden in [
            "a\nb",
            "a\u{1b}[31mb",
            "a\rb",
            "a\u{202e}b",
            "a\u{200b}b",
            "a\u{85}b",
        ] {
            let refused = check_item(hidden).unwrap_err();
            assert!(
                refused.contains("control or invisible character"),
                "{refused}"
            );
            assert!(of_an_upload(hidden).is_err(), "{hidden:?}");
        }
        for shown in ["été.txt", "a b's.txt", "👩\u{200d}💻.md", "日本語"] {
            check_item(shown).unwrap();
        }
    }

    #[test]
    fn an_upload_keeps_the_last_part_of_its_name_and_its_extension() {
        assert_eq!(of_an_upload("../../etc/passwd").unwrap(), "passwd");
        assert_eq!(of_an_upload(r"C:\a\b.txt").unwrap(), "b.txt");
        assert_eq!(of_an_upload("folder/").unwrap(), "upload");
        assert!(of_an_upload("..").is_err());
        let long = of_an_upload(&format!("{}.tar", "é".repeat(200))).unwrap();
        assert!(
            long.len() <= LONGEST_NAME && long.ends_with("é.tar"),
            "{long}"
        );
        assert!(check_item(&"a".repeat(300)).is_err());
    }
}
