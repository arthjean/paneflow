use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const OPEN_PROGRAM: &str = "paneflow-open";
pub const SHOWS_PAGES: &str = "open_url";
pub const BROWSER_ENV: &str = "BROWSER";
const PREFERENCE_ENV: &str = "PANEFLOW_BROWSER";
const LEFT_ALONE: &str = "off";

pub fn program_dir_in(home: &Path) -> PathBuf {
    home.join("bin").join("open")
}

pub fn program_in(home: &Path) -> PathBuf {
    program_dir_in(home).join(format!("{OPEN_PROGRAM}{}", std::env::consts::EXE_SUFFIX))
}

pub(crate) fn name_the_browser(
    env: &mut BTreeMap<String, String>,
    home: &Path,
    inherited: impl Fn(&str) -> Option<String>,
) {
    let held = |name: &str| env.get(name).cloned().or_else(|| inherited(name));
    let is_chosen =
        held(BROWSER_ENV).is_some_and(|browser| !browser.is_empty() && browser != OPEN_PROGRAM);
    let is_left_alone =
        held(PREFERENCE_ENV).is_some_and(|choice| choice.eq_ignore_ascii_case(LEFT_ALONE));
    if is_chosen || is_left_alone || !program_in(home).exists() {
        return;
    }
    let dir = program_dir_in(home);
    let path = held("PATH").unwrap_or_default();
    let mut folders: Vec<PathBuf> = std::env::split_paths(&path)
        .filter(|folder| *folder != dir)
        .collect();
    folders.push(dir);
    let Ok(path) = std::env::join_paths(folders) else {
        return;
    };
    env.insert("PATH".into(), path.to_string_lossy().into_owned());
    env.insert(BROWSER_ENV.into(), OPEN_PROGRAM.into());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_terminal_opens_pages_in_the_window_unless_a_browser_was_chosen() {
        let home = tempfile::tempdir().unwrap();
        let named = |env: &[(&str, &str)], inherited: &[(&str, &str)]| {
            let mut env: BTreeMap<String, String> = env
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect();
            name_the_browser(&mut env, home.path(), |name| {
                let found = inherited.iter().find(|(known, _)| *known == name);
                found.map(|(_, value)| (*value).to_owned())
            });
            (env.remove("BROWSER"), env.remove("PATH"))
        };
        assert_eq!(named(&[], &[]), (None, None));

        std::fs::create_dir_all(program_dir_in(home.path())).unwrap();
        std::fs::write(program_in(home.path()), "x").unwrap();
        let ours = Some(OPEN_PROGRAM.to_owned());
        let path = std::env::join_paths([
            Path::new("first").to_path_buf(),
            program_dir_in(home.path()),
        ])
        .unwrap()
        .into_string()
        .unwrap();
        let with_ours = Some(path.clone());
        assert_eq!(
            named(&[], &[("PATH", "first")]),
            (ours.clone(), with_ours.clone())
        );
        assert_eq!(
            named(&[("PATH", path.as_str())], &[("BROWSER", OPEN_PROGRAM)]),
            (ours, with_ours)
        );
        assert_eq!(named(&[], &[("BROWSER", "firefox")]), (None, None));
        assert_eq!(
            named(&[("BROWSER", "firefox")], &[]),
            (Some("firefox".into()), None)
        );
        assert_eq!(named(&[], &[("PANEFLOW_BROWSER", "off")]), (None, None));
    }
}
