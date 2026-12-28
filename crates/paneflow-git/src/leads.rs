use std::collections::{BTreeSet, HashMap};
use std::ffi::OsString;
use std::fs::File;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use paneflow_home::FolderPlace;

use crate::config_text::{self, Entry};
use crate::pointers::{
    is_absent, is_on_a_share, is_the_null_device, look, place_of, without_line_end,
};
use crate::program_text::{self, ProgramText, UNKNOWN, Word};
use crate::snapshot::PrivateFolder;
use crate::work_tree::Way;

#[path = "data_leads.rs"]
pub(crate) mod data;

const FILE_CAP: u64 = 16 * 1024 * 1024;

const MOST_FILES: usize = 256;

const MOST_NESTED_FILES: usize = 16;

const MOST_FOLDERS_OF_SUBMODULES: usize = 4096;

const FILES_OF_A_GIT_DIRECTORY: &[&str] = &["config", "config.worktree"];

const RULES_OF_A_GIT_DIRECTORY: &[&str] = &[
    "info",
    "info/attributes",
    "info/exclude",
    "info/sparse-checkout",
];

const SETTINGS_THAT_NAME_A_PATH: &[&str] = &[
    "core.attributesfile",
    "core.excludesfile",
    "core.hookspath",
    "core.worktree",
    "init.templatedir",
];

const SETTINGS_THAT_NAME_A_PROGRAM: &[&str] = &[
    "core.alternaterefscommand",
    "core.askpass",
    "core.fsmonitor",
    "core.gitproxy",
    "core.sshcommand",
    "credential.helper",
    "diff.external",
    "gc.recentobjectshook",
    "gpg.program",
    "gpg.ssh.defaultkeycommand",
    "uploadpack.packobjectshook",
];

const SETTINGS_OF_A_NAME_THAT_NAME_A_PROGRAM: &[(&str, &str)] = &[
    ("credential", "helper"),
    ("diff", "command"),
    ("diff", "textconv"),
    ("filter", "clean"),
    ("filter", "process"),
    ("filter", "smudge"),
    ("gpg", "program"),
    ("hook", "command"),
    ("lfs", "clean"),
    ("lfs", "path"),
    ("lfs", "smudge"),
    ("merge", "driver"),
    ("remote", "receivepack"),
    ("remote", "uploadpack"),
    ("remote", "vcs"),
];

const SAYS_WHY_AND_STOPS: &str = "echo 'error: Paneflow does not run a filter this repository \
     needs while a sandboxed pane could change it. Close that pane, then trust its folder in \
     Settings, Worktrees' >&2; exit 1";

const FILTER_THAT_SAYS_WHY: &[(&str, &str)] = &[
    ("clean", SAYS_WHY_AND_STOPS),
    ("smudge", SAYS_WHY_AND_STOPS),
    ("required", "true"),
];

const RUN_WITHOUT_A_SHELL: &[&str] = &["core.askpass", "core.gitproxy", "gpg.program"];

const WORK_ON_THE_FILES_OF_A_REPOSITORY: &[&str] = &["filter", "hook", "lfs"];

const RUN_NO_FILE_OF_A_REPOSITORY: &[&str] = &[
    "cat",
    "dos2unix",
    "expand",
    "git-crypt",
    "git-lfs",
    "tr",
    "unexpand",
    "unix2dos",
];

const PATTERN_SIGNS: [char; 3] = ['*', '?', '['];

const ADDRESSES: &[&str] = &["url", "pushurl", "insteadof", "pushinsteadof"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Path,
    Program,
    Address,
}

fn role_of(entry: &Entry) -> Option<Role> {
    let key = entry.key.as_str();
    if SETTINGS_THAT_NAME_A_PATH.contains(&key) {
        return Some(Role::Path);
    }
    if SETTINGS_THAT_NAME_A_PROGRAM.contains(&key) {
        return Some(Role::Program);
    }
    let (section, rest) = key.split_once('.')?;
    let (_, name) = rest.rsplit_once('.')?;
    let runs_a_command =
        (section, name) == ("submodule", "update") && entry.text().starts_with('!');
    if runs_a_command || SETTINGS_OF_A_NAME_THAT_NAME_A_PROGRAM.contains(&(section, name)) {
        return Some(Role::Program);
    }
    (["remote", "url"].contains(&section) && ADDRESSES.contains(&name)).then_some(Role::Address)
}

#[derive(Debug)]
pub(crate) enum Lead {
    Into(PathBuf),
    TooManyFolders(PathBuf),
    Named(String),
}

impl std::fmt::Display for Lead {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Into(place) => {
                let place = crate::work_tree::readable(&crate::work_tree::shown(place));
                write!(
                    out,
                    "{place} (close that pane, then trust its folder in Settings, Worktrees)"
                )
            }
            Self::TooManyFolders(place) => {
                let place = crate::work_tree::readable(&crate::work_tree::shown(place));
                write!(
                    out,
                    "{place}, which holds too many folders to check (close that pane, then trust \
                     its folder in Settings, Worktrees)"
                )
            }
            Self::Named(key) => write!(
                out,
                "{key}, which names the folder of that pane (close that pane, then trust its \
                 folder in Settings, Worktrees)"
            ),
        }
    }
}

type Found<T = ()> = Result<T, Lead>;

#[derive(Clone)]
struct Setting {
    entry: Entry,
    folder: PathBuf,
}

pub(crate) struct UsersFiles {
    pub global: Vec<PathBuf>,
    pub system: Vec<PathBuf>,
    pub rules: Vec<PathBuf>,
}

#[derive(Clone, Default)]
pub(crate) struct UsersSettings {
    pub lead: Option<Arc<Lead>>,
    pub variables: Vec<(&'static str, PathBuf)>,
    pub filters: BTreeSet<String>,
    pub failure: Option<String>,
    pub copies: Option<Arc<PrivateFolder>>,
}

impl UsersSettings {
    pub(crate) fn give_to(&self, command: &mut std::process::Command) {
        for (variable, file) in &self.variables {
            command.env(variable, file);
        }
    }
}

type Variable<'a> = &'a dyn Fn(&str) -> Option<String>;

pub(crate) struct Search<'a> {
    bases: Vec<PathBuf>,
    home: Option<PathBuf>,
    panes: Rc<[FolderPlace]>,
    spellings: Vec<String>,
    names: Vec<String>,
    holds: &'a dyn Fn(&str) -> bool,
    variable: Variable<'a>,
    held: HashMap<String, bool>,
    followed: HashMap<PathBuf, Option<PathBuf>>,
    copies: Option<Arc<PrivateFolder>>,
    share: Option<PathBuf>,
    pub(crate) kept_in_place: Vec<Arc<File>>,
    fetches_objects: bool,
    recurses: bool,
    has_submodules: bool,
}

impl<'a> Search<'a> {
    pub(crate) fn of(
        panes: &[PathBuf],
        bases: Vec<PathBuf>,
        home: Option<PathBuf>,
        holds: &'a dyn Fn(&str) -> bool,
        variable: Variable<'a>,
    ) -> Self {
        Self {
            bases,
            home,
            panes: panes.iter().map(|pane| place_of(pane)).collect(),
            spellings: panes.iter().flat_map(|pane| spellings_of(pane)).collect(),
            names: panes.iter().flat_map(|pane| names_of(pane)).collect(),
            holds,
            variable,
            held: HashMap::new(),
            followed: HashMap::new(),
            copies: None,
            share: None,
            kept_in_place: Vec::new(),
            fetches_objects: false,
            recurses: false,
            has_submodules: false,
        }
    }

    pub(crate) fn starts_from(&mut self, followed: &[(PathBuf, PathBuf)]) {
        for (path, real) in followed {
            if is_on_a_share(path) {
                self.meets_a_share(path);
                continue;
            }
            let is_local = !is_on_a_share(real);
            if !is_local {
                self.meets_a_share(path);
            }
            self.followed
                .insert(path.clone(), is_local.then(|| real.clone()));
        }
    }

    pub(crate) fn when<'b>(&self, holds: &'b dyn Fn(&str) -> bool) -> Search<'b>
    where
        'a: 'b,
    {
        Search {
            bases: self.bases.clone(),
            home: self.home.clone(),
            panes: Rc::clone(&self.panes),
            spellings: self.spellings.clone(),
            names: self.names.clone(),
            holds,
            variable: self.variable,
            held: HashMap::new(),
            followed: self.followed.clone(),
            copies: None,
            share: self.share.clone(),
            kept_in_place: Vec::new(),
            fetches_objects: self.fetches_objects,
            recurses: self.recurses,
            has_submodules: self.has_submodules,
        }
    }

    pub(crate) fn updates_submodules(&self) -> bool {
        self.recurses && self.has_submodules
    }

    pub(crate) fn in_the_repository(&mut self, git_dirs: &[PathBuf]) -> Found {
        let mut files: Vec<PathBuf> = Vec::new();
        for git_dir in git_dirs {
            files.extend(
                FILES_OF_A_GIT_DIRECTORY
                    .iter()
                    .map(|name| git_dir.join(name)),
            );
            for rules in RULES_OF_A_GIT_DIRECTORY {
                self.go_to(&git_dir.join(rules))?;
            }
            self.look_at_the_hooks_in(&git_dir.join("hooks"))?;
        }
        let settings = self.settings_in(files)?;
        self.take_note_of(&settings);
        self.weigh_all(&settings)
    }

    fn take_note_of(&mut self, settings: &[Setting]) {
        for Setting { entry, .. } in settings {
            let key = entry.key.as_str();
            self.fetches_objects |= key.ends_with(".promisor") || key == "extensions.partialclone";
            self.recurses |= key == "submodule.recurse"
                && !["false", "no", "off", "0"].contains(&entry.text().to_lowercase().as_str());
            self.has_submodules |= key.starts_with("submodule.")
                && (key.ends_with(".url") || key.ends_with(".active"));
        }
    }

    pub(crate) fn in_the_submodules_of(
        &mut self,
        git_dirs: &[PathBuf],
        work_tree: Option<PathBuf>,
    ) -> Found {
        for git_dir in git_dirs {
            self.in_the_submodules_kept_in(git_dir)?;
        }
        let mut roots: Vec<(PathBuf, bool)> =
            work_tree.into_iter().map(|root| (root, true)).collect();
        let mut at = 0;
        while let Some((root, has_submodules)) = roots.get(at).cloned() {
            at += 1;
            if at > MOST_FOLDERS_OF_SUBMODULES {
                return Err(Lead::Into(root));
            }
            for submodule in self.submodules_declared_in(&root, has_submodules)? {
                let dot_git = submodule.join(".git");
                self.go_to(&dot_git)?;
                if roots.iter().any(|(known, _)| *known == submodule)
                    || !crate::pointers::may_exist(&dot_git)
                {
                    continue;
                }
                let git_dir = match crate::worktree::named_in_the_git_file_of(&submodule) {
                    Some(named) => submodule.join(named),
                    None => dot_git,
                };
                let git_dirs: Vec<PathBuf> = crate::hardening::with_common_dir(git_dir).collect();
                for git_dir in &git_dirs {
                    self.go_to(git_dir)?;
                }
                self.bases = std::iter::once(submodule.clone())
                    .chain(git_dirs.iter().cloned())
                    .collect();
                self.has_submodules = false;
                self.in_the_repository(&git_dirs)?;
                roots.push((submodule, self.has_submodules));
            }
        }
        Ok(())
    }

    fn submodules_declared_in(&mut self, root: &Path, has_submodules: bool) -> Found<Vec<PathBuf>> {
        let file = root.join(".gitmodules");
        self.go_to(&file)?;
        let declared = self.text_in(&file).map_err(|_| Lead::Into(file))?;
        let declared = match declared {
            None if has_submodules => declared_in_the_index_of(root),
            declared => declared,
        };
        let is_a_plain_path = |path: &Path| {
            path.components()
                .all(|part| matches!(part, Component::Normal(name) if name != ".git"))
        };
        Ok(config_text::entries(&declared.unwrap_or_default())
            .iter()
            .filter(|entry| entry.key.starts_with("submodule.") && entry.key.ends_with(".path"))
            .map(|entry| Path::new(entry.text()))
            .filter(|path| !path.as_os_str().is_empty() && is_a_plain_path(path))
            .map(|path| root.join(path))
            .collect())
    }

    fn in_the_submodules_kept_in(&mut self, common_dir: &Path) -> Found {
        let mut folders = vec![common_dir.join("modules")];
        let mut at = 0;
        while let Some(folder) = folders.get(at).cloned() {
            at += 1;
            if at > MOST_FOLDERS_OF_SUBMODULES {
                return Err(Lead::Into(folder));
            }
            if self.go_to(&folder)?.is_none() {
                continue;
            }
            if folder.join("HEAD").symlink_metadata().is_ok() {
                self.in_the_repository(std::slice::from_ref(&folder))?;
                folders.push(folder.join("modules"));
            } else {
                let below = entries_of(&folder);
                folders.extend(below.into_iter().map(|(_, name)| folder.join(name)));
            }
        }
        Ok(())
    }

    pub(crate) fn in_the_settings_of_the_user(
        &mut self,
        files: &UsersFiles,
    ) -> Result<UsersSettings, String> {
        let mut found = UsersSettings::default();
        for (variable, files) in [
            ("GIT_CONFIG_GLOBAL", &files.global),
            ("GIT_CONFIG_SYSTEM", &files.system),
        ] {
            let mut is_apart = false;
            let mut text = String::new();
            for file in files {
                match self.settings_in(vec![file.clone()]) {
                    Ok(settings) => {
                        self.take_note_of(&settings);
                        if let Err(lead) = self.weigh_all(&settings) {
                            found.lead.get_or_insert(Arc::new(lead));
                        }
                    }
                    Err(lead) => {
                        found.lead.get_or_insert(Arc::new(lead));
                    }
                }
                let always = BTreeSet::new();
                match self.apart(file, &mut Vec::new(), &always, &mut found.filters)? {
                    Apart::Unchanged => text += &including(file),
                    Apart::LeadsAway => is_apart = true,
                    Apart::Copied(copy) => {
                        is_apart = true;
                        text += &including(&copy);
                    }
                }
            }
            if is_apart {
                for filter in &found.filters {
                    for (name, value) in FILTER_THAT_SAYS_WHY {
                        let key = format!("filter.{filter}.{name}");
                        let value = Some((*value).to_string());
                        text += &Entry { key, value }.written();
                    }
                }
                let copy = self.keep(&text)?;
                found.variables.push((variable, copy));
            }
        }
        for rules in &files.rules {
            if let Err(lead) = self.go_to(rules) {
                found.lead.get_or_insert(Arc::new(lead));
            }
        }
        found.copies = self.copies.take();
        Ok(found)
    }

    fn keep(&mut self, text: &str) -> Result<PathBuf, String> {
        let copies = match &self.copies {
            Some(copies) => copies,
            None => self.copies.insert(Arc::new(PrivateFolder::for_settings()?)),
        };
        copies.keep(text.as_bytes())
    }

    fn only_what_is_harmless_in(
        &mut self,
        file: &Path,
        conditions: &BTreeSet<String>,
        filters: &mut BTreeSet<String>,
    ) -> Result<Apart, String> {
        let refused = crate::shares::refused_here()?;
        let text = self.text_in(file).ok().flatten().unwrap_or_default();
        drop(refused);
        let mut kept = String::new();
        for entry in config_text::entries(&text) {
            if crate::hardening::is_harmless(&entry.key, entry.value.as_deref()) {
                kept += &entry.written();
            } else {
                self.withhold_its_filter(&entry, conditions, filters);
            }
        }
        if kept.is_empty() {
            return Ok(Apart::LeadsAway);
        }
        self.keep(&kept).map(Apart::Copied)
    }

    fn withhold_its_filter(
        &mut self,
        entry: &Entry,
        conditions: &BTreeSet<String>,
        filters: &mut BTreeSet<String>,
    ) {
        let filter = entry.key.strip_prefix("filter.");
        if let Some((filter, _)) = filter.and_then(|filter| filter.rsplit_once('.'))
            && self.hold(conditions)
        {
            filters.insert(filter.to_string());
        }
    }

    fn apart(
        &mut self,
        file: &Path,
        above: &mut Vec<PathBuf>,
        conditions: &BTreeSet<String>,
        filters: &mut BTreeSet<String>,
    ) -> Result<Apart, String> {
        if above.iter().any(|known| known == file) || above.len() >= MOST_NESTED_FILES {
            return Ok(Apart::LeadsAway);
        }
        let Ok(real) = self.go_to(file) else {
            return self.only_what_is_harmless_in(file, conditions, filters);
        };
        let Ok(text) = self.text_in(file) else {
            return Ok(Apart::LeadsAway);
        };
        let folder = file.parent().unwrap_or(file).to_path_buf();
        above.push(file.to_path_buf());
        let mut is_changed = false;
        let mut kept = String::new();
        for mut entry in config_text::entries(&text.unwrap_or_default()) {
            if entry.names_another_file() {
                let mut conditions = conditions.clone();
                if let Some(condition) = condition_of(&entry.key, real.as_deref().unwrap_or(file)) {
                    entry.key = format!("includeif.{condition}.path");
                    conditions.insert(condition);
                }
                let named = folder.join(self.expanded(entry.text()));
                let place = match self.apart(&named, above, &conditions, filters)? {
                    Apart::Unchanged => named,
                    Apart::Copied(copy) => {
                        is_changed = true;
                        copy
                    }
                    Apart::LeadsAway => {
                        is_changed = true;
                        continue;
                    }
                };
                entry.value = Some(place.display().to_string());
                kept += &entry.written();
                continue;
            }
            let setting = Setting {
                entry,
                folder: folder.clone(),
            };
            if self.weigh(&setting).is_ok() {
                kept += &setting.entry.written();
                continue;
            }
            is_changed = true;
            self.withhold_its_filter(&setting.entry, conditions, filters);
        }
        above.pop();
        if !is_changed {
            return Ok(Apart::Unchanged);
        }
        self.keep(&kept).map(Apart::Copied)
    }

    fn settings_in(&mut self, files: Vec<PathBuf>) -> Found<Vec<Setting>> {
        let mut settings = Vec::new();
        let mut files: Vec<(PathBuf, BTreeSet<String>)> = files
            .into_iter()
            .map(|file| (file, BTreeSet::new()))
            .collect();
        let mut at = 0;
        while let Some((file, conditions)) = files.get(at).cloned() {
            at += 1;
            let read = match self.go_to(&file) {
                Ok(_) if files.len() > MOST_FILES => Err(Lead::Into(file.clone())),
                Ok(real) => self
                    .text_in(&file)
                    .map(|text| (real.unwrap_or_else(|| file.clone()), text))
                    .map_err(|_| Lead::Into(file.clone())),
                Err(lead) => Err(lead),
            };
            let (real, text) = match read {
                Ok((real, Some(text))) => (real, text),
                Ok((_, None)) => continue,
                Err(lead) if self.hold(&conditions) => return Err(lead),
                Err(_) => continue,
            };
            let folder = file.parent().unwrap_or(&file).to_path_buf();
            let mut found = Vec::new();
            for entry in config_text::entries(&text) {
                if entry.names_another_file() {
                    let included = folder.join(self.expanded(entry.text()));
                    let mut conditions = conditions.clone();
                    conditions.extend(condition_of(&entry.key, &real));
                    let included = (included, conditions);
                    if !files.contains(&included) {
                        files.push(included);
                    }
                } else {
                    let folder = folder.clone();
                    found.push(Setting { entry, folder });
                }
            }
            if conditions.is_empty() || self.weigh_all(&found).is_ok() || self.hold(&conditions) {
                settings.extend(found);
            }
        }
        Ok(settings)
    }

    fn hold(&mut self, conditions: &BTreeSet<String>) -> bool {
        conditions.iter().all(|condition| {
            if !condition.starts_with("gitdir") {
                return true;
            }
            if let Some(holds) = self.held.get(condition) {
                return *holds;
            }
            let holds = (self.holds)(condition);
            self.held.insert(condition.clone(), holds);
            holds
        })
    }

    fn look_at_the_hooks_in(&mut self, folder: &Path) -> Found {
        let Some(real) = self.go_to(folder)? else {
            return Ok(());
        };
        for (is_a_link, name) in entries_of(&real) {
            if is_a_link {
                self.go_to(&folder.join(name))?;
            }
        }
        Ok(())
    }

    fn weigh_all(&mut self, settings: &[Setting]) -> Found {
        settings.iter().try_for_each(|setting| self.weigh(setting))
    }

    fn weigh(&mut self, setting: &Setting) -> Found {
        let Setting { entry, folder } = setting;
        let bases: Vec<PathBuf> = std::iter::once(folder)
            .chain(&self.bases)
            .cloned()
            .collect();
        match role_of(entry) {
            Some(Role::Path) if !entry.text().is_empty() => {
                let named = self.expanded(entry.text());
                for base in &bases {
                    let place = base.join(&named);
                    if entry.key == "core.hookspath" {
                        self.look_at_the_hooks_in(&place)?;
                    } else {
                        self.go_to(&place)?;
                    }
                }
                Ok(())
            }
            Some(Role::Program) if !is_a_flag_or_a_number(entry.text()) => {
                self.weigh_program(entry, &bases)
            }
            Some(Role::Address) if self.fetches_objects => {
                let address = entry.key.strip_prefix("url.");
                let address = address.and_then(|address| address.rsplit_once('.'));
                for address in [entry.text(), address.map_or("", |(address, _)| address)] {
                    self.go_below(&bases, &self.expanded(address))?;
                    for named in program_text::places_in(address) {
                        self.go_below(&bases, &self.expanded(named))?;
                    }
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn weigh_program(&mut self, entry: &Entry, bases: &[PathBuf]) -> Found {
        let text = entry.text();
        if self.spells_a_pane(text) {
            return Err(Lead::Into(PathBuf::from(text)));
        }
        if let Some(path) = run_without_a_shell(entry) {
            let named = self.expanded(path);
            let is_in_the_repository = path.contains(['/', '\\']) && !is_whole(&named);
            if self.bases.is_empty() && is_in_the_repository {
                return Err(Lead::Into(named));
            }
            return self.go_below(bases, &named);
        }
        let text = text.strip_prefix('!').unwrap_or(text);
        self.go_below(bases, &self.expanded(text))?;
        let program = self.program_in(text);
        if self.bases.is_empty()
            && works_on_the_files_of_a_repository(entry)
            && !runs_no_file_of_a_repository(&program)
        {
            return Err(Lead::Into(PathBuf::from(text)));
        }
        let mut starts_in_another_folder = false;
        let mut beside = Vec::new();
        let mut unknown = Vec::new();
        for word in &program.words {
            if !word.text.contains(UNKNOWN) {
                self.go_below(bases, &self.expanded(&word.text))?;
            }
            if word.holds_words {
                continue;
            }
            let is_the_program = word.is_run && word.is_one_place;
            let places = if is_the_program {
                vec![word.text.as_str()]
            } else {
                program_text::places_in(&word.text)
            };
            for place in places {
                let named = self.expanded(place);
                let starts_here = [".", "..", "\0"].iter().any(|here| {
                    let below = place.strip_prefix(here);
                    below.is_some_and(|below| below.starts_with(['/', '\\']))
                });
                let is_in_the_repository =
                    place.contains(['/', '\\', UNKNOWN]) && !is_whole(&named);
                if self.bases.is_empty()
                    && is_in_the_repository
                    && (program.is_plain || word.is_run || starts_here)
                {
                    return Err(Lead::Into(place.replace(UNKNOWN, ".").into()));
                }
                if place.contains(UNKNOWN) {
                    unknown.push(place);
                    continue;
                }
                if self.may_match_a_pane(bases, &named)? {
                    return Err(Lead::Into(named));
                }
                self.go_below(bases, &named)?;
                let is_elsewhere = |base: &PathBuf| is_a_folder(&base.join(&named));
                starts_in_another_folder |= place != "." && bases.iter().any(is_elsewhere);
                if is_whole(&named) {
                    if !self.is_known_to_be_whole(&named) && !is_found_by_the_shell(&named) {
                        unknown.push(place);
                    }
                } else {
                    let is_there = bases.iter().any(|base| is_found(&base.join(&named)));
                    beside.push((place, is_there));
                }
            }
        }
        let may_run_elsewhere = !program.is_plain || starts_in_another_folder;
        let names_a_pane = may_run_elsewhere
            && (self.names.iter().any(|name| {
                let is_split = program_text::places_in(name) != [name.as_str()];
                is_split
                    && (holds(text, name)
                        || program.words.iter().any(|word| holds(&word.text, name)))
            }) || unknown.iter().any(|place| self.holds_a_name(place))
                || beside.iter().any(|(place, is_there)| {
                    (!is_there || starts_in_another_folder) && self.holds_a_name(place)
                }));
        let is_named_in_a_list = |word: &Word| {
            let is_a_list_of_places =
                !word.holds_words && word.text.contains('{') && word.text.contains(['/', '\\']);
            is_a_list_of_places && self.holds_a_name(&word.text.replace(['{', '}', ','], "/"))
        };
        if names_a_pane || program.words.iter().any(is_named_in_a_list) {
            Err(Lead::Named(entry.key.clone()))
        } else {
            Ok(())
        }
    }

    fn may_match_a_pane(&mut self, bases: &[PathBuf], named: &Path) -> Found<bool> {
        let is_a_part = |part: &Component<'_>| matches!(part, Component::Normal(_));
        let is_a_pattern = |part: &Component<'_>| {
            is_a_part(part) && part.as_os_str().to_string_lossy().contains(PATTERN_SIGNS)
        };
        let parts: Vec<Component<'_>> = named.components().collect();
        let Some(at) = parts.iter().position(is_a_pattern) else {
            return Ok(false);
        };
        let pattern: Vec<String> = parts[at..]
            .iter()
            .map(|part| spelled(&part.as_os_str().to_string_lossy()))
            .collect();
        let above: PathBuf = parts[..at].iter().collect();
        for base in bases {
            let Some(above) = self.go_to(&base.join(&above))? else {
                continue;
            };
            let is_the_root = above.parent().is_none();
            let above = spelled(&crate::work_tree::shown(&above));
            let above = above.trim_end_matches('/');
            let is_matched = self.spellings.iter().any(|pane| {
                let below = pane.strip_prefix(above);
                let below = below.and_then(|below| below.strip_prefix('/'));
                below.is_some_and(|below| {
                    let below: Vec<&str> = below.split('/').collect();
                    let is_only_above = pattern.len() < below.len();
                    !(is_the_root && is_only_above) && matches_the_way_to(&pattern, &below)
                })
            });
            if is_matched {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn is_known_to_be_whole(&self, named: &Path) -> bool {
        let has_a_drive = cfg!(windows) && named.is_absolute();
        let home = self.home.as_ref();
        has_a_drive || home.is_some_and(|home| named.starts_with(home))
    }

    fn program_in(&self, text: &str) -> ProgramText {
        let home = self.home.as_ref().map(|home| home.display().to_string());
        let variable = |name: &str| match name {
            "HOME" => home.clone(),
            _ => (self.variable)(name),
        };
        let is_a_place = |text: &str| {
            let place = self.expanded(text);
            place.is_absolute() && is_found_by_the_shell(&place)
        };
        program_text::read(text, &variable, &is_a_place)
    }

    fn holds_a_name(&self, text: &str) -> bool {
        self.names.iter().any(|name| holds(text, name))
    }

    fn go_below(&mut self, bases: &[PathBuf], named: &Path) -> Found {
        for base in bases {
            if may_lead_somewhere(base, named) {
                self.go_to(&base.join(named))?;
            }
        }
        Ok(())
    }

    pub(crate) fn go_to(&mut self, path: &Path) -> Found<Option<PathBuf>> {
        if is_the_null_device(path) {
            return Ok(None);
        }
        if is_on_a_share(path) {
            self.meets_a_share(path);
        }
        let on_this_computer = drive_shared_by_this_computer(path);
        let path = on_this_computer.as_deref().unwrap_or(path);
        if is_on_a_share(path) {
            return Ok(None);
        }
        if let Some(known) = self.followed.get(path) {
            return Ok(known.clone());
        }
        if let Some(real) = self.beside_what_was_followed(path)? {
            self.followed.insert(path.to_path_buf(), Some(real.clone()));
            return Ok(Some(real));
        }
        self.follow(path)
    }

    fn beside_what_was_followed(&mut self, path: &Path) -> Found<Option<PathBuf>> {
        let climbs = path.components().any(|part| part == Component::ParentDir);
        let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
            return Ok(None);
        };
        if climbs || folder.parent().is_none() || !path.is_absolute() {
            return Ok(None);
        }
        let real = match self.followed.get(folder) {
            Some(real) => real.clone(),
            None => self.follow(folder)?,
        };
        let Some(real) = real.map(|folder| folder.join(name)) else {
            return Ok(None);
        };
        Ok(match real.symlink_metadata() {
            Ok(found) if found.is_file() => Some(real),
            Ok(found) if found.is_dir() && !self.is_in_a_pane(&place_of(&real)) => Some(real),
            Err(error) if is_absent(&error) => Some(real),
            _ => None,
        })
    }

    fn is_in_a_pane(&self, place: &FolderPlace) -> bool {
        self.panes.iter().any(|pane| pane.holds(place))
    }

    fn follow(&mut self, path: &Path) -> Found<Option<PathBuf>> {
        let way = Way::to(path);
        let is_in_a_pane = |place: &FolderPlace| self.is_in_a_pane(place);
        if way.hidden.is_some() || way.places().iter().any(is_in_a_pane) {
            return Err(Lead::Into(path.to_path_buf()));
        }
        let real = (!is_on_a_share(&way.real)).then_some(way.real);
        if real.is_none() {
            self.meets_a_share(path);
        }
        self.followed.insert(path.to_path_buf(), real.clone());
        Ok(real)
    }

    fn text_in(&self, file: &Path) -> std::io::Result<Option<String>> {
        if is_the_null_device(file) {
            return Ok(None);
        }
        let read = |file: &Path| paneflow_home::read_regular_capped(file, FILE_CAP);
        let read = match self.followed.get(file) {
            Some(Some(real)) => read(real),
            _ => look(file, read),
        };
        as_git_reads_it(file, read)
    }

    fn expanded(&self, named: &str) -> PathBuf {
        let below = named.strip_prefix('~');
        let below = below.and_then(|below| match below.strip_prefix(['/', '\\']) {
            None if !below.is_empty() => None,
            below => Some(below.unwrap_or_default()),
        });
        if let Some((below, home)) = below.zip(self.home.as_ref()) {
            return home.join(below);
        }
        if names_the_home_of_another(named) || named.starts_with("%(") {
            return path_git_expands(named).unwrap_or_else(|| named.into());
        }
        as_windows_finds_it(named).unwrap_or_else(|| named.into())
    }

    fn spells_a_pane(&self, value: &str) -> bool {
        self.spellings.iter().any(|pane| {
            let value = spelled(value);
            value
                .match_indices(pane.as_str())
                .any(|(at, _)| ends_a_name(&value[at + pane.len()..]))
        })
    }
}

enum Apart {
    Unchanged,
    LeadsAway,
    Copied(PathBuf),
}

fn including(file: &Path) -> String {
    Entry {
        key: "include.path".to_string(),
        value: Some(file.display().to_string()),
    }
    .written()
}

fn condition_of(key: &str, file: &Path) -> Option<String> {
    let condition = key.strip_prefix("includeif.")?.strip_suffix(".path")?;
    let here = condition
        .split_once(":./")
        .filter(|(kind, _)| kind.starts_with("gitdir"))
        .map(|(kind, below)| {
            let folder = crate::work_tree::shown(file.parent().unwrap_or(file));
            let folder: String = folder
                .replace(std::path::MAIN_SEPARATOR, "/")
                .chars()
                .flat_map(|letter| {
                    let is_a_pattern = "*?[\\".contains(letter);
                    is_a_pattern.then_some('\\').into_iter().chain([letter])
                })
                .collect();
            format!("{kind}:{}/{below}", folder.trim_end_matches('/'))
        });
    Some(here.unwrap_or_else(|| condition.to_string()))
}

fn declared_in_the_index_of(root: &Path) -> Option<String> {
    let ask = ["cat-file", "blob", ":.gitmodules"];
    let mut ask = crate::command::git(crate::command::GitProfile::Probe, ask);
    ask.current_dir(root);
    let answer = crate::shares::answer_to(ask).ok()?;
    let is_answered = answer.status.success();
    is_answered.then(|| String::from_utf8_lossy(&answer.stdout).into_owned())
}

fn names_the_home_of_another(named: &str) -> bool {
    let user = named
        .strip_prefix('~')
        .and_then(|named| named.split('/').next());
    user.is_some_and(|user| {
        !user.is_empty()
            && user
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    })
}

#[cfg(not(windows))]
fn as_windows_finds_it(_: &str) -> Option<PathBuf> {
    None
}

#[cfg(windows)]
fn as_windows_finds_it(named: &str) -> Option<PathBuf> {
    let below = named.strip_prefix('/')?;
    let (first, rest) = below.split_once('/').unwrap_or((below, ""));
    if first == "tmp" {
        return Some(std::env::temp_dir().join(rest));
    }
    let (drive, rest) = match first {
        "cygdrive" => rest.split_once('/').unwrap_or((rest, "")),
        _ => (first, rest),
    };
    match drive.as_bytes() {
        [letter] if letter.is_ascii_alphabetic() => Some(PathBuf::from(format!("{drive}:/{rest}"))),
        _ => None,
    }
}

fn may_lead_somewhere(base: &Path, named: &Path) -> bool {
    if named.has_root() || named.is_absolute() {
        return true;
    }
    match named.components().find(|part| *part != Component::CurDir) {
        Some(Component::Normal(first)) => {
            is_on_a_share(base) || base.join(first).symlink_metadata().is_ok()
        }
        Some(_) => true,
        None => false,
    }
}

fn entries_of(folder: &Path) -> Vec<(bool, OsString)> {
    std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| Some((entry.file_type().ok()?.is_symlink(), entry.file_name())))
        .collect()
}

fn as_git_reads_it(file: &Path, read: std::io::Result<Vec<u8>>) -> std::io::Result<Option<String>> {
    match read {
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        Err(error)
            if is_absent(&error)
                || error.kind() == std::io::ErrorKind::PermissionDenied
                || is_on_a_share(file) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn path_git_expands(named: &str) -> Option<PathBuf> {
    let setting = format!("paneflow.path={named}");
    let ask = ["-c", &setting, "config", "--type=path", "paneflow.path"];
    let mut ask = crate::command::git(crate::command::GitProfile::Probe, ask);
    ask.env("GIT_DIR", crate::command::no_repository());
    ask.env("GIT_CONFIG_GLOBAL", crate::command::no_repository());
    ask.env("GIT_CONFIG_NOSYSTEM", "1");
    let answer = crate::shares::answer_to(ask).ok()?;
    let path = String::from_utf8(answer.stdout).ok()?;
    let path = without_line_end(&path);
    (answer.status.success() && !path.is_empty()).then(|| PathBuf::from(path))
}
fn drive_shared_by_this_computer(path: &Path) -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let path = path.to_str()?.replace('/', r"\");
    let below = [r"\\?\UNC\", r"\\"]
        .iter()
        .find_map(|prefix| path.strip_prefix(prefix))?;
    let (computer, below) = below.split_once('\\')?;
    let own_name = std::env::var("COMPUTERNAME").unwrap_or_default();
    let is_this_one = ["localhost", "127.0.0.1", "::1", &own_name]
        .iter()
        .any(|name| computer.eq_ignore_ascii_case(name));
    let (drive, below) = below.split_once('\\').unwrap_or((below, ""));
    match drive.as_bytes() {
        [letter, b'$'] if is_this_one && letter.is_ascii_alphabetic() => {
            Some(PathBuf::from(format!(r"{}:\{below}", *letter as char)))
        }
        _ => None,
    }
}

fn is_a_flag_or_a_number(name: &str) -> bool {
    ["true", "false", "yes", "no", "on", "off"].contains(&name)
        || name.bytes().all(|byte| byte.is_ascii_digit())
}

#[cfg(windows)]
fn spelled(text: &str) -> String {
    let mut spelled = text.replace('\\', "/").to_lowercase();
    while spelled.contains("//") {
        spelled = spelled.replace("//", "/");
    }
    spelled
}

#[cfg(not(windows))]
fn spelled(text: &str) -> String {
    if cfg!(target_os = "macos") {
        text.to_lowercase()
    } else {
        text.to_string()
    }
}

fn names_of(pane: &Path) -> Vec<String> {
    let real = Way::to(pane).real;
    let mut names: Vec<String> = [pane, &real]
        .iter()
        .filter_map(|path| path.file_name())
        .map(|name| spelled(&name.to_string_lossy()))
        .collect();
    names.dedup();
    names
}

fn holds(text: &str, name: &str) -> bool {
    let text = spelled(text);
    let is_a_separator = |letter: char| "/\\".contains(letter);
    let is_named = text.match_indices(name).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = &text[at + name.len()..];
        let is_a_part_of_a_path =
            before.is_some_and(is_a_separator) || after.starts_with(is_a_separator);
        is_a_part_of_a_path
            && before.is_none_or(|before| !is_of_a_name(before))
            && ends_a_name(after)
    });
    let may_match = |part: &str| spells_a_part_of_a_name(part) && matches(part, name);
    is_named || text.contains(is_a_separator) && text.split(is_a_separator).any(may_match)
}

fn spells_a_part_of_a_name(pattern: &str) -> bool {
    let mut is_one_of = false;
    let mut is_spelled = false;
    for letter in pattern.chars() {
        is_one_of = letter == '[' || is_one_of && letter != ']';
        is_spelled |= !is_one_of && letter.is_alphanumeric();
    }
    is_spelled && pattern.contains(PATTERN_SIGNS)
}

fn matches_the_way_to(pattern: &[String], way: &[&str]) -> bool {
    for (at, part) in pattern.iter().enumerate() {
        if ["**", ".."].contains(&part.as_str()) {
            return true;
        }
        match way.get(at) {
            Some(name) if !matches(part, name) => return false,
            Some(_) => {}
            None => return true,
        }
    }
    true
}

fn matches(pattern: &str, name: &str) -> bool {
    let mut letters = pattern.chars();
    let Some(first) = letters.next() else {
        return name.is_empty();
    };
    let rest = letters.as_str();
    let mut others = name.chars();
    let next = others.next();
    let after = others.as_str();
    let is_one_of = || {
        let ends = rest.match_indices(']');
        next.is_some()
            && ends
                .into_iter()
                .any(|(at, _)| at > 0 && matches(&rest[at + 1..], after))
    };
    match first {
        '*' => {
            let rest = rest.trim_start_matches('*');
            matches(rest, name) || next.is_some() && matches(pattern, after)
        }
        '?' => next.is_some() && matches(rest, after),
        '[' if is_one_of() => true,
        _ => next == Some(first) && matches(rest, after),
    }
}

fn is_of_a_name(letter: char) -> bool {
    letter.is_alphanumeric() || "-_.".contains(letter)
}

fn ends_a_name(after: &str) -> bool {
    let after = after.trim_start_matches('.');
    after.chars().next().is_none_or(|next| !is_of_a_name(next))
}

fn is_whole(named: &Path) -> bool {
    named.has_root() || named.is_absolute()
}

fn run_without_a_shell(entry: &Entry) -> Option<&str> {
    let key = entry.key.as_str();
    let is_one_path = RUN_WITHOUT_A_SHELL.contains(&key)
        || key.starts_with("gpg.") && key.ends_with(".program")
        || key.starts_with("lfs.customtransfer.") && key.ends_with(".path");
    let text = entry.text();
    let path = match text.rsplit_once(" for ") {
        Some((path, _)) if key == "core.gitproxy" => path,
        _ => text,
    };
    is_one_path.then_some(path)
}

fn works_on_the_files_of_a_repository(entry: &Entry) -> bool {
    let section = entry.key.split('.').next().unwrap_or_default();
    WORK_ON_THE_FILES_OF_A_REPOSITORY.contains(&section)
}

fn runs_no_file_of_a_repository(program: &ProgramText) -> bool {
    let Some(first) = program.words.first().filter(|_| program.is_plain) else {
        return false;
    };
    let path = Path::new(&first.text);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    (is_whole(path) || !first.text.contains(['/', '\\']))
        && RUN_NO_FILE_OF_A_REPOSITORY.contains(&name)
}

pub fn says_a_filter_was_withheld(stderr: &str) -> bool {
    let said = SAYS_WHY_AND_STOPS.split('\'').nth(1);
    stderr
        .split(['\r', '\n'])
        .any(|line| Some(line.trim()) == said)
}

fn is_found(path: &Path) -> bool {
    is_on_a_share(path) || crate::pointers::may_exist(path)
}

fn is_a_folder(path: &Path) -> bool {
    !is_on_a_share(path) && crate::pointers::is_dir(path)
}

#[cfg(not(windows))]
fn is_found_by_the_shell(path: &Path) -> bool {
    is_found(path)
}

#[cfg(windows)]
fn is_found_by_the_shell(path: &Path) -> bool {
    let is_a_program = |path: &Path| is_found(path) || is_found(&path.with_added_extension("exe"));
    let in_the_folder_of_git = || {
        let settings = crate::shares::system_settings()?;
        let below = path.strip_prefix("/").ok()?;
        settings.to_str()?.lines().map(Path::new).find_map(|file| {
            let folder = file.ancestors().find(|folder| folder.ends_with("etc"))?;
            let root = folder.parent()?;
            let is_there = [root.join(below), root.join("usr").join(below)];
            is_there.iter().any(|path| is_a_program(path)).then_some(())
        })
    };
    is_a_program(path) || !path.is_absolute() && in_the_folder_of_git().is_some()
}

fn spellings_of(pane: &Path) -> Vec<String> {
    let mut spellings = vec![spelled(&crate::work_tree::shown(pane))];
    if cfg!(windows)
        && let Some((drive, below)) = spellings[0].split_once(":/")
    {
        spellings.push(format!("/{drive}/{below}"));
    }
    spellings
}
