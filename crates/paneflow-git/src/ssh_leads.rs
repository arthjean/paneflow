use std::collections::HashSet;
use std::ffi::OsString;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use super::{Found, Lead, PATTERN_SIGNS, Search, entries_of, matches, spelled};
use crate::config_text::{self, Entry};
use crate::program_text::{self, UNKNOWN, Word};
use crate::search_path::NamedBy;

#[path = "ssh_text.rs"]
mod text;

pub(super) use text::{TOKEN, without_addresses};
use text::{
    arguments, commands_of_a_match, depends_on_the_process_that_opens, keyword_and_value,
    patterns_of, readings_of, with_tokens, with_variables,
};

pub(crate) const COMMAND_SETTING: &str = "core.sshcommand";

const PROGRAM_WITHOUT_A_SHELL: &str = "core.askpass";

const SETTINGS_THAT_HOLD_A_COMMAND: &[&str] =
    &["knownhostscommand", "localcommand", "proxycommand"];

const SETTINGS_THAT_NAME_A_PROGRAM: &[&str] = &[
    "pkcs11provider",
    "securitykeyprovider",
    "smartcarddevice",
    "xauthlocation",
];

const FLAGS_WITHOUT_A_VALUE: &str = "46AaCfGgKkMNnqsTtVvXxYy";

const MOST_SETTINGS: usize = 4096;

const MOST_SETTINGS_OF_THE_ENVIRONMENT: usize = 1024;

const SETTINGS_FILE: &str = "ssh_config";

pub(crate) struct SshPlaces {
    homes: Vec<PathBuf>,
    system: Vec<PathBuf>,
}

impl SshPlaces {
    pub(crate) fn by(variable: impl Fn(&str) -> Option<OsString>) -> Self {
        Self {
            homes: homes_of(&variable),
            system: folders_of_the_system(&variable),
        }
    }

    fn below_the_root_of_git(&self, named: &str) -> Option<PathBuf> {
        let named = named.strip_prefix('/').filter(|_| cfg!(windows))?;
        let settings = self.system.first()?;
        let settings = settings.ends_with("etc/ssh").then_some(settings)?;
        Some(
            settings
                .ancestors()
                .nth(2)?
                .join(named.trim_start_matches('/')),
        )
    }
}

#[cfg(unix)]
fn homes_of(variable: &dyn Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    #[cfg(test)]
    if let Some(home) = HOME_OF_THE_ACCOUNT.with_borrow(Clone::clone) {
        return vec![home];
    }
    home_of_the_account()
        .or_else(|| variable("HOME").map(PathBuf::from))
        .into_iter()
        .collect()
}

#[cfg(windows)]
fn homes_of(variable: &dyn Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let mut homes: Vec<PathBuf> = crate::shares::home_git_uses(variable)
        .into_iter()
        .chain(dirs::home_dir())
        .collect();
    homes.dedup();
    homes
}

#[cfg(all(test, unix))]
thread_local! {
    static HOME_OF_THE_ACCOUNT: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(all(test, unix))]
pub(crate) fn read_ssh_settings_below(home: &Path) {
    HOME_OF_THE_ACCOUNT.set(Some(home.to_path_buf()));
}

#[cfg(unix)]
fn home_of_the_account() -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt as _;

    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut found = std::ptr::null_mut();
    let mut buffer = vec![0 as libc::c_char; 16 * 1024];
    let result = unsafe {
        libc::getpwuid_r(
            libc::getuid(),
            &mut entry,
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut found,
        )
    };
    if result != 0 || found.is_null() || entry.pw_dir.is_null() {
        return None;
    }
    let home = unsafe { std::ffi::CStr::from_ptr(entry.pw_dir) };
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(home.to_bytes())))
}

#[cfg(unix)]
fn folders_of_the_system(_: &dyn Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    [
        "/etc/ssh",
        "/usr/etc/ssh",
        "/usr/local/etc/ssh",
        "/opt/homebrew/etc/ssh",
    ]
    .map(PathBuf::from)
    .to_vec()
}

#[cfg(windows)]
fn folders_of_the_system(variable: &dyn Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let settings_of_git = crate::shares::system_settings();
    let beside_git = settings_of_git.iter().flat_map(|listed| {
        let files = listed.to_str().unwrap_or_default().lines().map(Path::new);
        files.filter_map(|file| file.ancestors().find(|folder| folder.ends_with("etc")))
    });
    let mut folders: Vec<PathBuf> = beside_git
        .map(Path::to_path_buf)
        .chain(variable("ProgramData").map(PathBuf::from))
        .map(|folder| folder.join("ssh"))
        .collect();
    folders.dedup();
    folders
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct SettingsFile {
    file: PathBuf,
    folder: PathBuf,
    home: PathBuf,
}

impl Lead {
    pub(crate) fn told_of_ssh(&self, panes: &[PathBuf]) -> String {
        self.told_of("ssh", "SSH", panes)
    }

    pub(crate) fn told_of_git(&self, panes: &[PathBuf]) -> String {
        self.told_of("Git", "Git", panes)
    }

    fn told_of(&self, reader: &str, settings: &str, panes: &[PathBuf]) -> String {
        let shown = |place: &Path| crate::work_tree::readable(&crate::work_tree::shown(place));
        let any_pane = || crate::search_path::who_writes(Path::new(""), panes);
        let (writer, what) = match self {
            Self::Into(place) | Self::TooManyFolders(place) => {
                let place = as_shown(&place.to_string_lossy());
                let place = Path::new(&place);
                (
                    crate::search_path::who_writes(place, panes),
                    format!("can write {}", shown(place)),
                )
            }
            Self::Named(_) => (
                any_pane(),
                format!("can write a program your {settings} settings name"),
            ),
            Self::Unread(text) => {
                return format!(
                    "because Paneflow cannot tell which file `{}` leads to in your SSH settings, \
                     and {} may have written it. Write that path in full. {}",
                    as_shown(text),
                    any_pane(),
                    crate::search_path::WAY_OUT_OTHERWISE
                );
            }
            Self::TooManySettings(place) => {
                return format!(
                    "because {} leads to more than {MOST_SETTINGS} SSH settings files, too many \
                     to check that {} wrote none of them. {}",
                    shown(place),
                    any_pane(),
                    crate::search_path::WAY_OUT
                );
            }
        };
        format!(
            "because {writer} {what}, which {reader} would read or run. {}",
            crate::search_path::WAY_OUT
        )
    }
}

fn as_shown(text: &str) -> String {
    text.chars()
        .map(|letter| match letter {
            TOKEN => '*',
            letter if letter.is_control() => '?',
            letter => letter,
        })
        .collect()
}

struct Walk<'p> {
    places: &'p SshPlaces,
    home: PathBuf,
    by_default: Vec<SettingsFile>,
    files: Vec<SettingsFile>,
    weighed: HashSet<String>,
}

impl<'p> Walk<'p> {
    fn from(places: &'p SshPlaces) -> Self {
        let home = places.homes.first().cloned().unwrap_or_default();
        let of_the_homes = places.homes.iter().map(|home| (home.join(".ssh"), home));
        let mut by_default: Vec<SettingsFile> = of_the_homes
            .map(|(folder, home)| SettingsFile {
                file: folder.join("config"),
                folder,
                home: home.clone(),
            })
            .collect();
        by_default.extend(places.system.iter().map(|folder| SettingsFile {
            file: folder.join(SETTINGS_FILE),
            folder: folder.clone(),
            home: home.clone(),
        }));
        Self {
            places,
            home,
            files: by_default.clone(),
            by_default,
            weighed: HashSet::new(),
        }
    }

    fn settings_of_a_command(&self, file: PathBuf) -> SettingsFile {
        SettingsFile {
            file,
            folder: self.home.join(".ssh"),
            home: self.home.clone(),
        }
    }
}

pub(crate) fn refuse_to_connect_through_a_pane(command: &Command) -> io::Result<()> {
    if !is_ssh(&command.get_program().to_string_lossy()) {
        return Ok(());
    }
    let Some(options) = options_of_a_connection(command) else {
        return Ok(());
    };
    let refusal = |because: String| {
        let reason = format!("Paneflow does not run ssh, {because}");
        Err(io::Error::new(io::ErrorKind::PermissionDenied, reason))
    };
    let panes = match crate::hardening::listed_folders() {
        Ok(panes) if panes.is_empty() => return Ok(()),
        Ok(panes) => panes,
        Err(error) => {
            return refusal(format!(
                "because it cannot tell which folders a sandboxed pane can write ({error}). {}",
                crate::search_path::WAY_OUT
            ));
        }
    };
    let variable = |name: &str| crate::shares::variable_of(command, name);
    let started_in = match command.get_current_dir() {
        Some(folder) => folder.to_path_buf(),
        None => std::env::current_dir()?,
    };
    let is_in_a_pane = crate::work_tree::Way::to(&started_in).crosses(&panes);
    let (bases, here) = if is_in_a_pane {
        (Vec::new(), vec![started_in])
    } else {
        (vec![started_in], Vec::new())
    };
    let home = crate::shares::home_git_uses(variable);
    let holds = |_: &str| true;
    let text_of = |name: &str| Some(variable(name)?.to_string_lossy().into_owned());
    let mut search = Search::of(&panes, bases, home, &holds, &text_of);
    search.here = here;
    search.is_for_ssh = true;
    match search.in_what_a_connection_uses(&options, &SshPlaces::by(variable)) {
        Ok(()) => Ok(()),
        Err(lead) => refusal(lead.told_of_ssh(&panes)),
    }
}

fn options_of_a_connection(command: &Command) -> Option<Vec<(char, String)>> {
    let mut given = command.get_args().map(|arg| arg.to_string_lossy());
    let mut options = Vec::new();
    let mut names_a_host = false;
    while let Some(arg) = given.next() {
        if arg == "--" {
            names_a_host |= given.next().is_some();
            break;
        }
        let Some(flags) = arg.strip_prefix('-') else {
            if names_a_host {
                break;
            }
            names_a_host = true;
            continue;
        };
        let mut letters = flags
            .trim_start_matches(|flag| FLAGS_WITHOUT_A_VALUE.contains(flag))
            .chars();
        if let Some(option) = letters.next() {
            let value = match letters.as_str() {
                "" => given.next().unwrap_or_default().into_owned(),
                value => value.to_string(),
            };
            options.push((option, value));
        }
    }
    names_a_host.then_some(options)
}

impl Search<'_> {
    fn in_what_a_connection_uses(
        &mut self,
        options: &[(char, String)],
        places: &SshPlaces,
    ) -> Found {
        let mut walk = Walk::from(places);
        if options.iter().any(|(option, _)| *option == 'F') {
            walk.files.clear();
        }
        for (option, value) in options {
            match option {
                'F' | 'o' => self.weigh_an_option(*option, value, &mut walk)?,
                'I' => {
                    let provider = format!("PKCS11Provider {value}");
                    self.weigh_an_option('o', &provider, &mut walk)?;
                }
                _ => {}
            }
        }
        self.in_the_ssh_settings(walk)
    }

    pub(crate) fn in_what_ssh_uses(&mut self, places: &SshPlaces) -> Found {
        self.is_for_ssh = true;
        let mut walk = Walk::from(places);
        let commands = match (self.variable)("GIT_SSH_COMMAND") {
            Some(command) => {
                if self.reads_only_settings_of_its_own(&command) {
                    walk.files.clear();
                }
                vec![command]
            }
            None => {
                let program = (self.variable)("GIT_SSH").filter(|program| !program.is_empty());
                if let Some(program) = &program {
                    self.weigh_a_program(PROGRAM_WITHOUT_A_SHELL, program)?;
                }
                let mut commands = self.ssh_commands.clone();
                let of_the_environment = self.set_by_the_environment()?;
                let of_ssh = of_the_environment
                    .iter()
                    .filter(|setting| setting.entry.key == COMMAND_SETTING);
                commands.extend(of_ssh.map(|setting| setting.entry.text().to_string()));
                if commands.is_empty() && program.is_none() {
                    self.look_in_the_path("ssh", NamedBy::Ssh)?;
                }
                commands
            }
        };
        for command in &commands {
            self.weigh_a_command(command, &mut walk)?;
        }
        self.in_the_ssh_settings(walk)
    }

    pub(super) fn settings_of_the_environment(&self) -> Found<Vec<Entry>> {
        let count = (self.variable)("GIT_CONFIG_COUNT").and_then(|count| count.trim().parse().ok());
        let count: usize = count.unwrap_or(0);
        if count > MOST_SETTINGS_OF_THE_ENVIRONMENT {
            return Err(Lead::Unread(format!("GIT_CONFIG_COUNT={count}")));
        }
        let setting = |key: &str, value: Option<String>| {
            let (section, rest) = key.split_once('.')?;
            let (of_a_name, name) = rest.split_at(rest.rfind('.').map_or(0, |at| at + 1));
            let (section, name) = (section.to_lowercase(), name.to_lowercase());
            Some(Entry {
                key: format!("{section}.{of_a_name}{name}"),
                value,
            })
        };
        let mut settings: Vec<Entry> = (0..count)
            .filter_map(|at| {
                let key = (self.variable)(&format!("GIT_CONFIG_KEY_{at}"))?;
                let value = (self.variable)(&format!("GIT_CONFIG_VALUE_{at}"))?;
                setting(&key, Some(value))
            })
            .collect();
        let parameters = (self.variable)("GIT_CONFIG_PARAMETERS").unwrap_or_default();
        let parameters = config_text::given_as_parameters(&parameters);
        settings.extend(
            parameters
                .into_iter()
                .filter_map(|(key, value)| setting(&key, value)),
        );
        Ok(settings)
    }

    fn reads_only_settings_of_its_own(&self, command: &str) -> bool {
        let program = self.program_in(command);
        let is_ssh = program.words.first().is_some_and(|word| is_ssh(&word.text));
        let mut options = options_of_ssh(&program.words);
        program.is_plain && is_ssh && options.any(|(option, _)| option == 'F')
    }

    fn in_the_ssh_settings(&mut self, mut walk: Walk<'_>) -> Found {
        let mut seen: HashSet<SettingsFile> = HashSet::new();
        while let Some(settings) = walk.files.pop() {
            if !seen.insert(settings.clone()) {
                continue;
            }
            if seen.len() > MOST_SETTINGS {
                return Err(Lead::TooManySettings(settings.folder));
            }
            self.go_to(&settings.file)?;
            if super::is_a_folder(&settings.file) {
                continue;
            }
            let text = self.text_in(&settings.file);
            let text =
                text.map_err(|_| Lead::Unread(settings.file.to_string_lossy().into_owned()))?;
            for line in text.unwrap_or_default().lines() {
                self.weigh_a_line(line, &settings, &mut walk)?;
            }
        }
        Ok(())
    }

    fn weigh_a_line(&mut self, line: &str, settings: &SettingsFile, walk: &mut Walk<'_>) -> Found {
        let (keyword, value) = keyword_and_value(line);
        let commands = match keyword.as_str() {
            "include" => {
                for named in arguments(value) {
                    let folder = std::slice::from_ref(&settings.folder);
                    for pattern in
                        self.places_ssh_opens(&named, &settings.home, folder, walk.places)?
                    {
                        let included = self.files_that_match(&pattern)?;
                        walk.files
                            .extend(included.into_iter().map(|file| SettingsFile {
                                file,
                                ..settings.clone()
                            }));
                    }
                }
                return Ok(());
            }
            "match" => commands_of_a_match(value),
            keyword if SETTINGS_THAT_HOLD_A_COMMAND.contains(&keyword) => vec![value.to_string()],
            keyword if SETTINGS_THAT_NAME_A_PROGRAM.contains(&keyword) => {
                let named = arguments(value).into_iter().next().unwrap_or_default();
                let of_a_variable = named
                    .strip_prefix('$')
                    .filter(|name| !name.starts_with('{'))
                    .and_then(|name| (self.variable)(name));
                let named = of_a_variable.unwrap_or(named);
                if !named.contains(['/', '\\']) {
                    return Ok(());
                }
                let bases = self.bases.clone();
                for pattern in self.places_ssh_opens(&named, &settings.home, &bases, walk.places)? {
                    for program in self.files_that_match(&pattern)? {
                        self.go_to(&program)?;
                    }
                }
                return Ok(());
            }
            _ => return Ok(()),
        };
        for command in commands {
            if command.trim().eq_ignore_ascii_case("none") {
                continue;
            }
            walk.files.extend(walk.by_default.iter().cloned());
            self.weigh_a_command(&with_tokens(&command, &settings.home), walk)?;
        }
        Ok(())
    }

    fn weigh_a_program(&mut self, key: &str, text: &str) -> Found {
        let entry = Entry {
            key: key.to_string(),
            value: Some(text.to_string()),
        };
        self.weigh_program(&entry, &self.bases.clone())
    }

    fn weigh_a_command(&mut self, command: &str, walk: &mut Walk<'_>) -> Found {
        if !walk.weighed.insert(command.to_string()) {
            return Ok(());
        }
        let is_unread = |lead| match lead {
            Lead::Unread(_) => Lead::Unread(command.to_string()),
            lead => lead,
        };
        if command.contains(char::REPLACEMENT_CHARACTER) {
            return Err(Lead::Unread(command.to_string()));
        }
        for reading in readings_of(command) {
            let program = self.program_in(&reading);
            for (option, value) in options_of_ssh(&program.words) {
                self.weigh_an_option(option, &value, walk)
                    .map_err(is_unread)?;
            }
            self.weigh_what_is_not_spelled_in(&program.words)
                .map_err(is_unread)?;
            self.weigh_a_program(COMMAND_SETTING, &without_addresses(&reading))?;
        }
        Ok(())
    }

    fn weigh_an_option(&mut self, option: char, value: &str, walk: &mut Walk<'_>) -> Found {
        if option == 'o' {
            if keyword_and_value(value).0.contains(UNKNOWN) {
                return Err(Lead::Unread(value.to_string()));
            }
            let settings = walk.settings_of_a_command(PathBuf::new());
            return self.weigh_a_line(value, &settings, walk);
        }
        if value.eq_ignore_ascii_case("none") {
            return Ok(());
        }
        if value.contains(UNKNOWN) {
            return Err(Lead::Unread(value.to_string()));
        }
        let bases = self.bases.clone();
        for pattern in self.places_ssh_opens(value, &walk.home, &bases, walk.places)? {
            for file in self.files_that_match(&pattern)? {
                walk.files.push(walk.settings_of_a_command(file));
            }
        }
        Ok(())
    }

    fn weigh_what_is_not_spelled_in(&mut self, words: &[Word]) -> Found {
        let is_not_spelled = |text: &str| text.contains([UNKNOWN, TOKEN]);
        let mut moved_to: Vec<PathBuf> = Vec::new();
        let mut runs_ssh = false;
        let mut is_a_value_of_ssh = false;
        for (at, word) in words.iter().enumerate() {
            let text = word.text.as_str();
            let unread = || Lead::Unread(text.to_string());
            if word.is_run && !program_text::is_an_assignment(text) {
                if is_not_spelled(text) {
                    return Err(unread());
                }
                runs_ssh = false;
            }
            runs_ssh |= is_ssh(text);
            if ["cd", "pushd"].contains(&text) {
                let target = words.get(at + 1).map_or("~", |word| word.text.as_str());
                if is_not_spelled(target) {
                    return Err(unread());
                }
                let target = self.expanded(target);
                let mut bases = [self.bases.clone(), moved_to.clone()].concat();
                if super::is_whole(&target) {
                    bases = vec![PathBuf::new()];
                } else if bases.is_empty() {
                    return Err(Lead::Into(target));
                }
                for base in bases {
                    let folder = base.join(&target);
                    self.go_to(&folder)?;
                    moved_to.push(folder);
                }
            }
            if runs_ssh && (["-E", "-S", "-i"].contains(&text) || text.starts_with("-o")) {
                is_a_value_of_ssh = text.len() == 2;
                continue;
            }
            if word.holds_words {
                is_a_value_of_ssh = false;
                continue;
            }
            if is_a_value_of_ssh && !word.is_run {
                is_a_value_of_ssh = false;
                continue;
            }
            let is_a_path = text.contains('/') || cfg!(windows) && text.contains('\\');
            if is_a_path && text.contains('{') && (text.contains(',') || text.contains("..")) {
                return Err(unread());
            }
            for place in program_text::places_in(&without_addresses(text)) {
                if !place.contains('/') && !(cfg!(windows) && place.contains('\\')) {
                    continue;
                }
                let is_a_home_not_found =
                    place.starts_with('~') && self.expanded(place) == Path::new(place);
                if place.contains(UNKNOWN)
                    || is_a_home_not_found
                    || depends_on_the_process_that_opens(place)
                {
                    return Err(unread());
                }
                if !moved_to.is_empty() {
                    self.go_below(&moved_to, &self.expanded(place))?;
                }
                if place.contains(TOKEN) || place.contains(PATTERN_SIGNS) {
                    let bases = [self.bases.clone(), moved_to.clone()].concat();
                    self.weigh_a_pattern(place, &bases)?;
                }
            }
        }
        Ok(())
    }

    fn weigh_a_pattern(&mut self, place: &str, bases: &[PathBuf]) -> Found {
        let patterns = patterns_of(place).ok_or_else(|| Lead::Unread(place.to_string()))?;
        for pattern in patterns {
            let named = self.expanded(&pattern);
            let bases = if super::is_whole(&named) {
                &[PathBuf::new()][..]
            } else {
                bases
            };
            for base in bases {
                for found in self.files_that_match(&base.join(&named))? {
                    self.go_to(&found)?;
                }
            }
        }
        Ok(())
    }

    fn places_ssh_opens(
        &self,
        named: &str,
        home: &Path,
        folders: &[PathBuf],
        places: &SshPlaces,
    ) -> Found<Vec<PathBuf>> {
        let unread = || Lead::Unread(named.to_string());
        let mut opened = Vec::new();
        let text = with_tokens(&with_variables(named, self.variable), home);
        for reading in readings_of(&text) {
            for pattern in patterns_of(&reading).ok_or_else(unread)? {
                if pattern.contains(char::REPLACEMENT_CHARACTER)
                    || depends_on_the_process_that_opens(&pattern)
                {
                    return Err(unread());
                }
                if let Some(below) = pattern.strip_prefix("~/") {
                    opened.push(home.join(below.trim_start_matches('/')));
                    continue;
                }
                let place = self.expanded(&pattern);
                if pattern.starts_with('~') && place == Path::new(&pattern) {
                    return Err(unread());
                }
                if super::is_whole(&place) {
                    opened.extend(places.below_the_root_of_git(&pattern));
                    opened.push(place);
                } else if folders.is_empty() {
                    return Err(Lead::Into(place));
                } else {
                    opened.extend(folders.iter().map(|folder| folder.join(&place)));
                }
            }
        }
        Ok(opened)
    }

    fn files_that_match(&mut self, pattern: &Path) -> Found<Vec<PathBuf>> {
        if self.may_match_a_pane(&[PathBuf::new()], pattern)? {
            return Err(Lead::Into(pattern.to_path_buf()));
        }
        let mut found = vec![PathBuf::new()];
        for part in pattern.components() {
            let name = part.as_os_str().to_string_lossy();
            if !matches!(part, Component::Normal(_)) || !name.contains(PATTERN_SIGNS) {
                for path in &mut found {
                    path.push(part);
                }
                continue;
            }
            let mut below = Vec::new();
            for folder in found {
                self.go_to(&folder)?;
                let names = entries_of(&folder).into_iter().map(|(_, name)| name);
                below.extend(
                    names
                        .filter(|entry| {
                            matches(&spelled(&name), &spelled(&entry.to_string_lossy()))
                        })
                        .map(|entry| folder.join(entry)),
                );
                if below.len() > MOST_SETTINGS {
                    return Err(Lead::TooManySettings(folder));
                }
            }
            found = below;
        }
        Ok(found)
    }
}

fn is_ssh(program: &str) -> bool {
    named_by(program).eq_ignore_ascii_case("ssh")
}

fn named_by(program: &str) -> &str {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    name.strip_suffix(".exe").unwrap_or(name)
}

fn options_of_ssh(words: &[Word]) -> impl Iterator<Item = (char, String)> + '_ {
    words.iter().enumerate().filter_map(|(at, word)| {
        let given = word
            .text
            .strip_prefix('-')?
            .trim_start_matches(|flag| FLAGS_WITHOUT_A_VALUE.contains(flag));
        let option = given
            .chars()
            .next()
            .filter(|option| "Fo".contains(*option))?;
        let value = match (&given[1..], words.get(at + 1)) {
            ("", Some(next)) if next.is_run => UNKNOWN.to_string(),
            ("", next) => next?.text.clone(),
            (value, _) => value.to_string(),
        };
        Some((option, value))
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn the_home_of_the_account_is_known_whatever_the_environment_says() {
        let shell = std::process::Command::new("sh")
            .args(["-c", "eval printf %s \"~$(id -un)\""])
            .output()
            .unwrap();
        unsafe { std::env::set_var("HOME", "/none") };
        let expected = PathBuf::from(String::from_utf8(shell.stdout).unwrap());
        assert_eq!(home_of_the_account(), Some(expected));
    }
}
