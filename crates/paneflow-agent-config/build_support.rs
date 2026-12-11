#![cfg_attr(test, allow(dead_code))]

use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Descriptor {
    pub schema_version: u32,
    pub id: String,
    pub slug: String,
    pub label: String,
    pub platforms: Vec<Platform>,
    pub display: Display,
    pub detection: Detection,
    pub environment: Environment,
    pub integration: Integration,
    pub resume: Option<Resume>,
    pub sessions: Option<Sessions>,
    #[serde(default)]
    pub update: Option<Update>,
    #[serde(default)]
    pub program_resume_hook: Option<ProgramResumeHook>,
    pub suggested_presets: Vec<SuggestedPreset>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Linux,
    Macos,
    Windows,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Display {
    pub order: u16,
    pub tint: Option<String>,
    pub icon_asset_path: String,
    pub icon_multicolor: bool,
    #[serde(default)]
    pub badge_tile: Option<String>,
    #[serde(default)]
    pub badge_logo: Option<String>,
    #[serde(default)]
    pub badge_icon_light: Option<String>,
    #[serde(default)]
    pub badge_icon_dark: Option<String>,
    pub visibility_config_key: String,
    pub status_since: Option<StatusSince>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum StatusSince {
    Everywhere(String),
    PerPlatform(StatusSinceTable),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusSinceTable {
    #[serde(default)]
    pub linux: Option<String>,
    #[serde(default)]
    pub macos: Option<String>,
    #[serde(default)]
    pub windows: Option<String>,
}

impl StatusSinceTable {
    fn entries(&self) -> [(Platform, Option<&str>); 3] {
        [
            (Platform::Linux, self.linux.as_deref()),
            (Platform::Macos, self.macos.as_deref()),
            (Platform::Windows, self.windows.as_deref()),
        ]
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Detection {
    pub command_aliases: Vec<String>,
    pub process_aliases: Vec<String>,
    pub script_path_signatures: Vec<String>,
    #[serde(default)]
    pub status_app: Option<String>,
}

pub const CONTESTED_ALIASES: &[&str] = &["fx", "goose"];

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Environment {
    pub strip_inherited: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Integration {
    pub summary: String,
    pub post_install_step: Option<String>,
    pub hook_adapter: HookAdapter,
    #[serde(default)]
    pub skills_dir: Option<SkillsDir>,
    #[serde(default)]
    pub program_resume: Option<ProgramResumeReporting>,
}

pub const ACCEPTED_PROGRAM_RESUME: &str = "native, hook";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub enum ProgramResumeReporting {
    Native,
    Hook,
}

impl ProgramResumeReporting {
    fn variant(self) -> &'static str {
        match self {
            Self::Native => "Native",
            Self::Hook => "Hook",
        }
    }
}

impl TryFrom<String> for ProgramResumeReporting {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "native" => Ok(Self::Native),
            "hook" => Ok(Self::Hook),
            other => Err(format!(
                "integration.program_resume '{other}' is not a reporting mode; accepted modes: {ACCEPTED_PROGRAM_RESUME}"
            )),
        }
    }
}

pub const ACCEPTED_PROGRAM_RESUME_HOOK_CONFIGS: &str = "antigravity, claude, codex";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub enum ProgramResumeHookConfig {
    Antigravity,
    Claude,
    Codex,
}

impl ProgramResumeHookConfig {
    fn variant(self) -> &'static str {
        match self {
            Self::Antigravity => "Antigravity",
            Self::Claude => "Claude",
            Self::Codex => "Codex",
        }
    }

    fn hook_adapter(self) -> HookAdapter {
        match self {
            Self::Antigravity => HookAdapter::None,
            Self::Claude => HookAdapter::Claude,
            Self::Codex => HookAdapter::Codex,
        }
    }
}

impl TryFrom<String> for ProgramResumeHookConfig {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "antigravity" => Ok(Self::Antigravity),
            "claude" => Ok(Self::Claude),
            "codex" => Ok(Self::Codex),
            other => Err(format!(
                "program_resume_hook.config '{other}' is not a hook configuration Paneflow installs; accepted configurations: {ACCEPTED_PROGRAM_RESUME_HOOK_CONFIGS}"
            )),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProgramResumeHook {
    pub config: ProgramResumeHookConfig,
    pub events: Vec<String>,
    pub session_id_field: String,
    #[serde(default)]
    pub ignored_cwds: Vec<String>,
}

pub const ACCEPTED_SKILLS_DIRS: &str = "claude, agents";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub enum SkillsDir {
    Claude,
    Agents,
}

impl SkillsDir {
    fn variant(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Agents => "Agents",
        }
    }
}

impl TryFrom<String> for SkillsDir {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "claude" => Ok(Self::Claude),
            "agents" => Ok(Self::Agents),
            other => Err(format!(
                "integration.skills_dir '{other}' is not a verified skills directory; accepted directories: {ACCEPTED_SKILLS_DIRS}"
            )),
        }
    }
}

pub const ACCEPTED_HOOK_ADAPTERS: &str = "none, claude, codex";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub enum HookAdapter {
    Claude,
    Codex,
    None,
}

impl TryFrom<String> for HookAdapter {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "claude" => Ok(Self::Claude),
            "codex" => Ok(Self::Codex),
            "none" => Ok(Self::None),
            other => Err(format!(
                "integration.hook_adapter '{other}' has no installer; accepted adapters: {ACCEPTED_HOOK_ADAPTERS}"
            )),
        }
    }
}

pub const ACCEPTED_SESSION_READERS: &str =
    "claude, codex, opencode, pi, gemini, grok, vibe, goose, fx";
pub const VISIBILITY_CONFIG_KEY_SUFFIX: &str = "_button_visible";

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sessions {
    pub reader: SessionReader,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub enum SessionReader {
    Claude,
    Codex,
    OpenCode,
    Pi,
    Gemini,
    Grok,
    Vibe,
    Goose,
    Fx,
}

impl SessionReader {
    fn variant(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
            Self::OpenCode => "OpenCode",
            Self::Pi => "Pi",
            Self::Gemini => "Gemini",
            Self::Grok => "Grok",
            Self::Vibe => "Vibe",
            Self::Goose => "Goose",
            Self::Fx => "Fx",
        }
    }
}

impl TryFrom<String> for SessionReader {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "claude" => Ok(Self::Claude),
            "codex" => Ok(Self::Codex),
            "opencode" => Ok(Self::OpenCode),
            "pi" => Ok(Self::Pi),
            "gemini" => Ok(Self::Gemini),
            "grok" => Ok(Self::Grok),
            "vibe" => Ok(Self::Vibe),
            "goose" => Ok(Self::Goose),
            "fx" => Ok(Self::Fx),
            other => Err(format!(
                "sessions.reader '{other}' is not a session reader; accepted readers: {ACCEPTED_SESSION_READERS}"
            )),
        }
    }
}

pub const SESSION_ID_PLACEHOLDER: &str = "{session_id}";
pub const MAX_SESSION_ID_PATTERN_BYTES: usize = 1 << 20;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resume {
    pub session_argv: Vec<String>,
    pub continue_argv: Option<Vec<String>>,
    pub fork_argv: Option<Vec<String>>,
    pub session_id_pattern: String,
    #[serde(default)]
    pub failure_markers: Option<toml::Value>,
    #[serde(default)]
    pub native_argv: Option<toml::Value>,
    #[serde(default)]
    pub trust: Vec<toml::Value>,
    #[serde(default)]
    pub detect: Option<toml::Value>,
    #[serde(default)]
    pub exec_into: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Update {
    pub npm_package: Option<String>,
    pub pypi_package: Option<String>,
    pub self_update: Option<Vec<String>>,
    pub curl_script: Option<String>,
    pub powershell_script: Option<String>,
    #[serde(default)]
    pub npm_postinstall: bool,
    pub min_version: Option<String>,
    pub latest_argv: Option<Vec<String>>,
    pub latest_json_pointer: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuggestedPreset {
    pub id: String,
    pub command: String,
    pub name: Option<String>,
    pub platforms: Option<Vec<Platform>>,
    #[serde(default)]
    pub tmux_compat: bool,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct LocatedDescriptor {
    pub path: PathBuf,
    pub descriptor: Descriptor,
}

pub fn discover_and_validate(root: &Path) -> Result<Vec<LocatedDescriptor>, String> {
    let entries = fs::read_dir(root)
        .map_err(|error| format!("{}: unable to discover runtimes: {error}", root.display()))?;
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| format!("{}: {error}", root.display()))?;
        let path = entry.path().join("runtime.toml");
        if entry
            .file_type()
            .map_err(|error| error.to_string())?
            .is_dir()
            && path.is_file()
        {
            paths.push(path);
        }
    }
    paths.sort();
    let mut descriptors = Vec::with_capacity(paths.len());
    for path in paths {
        let text =
            fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        let descriptor = toml::from_str::<Descriptor>(&text)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        descriptors.push(LocatedDescriptor { path, descriptor });
    }
    descriptors.sort_by_key(|located| located.descriptor.display.order);
    validate(&descriptors)?;
    Ok(descriptors)
}

fn validate(descriptors: &[LocatedDescriptor]) -> Result<(), String> {
    let mut errors = Vec::new();
    let mut ids = BTreeMap::<&str, &Path>::new();
    let mut aliases = BTreeMap::<String, (&str, &Path)>::new();
    let mut display_orders = BTreeMap::<u16, &Path>::new();
    let mut visibility_keys = BTreeMap::<&str, &Path>::new();
    for located in descriptors {
        let path = located.path.as_path();
        let runtime = &located.descriptor;
        let directory_slug = path
            .parent()
            .and_then(Path::file_name)
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        if runtime.schema_version != 1 {
            errors.push(format!("{}: schema_version must be 1", path.display()));
        }
        if runtime.slug != directory_slug {
            errors.push(format!(
                "{}: slug '{}' differs from directory name '{directory_slug}'",
                path.display(),
                runtime.slug
            ));
        }
        if !is_reverse_dns(&runtime.id) {
            errors.push(format!(
                "{}: id '{}' is not reverse-DNS",
                path.display(),
                runtime.id
            ));
        }
        if let Some(first) = ids.insert(&runtime.id, path) {
            errors.push(format!(
                "{}: duplicate id '{}' first declared in {}",
                path.display(),
                runtime.id,
                first.display()
            ));
        }
        if runtime.label.trim().is_empty() {
            errors.push(format!("{}: label must not be empty", path.display()));
        }
        if let Some(first) = display_orders.insert(runtime.display.order, path) {
            errors.push(format!(
                "{}: display.order {} first declared in {}",
                path.display(),
                runtime.display.order,
                first.display()
            ));
        }
        let visibility_key = runtime.display.visibility_config_key.as_str();
        if !is_visibility_config_key(visibility_key) {
            errors.push(format!(
                "{}: display.visibility_config_key '{visibility_key}' must be a lowercase snake_case key ending in '{VISIBILITY_CONFIG_KEY_SUFFIX}'",
                path.display()
            ));
        }
        if let Some(first) = visibility_keys.insert(visibility_key, path) {
            errors.push(format!(
                "{}: display.visibility_config_key '{visibility_key}' first declared in {}",
                path.display(),
                first.display()
            ));
        }
        if runtime.platforms.is_empty() {
            errors.push(format!("{}: platforms must not be empty", path.display()));
        }
        let platform_count = runtime
            .platforms
            .iter()
            .map(|value| *value as u8)
            .collect::<BTreeSet<_>>()
            .len();
        if platform_count != runtime.platforms.len() {
            errors.push(format!(
                "{}: platforms contains duplicate values",
                path.display()
            ));
        }
        if runtime.detection.command_aliases.is_empty() {
            errors.push(format!(
                "{}: detection.command_aliases must not be empty",
                path.display()
            ));
        }
        for (field, values) in [
            (
                "detection.command_aliases",
                &runtime.detection.command_aliases,
            ),
            (
                "detection.process_aliases",
                &runtime.detection.process_aliases,
            ),
        ] {
            let mut local = BTreeSet::new();
            for alias in values {
                if !is_alias(alias) {
                    errors.push(format!(
                        "{}: {field} contains invalid alias '{alias}'",
                        path.display()
                    ));
                }
                if !local.insert(alias) {
                    errors.push(format!(
                        "{}: {field} contains duplicate alias '{alias}'",
                        path.display()
                    ));
                }
                if CONTESTED_ALIASES.contains(&alias.as_str())
                    && runtime.detection.status_app.is_none()
                {
                    errors.push(format!(
                        "{}: {field} alias '{alias}' is also the name of another program and requires detection.status_app to confirm the runtime from its OSC 7501 app",
                        path.display()
                    ));
                }
                let key = alias.to_ascii_lowercase();
                if let Some((owner, owner_path)) = aliases.insert(key, (&runtime.id, path)) {
                    if owner_path != path {
                        errors.push(format!(
                            "{}: {field} alias '{alias}' conflicts with runtime '{owner}' in {}",
                            path.display(),
                            owner_path.display()
                        ));
                    }
                }
            }
        }
        if runtime
            .detection
            .status_app
            .as_deref()
            .is_some_and(|app| !is_status_app(app))
        {
            errors.push(format!(
                "{}: detection.status_app must be non-empty and use only ASCII letters, digits, '.', '_' or '-'",
                path.display()
            ));
        }
        if parse_tint(runtime.display.tint.as_deref()).is_err() {
            errors.push(format!(
                "{}: display.tint must be #RRGGBB or omitted",
                path.display()
            ));
        }
        for (field, value) in [
            ("badge_tile", runtime.display.badge_tile.as_deref()),
            ("badge_logo", runtime.display.badge_logo.as_deref()),
        ] {
            if parse_tint(value).is_err() {
                errors.push(format!(
                    "{}: display.{field} must be #RRGGBB or omitted",
                    path.display()
                ));
            }
        }
        match &runtime.display.status_since {
            None => {}
            Some(StatusSince::Everywhere(version)) => {
                if !is_release_version(version) {
                    errors.push(format!(
                        "{}: display.status_since must be a X.Y.Z version, a table of X.Y.Z versions per platform, or omitted",
                        path.display()
                    ));
                }
            }
            Some(StatusSince::PerPlatform(table)) => {
                for (platform, version) in table.entries() {
                    let Some(version) = version else {
                        continue;
                    };
                    let name = platform_key(platform);
                    if !runtime.platforms.contains(&platform) {
                        errors.push(format!(
                            "{}: display.status_since.{name} names a platform that platforms does not list",
                            path.display()
                        ));
                    }
                    if !is_release_version(version) {
                        errors.push(format!(
                            "{}: display.status_since.{name} must be a X.Y.Z version",
                            path.display()
                        ));
                    }
                }
            }
        }
        if !runtime.display.icon_asset_path.starts_with("icons/")
            && !runtime.display.icon_asset_path.starts_with("agents/")
        {
            errors.push(format!(
                "{}: display.icon_asset_path must use an embedded asset root",
                path.display()
            ));
        }
        match (
            runtime.display.badge_icon_light.as_deref(),
            runtime.display.badge_icon_dark.as_deref(),
        ) {
            (None, None) => {}
            (Some(light), Some(dark)) => {
                for (field, value) in [("badge_icon_light", light), ("badge_icon_dark", dark)] {
                    if !embedded_svg_asset(value) {
                        errors.push(format!(
                            "{}: display.{field} must be an .svg under an embedded asset root",
                            path.display()
                        ));
                    }
                }
            }
            _ => errors.push(format!(
                "{}: display.badge_icon_light and display.badge_icon_dark must be declared together",
                path.display()
            )),
        }
        if let Some(resume) = &runtime.resume {
            validate_resume(
                path,
                &runtime.detection.command_aliases,
                resume,
                &mut errors,
            );
            validate_exec_into(path, runtime, resume, &mut errors);
        }
        validate_program_resume_hook(path, runtime, &mut errors);
        if let Some(update) = &runtime.update {
            validate_update(
                path,
                &runtime.detection.command_aliases,
                update,
                &mut errors,
            );
        }
        if runtime.suggested_presets.is_empty() {
            errors.push(format!(
                "{}: suggested_presets must not be empty",
                path.display()
            ));
        }
        for preset in &runtime.suggested_presets {
            if preset.id.is_empty() || preset.command.is_empty() {
                errors.push(format!(
                    "{}: suggested_presets fields must not be empty",
                    path.display()
                ));
            }
            validate_preset(path, &runtime.platforms, preset, &mut errors);
        }
        let first_has_extras = runtime.suggested_presets.first().is_some_and(|first| {
            first.name.is_some()
                || first.platforms.is_some()
                || first.tmux_compat
                || !first.env.is_empty()
        });
        if first_has_extras {
            errors.push(format!(
                "{}: the first suggested preset is the runtime's own launch and takes only id and command",
                path.display()
            ));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

fn is_anchored_directory(entry: &str) -> bool {
    let rest = match entry.strip_prefix("~/") {
        Some(rest) => rest,
        None => {
            let Some(variable) = entry.strip_prefix('$') else {
                return false;
            };
            let Some((name, rest)) = variable.split_once('/') else {
                return false;
            };
            let name_is_valid = !name.is_empty()
                && !name.starts_with(|first: char| first.is_ascii_digit())
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_');
            if !name_is_valid {
                return false;
            }
            rest
        }
    };
    !rest.is_empty()
        && rest
            .split('/')
            .all(|component| !component.is_empty() && component != "." && component != "..")
}

fn validate_program_resume_hook(path: &Path, runtime: &Descriptor, errors: &mut Vec<String>) {
    let mode = runtime.integration.program_resume;
    let Some(hook) = &runtime.program_resume_hook else {
        if mode == Some(ProgramResumeReporting::Hook) {
            errors.push(format!(
                "{}: integration.program_resume = \"hook\" requires a [program_resume_hook] table",
                path.display()
            ));
        }
        return;
    };
    if mode != Some(ProgramResumeReporting::Hook) {
        errors.push(format!(
            "{}: [program_resume_hook] requires integration.program_resume = \"hook\"",
            path.display()
        ));
    }
    if hook.config.hook_adapter() != runtime.integration.hook_adapter {
        errors.push(format!(
            "{}: program_resume_hook.config '{}' belongs to another integration.hook_adapter",
            path.display(),
            hook.config.variant().to_ascii_lowercase()
        ));
    }
    if hook.events.is_empty() {
        errors.push(format!(
            "{}: program_resume_hook.events must not be empty",
            path.display()
        ));
    }
    let mut seen = BTreeSet::new();
    for event in &hook.events {
        if event.is_empty() || !event.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            errors.push(format!(
                "{}: program_resume_hook.events entry '{event}' must be an event name of ASCII letters and digits",
                path.display()
            ));
        }
        if !seen.insert(event) {
            errors.push(format!(
                "{}: program_resume_hook.events contains duplicate event '{event}'",
                path.display()
            ));
        }
    }
    if hook.session_id_field.is_empty()
        || !hook
            .session_id_field
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        errors.push(format!(
            "{}: program_resume_hook.session_id_field must be a field name of ASCII letters, digits or '_'",
            path.display()
        ));
    }
    for cwd in &hook.ignored_cwds {
        if !is_anchored_directory(cwd) {
            errors.push(format!(
                "{}: program_resume_hook.ignored_cwds entry '{cwd}' must start with '~/' or '$NAME/' (NAME of uppercase ASCII letters, digits or '_') and name a directory below it",
                path.display()
            ));
        }
    }
    let reported_is_trusted = runtime.resume.as_ref().is_some_and(|resume| {
        resume
            .trust
            .first()
            .and_then(|rule| rule.get("command"))
            .and_then(toml::Value::as_array)
            .is_some_and(|command| {
                command.len() == resume.session_argv.len()
                    && command
                        .iter()
                        .zip(&resume.session_argv)
                        .all(|(word, expected)| match word {
                            toml::Value::String(word) => word == expected,
                            toml::Value::Table(_) => expected == SESSION_ID_PLACEHOLDER,
                            _ => false,
                        })
            })
    });
    if !reported_is_trusted {
        errors.push(format!(
            "{}: integration.program_resume = \"hook\" requires the first [[resume.trust]] rule's command to be resume.session_argv with a matcher in place of {SESSION_ID_PLACEHOLDER}, so Paneflow resumes every report the hook sends",
            path.display()
        ));
    }
}

fn validate_update(
    path: &Path,
    command_aliases: &[String],
    update: &Update,
    errors: &mut Vec<String>,
) {
    validate_latest_source(path, command_aliases, update, errors);
    if update.npm_package.is_none()
        && update.pypi_package.is_none()
        && update.self_update.is_none()
        && update.curl_script.is_none()
        && update.powershell_script.is_none()
    {
        errors.push(format!(
            "{}: [update] declares no npm_package, pypi_package, self_update, curl_script or powershell_script",
            path.display()
        ));
    }
    if update.npm_package.is_some() && update.pypi_package.is_some() {
        errors.push(format!(
            "{}: update.npm_package and update.pypi_package cannot both be declared: each runtime reads its latest version from one registry",
            path.display()
        ));
    }
    if let Some(package) = update
        .pypi_package
        .as_ref()
        .filter(|package| !is_pypi_package_name(package))
    {
        errors.push(format!(
            "{}: update.pypi_package '{package}' is not a PyPI project name",
            path.display()
        ));
    }
    for (field, url) in [
        ("update.curl_script", &update.curl_script),
        ("update.powershell_script", &update.powershell_script),
    ] {
        if let Some(url) = url.as_ref().filter(|url| !is_script_url(url)) {
            errors.push(format!(
                "{}: {field} '{url}' must be an https URL without spaces or quotes",
                path.display()
            ));
        }
    }
    if update.npm_postinstall && update.npm_package.is_none() {
        errors.push(format!(
            "{}: update.npm_postinstall requires update.npm_package",
            path.display()
        ));
    }
    if update
        .min_version
        .as_deref()
        .is_some_and(|version| !is_release_version(version))
    {
        errors.push(format!(
            "{}: update.min_version must be a X.Y.Z version or omitted",
            path.display()
        ));
    }
    if let Some(package) = update
        .npm_package
        .as_ref()
        .filter(|package| !is_npm_package_name(package))
    {
        errors.push(format!(
            "{}: update.npm_package '{package}' is not an npm package name",
            path.display()
        ));
    }
    let Some(argv) = &update.self_update else {
        return;
    };
    match argv.first() {
        None => errors.push(format!(
            "{}: update.self_update must not be empty",
            path.display()
        )),
        Some(program) if !command_aliases.contains(program) => errors.push(format!(
            "{}: update.self_update program '{program}' is not one of the runtime's detection.command_aliases",
            path.display()
        )),
        Some(_) => {}
    }
    for arg in argv.iter().skip(1) {
        if !is_plain_argument(arg) {
            errors.push(format!(
                "{}: update.self_update argument '{arg}' must use only ASCII letters, digits, '-', '_', '.' or '='",
                path.display()
            ));
        }
    }
}

fn validate_latest_source(
    path: &Path,
    command_aliases: &[String],
    update: &Update,
    errors: &mut Vec<String>,
) {
    if update.latest_argv.is_some() != update.latest_json_pointer.is_some() {
        errors.push(format!(
            "{}: update.latest_argv and update.latest_json_pointer must be declared together",
            path.display()
        ));
    }
    for (field, declared) in [
        ("update.npm_package", update.npm_package.is_some()),
        ("update.pypi_package", update.pypi_package.is_some()),
    ] {
        if declared && update.latest_argv.is_some() {
            errors.push(format!(
                "{}: {field} and update.latest_argv cannot both be declared: each runtime reads its latest version from one source",
                path.display()
            ));
        }
    }
    if let Some(pointer) = update
        .latest_json_pointer
        .as_ref()
        .filter(|pointer| !is_json_pointer(pointer))
    {
        errors.push(format!(
            "{}: update.latest_json_pointer '{}' must be a JSON pointer that starts with '/' and uses only printable ASCII",
            path.display(),
            pointer.escape_default()
        ));
    }
    let Some(argv) = &update.latest_argv else {
        return;
    };
    match argv.first() {
        None => errors.push(format!(
            "{}: update.latest_argv must not be empty",
            path.display()
        )),
        Some(program) if !command_aliases.contains(program) => errors.push(format!(
            "{}: update.latest_argv program '{program}' is not one of the runtime's detection.command_aliases",
            path.display()
        )),
        Some(_) => {}
    }
    for arg in argv.iter().skip(1) {
        if !is_plain_argument(arg) {
            errors.push(format!(
                "{}: update.latest_argv argument '{}' must use only ASCII letters, digits, '-', '_', '.' or '='",
                path.display(),
                arg.escape_default()
            ));
        }
    }
}

fn is_json_pointer(pointer: &str) -> bool {
    pointer.starts_with('/') && pointer.bytes().all(|byte| matches!(byte, b' '..=b'~'))
}

fn is_script_url(url: &str) -> bool {
    url.strip_prefix("https://").is_some_and(|rest| {
        !rest.is_empty()
            && rest
                .bytes()
                .all(|byte| byte.is_ascii_graphic() && !b"\"'`$;|&<>\\".contains(&byte))
    })
}

fn is_pypi_package_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 128
        && bytes[0].is_ascii_alphanumeric()
        && bytes[bytes.len() - 1].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(byte))
}

fn is_npm_package_name(name: &str) -> bool {
    let plain = |part: &str| {
        !part.is_empty()
            && !part.starts_with(['.', '_'])
            && part.bytes().all(|byte| {
                byte.is_ascii_lowercase()
                    || byte.is_ascii_digit()
                    || matches!(byte, b'-' | b'.' | b'_')
            })
    };
    match name.strip_prefix('@') {
        Some(scoped) => scoped
            .split_once('/')
            .is_some_and(|(scope, package)| plain(scope) && plain(package)),
        None => plain(name),
    }
}

fn validate_exec_into(
    path: &Path,
    runtime: &Descriptor,
    resume: &Resume,
    errors: &mut Vec<String>,
) {
    if resume.exec_into.is_empty() {
        return;
    }
    if runtime.integration.program_resume.is_none() {
        errors.push(format!(
            "{}: runtime '{}': resume.exec_into requires integration.program_resume, since only a reporting program is judged by its owner",
            path.display(),
            runtime.slug
        ));
    }
    for name in &resume.exec_into {
        if name.is_empty() || name.contains(['/', '\\']) {
            errors.push(format!(
                "{}: runtime '{}': resume.exec_into entry {name:?} must be a non-empty executable name without a path separator",
                path.display(),
                runtime.slug
            ));
        }
    }
}

fn validate_resume(
    path: &Path,
    command_aliases: &[String],
    resume: &Resume,
    errors: &mut Vec<String>,
) {
    let templates = [
        ("resume.session_argv", Some(&resume.session_argv), true),
        ("resume.continue_argv", resume.continue_argv.as_ref(), false),
        ("resume.fork_argv", resume.fork_argv.as_ref(), true),
    ];
    for (field, argv, needs_session_id) in templates {
        let Some(argv) = argv else {
            continue;
        };
        let Some(program) = argv.first() else {
            errors.push(format!("{}: {field} must not be empty", path.display()));
            continue;
        };
        if program == SESSION_ID_PLACEHOLDER {
            errors.push(format!(
                "{}: {field} must not put {SESSION_ID_PLACEHOLDER} in program position",
                path.display()
            ));
        } else if !command_aliases.contains(program) {
            errors.push(format!(
                "{}: {field} program '{program}' is not one of the runtime's detection.command_aliases",
                path.display()
            ));
        }
        let placeholders = argv
            .iter()
            .filter(|arg| arg.as_str() == SESSION_ID_PLACEHOLDER)
            .count();
        if needs_session_id && placeholders != 1 {
            errors.push(format!(
                "{}: {field} must contain {SESSION_ID_PLACEHOLDER} exactly once as a whole argument",
                path.display()
            ));
        }
        if !needs_session_id && placeholders != 0 {
            errors.push(format!(
                "{}: {field} must not contain {SESSION_ID_PLACEHOLDER}",
                path.display()
            ));
        }
        for arg in argv.iter().skip(1) {
            if arg != SESSION_ID_PLACEHOLDER && !is_plain_argument(arg) {
                errors.push(format!(
                    "{}: {field} argument '{arg}' must use only ASCII letters, digits, '-', '_', '.' or '='",
                    path.display()
                ));
            }
        }
    }
    if resume.native_argv.is_some() {
        errors.push(format!(
            "{}: resume.native_argv is retired: declare each command Paneflow may resume as a [[resume.trust]] rule",
            path.display()
        ));
    }
    for (index, rule) in resume.trust.iter().enumerate() {
        validate_trust_rule(path, command_aliases, index, rule, errors);
    }
    if let Some(rule) = &resume.detect {
        validate_detect_rule(path, command_aliases, rule, errors);
    }
    if let Err(error) = regex::RegexBuilder::new(&resume.session_id_pattern)
        .size_limit(MAX_SESSION_ID_PATTERN_BYTES)
        .build()
    {
        errors.push(format!(
            "{}: resume.session_id_pattern is not a valid regex: {error}",
            path.display()
        ));
    }
    if resume.failure_markers.is_some() {
        errors.push(format!(
            "{}: resume.failure_markers is retired: Paneflow never reads the screen to judge a resume",
            path.display()
        ));
    }
}

fn validate_trust_rule(
    path: &Path,
    command_aliases: &[String],
    index: usize,
    rule: &toml::Value,
    errors: &mut Vec<String>,
) {
    let field = format!("resume.trust[{index}]");
    let Some(rule) = rule.as_table() else {
        errors.push(format!("{}: {field} must be a table", path.display()));
        return;
    };
    if rule.contains_key("detect") || rule.contains_key("run") {
        errors.push(format!(
            "{}: {field} is a trust rule and must not declare detect or run",
            path.display()
        ));
    }
    validate_rule_programs(
        path,
        command_aliases,
        &format!("{field}.command"),
        rule.get("command"),
        errors,
    );
}

fn validate_detect_rule(
    path: &Path,
    command_aliases: &[String],
    rule: &toml::Value,
    errors: &mut Vec<String>,
) {
    let field = "resume.detect";
    let Some(rule) = rule.as_table() else {
        errors.push(format!("{}: {field} must be a table", path.display()));
        return;
    };
    if rule.contains_key("detect") {
        errors.push(format!(
            "{}: {field} is a detect rule by its table and must not declare detect",
            path.display()
        ));
    }
    validate_rule_programs(
        path,
        command_aliases,
        &format!("{field}.command"),
        rule.get("command"),
        errors,
    );
    validate_rule_programs(
        path,
        command_aliases,
        &format!("{field}.run"),
        rule.get("run"),
        errors,
    );
}

fn validate_rule_programs(
    path: &Path,
    command_aliases: &[String],
    field: &str,
    command: Option<&toml::Value>,
    errors: &mut Vec<String>,
) {
    let programs = match command
        .and_then(toml::Value::as_array)
        .and_then(|command| command.first())
    {
        Some(toml::Value::String(program)) => vec![program.as_str()],
        Some(toml::Value::Array(programs)) => programs
            .iter()
            .map(|program| program.as_str().unwrap_or_default())
            .collect(),
        _ => {
            errors.push(format!(
                "{}: {field} must start with the program's name",
                path.display()
            ));
            return;
        }
    };
    for program in programs {
        if !command_aliases.iter().any(|alias| alias == program) {
            errors.push(format!(
                "{}: {field} program '{program}' is not one of the runtime's detection.command_aliases",
                path.display()
            ));
        }
    }
}

fn is_plain_argument(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'='))
}

fn is_visibility_config_key(value: &str) -> bool {
    value
        .strip_suffix(VISIBILITY_CONFIG_KEY_SUFFIX)
        .is_some_and(|stem| {
            stem.starts_with(|c: char| c.is_ascii_lowercase())
                && stem
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        })
}

fn is_reverse_dns(value: &str) -> bool {
    let parts = value.split('.').collect::<Vec<_>>();
    parts.len() >= 3
        && parts.iter().all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                && part
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && part
                    .as_bytes()
                    .last()
                    .is_some_and(u8::is_ascii_alphanumeric)
        })
}

fn is_alias(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_' | b'.')
        })
}

fn is_status_app(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn platform_key(platform: Platform) -> &'static str {
    match platform {
        Platform::Linux => "linux",
        Platform::Macos => "macos",
        Platform::Windows => "windows",
    }
}

fn status_since(value: Option<&StatusSince>) -> String {
    match value {
        None => "RuntimeStatusSince::Unknown".to_string(),
        Some(StatusSince::Everywhere(version)) => {
            format!("RuntimeStatusSince::Everywhere({version:?})")
        }
        Some(StatusSince::PerPlatform(table)) => format!(
            "RuntimeStatusSince::PerPlatform {{ linux: {}, macos: {}, windows: {} }}",
            option_string(table.linux.as_deref()),
            option_string(table.macos.as_deref()),
            option_string(table.windows.as_deref())
        ),
    }
}

fn is_release_version(value: &str) -> bool {
    let parts: Vec<&str> = value.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

fn parse_tint(value: Option<&str>) -> Result<Option<u32>, ()> {
    let Some(value) = value else {
        return Ok(None);
    };
    let Some(hex) = value.strip_prefix('#') else {
        return Err(());
    };
    if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(());
    }
    u32::from_str_radix(hex, 16).map(Some).map_err(|_| ())
}

fn embedded_svg_asset(path: &str) -> bool {
    (path.starts_with("icons/") || path.starts_with("agents/"))
        && path.ends_with(".svg")
        && !path.contains("..")
}

fn optional_color(value: Option<&str>) -> Result<String, ()> {
    Ok(match parse_tint(value)? {
        Some(value) => format!("Some(0x{value:06X})"),
        None => "None".to_string(),
    })
}

pub fn generate_catalog(descriptors: &[LocatedDescriptor]) -> Result<String, String> {
    let mut output = String::from("pub static RUNTIMES: &[Runtime] = &[\n");
    for located in descriptors {
        let runtime = &located.descriptor;
        let tint = match parse_tint(runtime.display.tint.as_deref()) {
            Ok(Some(value)) => format!("Some(0x{value:06X})"),
            Ok(None) => "None".to_string(),
            Err(()) => return Err(format!("{}: invalid tint", located.path.display())),
        };
        let badge_tile = optional_color(runtime.display.badge_tile.as_deref())
            .map_err(|()| format!("{}: invalid badge_tile", located.path.display()))?;
        let badge_logo = optional_color(runtime.display.badge_logo.as_deref())
            .map_err(|()| format!("{}: invalid badge_logo", located.path.display()))?;
        let badge_icon = match (
            runtime.display.badge_icon_light.as_deref(),
            runtime.display.badge_icon_dark.as_deref(),
        ) {
            (Some(light), Some(dark)) => {
                format!("Some(RuntimeBadgeIcon {{ light: {light:?}, dark: {dark:?} }})")
            }
            _ => "None".to_string(),
        };
        output.push_str("Runtime {\n");
        output.push_str(&format!(
            "id: {:?}, slug: {:?}, label: {:?},\n",
            runtime.id, runtime.slug, runtime.label
        ));
        output.push_str(&format!("platforms: &{},\n", platforms(&runtime.platforms)));
        output.push_str(&format!(
            "display: RuntimeDisplay {{ order: {}, tint: {tint}, icon_asset_path: {:?}, icon_multicolor: {}, badge_tile: {badge_tile}, badge_logo: {badge_logo}, badge_icon: {badge_icon}, visibility_config_key: {:?}, status_since: {} }},\n",
            runtime.display.order,
            runtime.display.icon_asset_path,
            runtime.display.icon_multicolor,
            runtime.display.visibility_config_key,
            status_since(runtime.display.status_since.as_ref())
        ));
        output.push_str(&format!(
            "detection: RuntimeDetection {{ command_aliases: &{}, process_aliases: &{}, script_path_signatures: &{}, status_app: {} }},\n",
            strings(&runtime.detection.command_aliases),
            strings(&runtime.detection.process_aliases),
            strings(&runtime.detection.script_path_signatures),
            option_string(runtime.detection.status_app.as_deref())
        ));
        output.push_str(&format!(
            "environment: RuntimeEnvironment {{ strip_inherited: &{} }},\n",
            strings(&runtime.environment.strip_inherited)
        ));
        output.push_str(&format!(
            "integration: RuntimeIntegration {{ summary: {:?}, post_install_step: {}, hook_adapter: RuntimeHookAdapter::{}, skills_dir: {}, program_resume: {} }},\n",
            runtime.integration.summary,
            option_string(runtime.integration.post_install_step.as_deref()),
            hook_adapter(runtime.integration.hook_adapter),
            runtime
                .integration
                .skills_dir
                .map_or("None".to_string(), |dir| format!(
                    "Some(RuntimeSkillsDir::{})",
                    dir.variant()
                )),
            runtime
                .integration
                .program_resume
                .map_or("None".to_string(), |mode| format!(
                    "Some(RuntimeProgramResume::{})",
                    mode.variant()
                ))
        ));
        match &runtime.program_resume_hook {
            Some(hook) => output.push_str(&format!(
                "program_resume_hook: Some(RuntimeProgramResumeHook {{ config: RuntimeProgramResumeHookConfig::{}, events: &{}, session_id_field: {:?}, ignored_cwds: &{} }}),\n",
                hook.config.variant(),
                strings(&hook.events),
                hook.session_id_field,
                strings(&hook.ignored_cwds)
            )),
            None => output.push_str("program_resume_hook: None,\n"),
        }
        match &runtime.sessions {
            Some(sessions) => output.push_str(&format!(
                "sessions: Some(RuntimeSessions {{ reader: RuntimeSessionReader::{} }}),\n",
                sessions.reader.variant()
            )),
            None => output.push_str("sessions: None,\n"),
        }
        let update = runtime.update.as_ref();
        output.push_str(&format!(
            "update: RuntimeUpdate {{ npm_package: {}, pypi_package: {}, self_update: {}, curl_script: {}, powershell_script: {}, npm_postinstall: {}, min_version: {}, latest_argv: {}, latest_json_pointer: {} }},\n",
            option_string(update.and_then(|update| update.npm_package.as_deref())),
            option_string(update.and_then(|update| update.pypi_package.as_deref())),
            option_strings(update.and_then(|update| update.self_update.as_deref())),
            option_string(update.and_then(|update| update.curl_script.as_deref())),
            option_string(update.and_then(|update| update.powershell_script.as_deref())),
            update.is_some_and(|update| update.npm_postinstall),
            option_string(update.and_then(|update| update.min_version.as_deref())),
            option_strings(update.and_then(|update| update.latest_argv.as_deref())),
            option_string(update.and_then(|update| update.latest_json_pointer.as_deref()))
        ));
        output.push_str("suggested_presets: &[\n");
        for preset in &runtime.suggested_presets {
            let env = preset
                .env
                .iter()
                .map(|(key, value)| format!("({key:?}, {value:?})"))
                .collect::<Vec<_>>()
                .join(", ");
            output.push_str(&format!(
                "RuntimeSuggestedPreset {{ id: {:?}, command: {:?}, name: {}, platforms: {}, tmux_compat: {}, env: &[{env}] }},\n",
                preset.id,
                preset.command,
                option_string(preset.name.as_deref()),
                preset
                    .platforms
                    .as_deref()
                    .map_or_else(|| "None".to_string(), |values| format!("Some(&{})", platforms(values))),
                preset.tmux_compat
            ));
        }
        output.push_str("] },\n");
    }
    output.push_str("];\n");
    output.push_str(&format!(
        "pub const RUNTIME_COUNT: usize = {};\npub const SESSION_RUNTIME_COUNT: usize = {};\n",
        descriptors.len(),
        descriptors
            .iter()
            .filter(|located| located.descriptor.sessions.is_some())
            .count()
    ));
    output.push_str("#[macro_export]\nmacro_rules! runtime_identity_constants {\n($ty:ident) => {\n#[allow(non_upper_case_globals)]\nimpl $ty {\n");
    for located in descriptors {
        output.push_str(&format!(
            "pub const {}: $ty = $ty({:?});\n",
            constant_name(&located.descriptor.slug),
            located.descriptor.id
        ));
    }
    output.push_str("}\n};\n}\n");
    output.push_str("pub fn canonical_command_for_alias(alias: &str) -> Option<&'static str> {\nmatch alias {\n");
    for located in descriptors {
        let runtime = &located.descriptor;
        let aliases = runtime
            .detection
            .command_aliases
            .iter()
            .chain(runtime.detection.process_aliases.iter())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|alias| format!("{alias:?}"))
            .collect::<Vec<_>>()
            .join(" | ");
        output.push_str(&format!(
            "{aliases} => Some({:?}),\n",
            runtime.detection.command_aliases[0]
        ));
    }
    output.push_str("_ => None,\n}\n}\n");
    output.push_str(
        "pub fn canonical_command_for_script_path(path: &str) -> Option<&'static str> {\n",
    );
    for located in descriptors {
        let runtime = &located.descriptor;
        for signature in &runtime.detection.script_path_signatures {
            let windows = signature.replace('/', "\\");
            output.push_str(&format!(
                "if path.as_bytes().windows({}).any(|window| window == {signature:?}.as_bytes() || window == {windows:?}.as_bytes()) {{ return Some({:?}); }}\n",
                signature.len(),
                runtime.detection.command_aliases[0]
            ));
        }
    }
    output.push_str("None\n}\n");
    output.push_str(
        "pub fn command_alias_literal(alias: &str) -> Option<&'static str> {\nmatch alias {\n",
    );
    for located in descriptors {
        for alias in &located.descriptor.detection.command_aliases {
            output.push_str(&format!("{alias:?} => Some({alias:?}),\n"));
        }
    }
    output.push_str("_ => None,\n}\n}\n");
    output.push_str("pub fn keeps_program_resume_token(alias: &str) -> bool {\n");
    let native_aliases = descriptors
        .iter()
        .filter(|located| located.descriptor.integration.program_resume.is_some())
        .flat_map(|located| located.descriptor.detection.command_aliases.iter())
        .map(|alias| format!("{alias:?}"))
        .collect::<Vec<_>>();
    if native_aliases.is_empty() {
        output.push_str("let _ = alias;\nfalse\n}\n");
    } else {
        output.push_str(&format!(
            "matches!(alias, {})\n}}\n",
            native_aliases.join(" | ")
        ));
    }
    output.push_str(
        "pub fn runtime_resume(runtime_id: &str) -> Option<&'static RuntimeResume> {\nmatch runtime_id {\n",
    );
    for located in descriptors {
        let runtime = &located.descriptor;
        let Some(resume) = &runtime.resume else {
            continue;
        };
        output.push_str(&format!(
            "{:?} => Some(&RuntimeResume {{ session_argv: &{}, continue_argv: {}, fork_argv: {}, session_id_pattern: {:?}, exec_into: &{} }}),\n",
            runtime.id,
            strings(&resume.session_argv),
            option_strings(resume.continue_argv.as_deref()),
            option_strings(resume.fork_argv.as_deref()),
            resume.session_id_pattern,
            strings(&resume.exec_into),
        ));
    }
    output.push_str("_ => None,\n}\n}\n");
    output.push_str("pub static RUNTIME_TRUST_RULES: &[RuntimeTrustRule] = &[\n");
    for located in descriptors {
        let runtime = &located.descriptor;
        let Some(resume) = &runtime.resume else {
            continue;
        };
        for (index, rule) in resume.trust.iter().enumerate() {
            let name = if index == 0 {
                runtime.slug.clone()
            } else {
                format!("{}.{}", runtime.slug, index + 1)
            };
            let spec = serde_json::to_string(rule).map_err(|error| {
                format!("{}: resume.trust[{index}]: {error}", located.path.display())
            })?;
            output.push_str(&format!(
                "RuntimeTrustRule {{ runtime_id: {:?}, name: {name:?}, platforms: &{}, detect: false, spec: {spec:?} }},\n",
                runtime.id,
                platforms(&runtime.platforms),
            ));
        }
        if let Some(rule) = &resume.detect {
            let mut rule = rule.clone();
            if let Some(table) = rule.as_table_mut() {
                table.insert("detect".to_owned(), toml::Value::Boolean(true));
            }
            let spec = serde_json::to_string(&rule)
                .map_err(|error| format!("{}: resume.detect: {error}", located.path.display()))?;
            output.push_str(&format!(
                "RuntimeTrustRule {{ runtime_id: {:?}, name: {:?}, platforms: &{}, detect: true, spec: {spec:?} }},\n",
                runtime.id,
                format!("{}.detect", runtime.slug),
                platforms(&runtime.platforms),
            ));
        }
    }
    output.push_str("];\n");
    Ok(output)
}

fn constant_name(slug: &str) -> String {
    slug.split('-')
        .map(|part| {
            let mut chars = part.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_ascii_uppercase().to_string() + chars.as_str()
            })
        })
        .collect()
}

fn option_strings(values: Option<&[String]>) -> String {
    values.map_or_else(
        || "None".to_string(),
        |values| format!("Some(&{})", strings(values)),
    )
}

fn strings(values: &[String]) -> String {
    let values = values
        .iter()
        .map(|value| format!("{value:?}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!("[{values}]")
}

fn validate_preset(
    path: &Path,
    runtime_platforms: &[Platform],
    preset: &SuggestedPreset,
    errors: &mut Vec<String>,
) {
    if preset.name.as_deref().is_some_and(str::is_empty) {
        errors.push(format!(
            "{}: suggested preset '{}' has an empty name",
            path.display(),
            preset.id
        ));
    }
    if let Some(platforms) = &preset.platforms {
        let outside = platforms.iter().any(|platform| {
            !runtime_platforms
                .iter()
                .any(|supported| *supported as u8 == *platform as u8)
        });
        if platforms.is_empty() || outside {
            errors.push(format!(
                "{}: suggested preset '{}' platforms must be a non-empty subset of the runtime platforms",
                path.display(),
                preset.id
            ));
        }
    }
    if preset.tmux_compat
        && preset
            .platforms
            .as_deref()
            .unwrap_or(runtime_platforms)
            .iter()
            .any(|platform| matches!(platform, Platform::Windows))
    {
        errors.push(format!(
            "{}: suggested preset '{}' uses tmux_compat, which has no Windows path",
            path.display(),
            preset.id
        ));
    }
    for key in preset.env.keys() {
        let valid = !key.is_empty()
            && !key.starts_with(|c: char| c.is_ascii_digit())
            && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            errors.push(format!(
                "{}: suggested preset '{}' has an invalid env key '{key}'",
                path.display(),
                preset.id
            ));
        }
    }
}

fn platforms(values: &[Platform]) -> String {
    let values = values
        .iter()
        .map(|value| match value {
            Platform::Linux => "RuntimePlatform::Linux",
            Platform::Macos => "RuntimePlatform::Macos",
            Platform::Windows => "RuntimePlatform::Windows",
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("[{values}]")
}

fn option_string(value: Option<&str>) -> String {
    value.map_or_else(|| "None".to_string(), |value| format!("Some({value:?})"))
}

fn hook_adapter(value: HookAdapter) -> &'static str {
    match value {
        HookAdapter::Claude => "Claude",
        HookAdapter::Codex => "Codex",
        HookAdapter::None => "None",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn descriptor(slug: &str, id: &str, alias: &str) -> String {
        format!(
            r##"schema_version = 1
id = "{id}"
slug = "{slug}"
label = "Alpha"
platforms = ["linux"]

[display]
order = 0
tint = "#112233"
icon_asset_path = "agents/alpha.svg"
icon_multicolor = false
visibility_config_key = "{slug}_button_visible"

[detection]
command_aliases = ["{alias}"]
process_aliases = ["{alias}"]
script_path_signatures = []

[environment]
strip_inherited = []

[integration]
summary = "None"
hook_adapter = "none"

[[suggested_presets]]
id = "{slug}"
command = "{alias}"
"##
        )
    }

    fn write_runtime(root: &Path, slug: &str, text: &str) {
        let directory = root.join(slug);
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("runtime.toml"), text).unwrap();
    }

    #[test]
    fn rejects_unknown_fields_with_the_descriptor_path() {
        let temp = tempfile::TempDir::new().unwrap();
        let text = descriptor("alpha", "com.example.alpha", "alpha") + "\nunknown = true\n";
        write_runtime(temp.path(), "alpha", &text);
        let error = discover_and_validate(temp.path()).unwrap_err();
        assert!(error.contains("runtime.toml"));
        assert!(error.contains("unknown field"));
    }

    #[test]
    fn rejects_every_retired_descriptor_key_by_name() {
        let base = descriptor("alpha", "com.example.alpha", "alpha");
        let cases = [
            (
                "capabilities",
                base.replace(
                    "platforms = [\"linux\"]\n",
                    "platforms = [\"linux\"]\ncapabilities = []\n",
                ),
            ),
            (
                "terminal_title_signal",
                base.replace(
                    "script_path_signatures = []\n",
                    "script_path_signatures = []\nterminal_title_signal = false\n",
                ),
            ),
            (
                "lifecycle",
                base.replace(
                    "[integration]",
                    "[lifecycle]\nescape_cancels_turn = false\n\n[integration]",
                ),
            ),
            (
                "install",
                base.replace(
                    "[[suggested_presets]]",
                    "[install]\ncommand = \"\"\n\n[[suggested_presets]]",
                ),
            ),
            (
                "label",
                base.replace("id = \"alpha\"\n", "id = \"alpha\"\nlabel = \"Alpha\"\n"),
            ),
            (
                "quick_launch",
                base.replace(
                    "command = \"alpha\"\n",
                    "command = \"alpha\"\nquick_launch = false\n",
                ),
            ),
        ];
        for (key, text) in cases {
            assert_ne!(text, base, "{key} fixture did not change");
            let temp = tempfile::TempDir::new().unwrap();
            write_runtime(temp.path(), "alpha", &text);
            let error = discover_and_validate(temp.path()).unwrap_err();
            assert!(error.contains("runtime.toml"), "{key}: {error}");
            assert!(
                error.contains(&format!("unknown field `{key}`")),
                "{key}: {error}"
            );
        }
    }

    #[test]
    fn rejects_slug_policy_and_duplicate_identity_failures() {
        let temp = tempfile::TempDir::new().unwrap();
        let one = descriptor("wrong", "com.example.same", "same");
        let two = descriptor("beta", "com.example.same", "same");
        write_runtime(temp.path(), "alpha", &one);
        write_runtime(temp.path(), "beta", &two);
        let error = discover_and_validate(temp.path()).unwrap_err();
        assert!(error.contains("differs from directory name"));
        assert!(error.contains("duplicate id"));
        assert!(error.contains("conflicts with runtime"));
    }

    #[test]
    fn a_hook_adapter_without_an_installer_fails_listing_the_accepted_adapters() {
        let temp = tempfile::TempDir::new().unwrap();
        let text = descriptor("alpha", "com.example.alpha", "alpha")
            .replace("hook_adapter = \"none\"", "hook_adapter = \"gemini\"");
        write_runtime(temp.path(), "alpha", &text);
        let error = discover_and_validate(temp.path()).unwrap_err();
        assert!(error.contains("runtime.toml"), "{error}");
        assert!(
            error.contains("integration.hook_adapter 'gemini'"),
            "{error}"
        );
        assert!(
            error.contains("accepted adapters: none, claude, codex"),
            "{error}"
        );
    }

    #[test]
    fn an_installer_adapter_without_an_mcp_config_is_accepted() {
        let temp = tempfile::TempDir::new().unwrap();
        let text = descriptor("alpha", "com.example.alpha", "alpha")
            .replace("hook_adapter = \"none\"", "hook_adapter = \"claude\"");
        write_runtime(temp.path(), "alpha", &text);
        let descriptors = discover_and_validate(temp.path()).unwrap();
        assert_eq!(descriptors.len(), 1);
        let generated = generate_catalog(&descriptors).unwrap();
        assert!(
            generated.contains("RuntimeHookAdapter::Claude"),
            "{generated}"
        );
        assert!(!generated.contains("mcp"), "{generated}");
    }

    #[test]
    fn a_descriptor_that_still_declares_mcp_config_fails_with_the_unknown_field_naming_the_file() {
        let temp = tempfile::TempDir::new().unwrap();
        let text = descriptor("alpha", "com.example.alpha", "alpha").replace(
            "hook_adapter = \"none\"",
            "hook_adapter = \"claude\"\nmcp_config = \"claude\"",
        );
        write_runtime(temp.path(), "alpha", &text);
        let error = discover_and_validate(temp.path()).unwrap_err();
        assert!(
            error.contains(&format!(
                "{}",
                temp.path().join("alpha").join("runtime.toml").display()
            )),
            "{error}"
        );
        assert!(error.contains("unknown field `mcp_config`"), "{error}");
    }

    #[test]
    fn no_shipped_descriptor_declares_mcp_config() {
        let runtimes = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtimes");
        let descriptors = discover_and_validate(&runtimes).unwrap();
        assert!(descriptors
            .iter()
            .any(|located| located.descriptor.integration.hook_adapter != HookAdapter::None));
        for entry in fs::read_dir(&runtimes).unwrap() {
            let source = entry.unwrap().path().join("runtime.toml");
            if source.is_file() {
                let text = fs::read_to_string(&source).unwrap();
                assert!(!text.contains("mcp_config"), "{}", source.display());
            }
        }
    }

    #[test]
    fn an_unknown_skills_dir_fails_naming_the_accepted_directories() {
        let temp = tempfile::TempDir::new().unwrap();
        let text = descriptor("alpha", "com.example.alpha", "alpha").replace(
            "hook_adapter = \"none\"",
            "hook_adapter = \"none\"\nskills_dir = \"gemini\"",
        );
        write_runtime(temp.path(), "alpha", &text);
        let error = discover_and_validate(temp.path()).unwrap_err();
        assert!(
            error.contains("integration.skills_dir 'gemini'")
                && error.contains("claude, agents")
                && error.contains("alpha"),
            "{error}"
        );

        let temp = tempfile::TempDir::new().unwrap();
        let text = descriptor("alpha", "com.example.alpha", "alpha").replace(
            "hook_adapter = \"none\"",
            "hook_adapter = \"none\"\nskills_dir = \"agents\"",
        );
        write_runtime(temp.path(), "alpha", &text);
        let catalog = discover_and_validate(temp.path()).unwrap();
        assert_eq!(
            catalog[0].descriptor.integration.skills_dir,
            Some(SkillsDir::Agents)
        );
    }

    fn with_resume(resume: &str) -> String {
        descriptor("alpha", "com.example.alpha", "alpha").replace(
            "[[suggested_presets]]",
            &format!("[resume]\n{resume}\n[[suggested_presets]]"),
        )
    }

    fn resume_error(resume: &str) -> String {
        let temp = tempfile::TempDir::new().unwrap();
        write_runtime(temp.path(), "alpha", &with_resume(resume));
        discover_and_validate(temp.path()).unwrap_err()
    }

    #[test]
    fn a_resume_section_with_alias_programs_and_a_valid_pattern_is_generated() {
        let temp = tempfile::TempDir::new().unwrap();
        let text = with_resume(
            "session_argv = [\"alpha\", \"--resume\", \"{session_id}\"]\ncontinue_argv = [\"alpha\", \"--continue\"]\nfork_argv = [\"alpha\", \"fork\", \"{session_id}\"]\nsession_id_pattern = \"^[0-9a-f-]{36}$\"\n",
        );
        write_runtime(temp.path(), "alpha", &text);
        let descriptors = discover_and_validate(temp.path()).unwrap();
        let generated = generate_catalog(&descriptors).unwrap();
        assert!(generated.contains("pub fn runtime_resume"), "{generated}");
        assert!(
            generated.contains("session_argv: &[\"alpha\", \"--resume\", \"{session_id}\"]"),
            "{generated}"
        );
        assert!(
            generated.contains("continue_argv: Some(&[\"alpha\", \"--continue\"])"),
            "{generated}"
        );
    }

    fn with_update(update: &str) -> String {
        descriptor("alpha", "com.example.alpha", "alpha").replace(
            "[[suggested_presets]]",
            &format!("[update]\n{update}\n[[suggested_presets]]"),
        )
    }

    #[test]
    fn an_update_section_is_generated_and_its_absence_is_explicit() {
        let temp = tempfile::TempDir::new().unwrap();
        write_runtime(
            temp.path(),
            "alpha",
            &with_update(
                "npm_package = \"@example/alpha-cli\"\nself_update = [\"alpha\", \"update\", \"--self\"]\ncurl_script = \"https://example.com/install.sh\"\npowershell_script = \"https://example.com/install.ps1\"\nnpm_postinstall = true\nmin_version = \"2.0.0\"",
            ),
        );
        write_runtime(
            temp.path(),
            "beta",
            &descriptor("beta", "com.example.beta", "beta").replace("order = 0", "order = 1"),
        );
        let descriptors = discover_and_validate(temp.path()).unwrap();
        let generated = generate_catalog(&descriptors).unwrap();
        assert!(
            generated.contains(
                "update: RuntimeUpdate { npm_package: Some(\"@example/alpha-cli\"), pypi_package: None, self_update: Some(&[\"alpha\", \"update\", \"--self\"]), curl_script: Some(\"https://example.com/install.sh\"), powershell_script: Some(\"https://example.com/install.ps1\"), npm_postinstall: true, min_version: Some(\"2.0.0\"), latest_argv: None, latest_json_pointer: None }"
            ),
            "{generated}"
        );
        assert!(
            generated.contains(
                "update: RuntimeUpdate { npm_package: None, pypi_package: None, self_update: None, curl_script: None, powershell_script: None, npm_postinstall: false, min_version: None, latest_argv: None, latest_json_pointer: None }"
            ),
            "{generated}"
        );
    }

    #[test]
    fn an_update_section_rejects_foreign_programs_bad_packages_and_emptiness() {
        for (update, expected) in [
            (
                "",
                "declares no npm_package, pypi_package, self_update, curl_script or powershell_script",
            ),
            (
                "curl_script = \"http://example.com/install.sh\"",
                "must be an https URL",
            ),
            (
                "powershell_script = \"https://example.com/x.ps1; rm -rf ~\"",
                "must be an https URL",
            ),
            ("npm_package = \"Alpha CLI\"", "is not an npm package name"),
            ("npm_package = \"@scope\"", "is not an npm package name"),
            (
                "self_update = [\"npm\", \"update\"]",
                "program 'npm' is not one of the runtime's detection.command_aliases",
            ),
            (
                "self_update = [\"alpha\", \"up;rm\"]",
                "argument 'up;rm' must use only",
            ),
            (
                "self_update = [\"alpha\", \"upgrade\"]\nnpm_postinstall = true",
                "update.npm_postinstall requires update.npm_package",
            ),
            (
                "npm_package = \"alpha\"\nmin_version = \"2.0\"",
                "update.min_version must be a X.Y.Z version",
            ),
            (
                "npm_package = \"alpha\"\nmin_version = \"v2.0.0\"",
                "update.min_version must be a X.Y.Z version",
            ),
        ] {
            let temp = tempfile::TempDir::new().unwrap();
            write_runtime(temp.path(), "alpha", &with_update(update));
            let error = discover_and_validate(temp.path()).unwrap_err();
            assert!(error.contains(expected), "{update}: {error}");
            assert!(
                error.contains(&format!("alpha{}runtime.toml", std::path::MAIN_SEPARATOR)),
                "{update}: {error}"
            );
        }
    }

    #[test]
    fn a_latest_version_command_is_generated_with_its_json_pointer() {
        let temp = tempfile::TempDir::new().unwrap();
        write_runtime(
            temp.path(),
            "alpha",
            &with_update(
                "self_update = [\"alpha\", \"update\"]\nlatest_argv = [\"alpha\", \"update\", \"--check\", \"--json\"]\nlatest_json_pointer = \"/latestVersion\"",
            ),
        );
        let descriptors = discover_and_validate(temp.path()).unwrap();
        let generated = generate_catalog(&descriptors).unwrap();
        assert!(
            generated.contains(
                "latest_argv: Some(&[\"alpha\", \"update\", \"--check\", \"--json\"]), latest_json_pointer: Some(\"/latestVersion\") }"
            ),
            "{generated}"
        );
    }

    #[test]
    fn a_latest_version_command_is_rejected_unless_complete_plain_and_alone() {
        let both = ["update.latest_argv", "update.latest_json_pointer"];
        let argv = ["update.latest_argv"];
        let pointer = ["update.latest_json_pointer"];
        let exclusive = ["update.npm_package", "update.latest_argv"];
        let cases: [(&str, &[&str]); 8] = [
            (
                "self_update = [\"alpha\", \"update\"]\nlatest_argv = [\"alpha\", \"update\", \"--check\"]",
                &both,
            ),
            (
                "self_update = [\"alpha\", \"update\"]\nlatest_json_pointer = \"/latestVersion\"",
                &both,
            ),
            (
                "self_update = [\"alpha\", \"update\"]\nlatest_argv = [\"npm\", \"view\"]\nlatest_json_pointer = \"/latestVersion\"",
                &argv,
            ),
            (
                "self_update = [\"alpha\", \"update\"]\nlatest_argv = [\"alpha\", \"check;rm\"]\nlatest_json_pointer = \"/latestVersion\"",
                &argv,
            ),
            (
                "self_update = [\"alpha\", \"update\"]\nlatest_argv = [\"alpha\", \"check\"]\nlatest_json_pointer = \"latestVersion\"",
                &pointer,
            ),
            (
                "self_update = [\"alpha\", \"update\"]\nlatest_argv = [\"alpha\", \"check\"]\nlatest_json_pointer = \"/latest\\u0001Version\"",
                &pointer,
            ),
            (
                "npm_package = \"alpha\"\nlatest_argv = [\"alpha\", \"check\"]\nlatest_json_pointer = \"/latestVersion\"",
                &exclusive,
            ),
            (
                "self_update = [\"alpha\", \"update\"]\nlatest_argv = [\"alpha\", \"check\"]\nlatest_json_pointer = \"/derni\u{e8}re\"",
                &pointer,
            ),
        ];
        for (update, keys) in cases {
            let temp = tempfile::TempDir::new().unwrap();
            write_runtime(temp.path(), "alpha", &with_update(update));
            let error = discover_and_validate(temp.path()).unwrap_err();
            let line = error.lines().find(|line| line.contains("latest_"));
            assert!(line.is_some(), "{update}: {error}");
            let line = line.unwrap();
            assert!(
                line.contains(&format!("alpha{}runtime.toml", std::path::MAIN_SEPARATOR)),
                "{update}: {line}"
            );
            for key in keys {
                assert!(line.contains(key), "{update}: {line} lacks {key}");
            }
        }
    }

    #[test]
    fn a_pypi_package_is_generated_as_the_runtime_update_registry() {
        let temp = tempfile::TempDir::new().unwrap();
        write_runtime(
            temp.path(),
            "alpha",
            &with_update("pypi_package = \"alpha-cli\""),
        );
        let descriptors = discover_and_validate(temp.path()).unwrap();
        let generated = generate_catalog(&descriptors).unwrap();
        assert!(
            generated.contains(
                "update: RuntimeUpdate { npm_package: None, pypi_package: Some(\"alpha-cli\"), self_update: None"
            ),
            "{generated}"
        );
    }

    #[test]
    fn a_pypi_package_is_rejected_beside_an_npm_package_or_when_it_is_not_a_project_name() {
        let cases: [(&str, &[&str]); 4] = [
            (
                "npm_package = \"alpha\"\npypi_package = \"alpha\"",
                &["update.npm_package", "update.pypi_package"],
            ),
            (
                "pypi_package = \"alpha cli\"",
                &["update.pypi_package 'alpha cli' is not a PyPI project name"],
            ),
            (
                "pypi_package = \"-alpha\"",
                &["update.pypi_package '-alpha' is not a PyPI project name"],
            ),
            (
                "pypi_package = \"alpha\"\nlatest_argv = [\"alpha\", \"check\"]\nlatest_json_pointer = \"/latestVersion\"",
                &["update.pypi_package", "update.latest_argv"],
            ),
        ];
        for (update, keys) in cases {
            let temp = tempfile::TempDir::new().unwrap();
            write_runtime(temp.path(), "alpha", &with_update(update));
            let error = discover_and_validate(temp.path()).unwrap_err();
            let line = error
                .lines()
                .find(|line| keys.iter().all(|key| line.contains(key)));
            assert!(line.is_some(), "{update}: {error}");
            assert!(
                line.unwrap()
                    .contains(&format!("alpha{}runtime.toml", std::path::MAIN_SEPARATOR)),
                "{update}: {error}"
            );
        }
    }

    #[test]
    fn a_status_since_version_is_generated_only_when_declared() {
        let temp = tempfile::TempDir::new().unwrap();
        let declared = descriptor("alpha", "com.example.alpha", "alpha").replace(
            "visibility_config_key = \"alpha_button_visible\"",
            "visibility_config_key = \"alpha_button_visible\"\nstatus_since = \"2.1.295\"",
        );
        let silent =
            descriptor("beta", "com.example.beta", "beta").replace("order = 0", "order = 1");
        write_runtime(temp.path(), "alpha", &declared);
        write_runtime(temp.path(), "beta", &silent);
        let descriptors = discover_and_validate(temp.path()).unwrap();
        let generated = generate_catalog(&descriptors).unwrap();
        assert!(
            generated.contains(
                "visibility_config_key: \"alpha_button_visible\", status_since: RuntimeStatusSince::Everywhere(\"2.1.295\")"
            ),
            "{generated}"
        );
        assert!(
            generated
                .contains("visibility_config_key: \"beta_button_visible\", status_since: RuntimeStatusSince::Unknown"),
            "{generated}"
        );
    }

    #[test]
    fn a_badge_icon_pair_is_generated_only_when_declared() {
        let temp = tempfile::TempDir::new().unwrap();
        let declared = descriptor("alpha", "com.example.alpha", "alpha").replace(
            "icon_multicolor = false",
            "icon_multicolor = false\nbadge_icon_light = \"icons/alpha.svg\"\nbadge_icon_dark = \"icons/alpha-dark.svg\"",
        );
        let silent =
            descriptor("beta", "com.example.beta", "beta").replace("order = 0", "order = 1");
        write_runtime(temp.path(), "alpha", &declared);
        write_runtime(temp.path(), "beta", &silent);
        let descriptors = discover_and_validate(temp.path()).unwrap();
        let generated = generate_catalog(&descriptors).unwrap();
        assert!(
            generated.contains(
                "badge_icon: Some(RuntimeBadgeIcon { light: \"icons/alpha.svg\", dark: \"icons/alpha-dark.svg\" }), visibility_config_key: \"alpha_button_visible\""
            ),
            "{generated}"
        );
        assert!(
            generated.contains("badge_icon: None, visibility_config_key: \"beta_button_visible\""),
            "{generated}"
        );
    }

    #[test]
    fn a_badge_icon_without_its_pair_or_outside_the_assets_fails_naming_the_field() {
        for (lines, field) in [
            ("badge_icon_light = \"icons/alpha.svg\"", "badge_icon_dark"),
            (
                "badge_icon_dark = \"icons/alpha-dark.svg\"",
                "badge_icon_dark",
            ),
            (
                "badge_icon_light = \"alpha.svg\"\nbadge_icon_dark = \"icons/alpha-dark.svg\"",
                "badge_icon_light",
            ),
            (
                "badge_icon_light = \"icons/alpha.svg\"\nbadge_icon_dark = \"icons/alpha-dark.png\"",
                "badge_icon_dark",
            ),
            (
                "badge_icon_light = \"icons/../alpha.svg\"\nbadge_icon_dark = \"icons/alpha-dark.svg\"",
                "badge_icon_light",
            ),
        ] {
            let temp = tempfile::TempDir::new().unwrap();
            let text = descriptor("alpha", "com.example.alpha", "alpha").replace(
                "icon_multicolor = false",
                &format!("icon_multicolor = false\n{lines}"),
            );
            write_runtime(temp.path(), "alpha", &text);
            let error = discover_and_validate(temp.path()).unwrap_err();
            assert!(error.contains("runtime.toml"), "{lines}: {error}");
            assert!(
                error.contains(&format!("display.{field}")),
                "{lines}: {error}"
            );
        }
    }

    #[test]
    fn a_status_since_that_is_not_a_release_version_fails_naming_the_descriptor() {
        for invalid in ["2.1", "v2.1.295", "2.1.295-beta", "2..1", "latest"] {
            let temp = tempfile::TempDir::new().unwrap();
            let text = descriptor("alpha", "com.example.alpha", "alpha").replace(
                "visibility_config_key = \"alpha_button_visible\"",
                &format!(
                    "visibility_config_key = \"alpha_button_visible\"\nstatus_since = \"{invalid}\""
                ),
            );
            write_runtime(temp.path(), "alpha", &text);
            let error = discover_and_validate(temp.path()).unwrap_err();
            assert!(error.contains("alpha"), "{invalid}: {error}");
            assert!(error.contains("runtime.toml"), "{invalid}: {error}");
            assert!(error.contains("display.status_since"), "{invalid}: {error}");
        }
    }

    fn with_status_since(platforms: &str, value: &str) -> String {
        descriptor("alpha", "com.example.alpha", "alpha")
            .replace(
                "platforms = [\"linux\"]",
                &format!("platforms = {platforms}"),
            )
            .replace(
                "visibility_config_key = \"alpha_button_visible\"",
                &format!(
                    "visibility_config_key = \"alpha_button_visible\"\nstatus_since = {value}"
                ),
            )
    }

    #[test]
    fn a_status_since_table_generates_one_version_per_listed_platform() {
        let temp = tempfile::TempDir::new().unwrap();
        write_runtime(
            temp.path(),
            "alpha",
            &with_status_since(
                "[\"linux\", \"macos\", \"windows\"]",
                "{ linux = \"3.0.0\", macos = \"3.0.0\" }",
            ),
        );
        let descriptors = discover_and_validate(temp.path()).unwrap();
        let generated = generate_catalog(&descriptors).unwrap();
        assert!(
            generated.contains(
                "status_since: RuntimeStatusSince::PerPlatform { linux: Some(\"3.0.0\"), macos: Some(\"3.0.0\"), windows: None }"
            ),
            "{generated}"
        );
    }

    #[test]
    fn a_status_since_table_naming_an_unlisted_platform_fails_naming_the_runtime_and_the_key() {
        let temp = tempfile::TempDir::new().unwrap();
        write_runtime(
            temp.path(),
            "alpha",
            &with_status_since("[\"linux\"]", "{ linux = \"3.0.0\", windows = \"3.0.0\" }"),
        );
        let error = discover_and_validate(temp.path()).unwrap_err();
        assert!(error.contains("alpha"), "{error}");
        assert!(error.contains("runtime.toml"), "{error}");
        assert!(error.contains("display.status_since.windows"), "{error}");
        assert!(!error.contains("display.status_since.linux"), "{error}");
    }

    #[test]
    fn a_status_since_table_value_that_is_not_a_release_version_fails_naming_the_runtime_and_the_key(
    ) {
        for invalid in ["3.0", "v3.0.0", "3.0.0-rc1", "latest"] {
            let temp = tempfile::TempDir::new().unwrap();
            write_runtime(
                temp.path(),
                "alpha",
                &with_status_since(
                    "[\"linux\", \"macos\"]",
                    &format!("{{ linux = \"3.0.0\", macos = \"{invalid}\" }}"),
                ),
            );
            let error = discover_and_validate(temp.path()).unwrap_err();
            assert!(error.contains("alpha"), "{invalid}: {error}");
            assert!(error.contains("runtime.toml"), "{invalid}: {error}");
            assert!(
                error.contains("display.status_since.macos"),
                "{invalid}: {error}"
            );
        }
    }

    const TRUST_RESUME: &str = "session_argv = [\"alpha\", \"--session\", \"{session_id}\"]\nsession_id_pattern = \".*\"\n\n[[resume.trust]]\ncommand = [\"alpha\", \"--session\", { match = \"uuid\" }]\nflags = { \"--model\" = { action = \"keep\", values = 1 }, \"--print\" = false }\n\n[[resume.trust]]\ncommand = [\"alpha\"]\n";

    #[test]
    fn trust_rules_are_generated_as_json_named_after_the_slug() {
        let temp = tempfile::TempDir::new().unwrap();
        write_runtime(temp.path(), "alpha", &with_resume(TRUST_RESUME));
        let descriptors = discover_and_validate(temp.path()).unwrap();
        let generated = generate_catalog(&descriptors).unwrap();
        assert!(
            generated.contains("RuntimeTrustRule { runtime_id: \"com.example.alpha\", name: \"alpha\", platforms: &[RuntimePlatform::Linux], detect: false, spec: \"{\\\"command\\\":[\\\"alpha\\\",\\\"--session\\\",{\\\"match\\\":\\\"uuid\\\"}],\\\"flags\\\":{\\\"--model\\\":{\\\"action\\\":\\\"keep\\\",\\\"values\\\":1},\\\"--print\\\":false}}\" }"),
            "{generated}"
        );
        assert!(
            generated.contains("RuntimeTrustRule { runtime_id: \"com.example.alpha\", name: \"alpha.2\", platforms: &[RuntimePlatform::Linux], detect: false, spec: \"{\\\"command\\\":[\\\"alpha\\\"]}\" }"),
            "{generated}"
        );
    }

    #[test]
    fn a_trust_rule_whose_program_is_no_command_alias_fails_naming_the_rule() {
        for program in ["\"beta\"", "[\"alpha\", \"beta\"]"] {
            let error = resume_error(
                &TRUST_RESUME.replace("command = [\"alpha\"]", &format!("command = [{program}]")),
            );
            assert!(error.contains("alpha"), "{error}");
            assert!(error.contains("runtime.toml"), "{error}");
            assert!(
                error.contains(
                    "resume.trust[1].command program 'beta' is not one of the runtime's detection.command_aliases"
                ),
                "{program}: {error}"
            );
        }
    }

    #[test]
    fn a_trust_rule_without_a_program_or_with_detect_fails_naming_the_rule() {
        let error = resume_error(&TRUST_RESUME.replace("command = [\"alpha\"]", "command = []"));
        assert!(
            error.contains("resume.trust[1].command must start with the program's name"),
            "{error}"
        );
        let error = resume_error(&TRUST_RESUME.replace(
            "command = [\"alpha\"]",
            "command = [\"alpha\"]\ndetect = true",
        ));
        assert!(
            error.contains("resume.trust[1] is a trust rule and must not declare detect or run"),
            "{error}"
        );
    }

    const DETECT_RESUME: &str = "session_argv = [\"alpha\", \"--session\", \"{session_id}\"]\nsession_id_pattern = \".*\"\n\n[resume.detect]\ncommand = [\"alpha\"]\nrun = [\"alpha\", \"--continue\"]\nflags = { \"--model\" = { values = 1 } }\n";

    #[test]
    fn a_detect_rule_is_generated_as_json_named_after_the_slug_with_detect_set() {
        let temp = tempfile::TempDir::new().unwrap();
        write_runtime(temp.path(), "alpha", &with_resume(DETECT_RESUME));
        let descriptors = discover_and_validate(temp.path()).unwrap();
        let generated = generate_catalog(&descriptors).unwrap();
        assert!(
            generated.contains("RuntimeTrustRule { runtime_id: \"com.example.alpha\", name: \"alpha.detect\", platforms: &[RuntimePlatform::Linux], detect: true, spec: \"{\\\"command\\\":[\\\"alpha\\\"],\\\"detect\\\":true,\\\"flags\\\":{\\\"--model\\\":{\\\"values\\\":1}},\\\"run\\\":[\\\"alpha\\\",\\\"--continue\\\"]}\" }"),
            "{generated}"
        );
    }

    #[test]
    fn a_detect_rule_without_run_or_naming_another_program_fails_naming_the_field() {
        let error = resume_error(&DETECT_RESUME.replace("run = [\"alpha\", \"--continue\"]\n", ""));
        assert!(
            error.contains("resume.detect.run must start with the program's name"),
            "{error}"
        );
        let error = resume_error(&DETECT_RESUME.replace("run = [\"alpha\"", "run = [\"beta\""));
        assert!(
            error.contains("resume.detect.run program 'beta' is not one of the runtime's detection.command_aliases"),
            "{error}"
        );
        let error = resume_error(&DETECT_RESUME.replace(
            "command = [\"alpha\"]",
            "command = [\"alpha\"]\ndetect = false",
        ));
        assert!(
            error.contains(
                "resume.detect is a detect rule by its table and must not declare detect"
            ),
            "{error}"
        );
    }

    #[test]
    fn a_descriptor_with_native_argv_is_rejected_naming_resume_trust() {
        let error = resume_error(&TRUST_RESUME.replace(
            "session_id_pattern = \".*\"\n",
            "session_id_pattern = \".*\"\nnative_argv = [[\"alpha\", \"--session\", \"{session_id}\"]]\n",
        ));
        assert!(error.contains("alpha"), "{error}");
        assert!(error.contains("runtime.toml"), "{error}");
        assert!(
            error.contains("resume.native_argv is retired: declare each command Paneflow may resume as a [[resume.trust]] rule"),
            "{error}"
        );
    }

    const HOOK_RESUME: &str = "\n[resume]\nsession_argv = [\"alpha\", \"--conversation\", \"{session_id}\"]\nsession_id_pattern = \".*\"\n\n[[resume.trust]]\ncommand = [\"alpha\", \"--conversation\", { match = \"uuid\" }]\n";
    const HOOK_TABLE: &str = "\n[program_resume_hook]\nconfig = \"antigravity\"\nevents = [\"SessionStart\", \"PreInvocation\"]\nsession_id_field = \"conversationId\"\n";

    fn hook_descriptor(mode: Option<&str>, resume: &str, table: &str) -> String {
        let integration = match mode {
            Some(mode) => format!("hook_adapter = \"none\"\nprogram_resume = \"{mode}\""),
            None => "hook_adapter = \"none\"".to_string(),
        };
        let text = descriptor("alpha", "com.example.alpha", "alpha")
            .replace("hook_adapter = \"none\"", &integration);
        let (head, presets) = text.split_once("[[suggested_presets]]").unwrap();
        format!("{head}{resume}{table}\n[[suggested_presets]]{presets}")
    }

    fn hook_error(text: &str) -> String {
        let temp = tempfile::TempDir::new().unwrap();
        write_runtime(temp.path(), "alpha", text);
        discover_and_validate(temp.path()).unwrap_err()
    }

    fn descriptor_path() -> String {
        std::path::Path::new("alpha")
            .join("runtime.toml")
            .display()
            .to_string()
    }

    #[test]
    fn a_hook_mode_descriptor_compiles_and_exposes_its_hook_table() {
        let temp = tempfile::TempDir::new().unwrap();
        write_runtime(
            temp.path(),
            "alpha",
            &hook_descriptor(Some("hook"), HOOK_RESUME, HOOK_TABLE),
        );
        let descriptors = discover_and_validate(temp.path()).unwrap();
        let generated = generate_catalog(&descriptors).unwrap();
        assert!(
            generated.contains("program_resume: Some(RuntimeProgramResume::Hook)"),
            "{generated}"
        );
        assert!(
            generated.contains("program_resume_hook: Some(RuntimeProgramResumeHook { config: RuntimeProgramResumeHookConfig::Antigravity, events: &[\"SessionStart\", \"PreInvocation\"], session_id_field: \"conversationId\", ignored_cwds: &[] })"),
            "{generated}"
        );
        assert!(
            generated.contains("pub fn keeps_program_resume_token(alias: &str) -> bool {\nmatches!(alias, \"alpha\")"),
            "{generated}"
        );
    }

    #[test]
    fn a_hook_mode_without_its_table_fails_naming_the_descriptor_and_the_table() {
        let error = hook_error(&hook_descriptor(Some("hook"), HOOK_RESUME, ""));
        assert!(error.contains(&descriptor_path()), "{error}");
        assert!(
            error.contains(
                "integration.program_resume = \"hook\" requires a [program_resume_hook] table"
            ),
            "{error}"
        );
    }

    #[test]
    fn an_unknown_hook_config_fails_naming_the_field_and_the_accepted_values() {
        let table = HOOK_TABLE.replace("\"antigravity\"", "\"unknown\"");
        let error = hook_error(&hook_descriptor(Some("hook"), HOOK_RESUME, &table));
        assert!(error.contains(&descriptor_path()), "{error}");
        assert!(
            error.contains("program_resume_hook.config 'unknown'"),
            "{error}"
        );
        assert!(
            error.contains("accepted configurations: antigravity, claude, codex"),
            "{error}"
        );
    }

    #[test]
    fn a_hook_config_of_another_hook_adapter_fails_naming_the_descriptor() {
        for config in ["claude", "codex"] {
            let table = HOOK_TABLE.replace("\"antigravity\"", &format!("\"{config}\""));
            let error = hook_error(&hook_descriptor(Some("hook"), HOOK_RESUME, &table));
            assert!(error.contains(&descriptor_path()), "{error}");
            assert!(
                error.contains(&format!(
                    "program_resume_hook.config '{config}' belongs to another integration.hook_adapter"
                )),
                "{error}"
            );
        }
    }

    #[test]
    fn a_claude_hook_config_compiles_beside_the_claude_hook_adapter() {
        let temp = tempfile::TempDir::new().unwrap();
        let table = HOOK_TABLE
            .replace("\"antigravity\"", "\"claude\"")
            .replace(
                "[\"SessionStart\", \"PreInvocation\"]",
                "[\"SessionStart\"]",
            )
            .replace("\"conversationId\"", "\"session_id\"");
        let text = hook_descriptor(Some("hook"), HOOK_RESUME, &table)
            .replace("hook_adapter = \"none\"", "hook_adapter = \"claude\"");
        write_runtime(temp.path(), "alpha", &text);
        let descriptors = discover_and_validate(temp.path()).unwrap();
        let generated = generate_catalog(&descriptors).unwrap();
        assert!(
            generated.contains("program_resume_hook: Some(RuntimeProgramResumeHook { config: RuntimeProgramResumeHookConfig::Claude, events: &[\"SessionStart\"], session_id_field: \"session_id\", ignored_cwds: &[] })"),
            "{generated}"
        );
    }

    #[test]
    fn ignored_hook_cwds_compile_when_anchored_and_are_rejected_otherwise() {
        let temp = tempfile::TempDir::new().unwrap();
        let table = format!(
            "{HOOK_TABLE}ignored_cwds = [\"$CODEX_HOME/memories\", \"~/.codex/memories\"]\n"
        );
        write_runtime(
            temp.path(),
            "alpha",
            &hook_descriptor(Some("hook"), HOOK_RESUME, &table),
        );
        let generated = generate_catalog(&discover_and_validate(temp.path()).unwrap()).unwrap();
        assert!(
            generated
                .contains("ignored_cwds: &[\"$CODEX_HOME/memories\", \"~/.codex/memories\"] })"),
            "{generated}"
        );
        for entry in [
            "memories",
            "/home/u/.codex/memories",
            "~/",
            "~/../memories",
            "$codex_home/memories",
            "$CODEX_HOME",
            "$1CODEX/memories",
            "~/.codex//memories",
        ] {
            let table = format!("{HOOK_TABLE}ignored_cwds = [{entry:?}]\n");
            let error = hook_error(&hook_descriptor(Some("hook"), HOOK_RESUME, &table));
            assert!(
                error.contains(&format!(
                    "program_resume_hook.ignored_cwds entry '{entry}' must start with '~/' or '$NAME/'"
                )),
                "{entry}: {error}"
            );
        }
    }

    #[test]
    fn a_descriptor_with_failure_markers_is_rejected_naming_the_key() {
        let error = resume_error(&TRUST_RESUME.replace(
            "session_id_pattern = \".*\"\n",
            "session_id_pattern = \".*\"\nfailure_markers = [\"No session\"]\n",
        ));
        assert!(error.contains("runtime.toml"), "{error}");
        assert!(
            error.contains("resume.failure_markers is retired: Paneflow never reads the screen to judge a resume"),
            "{error}"
        );
    }

    #[test]
    fn a_hook_table_without_the_hook_mode_fails_naming_the_descriptor() {
        for mode in [None, Some("native")] {
            let error = hook_error(&hook_descriptor(mode, HOOK_RESUME, HOOK_TABLE));
            assert!(error.contains(&descriptor_path()), "{error}");
            assert!(
                error.contains(
                    "[program_resume_hook] requires integration.program_resume = \"hook\""
                ),
                "{mode:?}: {error}"
            );
        }
    }

    #[test]
    fn a_hook_mode_whose_session_argv_is_not_its_first_trust_rule_fails_naming_the_descriptor() {
        let untrusted = HOOK_RESUME.replace(
            "command = [\"alpha\", \"--conversation\", { match = \"uuid\" }]",
            "command = [\"alpha\", \"--resume\", { match = \"uuid\" }]",
        );
        let without_resume = hook_descriptor(Some("hook"), "", HOOK_TABLE);
        for text in [
            hook_descriptor(Some("hook"), &untrusted, HOOK_TABLE),
            without_resume,
        ] {
            let error = hook_error(&text);
            assert!(error.contains(&descriptor_path()), "{error}");
            assert!(
                error.contains(
                    "requires the first [[resume.trust]] rule's command to be resume.session_argv"
                ),
                "{error}"
            );
        }
    }

    #[test]
    fn only_a_native_or_hook_program_resume_value_compiles_and_it_is_generated_per_alias() {
        let temp = tempfile::TempDir::new().unwrap();
        let text = descriptor("alpha", "com.example.alpha", "alpha").replace(
            "hook_adapter = \"none\"",
            "hook_adapter = \"none\"\nprogram_resume = \"always\"",
        );
        write_runtime(temp.path(), "alpha", &text);
        let error = discover_and_validate(temp.path()).unwrap_err();
        assert!(
            error.contains(
                &std::path::Path::new("alpha")
                    .join("runtime.toml")
                    .display()
                    .to_string()
            ),
            "{error}"
        );
        assert!(
            error.contains("integration.program_resume 'always' is not a reporting mode"),
            "{error}"
        );
        assert!(error.contains("accepted modes: native, hook"), "{error}");

        let native = descriptor("alpha", "com.example.alpha", "alpha").replace(
            "hook_adapter = \"none\"",
            "hook_adapter = \"none\"\nprogram_resume = \"native\"",
        );
        let silent = descriptor("beta", "com.example.beta", "beta");
        let located = |slug: &str, text: &str| LocatedDescriptor {
            path: PathBuf::from(format!("{slug}/runtime.toml")),
            descriptor: toml::from_str(text).unwrap(),
        };
        let generated =
            generate_catalog(&[located("alpha", &native), located("beta", &silent)]).unwrap();
        assert!(
            generated.contains("pub fn keeps_program_resume_token(alias: &str) -> bool {\nmatches!(alias, \"alpha\")"),
            "{generated}"
        );
        assert!(
            generated.contains("program_resume: Some(RuntimeProgramResume::Native)"),
            "{generated}"
        );
        assert!(generated.contains("program_resume: None"), "{generated}");
        let none = generate_catalog(&[located("beta", &silent)]).unwrap();
        assert!(none.contains("let _ = alias;\nfalse"), "{none}");
    }

    #[test]
    fn a_resume_program_outside_the_command_aliases_is_refused() {
        let error = resume_error(
            "session_argv = [\"sh\", \"-c\", \"{session_id}\"]\nsession_id_pattern = \".*\"\n",
        );
        assert!(
            error.contains("resume.session_argv program 'sh'"),
            "{error}"
        );
        assert!(error.contains("detection.command_aliases"), "{error}");
    }

    #[test]
    fn a_session_id_in_program_position_is_refused() {
        let error = resume_error(
            "session_argv = [\"alpha\", \"{session_id}\"]\nfork_argv = [\"{session_id}\", \"alpha\"]\nsession_id_pattern = \".*\"\n",
        );
        assert!(
            error.contains("resume.fork_argv must not put {session_id} in program position"),
            "{error}"
        );
    }

    #[test]
    fn an_invalid_session_id_pattern_is_refused() {
        let error = resume_error(
            "session_argv = [\"alpha\", \"{session_id}\"]\nsession_id_pattern = \"(unclosed\"\n",
        );
        assert!(
            error.contains("resume.session_id_pattern is not a valid regex"),
            "{error}"
        );
    }

    #[test]
    fn a_template_without_exactly_one_session_id_or_with_shell_syntax_is_refused() {
        let error = resume_error(
            "session_argv = [\"alpha\", \"--resume\"]\ncontinue_argv = [\"alpha\", \"{session_id}\", \"$(id)\"]\nsession_id_pattern = \".*\"\n",
        );
        assert!(
            error.contains("resume.session_argv must contain {session_id} exactly once"),
            "{error}"
        );
        assert!(
            error.contains("resume.continue_argv must not contain {session_id}"),
            "{error}"
        );
        assert!(error.contains("argument '$(id)'"), "{error}");
    }

    #[test]
    fn an_unknown_session_reader_fails_listing_the_accepted_readers() {
        let temp = tempfile::TempDir::new().unwrap();
        let text = descriptor("alpha", "com.example.alpha", "alpha").replace(
            "[[suggested_presets]]",
            "[sessions]\nreader = \"inconnu\"\n\n[[suggested_presets]]",
        );
        write_runtime(temp.path(), "alpha", &text);
        let error = discover_and_validate(temp.path()).unwrap_err();
        assert!(error.contains("runtime.toml"), "{error}");
        assert!(error.contains("sessions.reader 'inconnu'"), "{error}");
        assert!(
            error.contains(
                "accepted readers: claude, codex, opencode, pi, gemini, grok, vibe, goose, fx"
            ),
            "{error}"
        );
    }

    #[test]
    fn a_visibility_key_outside_the_button_visible_convention_or_duplicated_is_refused() {
        let temp = tempfile::TempDir::new().unwrap();
        let text = descriptor("alpha", "com.example.alpha", "alpha")
            .replace("alpha_button_visible", "AlphaVisible");
        write_runtime(temp.path(), "alpha", &text);
        let error = discover_and_validate(temp.path()).unwrap_err();
        assert!(
            error.contains("display.visibility_config_key 'AlphaVisible'"),
            "{error}"
        );

        let temp = tempfile::TempDir::new().unwrap();
        write_runtime(
            temp.path(),
            "alpha",
            &descriptor("alpha", "com.example.alpha", "alpha"),
        );
        write_runtime(
            temp.path(),
            "beta",
            &descriptor("beta", "com.example.beta", "beta")
                .replace("order = 0", "order = 1")
                .replace("beta_button_visible", "alpha_button_visible"),
        );
        let error = discover_and_validate(temp.path()).unwrap_err();
        assert!(
            error.contains("display.visibility_config_key 'alpha_button_visible' first declared"),
            "{error}"
        );
    }

    #[test]
    fn a_descriptor_that_declares_a_title_prefix_is_refused_naming_the_key() {
        let temp = tempfile::TempDir::new().unwrap();
        let titled = descriptor("alpha", "com.example.alpha", "fx").replace(
            "script_path_signatures = []",
            "script_path_signatures = []\ntitle_prefix = \"fx v\"\nstatus_app = \"fx\"",
        );
        write_runtime(temp.path(), "alpha", &titled);

        let error = discover_and_validate(temp.path()).unwrap_err();

        assert!(error.contains("alpha"), "{error}");
        assert!(error.contains("title_prefix"), "{error}");
    }

    #[test]
    fn a_contested_alias_is_confirmed_by_its_declared_status_app_and_the_app_is_validated() {
        let temp = tempfile::TempDir::new().unwrap();
        let declared = descriptor("alpha", "com.example.alpha", "fx").replace(
            "script_path_signatures = []",
            "script_path_signatures = []\nstatus_app = \"fx\"",
        );
        write_runtime(temp.path(), "alpha", &declared);
        let descriptors = discover_and_validate(temp.path()).unwrap();
        let generated = generate_catalog(&descriptors).unwrap();
        assert!(
            generated.contains("status_app: Some(\"fx\")"),
            "{generated}"
        );

        write_runtime(
            temp.path(),
            "alpha",
            &descriptor("alpha", "com.example.alpha", "fx"),
        );
        let error = discover_and_validate(temp.path()).unwrap_err();
        assert!(error.contains("alpha"), "{error}");
        assert!(error.contains("requires detection.status_app"), "{error}");

        for invalid in ["", "f x", "fx/cli", "fx;", "é"] {
            write_runtime(
                temp.path(),
                "alpha",
                &declared.replace(
                    "status_app = \"fx\"",
                    &format!("status_app = \"{invalid}\""),
                ),
            );
            let error = discover_and_validate(temp.path()).unwrap_err();
            assert!(error.contains("alpha"), "{invalid}: {error}");
            assert!(
                error.contains("detection.status_app must be"),
                "{invalid}: {error}"
            );
        }
    }

    #[test]
    fn goose_is_a_contested_alias_and_a_goose_descriptor_without_its_status_app_is_refused() {
        assert!(CONTESTED_ALIASES.contains(&"goose"));
        assert!(CONTESTED_ALIASES.contains(&"fx"));
        let temp = tempfile::TempDir::new().unwrap();
        write_runtime(
            temp.path(),
            "goose",
            &descriptor("goose", "org.aaif.goose", "goose"),
        );
        let error = discover_and_validate(temp.path()).unwrap_err();
        assert!(error.contains("alias 'goose'"), "{error}");
        assert!(error.contains("requires detection.status_app"), "{error}");
    }

    fn fixture_catalog_with_an_added_runtime() -> tempfile::TempDir {
        let catalog = tempfile::TempDir::new().unwrap();
        let runtimes = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtimes");
        for entry in fs::read_dir(&runtimes).unwrap() {
            let source = entry.unwrap().path().join("runtime.toml");
            if source.is_file() {
                let slug = source.parent().unwrap().file_name().unwrap();
                fs::create_dir_all(catalog.path().join(slug)).unwrap();
                fs::copy(&source, catalog.path().join(slug).join("runtime.toml")).unwrap();
            }
        }
        write_runtime(
            catalog.path(),
            "alpha",
            &descriptor("alpha", "dev.example.alpha", "alpha-cli")
                .replace("order = 0", "order = 99")
                .replace(
                    "platforms = [\"linux\"]",
                    "platforms = [\"linux\", \"macos\", \"windows\"]",
                ),
        );
        catalog
    }

    #[test]
    fn a_runtime_added_without_rust_edits_compiles_into_the_launcher_and_visibility_table() {
        let catalog = fixture_catalog_with_an_added_runtime();
        let descriptors = discover_and_validate(catalog.path()).unwrap();
        let generated = generate_catalog(&descriptors).unwrap();
        let build = tempfile::TempDir::new().unwrap();
        fs::write(build.path().join("runtime_catalog.rs"), generated).unwrap();
        let catalog_module = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("runtime_catalog.rs");
        let program = format!(
            r#"#![allow(dead_code)]
#[macro_use]
#[path = {catalog_module:?}]
mod runtime_catalog;
use runtime_catalog::*;
struct Agent(&'static str);
runtime_identity_constants!(Agent);
fn main() {{
    let explicit = launcher_runtimes(|key| (key == "alpha_button_visible").then_some(true), |_| false);
    assert_eq!(explicit.iter().map(|runtime| runtime.slug).collect::<Vec<_>>(), vec!["alpha"]);
    let installed = launcher_runtimes(|_| None, |runtime| runtime.slug == "alpha" || runtime.slug == "codex");
    assert_eq!(installed.iter().map(|runtime| runtime.slug).collect::<Vec<_>>(), vec!["codex", "alpha"]);
    let hidden = launcher_runtimes(|key| (key == "alpha_button_visible").then_some(false), |_| true);
    assert!(hidden.iter().all(|runtime| runtime.slug != "alpha"));
    assert!(launcher_runtimes(|_| Some(true), |_| true).iter().all(|runtime| runtime.supports_current_platform()));
    assert!(visibility_config_keys().any(|key| key == "alpha_button_visible"));
    assert_eq!(Agent::Alpha.0, "dev.example.alpha");
    assert_eq!(Agent::ClaudeCode.0, "com.anthropic.claude-code");
    assert_eq!(RUNTIME_COUNT, RUNTIMES.len());
    assert!(runtime_by_id("dev.example.alpha").is_some_and(|runtime| runtime.sessions.is_none()));
}}
"#
        );
        let source = build.path().join("main.rs");
        fs::write(&source, program).unwrap();
        let binary = build
            .path()
            .join(format!("catalog_probe{}", std::env::consts::EXE_SUFFIX));
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let compiled = std::process::Command::new(rustc)
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .env("OUT_DIR", build.path())
            .args(["--edition", "2021", "--crate-name", "catalog_probe", "-o"])
            .arg(&binary)
            .arg(&source)
            .output()
            .unwrap();
        assert!(
            compiled.status.success(),
            "{}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        let run = std::process::Command::new(&binary).output().unwrap();
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
    }

    const EXEC_RESUME: &str =
        "session_argv = [\"alpha\", \"--resume\", \"{session_id}\"]\nsession_id_pattern = \".*\"\n";

    fn exec_into_descriptor(native: bool, exec_into: &str) -> String {
        let text = with_resume(&format!("{EXEC_RESUME}exec_into = {exec_into}\n"));
        if native {
            text.replace(
                "hook_adapter = \"none\"",
                "hook_adapter = \"none\"\nprogram_resume = \"native\"",
            )
        } else {
            text
        }
    }

    #[test]
    fn a_declared_exec_handoff_is_exposed_by_the_generated_catalog() {
        let temp = tempfile::TempDir::new().unwrap();
        write_runtime(
            temp.path(),
            "alpha",
            &exec_into_descriptor(true, "[\"x-rs\"]"),
        );
        let descriptors = discover_and_validate(temp.path()).unwrap();
        let generated = generate_catalog(&descriptors).unwrap();
        assert!(generated.contains("exec_into: &[\"x-rs\"]"), "{generated}");
        let temp = tempfile::TempDir::new().unwrap();
        write_runtime(temp.path(), "alpha", &with_resume(EXEC_RESUME));
        let descriptors = discover_and_validate(temp.path()).unwrap();
        let generated = generate_catalog(&descriptors).unwrap();
        assert!(generated.contains("exec_into: &[]"), "{generated}");
    }

    #[test]
    fn an_exec_handoff_without_program_resume_fails_naming_the_runtime_and_the_key() {
        let temp = tempfile::TempDir::new().unwrap();
        write_runtime(
            temp.path(),
            "alpha",
            &exec_into_descriptor(false, "[\"x-rs\"]"),
        );
        let error = discover_and_validate(temp.path()).unwrap_err();
        assert!(error.contains("runtime 'alpha'"), "{error}");
        assert!(error.contains("resume.exec_into"), "{error}");
        assert!(error.contains("integration.program_resume"), "{error}");
    }

    #[test]
    fn an_empty_or_pathlike_exec_handoff_name_fails_naming_the_runtime_and_the_key() {
        for names in ["[\"\"]", "[\"lib/x-rs\"]", "[\"lib\\\\x-rs\"]"] {
            let temp = tempfile::TempDir::new().unwrap();
            write_runtime(temp.path(), "alpha", &exec_into_descriptor(true, names));
            let error = discover_and_validate(temp.path()).unwrap_err();
            assert!(error.contains("runtime 'alpha'"), "{names}: {error}");
            assert!(error.contains("resume.exec_into entry"), "{names}: {error}");
        }
    }
}
