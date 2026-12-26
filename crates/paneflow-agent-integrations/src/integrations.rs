use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use paneflow_agent_config::claude_hooks::{
    cmd_command_word, sh_command_word, CLAUDE_HOOK_EVENTS as CLAUDE_EVENTS,
    CLAUDE_RETIRED_HOOK_EVENTS as CLAUDE_RETIRED_EVENTS, MANAGED_MARKER,
};
use paneflow_agent_config::usage::status_line::{
    reconcile_status_line, remove_managed_status_line, status_line_command,
};
use paneflow_agent_config::{
    runtime_by_command_alias, runtime_by_slug, Runtime, RuntimeHookAdapter, RuntimeProgramResume,
    RuntimeProgramResumeHook, RuntimeProgramResumeHookConfig, RuntimeSkillsDir, RUNTIMES,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::legacy_grok_hooks;
use crate::legacy_mcp::{self, LegacyMcpFile, PurgeReport};
use crate::{io, merge};

mod project;

const CODEX_EVENTS: &[&str] = &[
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PermissionRequest",
    "Stop",
    "Interrupt",
    "SubagentStart",
    "SubagentStop",
    "SessionEnd",
];
const CODEX_RETIRED_EVENTS: &[&str] = &["PostToolUse"];
const UNMARKED_HOOKS_ADOPTION: &str = "Paneflow hook entries without an integration marker";
const LAUNCH_TIME_HOOKS_ADOPTION: &str = "pre-0.17 launch-time hook install";
const LAUNCH_TIME_HOOKS_EVIDENCE: &str = "agent-config-leases";
const SHARED_DIRECTORY_ADOPTION: &str = "a config directory shared with another space";
pub(crate) const FORCE_FLAG: &str = "--force";
const CONDUCTOR_SKILL: &str = "paneflow-conductor";
const CONDUCTOR_SKILL_SOURCE: &str = include_str!("../../../skills/paneflow-conductor/SKILL.md");
const HOOK_HELPER: &str = "paneflow-ai-hook";
const RESUME_HELPER: &str = "paneflow-resume";
const PROGRAM_RESUME_HOOK_ENTRY: &str = "paneflow";
const PROGRAM_RESUME_ARG: &str = "program-resume";

#[derive(Clone, Copy, Debug)]
enum Installer {
    Claude,
    Codex,
    ProgramResumeHook(RuntimeProgramResumeHook),
    SkillOnly,
}

fn installer(runtime: &Runtime) -> Option<Installer> {
    match runtime.integration.hook_adapter {
        RuntimeHookAdapter::Claude => Some(Installer::Claude),
        RuntimeHookAdapter::Codex => Some(Installer::Codex),
        RuntimeHookAdapter::None => runtime
            .program_resume_hook
            .filter(|_| runtime.integration.program_resume == Some(RuntimeProgramResume::Hook))
            .map(Installer::ProgramResumeHook)
            .or_else(|| runtime.integration.skills_dir.map(|_| Installer::SkillOnly)),
    }
}

#[must_use]
pub fn is_skill_only(runtime: &Runtime) -> bool {
    matches!(installer(runtime), Some(Installer::SkillOnly))
}

#[must_use]
pub fn needs_hook_helpers(slug: &str) -> bool {
    !integration_runtime(slug).is_ok_and(is_skill_only)
}
pub(crate) const EXE_SUFFIX: &str = if cfg!(windows) { ".exe" } else { "" };

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InstallMode {
    pub force: bool,
    pub debug_build: bool,
}

impl InstallMode {
    #[must_use]
    pub fn for_this_build(force: bool) -> Self {
        Self {
            force,
            debug_build: cfg!(debug_assertions),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntegrationState {
    Installed,
    NotInstalled,
    UnsupportedPlatform,
    DetectionOnly,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntegrationStatus {
    pub id: &'static str,
    pub slug: &'static str,
    pub label: &'static str,
    pub summary: &'static str,
    pub post_install_step: Option<&'static str>,
    pub state: IntegrationState,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct IntegrationBinaries {
    pub hook_binary: PathBuf,
}

impl IntegrationBinaries {
    pub fn resume_binary(&self) -> PathBuf {
        self.hook_binary
            .with_file_name(format!("{RESUME_HELPER}{EXE_SUFFIX}"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntegrationTarget {
    pub marker_dir: PathBuf,
    pub config_file: PathBuf,
    pub claude: Option<paneflow_agent_config::ClaudePaths>,
    pub codex_home: Option<PathBuf>,
}

impl IntegrationTarget {
    #[must_use]
    pub fn for_space(
        home: &Path,
        space: &str,
        claude: Option<paneflow_agent_config::ClaudePaths>,
        codex_home: Option<PathBuf>,
    ) -> Self {
        Self {
            marker_dir: home.join("integrations").join("spaces").join(space),
            config_file: paneflow_home::config_path_in(home),
            claude,
            codex_home,
        }
    }

    #[must_use]
    pub fn moves_any_directory(&self) -> bool {
        self.claude.is_some() || self.codex_home.is_some()
    }

    #[must_use]
    pub fn same_directories(&self, other: &Self) -> bool {
        self.claude == other.claude && self.codex_home == other.codex_home
    }

    fn covers(&self, runtime: &Runtime) -> bool {
        match runtime.integration.hook_adapter {
            RuntimeHookAdapter::Claude => self.claude.is_some(),
            RuntimeHookAdapter::Codex => self.codex_home.is_some(),
            _ => false,
        }
    }
}

#[derive(Clone, Debug)]
struct ConfigPaths {
    marker_home: PathBuf,
    marker_dir: PathBuf,
    launch_time_evidence: bool,
    claude_skills: PathBuf,
    agents_skills: Option<PathBuf>,
    claude_settings: PathBuf,
    claude_global: PathBuf,
    codex_hooks: PathBuf,
    codex_config: PathBuf,
    antigravity_hooks: Option<PathBuf>,
    plan_limits: bool,
    agent_prompts: bool,
    session_naming: Option<bool>,
}

impl ConfigPaths {
    fn current() -> Result<Self> {
        Self::resolve(
            paneflow_home::paneflow_home()
                .ok_or_else(|| anyhow!("cannot resolve PANEFLOW_HOME"))?,
        )
    }

    fn resolve(marker_home: PathBuf) -> Result<Self> {
        let claude = paneflow_agent_config::ClaudePaths::current()
            .ok_or_else(|| anyhow!("cannot resolve the Claude config directory"))?;
        let codex_home = paneflow_agent_config::codex_home()
            .ok_or_else(|| anyhow!("cannot resolve the Codex home"))?;
        let mut paths = Self::with_dirs(
            marker_home.join("integrations"),
            marker_home.clone(),
            claude,
            &codex_home,
        );
        let home = paneflow_agent_config::home_dir();
        paths.agents_skills = home
            .as_ref()
            .map(|home| home.join(".agents").join("skills"));
        paths.antigravity_hooks = home
            .as_ref()
            .map(|home| home.join(".gemini").join("config").join("hooks.json"));
        paths.plan_limits = plan_limits_enabled(&paneflow_home::config_path_in(&marker_home));
        paths.agent_prompts =
            agent_prompts_in_paneflow(&paneflow_home::config_path_in(&marker_home));
        Ok(paths)
    }

    fn for_target(target: &IntegrationTarget) -> Result<Self> {
        let claude = match &target.claude {
            Some(claude) => claude.clone(),
            None => paneflow_agent_config::ClaudePaths::current()
                .ok_or_else(|| anyhow!("cannot resolve the Claude config directory"))?,
        };
        let codex_home = match &target.codex_home {
            Some(codex_home) => codex_home.clone(),
            None => paneflow_agent_config::codex_home()
                .ok_or_else(|| anyhow!("cannot resolve the Codex home"))?,
        };
        let mut paths = Self::with_dirs(
            target.marker_dir.clone(),
            target.marker_dir.clone(),
            claude,
            &codex_home,
        );
        paths.launch_time_evidence = false;
        paths.plan_limits = plan_limits_enabled(&target.config_file);
        paths.agent_prompts = agent_prompts_in_paneflow(&target.config_file);
        Ok(paths)
    }

    fn with_dirs(
        marker_dir: PathBuf,
        marker_home: PathBuf,
        claude: paneflow_agent_config::ClaudePaths,
        codex_home: &Path,
    ) -> Self {
        Self {
            marker_home,
            marker_dir,
            launch_time_evidence: true,
            claude_skills: claude.config_dir.join("skills"),
            agents_skills: None,
            claude_settings: claude.settings(),
            claude_global: claude.global_config,
            codex_hooks: codex_home.join("hooks.json"),
            codex_config: codex_home.join("config.toml"),
            antigravity_hooks: None,
            plan_limits: true,
            agent_prompts: false,
            session_naming: None,
        }
    }

    fn hooks_file(&self, runtime: &Runtime) -> Result<&Path> {
        match installer(runtime) {
            Some(Installer::Claude) => Ok(&self.claude_settings),
            Some(Installer::Codex) => Ok(&self.codex_hooks),
            Some(Installer::ProgramResumeHook(hook)) => match hook.config {
                RuntimeProgramResumeHookConfig::Antigravity => {
                    self.antigravity_hooks.as_deref().ok_or_else(|| {
                        anyhow!("cannot resolve the home directory for {}", runtime.label)
                    })
                }
                RuntimeProgramResumeHookConfig::Claude => Ok(&self.claude_settings),
                RuntimeProgramResumeHookConfig::Codex => Ok(&self.codex_hooks),
            },
            Some(Installer::SkillOnly) => bail!("{} installs no hooks", runtime.label),
            None => bail!("{} offers detection only", runtime.label),
        }
    }

    fn legacy_mcp_files(&self) -> [LegacyMcpFile; 2] {
        [
            LegacyMcpFile::new(
                legacy_mcp::LegacyAgent::ClaudeCode,
                self.claude_global.clone(),
            ),
            LegacyMcpFile::new(legacy_mcp::LegacyAgent::Codex, self.codex_config.clone()),
        ]
    }

    fn conductor_skill(&self, runtime: &Runtime) -> Option<PathBuf> {
        let skills = match runtime.integration.skills_dir? {
            RuntimeSkillsDir::Claude => &self.claude_skills,
            RuntimeSkillsDir::Agents => self.agents_skills.as_ref()?,
        };
        Some(skills.join(CONDUCTOR_SKILL).join("SKILL.md"))
    }

    fn skill_record(&self, slug: &str) -> PathBuf {
        self.marker_dir
            .join(format!("{slug}.{CONDUCTOR_SKILL}.json"))
    }

    fn marker(&self, slug: &str) -> PathBuf {
        self.marker_dir.join(format!("{slug}.json"))
    }

    fn launch_time_hooks_evidence(&self) -> PathBuf {
        self.marker_home.join(LAUNCH_TIME_HOOKS_EVIDENCE)
    }

    fn launch_time_adoption_record(&self) -> PathBuf {
        self.marker_dir.join("launch-time-adoption.json")
    }
}

pub fn list_target_integrations(target: &IntegrationTarget) -> Vec<IntegrationStatus> {
    let paths = ConfigPaths::for_target(target).ok();
    RUNTIMES
        .iter()
        .filter(|runtime| target.covers(runtime))
        .map(|runtime| status_for(runtime, paths.as_ref()))
        .collect()
}

pub fn install_target_integration(
    target: &IntegrationTarget,
    slug: &str,
    binaries: &IntegrationBinaries,
) -> Result<IntegrationStatus, String> {
    let runtime = integration_runtime(slug).map_err(format_error)?;
    if !target.covers(runtime) {
        return Err(format!(
            "{} keeps its default config directory in this space",
            runtime.label
        ));
    }
    let paths = ConfigPaths::for_target(target).map_err(format_error)?;
    install_integration_at(
        &paths,
        slug,
        binaries,
        None,
        InstallMode::for_this_build(false),
    )
    .map_err(format_error)
}

#[must_use]
pub fn purge_target_legacy_mcp(targets: &[IntegrationTarget]) -> PurgeReport {
    let files: Vec<LegacyMcpFile> = targets
        .iter()
        .flat_map(|target| {
            legacy_mcp::account_files(target.claude.as_ref(), target.codex_home.as_deref())
        })
        .collect();
    legacy_mcp::purge(&files)
}

pub fn purge_default_home_legacy_mcp() -> Result<PurgeReport, String> {
    let paths = ConfigPaths::current().map_err(format_error)?;
    Ok(purge_home_legacy_mcp(
        &paths,
        &legacy_mcp::default_home_files(),
    ))
}

fn purge_notes(report: PurgeReport) -> Vec<String> {
    let mut notes = report.lines();
    notes.extend(report.warnings);
    notes
}

pub fn mirror_installed_integrations(
    installed: &[IntegrationStatus],
    target: &IntegrationTarget,
    binaries: &IntegrationBinaries,
) -> Vec<(String, Result<(), String>)> {
    installed
        .iter()
        .filter(|status| status.state == IntegrationState::Installed)
        .filter(|status| runtime_by_slug(status.slug).is_some_and(|runtime| target.covers(runtime)))
        .map(|status| {
            let result = install_target_integration(target, status.slug, binaries).map(|_| ());
            (status.slug.to_string(), result)
        })
        .collect()
}

pub fn refresh_target_integrations(
    sharing: &[IntegrationTarget],
    binaries: &IntegrationBinaries,
) -> Vec<(String, Result<(), String>)> {
    let Some((first, rest)) = sharing.split_first() else {
        return Vec::new();
    };
    let Ok(paths) = ConfigPaths::for_target(first) else {
        return Vec::new();
    };
    let results = adopt_and_refresh_runtimes_at(
        &paths,
        binaries,
        InstallMode::for_this_build(false),
        |runtime| first.covers(runtime),
    );
    let mut recorded = results.clone();
    for other in rest {
        let Ok(other_paths) = ConfigPaths::for_target(other) else {
            continue;
        };
        for (slug, result) in &results {
            if result.is_ok() {
                let written = write_marker(&other_paths, slug, Some(SHARED_DIRECTORY_ADOPTION))
                    .map_err(|error| format!("{error:#}"));
                recorded.push((slug.clone(), written));
            }
        }
    }
    recorded
}

pub fn list_integrations() -> Vec<IntegrationStatus> {
    match ConfigPaths::current() {
        Ok(paths) => list_integrations_in(&paths),
        Err(_) => RUNTIMES
            .iter()
            .map(|runtime| status_for(runtime, None))
            .collect(),
    }
}

fn list_integrations_in(paths: &ConfigPaths) -> Vec<IntegrationStatus> {
    RUNTIMES
        .iter()
        .map(|runtime| status_for(runtime, Some(paths)))
        .collect()
}

fn status_for(runtime: &'static Runtime, paths: Option<&ConfigPaths>) -> IntegrationStatus {
    let state = if !runtime.supports_current_platform() {
        IntegrationState::UnsupportedPlatform
    } else if !has_installer(runtime) {
        IntegrationState::DetectionOnly
    } else if paths.is_some_and(|paths| {
        paths.marker(runtime.slug).is_file() && integration_files_present(paths, runtime)
    }) {
        IntegrationState::Installed
    } else {
        IntegrationState::NotInstalled
    };
    IntegrationStatus {
        id: runtime.id,
        slug: runtime.slug,
        label: runtime.label,
        summary: runtime.integration.summary,
        post_install_step: runtime.integration.post_install_step,
        state,
        notes: Vec::new(),
    }
}

fn has_installer(runtime: &Runtime) -> bool {
    installer(runtime).is_some()
}

fn integration_files_present(paths: &ConfigPaths, runtime: &Runtime) -> bool {
    if is_skill_only(runtime) {
        return paths
            .conductor_skill(runtime)
            .is_some_and(|skill| skill.is_file());
    }
    owned_hooks_present(paths, runtime)
}

pub fn install_integration(
    slug: &str,
    binaries: &IntegrationBinaries,
    force: bool,
) -> Result<IntegrationStatus, String> {
    install_integration_with_naming(slug, binaries, force, None)
}

fn install_integration_with_naming(
    slug: &str,
    binaries: &IntegrationBinaries,
    force: bool,
    session_naming: Option<bool>,
) -> Result<IntegrationStatus, String> {
    let mut paths = ConfigPaths::current().map_err(format_error)?;
    paths.session_naming = session_naming;
    install_purging_at(
        &paths,
        slug,
        binaries,
        InstallMode::for_this_build(force),
        &legacy_mcp::default_home_files(),
        paneflow_agent_config::home_dir().as_deref(),
    )
    .map_err(format_error)
}

fn install_purging_at(
    paths: &ConfigPaths,
    slug: &str,
    binaries: &IntegrationBinaries,
    mode: InstallMode,
    legacy: &[LegacyMcpFile],
    user_home: Option<&Path>,
) -> Result<IntegrationStatus> {
    let purged = purge_home_legacy_mcp(paths, legacy);
    let grok_hooks = legacy_grok_hook_notes(user_home);
    let mut status = install_integration_at(paths, slug, binaries, None, mode)?;
    status.notes.extend(purge_notes(purged));
    status.notes.extend(grok_hooks);
    Ok(status)
}

fn legacy_grok_hook_notes(user_home: Option<&Path>) -> Vec<String> {
    user_home
        .map(|home| legacy_grok_hooks::remove_legacy_grok_hooks(home).lines())
        .unwrap_or_default()
}

fn purge_home_legacy_mcp(paths: &ConfigPaths, legacy: &[LegacyMcpFile]) -> PurgeReport {
    let mut files = paths.legacy_mcp_files().to_vec();
    files.extend_from_slice(legacy);
    legacy_mcp::purge(&files)
}

fn remove_purging_at(
    paths: &ConfigPaths,
    slug: &str,
    legacy: &[LegacyMcpFile],
    user_home: Option<&Path>,
) -> Result<IntegrationStatus> {
    let purged = purge_home_legacy_mcp(paths, legacy);
    let grok_hooks = legacy_grok_hook_notes(user_home);
    let mut status = remove_integration_at(paths, slug)?;
    status.notes.extend(purge_notes(purged));
    status.notes.extend(grok_hooks);
    Ok(status)
}

pub(crate) fn refuse_foreign_owner(
    entry: &str,
    found: &Path,
    ours: &Path,
    helper: &str,
    mode: InstallMode,
) -> Result<()> {
    if mode.force || found == ours {
        return Ok(());
    }
    let our_home = owner_home(ours).unwrap_or(ours);
    let owner = owner_home(found);
    if owner.is_some_and(|owner| same_path(owner, our_home)) {
        return Ok(());
    }
    if !mode.debug_build && !owner.is_some_and(|owner| is_live_home(owner, helper)) {
        return Ok(());
    }
    bail!(
        "{entry} belongs to the Paneflow home {}, not to this one ({}); re-run with --force to point it at {}",
        owner.unwrap_or(found).display(),
        our_home.display(),
        our_home.display()
    )
}

fn owner_home(command: &Path) -> Option<&Path> {
    let bin = command.parent()?;
    if bin.file_name()? != "bin" {
        return None;
    }
    bin.parent()
}

fn same_path(left: &Path, right: &Path) -> bool {
    left == right
        || matches!(
            (std::fs::canonicalize(left), std::fs::canonicalize(right)),
            (Ok(left), Ok(right)) if left == right
        )
}

fn is_live_home(home: &Path, helper: &str) -> bool {
    home.join("bin")
        .join(format!("{helper}{EXE_SUFFIX}"))
        .is_file()
        && paneflow_home::legacy_data_dir().is_none_or(|legacy| !same_path(&legacy, home))
}

fn hook_reporters(root: &Value) -> Vec<PathBuf> {
    let mut reporters: Vec<PathBuf> = root
        .get("hooks")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|hooks| hooks.values())
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(|group| group.get("hooks").and_then(Value::as_array))
        .flatten()
        .flat_map(|hook| {
            ["command", "command_windows", "commandWindows"]
                .into_iter()
                .filter_map(|key| hook.get(key).and_then(Value::as_str))
        })
        .filter_map(reporter_path)
        .collect();
    reporters.sort();
    reporters.dedup();
    reporters
}

fn reporter_path(command: &str) -> Option<PathBuf> {
    helper_path_in(command, HOOK_HELPER)
}

fn helper_path_in(command: &str, helper: &str) -> Option<PathBuf> {
    let at = command.find(helper)?;
    let prefix = &command[..at];
    let directory = match prefix.rfind(['\'', '"']) {
        Some(quote) => &prefix[quote + 1..],
        None => prefix.trim_start(),
    };
    let extension = if command[at + helper.len()..].starts_with(".exe") {
        ".exe"
    } else {
        ""
    };
    Some(PathBuf::from(format!("{directory}{helper}{extension}")))
}

fn install_integration_at(
    paths: &ConfigPaths,
    slug: &str,
    binaries: &IntegrationBinaries,
    adopted_from: Option<&str>,
    mode: InstallMode,
) -> Result<IntegrationStatus> {
    let runtime = integration_runtime(slug)?;
    if !runtime.supports_current_platform() {
        bail!(
            "{} integration is not supported on this platform",
            runtime.label
        );
    }
    if !has_installer(runtime) {
        bail!("{} offers detection only", runtime.label);
    }
    if is_skill_only(runtime) {
        return install_skill_only(paths, runtime, adopted_from);
    }
    if !binaries.hook_binary.is_file() {
        bail!(
            "hook reporter is missing at {}",
            binaries.hook_binary.display()
        );
    }
    if runtime.program_resume_hook.is_some() && !binaries.resume_binary().is_file() {
        bail!(
            "resume reporter is missing at {}",
            binaries.resume_binary().display()
        );
    }
    preflight_install(paths, runtime, binaries, mode)?;
    let unix_reporter = write_unix_reporter(&binaries.hook_binary)?;
    match installer(runtime) {
        Some(Installer::Claude) => {
            install_claude_hooks(paths, &unix_reporter, binaries, runtime)?;
        }
        Some(Installer::Codex) => {
            install_codex_hooks(paths, &unix_reporter, binaries, runtime)?;
        }
        Some(Installer::ProgramResumeHook(hook)) => {
            let command =
                program_resume_hook_command(&binaries.resume_binary(), runtime.slug, cfg!(windows));
            install_program_resume_hooks(paths.hooks_file(runtime)?, hook, &command)?;
        }
        Some(Installer::SkillOnly) | None => bail!("{} offers detection only", runtime.label),
    }
    write_marker(paths, runtime.slug, adopted_from)?;
    let mut status = status_for(runtime, Some(paths));
    status.notes.extend(
        install_conductor_skill(paths, runtime).unwrap_or_else(|error| {
            Some(format!(
                "the {CONDUCTOR_SKILL} skill was not installed: {error:#}"
            ))
        }),
    );
    Ok(status)
}

fn install_skill_only(
    paths: &ConfigPaths,
    runtime: &'static Runtime,
    adopted_from: Option<&str>,
) -> Result<IntegrationStatus> {
    if paths.conductor_skill(runtime).is_none() {
        bail!("cannot resolve the skills directory of {}", runtime.label);
    }
    refuse_symlink(&paths.marker(runtime.slug))?;
    let note = install_conductor_skill(paths, runtime)
        .with_context(|| format!("the {CONDUCTOR_SKILL} skill was not installed"))?;
    write_marker(paths, runtime.slug, adopted_from)?;
    let mut status = status_for(runtime, Some(paths));
    status.notes.extend(note);
    Ok(status)
}

fn versioned_conductor_skill() -> String {
    conductor_skill_with_naming(false)
}

fn conductor_skill_with_naming(session_naming: bool) -> String {
    let body = CONDUCTOR_SKILL_SOURCE.replace("\r\n", "\n");
    let body = if session_naming {
        body.replace(
            "`paneflow api guide`",
            "`paneflow api guide --session-naming`",
        )
    } else {
        body
    };
    let version = format!(
        "metadata:\n  paneflow-version: \"{}\"\n---\n",
        env!("CARGO_PKG_VERSION")
    );
    match body
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
    {
        Some((frontmatter, text)) => format!("---\n{frontmatter}\n{version}{text}"),
        None => format!("---\n{version}{body}"),
    }
}

fn fingerprint(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn recorded_skill_fingerprint(paths: &ConfigPaths, slug: &str) -> Option<String> {
    let record = std::fs::read(paths.skill_record(slug)).ok()?;
    serde_json::from_slice::<Value>(&record)
        .ok()?
        .get("sha256")?
        .as_str()
        .map(str::to_owned)
}

fn install_conductor_skill(paths: &ConfigPaths, runtime: &Runtime) -> Result<Option<String>> {
    let Some(target) = paths.conductor_skill(runtime) else {
        return Ok(None);
    };
    let existing = std::fs::read(&target);
    let session_naming = paths.session_naming.unwrap_or_else(|| {
        existing.as_ref().is_ok_and(|bytes| {
            std::str::from_utf8(bytes)
                .is_ok_and(|text| text.contains("`paneflow api guide --session-naming`"))
        })
    });
    let skill = conductor_skill_with_naming(session_naming);
    let result = match existing {
        Ok(existing) if existing == skill.as_bytes() => Ok(None),
        Ok(existing) if recorded_by_a_runtime_sharing(paths, &target, &existing) => {
            io::write_atomic(&target, skill.as_bytes()).map(|()| None)
        }
        Ok(_) => Ok(Some(format!(
            "{}: kept your modified {CONDUCTOR_SKILL} skill; delete it and install again for the {} copy",
            target.display(),
            env!("CARGO_PKG_VERSION")
        ))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            io::write_atomic(&target, skill.as_bytes()).map(|()| None)
        }
        Err(error) => Err(anyhow::Error::from(error).context(format!("read {}", target.display()))),
    };
    let note = result.with_context(|| target.display().to_string())?;
    if note.is_none() {
        write_skill_record(paths, runtime.slug, &target, skill.as_bytes())
            .with_context(|| target.display().to_string())?;
    }
    Ok(note)
}

fn recorded_by_a_runtime_sharing(paths: &ConfigPaths, target: &Path, existing: &[u8]) -> bool {
    let existing = fingerprint(existing);
    RUNTIMES.iter().any(|runtime| {
        paths
            .conductor_skill(runtime)
            .is_some_and(|skill| skill == target)
            && recorded_skill_fingerprint(paths, runtime.slug)
                .is_some_and(|recorded| recorded == existing)
    })
}

fn write_skill_record(paths: &ConfigPaths, slug: &str, target: &Path, skill: &[u8]) -> Result<()> {
    let record = paths.skill_record(slug);
    refuse_symlink(&record)?;
    let value = json!({
        "schema": 1,
        "path": target.display().to_string(),
        "version": env!("CARGO_PKG_VERSION"),
        "sha256": fingerprint(skill),
    });
    io::write_if_changed(&record, &merge::json_to_bytes(&value)?)?;
    Ok(())
}

fn remove_conductor_skill(paths: &ConfigPaths, runtime: &Runtime) -> Result<Option<String>> {
    let Some(target) = paths.conductor_skill(runtime) else {
        return Ok(None);
    };
    let record = paths.skill_record(runtime.slug);
    let shared = shares_skill_with_installed_runtime(paths, runtime, &target);
    let note = match std::fs::read(&target) {
        Ok(_) if shared => None,
        Ok(existing)
            if existing == versioned_conductor_skill().as_bytes()
                || existing == conductor_skill_with_naming(true).as_bytes()
                || recorded_skill_fingerprint(paths, runtime.slug)
                    .is_some_and(|recorded| recorded == fingerprint(&existing)) =>
        {
            std::fs::remove_file(&target)
                .with_context(|| format!("remove {}", target.display()))?;
            if let Some(directory) = target.parent() {
                let _ = std::fs::remove_dir(directory);
            }
            None
        }
        Ok(_) => Some(format!(
            "{}: kept your modified {CONDUCTOR_SKILL} skill",
            target.display()
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(error).with_context(|| format!("read {}", target.display()));
        }
    };
    if let Err(error) = std::fs::remove_file(&record) {
        if error.kind() != std::io::ErrorKind::NotFound {
            return Err(error).with_context(|| format!("remove {}", record.display()));
        }
    }
    Ok(note)
}

fn shares_skill_with_installed_runtime(
    paths: &ConfigPaths,
    runtime: &Runtime,
    target: &Path,
) -> bool {
    RUNTIMES.iter().any(|other| {
        other.slug != runtime.slug
            && has_installer(other)
            && paths.marker(other.slug).is_file()
            && paths
                .conductor_skill(other)
                .is_some_and(|skill| skill == target)
    })
}

fn preflight_install(
    paths: &ConfigPaths,
    runtime: &Runtime,
    binaries: &IntegrationBinaries,
    mode: InstallMode,
) -> Result<()> {
    let reporter = binaries
        .hook_binary
        .parent()
        .ok_or_else(|| anyhow!("hook reporter path has no parent"))?
        .join("paneflow-ai-hook.sh");
    refuse_symlink(&reporter)?;
    refuse_symlink(&paths.marker(runtime.slug))?;
    let hooks_file = paths.hooks_file(runtime)?;
    let hooks = merge::read_json_or_default(hooks_file)?;
    if !hooks.is_object() {
        bail!("{}: config root is not a JSON object", hooks_file.display());
    }
    let (reporters, ours, helper) = match installer(runtime) {
        Some(Installer::ProgramResumeHook(_)) => (
            program_resume_hook_reporters(&hooks),
            binaries.resume_binary(),
            RESUME_HELPER,
        ),
        _ => (
            hook_reporters(&hooks),
            binaries.hook_binary.clone(),
            HOOK_HELPER,
        ),
    };
    for reporter in reporters {
        refuse_foreign_owner(
            &format!("the Paneflow hook set in {}", hooks_file.display()),
            &reporter,
            &ours,
            helper,
            mode,
        )?;
    }
    Ok(())
}

pub fn remove_integration(slug: &str) -> Result<IntegrationStatus, String> {
    let paths = ConfigPaths::current().map_err(format_error)?;
    remove_purging_at(
        &paths,
        slug,
        &legacy_mcp::default_home_files(),
        paneflow_agent_config::home_dir().as_deref(),
    )
    .map_err(format_error)
}

#[derive(Default)]
struct CliOptions {
    force: bool,
    dry_run: bool,
    json: bool,
    project: bool,
    session_naming: Option<bool>,
}

impl CliOptions {
    fn parse(action: &str, flags: &[String]) -> Option<Self> {
        let mut options = Self::default();
        for flag in flags {
            if let Some(naming) = match (action, flag.as_str()) {
                ("install", "--session-naming" | "--session-naming=true") => Some(true),
                ("install", "--session-naming=false") => Some(false),
                _ => None,
            } {
                if options.session_naming.replace(naming).is_some() {
                    return None;
                }
                continue;
            }
            let present = match flag.as_str() {
                FORCE_FLAG if action == "install" => &mut options.force,
                "--dry-run" if action != "list" => &mut options.dry_run,
                "--json" => &mut options.json,
                "--project" => &mut options.project,
                _ => return None,
            };
            if std::mem::replace(present, true) {
                return None;
            }
        }
        Some(options)
    }
}

pub fn run_integrations_cli(args: &[String], binaries: Option<IntegrationBinaries>) -> i32 {
    match args {
        [help] if matches!(help.as_str(), "--help" | "-h") => {
            print_integrations_help();
            return 0;
        }
        [command, rest @ ..]
            if rest
                .iter()
                .any(|arg| matches!(arg.as_str(), "--help" | "-h")) =>
        {
            if print_integration_command_help(command) {
                return 0;
            }
        }
        [list, flags @ ..] if list == "list" => {
            if let Some(options) = CliOptions::parse(list, flags) {
                let statuses = if options.project {
                    match project::list() {
                        Ok(statuses) => statuses,
                        Err(error) => return integration_cli_error(&format_error(error)),
                    }
                } else {
                    list_integrations()
                };
                if options.json {
                    let rows: Vec<_> = statuses.iter().map(status_json).collect();
                    println!("{}", json!({ "integrations": rows }));
                } else {
                    for status in statuses {
                        println!("{}\t{}", status.slug, state_label(status.state));
                    }
                }
                return 0;
            }
        }
        [action, slug, flags @ ..] if matches!(action.as_str(), "install" | "remove") => {
            if let Some(options) = CliOptions::parse(action, flags) {
                return change_integration(action, slug, options, binaries);
            }
        }
        _ => {}
    }
    print_integrations_help();
    2
}

fn status_json(status: &IntegrationStatus) -> Value {
    json!({
        "id": status.id,
        "slug": status.slug,
        "label": status.label,
        "state": state_label(status.state),
        "summary": status.summary,
        "post_install_step": status.post_install_step,
        "notes": status.notes,
    })
}

fn preview_integration(slug: &str) -> Result<IntegrationStatus, String> {
    let runtime = integration_runtime(slug).map_err(format_error)?;
    let paths = ConfigPaths::current().map_err(format_error)?;
    let status = status_for(runtime, Some(&paths));
    if matches!(
        status.state,
        IntegrationState::DetectionOnly | IntegrationState::UnsupportedPlatform
    ) {
        return Err(format!("{}: {}", status.label, state_label(status.state)));
    }
    Ok(status)
}

fn change_integration(
    action: &str,
    slug: &str,
    options: CliOptions,
    binaries: Option<IntegrationBinaries>,
) -> i32 {
    let installing = action == "install";
    let status = if options.project {
        project::change(action, slug, &options).map_err(format_error)
    } else if options.dry_run {
        preview_integration(slug)
    } else if installing {
        let binaries = match binaries {
            Some(binaries) => binaries,
            None if !needs_hook_helpers(slug) => IntegrationBinaries::default(),
            None => {
                eprintln!("paneflow integrations: embedded integration binaries are unavailable");
                return 1;
            }
        };
        install_integration_with_naming(slug, &binaries, options.force, options.session_naming)
    } else {
        remove_integration(slug)
    };
    match status {
        Ok(status) if options.dry_run => {
            if options.json {
                println!(
                    "{}",
                    json!({ "dry_run": true, "operation": action, "integration": status_json(&status), "force": options.force })
                );
            } else {
                println!(
                    "Would {action} {} (currently {}).",
                    status.label,
                    state_label(status.state)
                );
            }
            0
        }
        Ok(status) if options.json => {
            println!(
                "{}",
                json!({ "dry_run": false, "operation": action, "integration": status_json(&status) })
            );
            0
        }
        Ok(status) => {
            let state = if options.project {
                state_label(status.state)
            } else if installing {
                "installed"
            } else {
                "not installed"
            };
            println!("{}: {state}", status.label);
            if let Some(step) = status.post_install_step.filter(|_| installing) {
                println!("{step}");
            }
            for note in &status.notes {
                eprintln!("{note}");
            }
            0
        }
        Err(error) => integration_cli_error(&error),
    }
}

fn integration_cli_error(error: &str) -> i32 {
    eprintln!("paneflow integrations: {error}");
    1
}

pub fn state_label(state: IntegrationState) -> &'static str {
    match state {
        IntegrationState::Installed => "installed",
        IntegrationState::NotInstalled => "not installed",
        IntegrationState::UnsupportedPlatform => "not supported on this platform",
        IntegrationState::DetectionOnly => "no integration (detection only)",
    }
}

fn print_integrations_help() {
    println!(
        "Usage: paneflow integrations <COMMAND>\n\nCommands:\n  list  Show installation status\n  install  Install an integration\n  remove  Remove an integration\n\nRun paneflow integrations <COMMAND> --help for command options."
    );
}

fn print_integration_command_help(command: &str) -> bool {
    let usage = match command {
        "list" => "list [OPTIONS]",
        "install" => "install <runtime> [OPTIONS]",
        "remove" => "remove <runtime> [OPTIONS]",
        _ => return false,
    };
    println!("Usage: paneflow integrations {usage}\n\nOptions:");
    println!("  --json     Print the result as JSON");
    println!("  --project  Use the skills in the current directory");
    if command != "list" {
        println!("  --dry-run  Show the requested operation and current installation state");
    }
    if command == "install" {
        println!("  --force    Take over entries owned by another Paneflow home");
        println!("  --session-naming[=BOOL]  Let agents name their workspace after the task");
    }
    println!("  -h, --help  Print help");
    true
}

fn remove_integration_at(paths: &ConfigPaths, slug: &str) -> Result<IntegrationStatus> {
    let runtime = integration_runtime(slug)?;
    match installer(runtime) {
        Some(Installer::Claude) => remove_claude_hooks(&paths.claude_settings)?,
        Some(Installer::Codex) => remove_json_hooks(
            &paths.codex_hooks,
            &owned_events(CODEX_EVENTS, CODEX_RETIRED_EVENTS),
        )?,
        Some(Installer::ProgramResumeHook(_)) => {
            remove_program_resume_hooks(paths.hooks_file(runtime)?)?;
        }
        Some(Installer::SkillOnly) => {}
        None => bail!("{} offers detection only", runtime.label),
    }
    let skill_note = remove_conductor_skill(paths, runtime)?;
    let marker = paths.marker(runtime.slug);
    if let Err(error) = std::fs::remove_file(&marker) {
        if error.kind() != std::io::ErrorKind::NotFound {
            return Err(error).with_context(|| format!("remove {}", marker.display()));
        }
    }
    let mut status = status_for(runtime, Some(paths));
    status.notes.extend(skill_note);
    Ok(status)
}

fn integration_runtime(slug_or_command: &str) -> Result<&'static Runtime> {
    runtime_by_slug(slug_or_command)
        .or_else(|| runtime_by_command_alias(slug_or_command))
        .ok_or_else(|| anyhow!("unknown runtime '{slug_or_command}'"))
}

pub fn adopt_and_refresh_installed(
    home: &Path,
    binaries: &IntegrationBinaries,
) -> Vec<(String, Result<(), String>)> {
    let Ok(paths) = ConfigPaths::resolve(home.to_path_buf()) else {
        return Vec::new();
    };
    adopt_and_refresh_installed_at(&paths, binaries, InstallMode::for_this_build(false))
}

fn adopt_and_refresh_installed_at(
    paths: &ConfigPaths,
    binaries: &IntegrationBinaries,
    mode: InstallMode,
) -> Vec<(String, Result<(), String>)> {
    adopt_and_refresh_runtimes_at(paths, binaries, mode, |_| true)
}

fn adopt_and_refresh_runtimes_at(
    paths: &ConfigPaths,
    binaries: &IntegrationBinaries,
    mode: InstallMode,
    included: impl Fn(&Runtime) -> bool,
) -> Vec<(String, Result<(), String>)> {
    adopt_and_refresh_detected_at(paths, binaries, mode, included, |paths, runtime| {
        runtime.supports_current_platform() && runtime_detected_in(paths, runtime)
    })
}

fn adopt_and_refresh_detected_at(
    paths: &ConfigPaths,
    binaries: &IntegrationBinaries,
    mode: InstallMode,
    included: impl Fn(&Runtime) -> bool,
    detected: impl Fn(&ConfigPaths, &Runtime) -> bool,
) -> Vec<(String, Result<(), String>)> {
    let launch_time_install = paths.launch_time_evidence
        && paths.launch_time_hooks_evidence().is_dir()
        && !paths.launch_time_adoption_record().exists();
    let mut results = Vec::new();
    for runtime in RUNTIMES
        .iter()
        .filter(|runtime| has_installer(runtime) && included(runtime))
    {
        let marker = paths.marker(runtime.slug);
        let adoption = if marker.exists() || is_skill_only(runtime) {
            None
        } else if owned_hooks_present(paths, runtime) {
            Some(UNMARKED_HOOKS_ADOPTION)
        } else if launch_time_install && detected(paths, runtime) {
            Some(LAUNCH_TIME_HOOKS_ADOPTION)
        } else {
            None
        };
        if marker.exists() || adoption.is_some() {
            let result = install_integration_at(paths, runtime.slug, binaries, adoption, mode)
                .map(|_| ())
                .map_err(|error| format!("{error:#}"));
            results.push((runtime.slug.to_string(), result));
        }
    }
    if launch_time_install && results.iter().all(|(_, result)| result.is_ok()) {
        if let Err(error) = write_launch_time_adoption_record(paths) {
            results.push((
                LAUNCH_TIME_HOOKS_EVIDENCE.to_string(),
                Err(format!("{error:#}")),
            ));
        }
    }
    results
}

fn write_launch_time_adoption_record(paths: &ConfigPaths) -> Result<()> {
    let record = paths.launch_time_adoption_record();
    refuse_symlink(&record)?;
    let value = json!({
        "schema": 1,
        "adopted_at_ms": epoch_millis(),
    });
    io::write_if_changed(&record, &merge::json_to_bytes(&value)?)?;
    Ok(())
}

pub(crate) fn has_owned_hooks(slug: &str) -> bool {
    let Ok(paths) = ConfigPaths::current() else {
        return false;
    };
    integration_runtime(slug).is_ok_and(|runtime| owned_hooks_present(&paths, runtime))
}

pub(crate) fn runtime_detected(slug: &str) -> bool {
    let (Ok(runtime), Ok(paths)) = (integration_runtime(slug), ConfigPaths::current()) else {
        return false;
    };
    runtime_detected_in(&paths, runtime)
}

fn runtime_detected_in(paths: &ConfigPaths, runtime: &Runtime) -> bool {
    if runtime
        .detection
        .command_aliases
        .iter()
        .any(|alias| which::which(alias).is_ok())
    {
        return true;
    }
    paths
        .hooks_file(runtime)
        .ok()
        .and_then(Path::parent)
        .is_some_and(Path::exists)
}

fn owned_hooks_present(paths: &ConfigPaths, runtime: &Runtime) -> bool {
    let Ok(path) = paths.hooks_file(runtime) else {
        return false;
    };
    if let Some(Installer::ProgramResumeHook(_)) = installer(runtime) {
        return merge::read_json_or_default(path).is_ok_and(|root| {
            root.get(PROGRAM_RESUME_HOOK_ENTRY)
                .is_some_and(Value::is_object)
        });
    }
    merge::read_json_or_default(path)
        .ok()
        .and_then(|root| root.get("hooks").and_then(Value::as_object).cloned())
        .is_some_and(|hooks| {
            hooks.values().any(|entries| {
                entries
                    .as_array()
                    .is_some_and(|entries| entries.iter().any(is_owned_group))
            })
        })
}

fn write_marker(paths: &ConfigPaths, slug: &str, adopted_from: Option<&str>) -> Result<()> {
    let marker = paths.marker(slug);
    refuse_symlink(&marker)?;
    let value = json!({
        "schema": 1,
        "runtime": slug,
        "installed_at_ms": epoch_millis(),
        "adopted_from": adopted_from,
    });
    io::write_if_changed(&marker, &merge::json_to_bytes(&value)?)?;
    Ok(())
}

fn epoch_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

fn write_unix_reporter(hook_binary: &Path) -> Result<PathBuf> {
    let parent = hook_binary
        .parent()
        .ok_or_else(|| anyhow!("hook reporter path has no parent"))?;
    let path = parent.join("paneflow-ai-hook.sh");
    refuse_symlink(&path)?;
    io::write_if_changed(
        &path,
        include_bytes!("../../../runtimes/claude-code/assets/hooks/lifecycle.sh"),
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(path)
}

fn reporter_for_current_platform<'a>(unix_reporter: &'a Path, hook_binary: &'a Path) -> &'a Path {
    if cfg!(windows) {
        hook_binary
    } else {
        unix_reporter
    }
}

pub const ANSWER_ARG: &str = "answer";
pub const ANSWERING_HOOK_TIMEOUT_SECS: u64 = 600;
const HOOK_TIMEOUT_SECS: u64 = 5;

pub fn agent_prompts_in_paneflow(config_file: &Path) -> bool {
    merge::read_json_or_default(config_file)
        .ok()
        .and_then(|root| {
            root.get("agent_prompts")
                .and_then(Value::as_str)
                .map(|mode| mode == "paneflow")
        })
        .unwrap_or(false)
}

fn plan_limits_enabled(config_file: &Path) -> bool {
    merge::read_json_or_default(config_file)
        .ok()
        .and_then(|root| root.pointer("/usage/plan_limits").and_then(Value::as_bool))
        .unwrap_or(true)
}

struct SessionReporter<'a> {
    binary: PathBuf,
    slug: &'a str,
    events: &'a [&'a str],
}

fn session_reporter<'a>(
    runtime: &'a Runtime,
    binaries: &IntegrationBinaries,
) -> Option<SessionReporter<'a>> {
    runtime.program_resume_hook.map(|hook| SessionReporter {
        binary: binaries.resume_binary(),
        slug: runtime.slug,
        events: hook.events,
    })
}

fn install_claude_hooks(
    paths: &ConfigPaths,
    unix_reporter: &Path,
    binaries: &IntegrationBinaries,
    runtime: &Runtime,
) -> Result<()> {
    io::with_config_lock(&paths.claude_settings, || {
        let mut root = merge::read_json_or_default(&paths.claude_settings)?;
        let reporter = reporter_for_current_platform(unix_reporter, &binaries.hook_binary);
        reconcile_claude_hooks(&mut root, reporter, paths.agent_prompts)?;
        if let Some(session) = session_reporter(runtime, binaries) {
            add_claude_session_reporter(&mut root, &session)?;
        }
        let status_line = paths
            .plan_limits
            .then(|| status_line_command(reporter, paneflow_agent_config::home_dir().as_deref()));
        reconcile_status_line(&mut root, status_line.as_deref());
        io::write_if_changed_unlocked(&paths.claude_settings, &merge::json_to_bytes(&root)?)?;
        Ok(())
    })
}

fn install_codex_hooks(
    paths: &ConfigPaths,
    unix_reporter: &Path,
    binaries: &IntegrationBinaries,
    runtime: &Runtime,
) -> Result<()> {
    io::with_config_lock(&paths.codex_hooks, || {
        let mut root = merge::read_json_or_default(&paths.codex_hooks)?;
        reconcile_codex_hooks(
            &mut root,
            unix_reporter,
            &binaries.hook_binary,
            paths.agent_prompts,
        )?;
        if let Some(session) = session_reporter(runtime, binaries) {
            add_codex_session_reporter(&mut root, &session)?;
        }
        io::write_if_changed_unlocked(&paths.codex_hooks, &merge::json_to_bytes(&root)?)?;
        Ok(())
    })
}

fn program_resume_hook_command(resume_binary: &Path, slug: &str, windows: bool) -> String {
    let rendered = resume_binary.display().to_string();
    let program = if windows {
        format!("\"{}\"", rendered.replace('"', ""))
    } else {
        sh_command_word(&rendered)
    };
    format!("{program} {PROGRAM_RESUME_ARG} {slug}")
}

fn install_program_resume_hooks(
    path: &Path,
    hook: RuntimeProgramResumeHook,
    command: &str,
) -> Result<()> {
    io::with_config_lock(path, || {
        let mut root = merge::read_json_or_default(path)?;
        reconcile_program_resume_hooks(&mut root, hook, command)
            .with_context(|| format!("{}", path.display()))?;
        io::write_if_changed_unlocked(path, &merge::json_to_bytes(&root)?)?;
        Ok(())
    })
}

fn reconcile_program_resume_hooks(
    root: &mut Value,
    hook: RuntimeProgramResumeHook,
    command: &str,
) -> Result<()> {
    let root = root
        .as_object_mut()
        .context("config root is not an object")?;
    let entry: serde_json::Map<String, Value> = hook
        .events
        .iter()
        .map(|event| {
            (
                (*event).to_string(),
                json!([{
                    "type": "command",
                    "command": command,
                    "timeout": HOOK_TIMEOUT_SECS,
                }]),
            )
        })
        .collect();
    root.insert(PROGRAM_RESUME_HOOK_ENTRY.to_string(), Value::Object(entry));
    Ok(())
}

fn remove_program_resume_hooks(path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    io::with_config_lock(path, || {
        let mut root = merge::read_json_or_default(path)?;
        let Some(root_object) = root.as_object_mut() else {
            bail!("{}: config root is not a JSON object", path.display());
        };
        root_object.remove(PROGRAM_RESUME_HOOK_ENTRY);
        io::write_if_changed_unlocked(path, &merge::json_to_bytes(&root)?)?;
        Ok(())
    })
}

fn program_resume_hook_reporters(root: &Value) -> Vec<PathBuf> {
    let mut reporters: Vec<PathBuf> = root
        .get(PROGRAM_RESUME_HOOK_ENTRY)
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|events| events.values())
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(|hook| hook.get("command").and_then(Value::as_str))
        .filter_map(|command| helper_path_in(command, RESUME_HELPER))
        .collect();
    reporters.sort();
    reporters.dedup();
    reporters
}

fn owned_events(current: &[&'static str], retired: &[&'static str]) -> Vec<&'static str> {
    current
        .iter()
        .copied()
        .chain(retired.iter().copied())
        .collect()
}

fn remove_claude_hooks(path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    io::with_config_lock(path, || {
        let mut root = merge::read_json_or_default(path)?;
        remove_owned_hooks(
            &mut root,
            &owned_events(CLAUDE_EVENTS, CLAUDE_RETIRED_EVENTS),
        )?;
        remove_managed_status_line(&mut root);
        io::write_if_changed_unlocked(path, &merge::json_to_bytes(&root)?)?;
        Ok(())
    })
}

fn remove_json_hooks(path: &Path, events: &[&str]) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    io::with_config_lock(path, || {
        let mut root = merge::read_json_or_default(path)?;
        remove_owned_hooks(&mut root, events)?;
        io::write_if_changed_unlocked(path, &merge::json_to_bytes(&root)?)?;
        Ok(())
    })
}

fn reconcile_claude_hooks(root: &mut Value, reporter: &Path, agent_prompts: bool) -> Result<()> {
    let hooks = hooks_object(root)?;
    for event in CLAUDE_RETIRED_EVENTS {
        sweep_owned_hooks(hooks, event)?;
    }
    for event in CLAUDE_EVENTS {
        let entries = hook_entries(hooks, event)?;
        strip_owned_handlers(entries);
        let answers = agent_prompts && matches!(*event, "PermissionRequest" | "PreToolUse");
        let (args, timeout) = if answers {
            (json!([event, ANSWER_ARG]), ANSWERING_HOOK_TIMEOUT_SECS)
        } else {
            (json!([event]), HOOK_TIMEOUT_SECS)
        };
        let mut group = json!({
            MANAGED_MARKER: true,
            "hooks": [{
                "type": "command",
                "command": reporter.display().to_string(),
                "args": args,
                "timeout": timeout,
                "async": false,
            }],
        });
        if *event == "PermissionRequest" {
            group["matcher"] = Value::String("*".to_string());
        } else if *event == "PreToolUse" {
            group["matcher"] = Value::String("AskUserQuestion".to_string());
        }
        entries.push(group);
    }
    hooks.retain(|_, entries| !entries.as_array().is_some_and(Vec::is_empty));
    Ok(())
}

fn add_claude_session_reporter(root: &mut Value, session: &SessionReporter<'_>) -> Result<()> {
    let hooks = hooks_object(root)?;
    for event in session.events {
        hook_entries(hooks, event)?.push(json!({
            MANAGED_MARKER: true,
            "hooks": [{
                "type": "command",
                "command": session.binary.display().to_string(),
                "args": [PROGRAM_RESUME_ARG, session.slug],
                "timeout": HOOK_TIMEOUT_SECS,
                "async": false,
            }],
        }));
    }
    Ok(())
}

fn add_codex_session_reporter(root: &mut Value, session: &SessionReporter<'_>) -> Result<()> {
    let hooks = hooks_object(root)?;
    let binary = session.binary.display().to_string();
    for event in session.events {
        hook_entries(hooks, event)?.push(json!({
            MANAGED_MARKER: true,
            "hooks": [{
                "type": "command",
                "command": format!("{} {PROGRAM_RESUME_ARG} {}", sh_command_word(&binary), session.slug),
                "command_windows": format!("{} {PROGRAM_RESUME_ARG} {}", cmd_command_word(&binary), session.slug),
                "timeout": HOOK_TIMEOUT_SECS,
            }],
        }));
    }
    Ok(())
}

fn sweep_owned_hooks(hooks: &mut serde_json::Map<String, Value>, event: &str) -> Result<()> {
    let Some(entries) = hooks.get_mut(event) else {
        return Ok(());
    };
    strip_owned_handlers(
        entries
            .as_array_mut()
            .with_context(|| format!("hook event `{event}` is not an array"))?,
    );
    Ok(())
}

fn reconcile_codex_hooks(
    root: &mut Value,
    unix_reporter: &Path,
    windows_reporter: &Path,
    agent_prompts: bool,
) -> Result<()> {
    let hooks = hooks_object(root)?;
    for event in CODEX_RETIRED_EVENTS {
        sweep_owned_hooks(hooks, event)?;
    }
    for event in CODEX_EVENTS {
        let entries = hook_entries(hooks, event)?;
        strip_owned_handlers(entries);
        let answers = agent_prompts && *event == "PermissionRequest";
        let timeout = if answers {
            ANSWERING_HOOK_TIMEOUT_SECS
        } else if matches!(*event, "Interrupt" | "SessionEnd") {
            1
        } else {
            HOOK_TIMEOUT_SECS
        };
        let arguments = if answers {
            format!("{event} {ANSWER_ARG}")
        } else {
            (*event).to_string()
        };
        let mut group = json!({
            MANAGED_MARKER: true,
            "hooks": [{
                "type": "command",
                "command": format!(
                    "{} {arguments}",
                    sh_command_word(&unix_reporter.display().to_string())
                ),
                "command_windows": format!(
                    "{} {arguments}",
                    cmd_command_word(&windows_reporter.display().to_string())
                ),
                "timeout": timeout,
            }],
        });
        if *event == "PermissionRequest" {
            group["matcher"] = Value::String("*".to_string());
        }
        entries.push(group);
    }
    hooks.retain(|_, entries| !entries.as_array().is_some_and(Vec::is_empty));
    Ok(())
}

fn hooks_object(root: &mut Value) -> Result<&mut serde_json::Map<String, Value>> {
    let root = root
        .as_object_mut()
        .context("config root is not an object")?;
    root.entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .context("config key `hooks` is not an object")
}

fn hook_entries<'a>(
    hooks: &'a mut serde_json::Map<String, Value>,
    event: &str,
) -> Result<&'a mut Vec<Value>> {
    hooks
        .entry(event.to_string())
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .with_context(|| format!("hook event `{event}` is not an array"))
}

fn remove_owned_hooks(root: &mut Value, events: &[&str]) -> Result<()> {
    let root_object = root
        .as_object_mut()
        .context("config root is not an object")?;
    let Some(hooks) = root_object.get_mut("hooks") else {
        return Ok(());
    };
    let hooks = hooks
        .as_object_mut()
        .context("config key `hooks` is not an object")?;
    for event in events {
        let Some(entries) = hooks.get_mut(*event) else {
            continue;
        };
        let entries = entries
            .as_array_mut()
            .with_context(|| format!("hook event `{event}` is not an array"))?;
        strip_owned_handlers(entries);
    }
    hooks.retain(|_, entries| !entries.as_array().is_some_and(Vec::is_empty));
    if hooks.is_empty() {
        root_object.remove("hooks");
    }
    Ok(())
}

fn is_owned_group(group: &Value) -> bool {
    group.get(MANAGED_MARKER).and_then(Value::as_bool) == Some(true)
        || group
            .get("hooks")
            .and_then(Value::as_array)
            .is_some_and(|hooks| hooks.iter().any(is_owned_hook))
}

fn is_owned_hook(hook: &Value) -> bool {
    ["command", "command_windows", "commandWindows"]
        .iter()
        .filter_map(|key| hook.get(*key).and_then(Value::as_str))
        .any(is_paneflow_reporter_command)
}

fn strip_owned_handlers(entries: &mut Vec<Value>) {
    entries.retain_mut(|entry| {
        let Some(group) = entry.as_object_mut() else {
            return true;
        };
        let marked = group.get(MANAGED_MARKER).and_then(Value::as_bool) == Some(true);
        if marked {
            group.remove(MANAGED_MARKER);
        }
        let Some(hooks) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
            return !marked;
        };
        let before = hooks.len();
        hooks.retain(|hook| !is_owned_hook(hook));
        !(hooks.is_empty() && (marked || hooks.len() < before))
    });
}

fn is_paneflow_reporter_command(command: &str) -> bool {
    command.contains(HOOK_HELPER) || command.contains(RESUME_HELPER)
}

pub fn remove_legacy_project_hooks(
    project_dirs: &[PathBuf],
) -> Vec<(PathBuf, std::result::Result<(), String>)> {
    let mut results = Vec::new();
    for dir in project_dirs {
        let path = dir.join(".claude").join("settings.local.json");
        if !path.is_file() {
            continue;
        }
        match remove_legacy_project_hooks_at(&path) {
            Ok(false) => {}
            Ok(true) => results.push((path, Ok(()))),
            Err(error) => results.push((path, Err(format_error(error)))),
        }
    }
    results
}

fn remove_legacy_project_hooks_at(path: &Path) -> Result<bool> {
    io::with_config_lock(path, || {
        let mut root = merge::read_json_or_default(path)?;
        if !paneflow_agent_config::claude_hooks::remove_hooks_lenient(&mut root) {
            return Ok(false);
        }
        io::write_if_changed_unlocked(path, &merge::json_to_bytes(&root)?)?;
        Ok(true)
    })
}

fn refuse_symlink(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            bail!("refused: {} is a symlink", path.display())
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| format!("inspect {}", path.display())),
    }
}

fn format_error(error: anyhow::Error) -> String {
    format!("{error:#}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, ConfigPaths, IntegrationBinaries) {
        let directory = tempfile::tempdir().expect("temp directory");
        let root = directory.path();
        let bin = root.join("paneflow-home").join("bin");
        std::fs::create_dir_all(&bin).expect("bin directory");
        let hook_binary = bin.join(if cfg!(windows) {
            "paneflow-ai-hook.exe"
        } else {
            "paneflow-ai-hook"
        });
        std::fs::write(&hook_binary, b"hook").expect("hook binary");
        std::fs::write(bin.join(format!("{RESUME_HELPER}{EXE_SUFFIX}")), b"resume")
            .expect("resume binary");
        let paths = ConfigPaths {
            marker_home: root.join("paneflow-home"),
            marker_dir: root.join("paneflow-home").join("integrations"),
            launch_time_evidence: true,
            claude_skills: root.join("claude").join("skills"),
            agents_skills: Some(root.join(".agents").join("skills")),
            claude_settings: root.join("claude").join("settings.json"),
            claude_global: root.join(".claude.json"),
            codex_hooks: root.join("codex").join("hooks.json"),
            codex_config: root.join("codex").join("config.toml"),
            antigravity_hooks: Some(root.join(".gemini").join("config").join("hooks.json")),
            plan_limits: true,
            agent_prompts: false,
            session_naming: None,
        };
        (directory, paths, IntegrationBinaries { hook_binary })
    }

    #[test]
    fn the_installed_reporter_script_has_unix_line_ends_whatever_the_checkout() {
        let home = tempfile::tempdir().unwrap();
        let script = write_unix_reporter(&home.path().join("paneflow-ai-hook")).unwrap();
        assert!(!std::fs::read(script).unwrap().contains(&b'\r'));
    }

    #[test]
    fn only_claude_code_codex_grok_vibe_goose_fx_and_antigravity_have_an_installer() {
        let installers: Vec<_> = RUNTIMES
            .iter()
            .filter(|runtime| has_installer(runtime))
            .map(|runtime| runtime.slug)
            .collect();
        assert_eq!(
            installers,
            [
                "claude-code",
                "codex",
                "grok",
                "vibe",
                "goose",
                "fx",
                "antigravity"
            ]
        );
        let (_directory, paths, binaries) = fixture();
        for slug in ["gemini", "muse-code", "opencode", "hermes"] {
            let runtime = runtime_by_slug(slug).expect("runtime");
            let summary = runtime.integration.summary.to_ascii_lowercase();
            assert!(
                !summary.contains("hook") && !summary.contains("install"),
                "{slug}: {summary}"
            );
            assert!(
                install_integration_at(&paths, slug, &binaries, None, InstallMode::default())
                    .is_err(),
                "{slug}"
            );
        }
    }

    #[test]
    fn the_antigravity_status_names_its_turn_status_and_its_hook_resume() {
        let (_directory, paths, _binaries) = fixture();
        let antigravity = list_integrations_in(&paths)
            .into_iter()
            .find(|status| status.slug == "antigravity")
            .expect("antigravity is listed");
        assert_eq!(
            antigravity.summary,
            "Paneflow shows Antigravity's turn status from the OSC 7501 reports agy sends, and resumes the exact conversation after a host loss through OSC 7577 once its Paneflow hook is installed."
        );
    }

    #[test]
    fn claude_install_is_idempotent_and_preserves_foreign_entries() {
        let (_directory, paths, binaries) = fixture();
        std::fs::create_dir_all(paths.claude_settings.parent().expect("parent"))
            .expect("config directory");
        std::fs::write(
            &paths.claude_settings,
            br#"{"theme":"dark","hooks":{"Stop":[{"hooks":[{"type":"command","command":"my-hook"}]}]}}"#,
        )
        .expect("foreign config");
        install_integration_at(
            &paths,
            "claude-code",
            &binaries,
            None,
            InstallMode::default(),
        )
        .expect("install");
        let first = std::fs::read(&paths.claude_settings).expect("first config");
        install_integration_at(
            &paths,
            "claude-code",
            &binaries,
            None,
            InstallMode::default(),
        )
        .expect("reinstall");
        let second = std::fs::read(&paths.claude_settings).expect("second config");
        assert_eq!(first, second);
        let root: Value = serde_json::from_slice(&first).expect("valid JSON");
        assert_eq!(root["theme"], "dark");
        assert!(root["hooks"]["Stop"].as_array().is_some_and(|entries| {
            entries
                .iter()
                .any(|entry| entry["hooks"][0]["command"] == "my-hook")
        }));
        let permission = root["hooks"]["PermissionRequest"]
            .as_array()
            .and_then(|entries| entries.last())
            .expect("permission group");
        assert_eq!(permission["matcher"], "*");
        assert_eq!(permission["hooks"][0]["args"], json!(["PermissionRequest"]));
        assert_eq!(permission["hooks"][0]["async"], false);
        let question = root["hooks"]["PreToolUse"]
            .as_array()
            .and_then(|entries| entries.last())
            .expect("AskUserQuestion group");
        assert_eq!(question["matcher"], "AskUserQuestion");
        assert_eq!(question["hooks"][0]["args"], json!(["PreToolUse"]));
    }

    fn with_launch_time_install_evidence(paths: &ConfigPaths) {
        std::fs::create_dir_all(paths.launch_time_hooks_evidence()).expect("lease directory");
        std::fs::create_dir_all(paths.claude_settings.parent().expect("parent"))
            .expect("claude config directory");
    }

    #[test]
    fn an_upgrade_from_launch_time_hooks_adopts_the_detected_runtime_without_user_action() {
        let (_directory, paths, binaries) = fixture();
        with_launch_time_install_evidence(&paths);

        let results = adopt_and_refresh_installed_at(&paths, &binaries, InstallMode::default());

        assert!(
            results
                .iter()
                .any(|(slug, result)| slug == "claude-code" && result.is_ok()),
            "{results:?}"
        );
        let marker: Value =
            serde_json::from_slice(&std::fs::read(paths.marker("claude-code")).expect("marker"))
                .expect("marker JSON");
        assert_eq!(marker["adopted_from"], LAUNCH_TIME_HOOKS_ADOPTION);
        let settings = std::fs::read_to_string(&paths.claude_settings).expect("settings");
        assert!(settings.contains("paneflow-ai-hook"), "{settings}");
        assert!(paths.launch_time_adoption_record().is_file());
    }

    #[test]
    fn a_removed_integration_stays_removed_after_the_launch_time_adoption() {
        let (_directory, paths, binaries) = fixture();
        with_launch_time_install_evidence(&paths);
        adopt_and_refresh_installed_at(&paths, &binaries, InstallMode::default());
        remove_integration_at(&paths, "claude-code").expect("remove");

        adopt_and_refresh_installed_at(&paths, &binaries, InstallMode::default());

        assert!(!paths.marker("claude-code").exists());
    }

    #[test]
    fn a_machine_that_never_ran_launch_time_hooks_adopts_nothing() {
        let (_directory, paths, binaries) = fixture();
        std::fs::create_dir_all(paths.claude_settings.parent().expect("parent"))
            .expect("claude config directory");

        let results = adopt_and_refresh_installed_at(&paths, &binaries, InstallMode::default());

        assert!(results.is_empty(), "{results:?}");
        assert!(!paths.marker("claude-code").exists());
    }

    #[test]
    fn adoption_rewrites_every_legacy_event_including_ones_it_no_longer_manages() {
        let (_directory, paths, binaries) = fixture();
        std::fs::create_dir_all(paths.claude_settings.parent().expect("parent"))
            .expect("config directory");
        std::fs::write(
            &paths.claude_settings,
            br#"{"hooks":{"PostToolUse":[{"_paneflow_managed":true,"hooks":[{"type":"command","command":"powershell.exe -NoProfile -Command C:/x/paneflow-ai-hook PostToolUse","timeout":5}]},{"hooks":[{"type":"command","command":"keep-me"}]}]}}"#,
        )
        .expect("legacy config");
        install_integration_at(
            &paths,
            "claude-code",
            &binaries,
            Some(UNMARKED_HOOKS_ADOPTION),
            InstallMode::default(),
        )
        .expect("adopt");
        let root: Value =
            serde_json::from_slice(&std::fs::read(&paths.claude_settings).expect("settings"))
                .expect("settings JSON");
        let post_tool_use = root["hooks"]["PostToolUse"]
            .as_array()
            .expect("the foreign PostToolUse entry survives");
        assert_eq!(post_tool_use.len(), 1);
        assert_eq!(post_tool_use[0]["hooks"][0]["command"], "keep-me");
        assert!(
            !std::fs::read_to_string(&paths.claude_settings)
                .expect("settings text")
                .contains("powershell.exe"),
            "no shell-form Paneflow reporter survives adoption"
        );
        remove_integration_at(&paths, "claude-code").expect("remove");
        let root: Value =
            serde_json::from_slice(&std::fs::read(&paths.claude_settings).expect("settings"))
                .expect("settings JSON");
        assert_eq!(
            root["hooks"]["PostToolUse"][0]["hooks"][0]["command"],
            "keep-me"
        );
    }

    #[test]
    fn codex_install_preserves_toml_comments_and_is_byte_stable() {
        let (_directory, paths, binaries) = fixture();
        std::fs::create_dir_all(paths.codex_config.parent().expect("parent"))
            .expect("config directory");
        std::fs::write(
            &paths.codex_config,
            "# keep\nmodel = \"gpt-6\"\n\n[mcp_servers.other]\ncommand = \"other\"\n",
        )
        .expect("foreign config");
        install_integration_at(&paths, "codex", &binaries, None, InstallMode::default())
            .expect("install");
        let hooks = std::fs::read(&paths.codex_hooks).expect("hooks");
        let config = std::fs::read(&paths.codex_config).expect("config");
        install_integration_at(&paths, "codex", &binaries, None, InstallMode::default())
            .expect("reinstall");
        assert_eq!(
            hooks,
            std::fs::read(&paths.codex_hooks).expect("hooks again")
        );
        assert_eq!(
            config,
            std::fs::read(&paths.codex_config).expect("config again")
        );
        let text = String::from_utf8(config).expect("UTF-8");
        assert!(text.contains("# keep"));
        assert!(text.contains("mcp_servers.other"));
        assert!(!text.contains("env ="));
        let root: Value = serde_json::from_slice(&hooks).expect("hooks JSON");
        assert_eq!(root["hooks"]["Interrupt"][0]["hooks"][0]["timeout"], 1);
        assert_eq!(root["hooks"]["SessionEnd"][0]["hooks"][0]["timeout"], 1);
        assert!(root.get("notify").is_none());
    }

    #[test]
    fn the_worker_refresh_rewrites_the_codex_hooks_and_never_touches_config_toml() {
        let (_directory, paths, binaries) = fixture();
        install_integration_at(&paths, "codex", &binaries, None, InstallMode::default())
            .expect("install");
        assert!(
            !paths.codex_config.exists(),
            "the install writes no MCP entry"
        );
        let user = "# user\nmodel = \"gpt-6\"\n\n[mcp_servers.other]\ncommand = \"other\"\n";
        std::fs::write(&paths.codex_config, user).expect("user config");
        std::fs::write(&paths.codex_hooks, b"{}").expect("hooks wiped by the user");

        let results = adopt_and_refresh_installed_at(&paths, &binaries, InstallMode::default());

        assert!(
            results
                .iter()
                .any(|(slug, result)| slug == "codex" && result.is_ok()),
            "{results:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&paths.codex_config).expect("config"),
            user
        );
        let hooks: Value =
            serde_json::from_slice(&std::fs::read(&paths.codex_hooks).expect("hooks"))
                .expect("hooks JSON");
        assert!(hooks["hooks"]["Stop"].is_array(), "{hooks}");
    }

    #[test]
    fn a_reporter_path_keeps_the_windows_executable_suffix_of_the_hook_command() {
        assert_eq!(
            reporter_path(r#""C:\Users\a\.paneflow\bin\paneflow-ai-hook.exe" claude stop"#),
            Some(PathBuf::from(
                r"C:\Users\a\.paneflow\bin\paneflow-ai-hook.exe"
            ))
        );
        assert_eq!(
            reporter_path("'/home/a/.paneflow/bin/paneflow-ai-hook' claude stop"),
            Some(PathBuf::from("/home/a/.paneflow/bin/paneflow-ai-hook"))
        );
    }

    #[test]
    fn codex_hook_commands_quote_only_a_reporter_path_that_needs_it() {
        let (_directory, paths, binaries) = fixture();
        install_integration_at(&paths, "codex", &binaries, None, InstallMode::default())
            .expect("install");
        let plain: Value =
            serde_json::from_slice(&std::fs::read(&paths.codex_hooks).expect("hooks")).unwrap();
        let hook = &plain["hooks"]["SessionStart"][0]["hooks"][0];
        assert_eq!(
            hook["command_windows"],
            format!("{} SessionStart", binaries.hook_binary.display()),
            "a path without special characters keeps the command Codex already approved"
        );
        assert!(!hook["command"].as_str().unwrap().starts_with('\''));

        let spaced = tempfile::tempdir().expect("temp directory");
        let bin = spaced.path().join("Jean Dupont").join("bin");
        std::fs::create_dir_all(&bin).expect("bin directory");
        let hook_binary = bin.join(if cfg!(windows) {
            "paneflow-ai-hook.exe"
        } else {
            "paneflow-ai-hook"
        });
        std::fs::write(&hook_binary, b"hook").expect("hook binary");
        let spaced_binaries = IntegrationBinaries {
            hook_binary: hook_binary.clone(),
        };
        std::fs::write(spaced_binaries.resume_binary(), b"resume").expect("resume binary");
        install_integration_at(
            &paths,
            "codex",
            &spaced_binaries,
            None,
            InstallMode {
                force: true,
                debug_build: false,
            },
        )
        .expect("reinstall");
        let quoted: Value =
            serde_json::from_slice(&std::fs::read(&paths.codex_hooks).expect("hooks")).unwrap();
        let groups = quoted["hooks"]["SessionStart"].as_array().unwrap();
        assert_eq!(
            groups.len(),
            2,
            "the old handlers were replaced, not duplicated"
        );
        let hook = &groups[0]["hooks"][0];
        assert_eq!(
            hook["command_windows"],
            format!("\"{}\" SessionStart", hook_binary.display())
        );
        let command = hook["command"].as_str().unwrap();
        assert!(
            command.starts_with('\'') && command.ends_with("' SessionStart"),
            "{command}"
        );
        let program = paneflow_agent_config::claude_hooks::command_program_token(command)
            .expect("program token");
        assert!(
            program.contains("Jean Dupont") && program.ends_with("paneflow-ai-hook.sh"),
            "{program}"
        );
    }

    #[test]
    fn codex_adoption_drops_the_retired_legacy_event_and_keeps_foreign_entries() {
        let (_directory, paths, binaries) = fixture();
        std::fs::create_dir_all(paths.codex_hooks.parent().expect("parent"))
            .expect("config directory");
        std::fs::write(
            &paths.codex_hooks,
            br#"{"hooks":{"PostToolUse":[{"_paneflow_managed":true,"hooks":[{"type":"command","command":"/old/bin/paneflow-ai-hook PostToolUse"}]},{"hooks":[{"type":"command","command":"keep-me"}]}]}}"#,
        )
        .expect("legacy config");
        assert!(owned_hooks_present(
            &paths,
            runtime_by_slug("codex").expect("runtime")
        ));
        install_integration_at(
            &paths,
            "codex",
            &binaries,
            Some(UNMARKED_HOOKS_ADOPTION),
            InstallMode::default(),
        )
        .expect("adopt");
        let root: Value =
            serde_json::from_slice(&std::fs::read(&paths.codex_hooks).expect("hooks"))
                .expect("hooks JSON");
        let post_tool_use = root["hooks"]["PostToolUse"]
            .as_array()
            .expect("the foreign PostToolUse entry survives");
        assert_eq!(post_tool_use.len(), 1);
        assert_eq!(post_tool_use[0]["hooks"][0]["command"], "keep-me");
        remove_integration_at(&paths, "codex").expect("remove");
        let root: Value =
            serde_json::from_slice(&std::fs::read(&paths.codex_hooks).expect("hooks"))
                .expect("hooks JSON");
        assert_eq!(
            root["hooks"]["PostToolUse"][0]["hooks"][0]["command"],
            "keep-me"
        );
    }

    #[test]
    fn remove_keeps_foreign_hooks_and_reporter_assets() {
        let (_directory, paths, binaries) = fixture();
        install_integration_at(
            &paths,
            "claude-code",
            &binaries,
            None,
            InstallMode::default(),
        )
        .expect("install");
        let reporter = binaries
            .hook_binary
            .parent()
            .expect("bin")
            .join("paneflow-ai-hook.sh");
        remove_integration_at(&paths, "claude-code").expect("remove");
        assert!(reporter.exists());
        assert_eq!(
            status_for(
                runtime_by_slug("claude-code").expect("runtime"),
                Some(&paths)
            )
            .state,
            IntegrationState::NotInstalled
        );
    }

    #[test]
    fn a_legacy_hook_install_is_recorded_as_adopted() {
        let (_directory, paths, binaries) = fixture();
        std::fs::create_dir_all(paths.claude_settings.parent().expect("parent"))
            .expect("config directory");
        std::fs::write(
            &paths.claude_settings,
            br#"{"hooks":{"Stop":[{"_paneflow_managed":true,"hooks":[{"command":"paneflow-ai-hook Stop"}]}]}}"#,
        )
        .expect("legacy config");
        assert!(owned_hooks_present(
            &paths,
            runtime_by_slug("claude-code").expect("runtime")
        ));
        install_integration_at(
            &paths,
            "claude",
            &binaries,
            Some(UNMARKED_HOOKS_ADOPTION),
            InstallMode::default(),
        )
        .expect("adopt");
        let marker: Value =
            serde_json::from_slice(&std::fs::read(paths.marker("claude-code")).expect("marker"))
                .expect("marker JSON");
        assert_eq!(marker["adopted_from"], UNMARKED_HOOKS_ADOPTION);
    }

    #[test]
    fn concurrent_installs_serialize_to_the_same_files_as_one_install() {
        let (_directory, paths, binaries) = fixture();
        let first_paths = paths.clone();
        let first_binaries = binaries.clone();
        let first = std::thread::spawn(move || {
            install_integration_at(
                &first_paths,
                "codex",
                &first_binaries,
                None,
                InstallMode::default(),
            )
        });
        let second_paths = paths.clone();
        let second_binaries = binaries.clone();
        let second = std::thread::spawn(move || {
            install_integration_at(
                &second_paths,
                "codex",
                &second_binaries,
                None,
                InstallMode::default(),
            )
        });
        first.join().expect("first thread").expect("first install");
        second
            .join()
            .expect("second thread")
            .expect("second install");
        let hooks = std::fs::read(&paths.codex_hooks).expect("hooks");
        install_integration_at(&paths, "codex", &binaries, None, InstallMode::default())
            .expect("single install");
        assert_eq!(
            hooks,
            std::fs::read(&paths.codex_hooks).expect("hooks again")
        );
        assert!(!paths.codex_config.exists());
    }

    fn link_to(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).expect("symlink");
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(target, link).expect("symlink");
    }

    fn is_link(path: &Path) -> bool {
        std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
    }

    #[test]
    fn symlinked_configs_are_written_through_and_stay_symlinks() {
        let (_directory, paths, binaries) = fixture();
        std::fs::create_dir_all(paths.claude_settings.parent().expect("parent"))
            .expect("config directory");
        let dotfiles = paths.marker_home.join("dotfiles");
        std::fs::create_dir_all(&dotfiles).expect("dotfiles");
        let settings_target = dotfiles.join("settings.json");
        std::fs::write(&settings_target, br#"{"keep":true}"#).expect("settings target");
        link_to(&settings_target, &paths.claude_settings);

        install_integration_at(
            &paths,
            "claude-code",
            &binaries,
            None,
            InstallMode::default(),
        )
        .expect("install through the symlinks");

        assert!(is_link(&paths.claude_settings));
        let settings: Value =
            serde_json::from_slice(&std::fs::read(&settings_target).expect("settings"))
                .expect("settings JSON");
        assert_eq!(settings["keep"], json!(true));
        assert!(settings["hooks"]["Stop"].is_array());
    }

    fn other_home(paths: &ConfigPaths, name: &str) -> IntegrationBinaries {
        let bin = paths
            .marker_home
            .parent()
            .expect("root")
            .join(name)
            .join("bin");
        std::fs::create_dir_all(&bin).expect("other bin");
        let binaries = IntegrationBinaries {
            hook_binary: bin.join(format!("{HOOK_HELPER}{EXE_SUFFIX}")),
        };
        std::fs::write(&binaries.hook_binary, b"hook").expect("other hook");
        std::fs::write(binaries.resume_binary(), b"resume").expect("other resume");
        binaries
    }

    #[test]
    fn a_second_home_refuses_to_take_over_the_first_homes_entries_without_force() {
        let (_directory, paths, binaries) = fixture();
        let release_home = paths
            .marker_home
            .parent()
            .expect("root")
            .join("release-home");
        let release = ConfigPaths {
            marker_home: release_home.clone(),
            marker_dir: release_home.join("integrations"),
            ..paths.clone()
        };
        let release_binaries = other_home(&paths, "release-home");
        for slug in ["claude-code", "codex"] {
            install_integration_at(
                &release,
                slug,
                &release_binaries,
                None,
                InstallMode::default(),
            )
            .expect("release install");
        }
        let settings = std::fs::read(&paths.claude_settings).expect("settings");
        let codex_hooks = std::fs::read(&paths.codex_hooks).expect("codex hooks");

        for (slug, debug_build) in [
            ("claude-code", false),
            ("codex", false),
            ("claude-code", true),
        ] {
            let error = install_integration_at(
                &paths,
                slug,
                &binaries,
                None,
                InstallMode {
                    force: false,
                    debug_build,
                },
            )
            .expect_err("a foreign live home is not overwritten");
            let message = format!("{error:#}");
            assert!(
                message.contains(&release_home.display().to_string()),
                "{message}"
            );
            assert!(
                message.contains(&paths.marker_home.display().to_string()),
                "{message}"
            );
            assert!(message.contains("--force"), "{message}");
        }
        assert_eq!(
            std::fs::read(&paths.claude_settings).expect("settings"),
            settings
        );
        assert_eq!(
            std::fs::read(&paths.codex_hooks).expect("codex hooks"),
            codex_hooks
        );
        assert!(!paths.marker("claude-code").exists());

        install_integration_at(
            &paths,
            "claude-code",
            &binaries,
            None,
            InstallMode {
                force: true,
                debug_build: true,
            },
        )
        .expect("--force takes the entries over");
        let settings: Value =
            serde_json::from_slice(&std::fs::read(&paths.claude_settings).expect("settings"))
                .expect("settings JSON");
        assert_eq!(
            hook_reporters(&settings),
            std::slice::from_ref(&binaries.hook_binary)
        );
        install_integration_at(
            &release,
            "claude-code",
            &release_binaries,
            None,
            InstallMode::default(),
        )
        .expect_err("the release home now leaves the second home's entries alone");
    }

    #[test]
    fn an_invalid_settings_file_writes_nothing_and_names_the_file() {
        let (_directory, paths, binaries) = fixture();
        std::fs::create_dir_all(paths.claude_settings.parent().expect("parent"))
            .expect("config directory");
        std::fs::write(&paths.claude_settings, b"{ not json").expect("invalid settings");
        let error = install_integration_at(
            &paths,
            "claude-code",
            &binaries,
            None,
            InstallMode::default(),
        )
        .expect_err("invalid settings refused");
        assert!(
            format!("{error:#}").contains(&paths.claude_settings.display().to_string()),
            "{error:#}"
        );
        assert_eq!(
            std::fs::read(&paths.claude_settings).expect("settings after"),
            b"{ not json"
        );
        assert!(!paths.claude_global.exists());
        assert!(!paths.marker("claude-code").exists());
        assert!(!binaries
            .hook_binary
            .parent()
            .expect("bin")
            .join("paneflow-ai-hook.sh")
            .exists());
    }

    fn conductor_skill_path(paths: &ConfigPaths) -> PathBuf {
        paths.claude_skills.join(CONDUCTOR_SKILL).join("SKILL.md")
    }

    fn install_claude(paths: &ConfigPaths, binaries: &IntegrationBinaries) -> IntegrationStatus {
        install_integration_at(paths, "claude-code", binaries, None, InstallMode::default())
            .expect("install")
    }

    #[test]
    fn a_hooks_install_with_no_bridge_writes_no_mcp_entry_and_leaves_claude_json_alone() {
        let (_directory, paths, binaries) = fixture();
        assert!(!binaries
            .hook_binary
            .with_file_name(format!("paneflow-mcp{EXE_SUFFIX}"))
            .exists());
        std::fs::write(&paths.claude_global, br#"{"zeta":1,"alpha":2}"#).expect("claude.json");

        let status = install_claude(&paths, &binaries);

        assert_eq!(status.state, IntegrationState::Installed);
        assert!(status.notes.is_empty(), "{:?}", status.notes);
        let settings = read_settings(&paths);
        assert!(settings["hooks"]["Stop"].is_array(), "{settings}");
        assert_eq!(
            settings["statusLine"]["command"],
            json!(expected_status_line(&binaries))
        );
        assert!(conductor_skill_path(&paths).is_file());
        assert_eq!(
            std::fs::read(&paths.claude_global).expect("claude.json"),
            br#"{"zeta":1,"alpha":2}"#
        );

        std::fs::write(&paths.claude_global, b"{ broken").expect("invalid claude.json");
        let status = install_claude(&paths, &binaries);
        assert_eq!(status.state, IntegrationState::Installed);
        assert_eq!(
            std::fs::read(&paths.claude_global).expect("claude.json after"),
            b"{ broken"
        );
    }

    #[test]
    fn installed_hooks_without_any_mcp_entry_are_reported_installed() {
        let (_directory, paths, binaries) = fixture();
        for slug in ["claude-code", "codex"] {
            install_integration_at(&paths, slug, &binaries, None, InstallMode::default())
                .expect("install");
        }
        assert!(!paths.claude_global.exists());
        assert!(!paths.codex_config.exists());
        let listed = list_integrations_in(&paths);
        for slug in ["claude-code", "codex"] {
            let status = listed
                .iter()
                .find(|status| status.slug == slug)
                .expect("listed");
            assert_eq!(status.state, IntegrationState::Installed, "{slug}");
        }
    }

    #[test]
    fn the_conductor_skill_is_installed_versioned_only_where_the_runtime_declares_a_skills_dir() {
        let (_directory, paths, binaries) = fixture();
        let status = install_claude(&paths, &binaries);
        assert!(status.notes.is_empty(), "{:?}", status.notes);
        let skill = std::fs::read_to_string(conductor_skill_path(&paths)).expect("skill");
        let frontmatter = skill
            .strip_prefix("---\n")
            .and_then(|rest| rest.split_once("\n---\n"))
            .expect("frontmatter")
            .0;
        assert!(
            frontmatter.starts_with("name: paneflow-conductor\n"),
            "{frontmatter}"
        );
        assert!(
            frontmatter.contains(&format!(
                "  paneflow-version: \"{}\"",
                env!("CARGO_PKG_VERSION")
            )),
            "{frontmatter}"
        );
        assert!(skill.contains("# Paneflow conductor"));

        let codex_status =
            install_integration_at(&paths, "codex", &binaries, None, InstallMode::default())
                .expect("codex install");
        assert!(codex_status.notes.is_empty(), "{:?}", codex_status.notes);
        let codex = runtime_by_slug("codex").expect("codex");
        assert_eq!(codex.integration.skills_dir, Some(RuntimeSkillsDir::Agents));
        let agents_copy = paths
            .agents_skills
            .as_ref()
            .expect("agents skills")
            .join(CONDUCTOR_SKILL)
            .join("SKILL.md");
        assert_eq!(paths.conductor_skill(codex), Some(agents_copy.clone()));
        assert_eq!(
            std::fs::read_to_string(&agents_copy).expect("codex copy"),
            versioned_conductor_skill()
        );
        let opencode = runtime_by_slug("opencode").expect("opencode");
        assert_eq!(paths.conductor_skill(opencode), None);
    }

    #[test]
    fn the_conductor_skill_reads_the_installed_binaries_guide() {
        let skill = CONDUCTOR_SKILL_SOURCE.replace("\r\n", "\n");
        assert!(skill.contains("paneflow api guide"));
        for name in [
            "paneflow send",
            "paneflow do",
            "list_panes",
            "read_pane",
            "search_pane",
            "write_pane",
            "ask_human",
            "list_actions",
            "run_action",
            "paneflow mcp",
            "MCP",
            "untrusted",
            "--raw",
        ] {
            assert!(!skill.contains(name), "still names {name:?}");
        }
    }

    #[test]
    fn the_codex_copy_keeps_a_user_edit_and_is_removed_only_when_it_matches_the_record() {
        let (_directory, paths, binaries) = fixture();
        let install_codex = || {
            install_integration_at(&paths, "codex", &binaries, None, InstallMode::default())
                .expect("codex install")
        };
        install_codex();
        let skill = paths
            .agents_skills
            .as_ref()
            .expect("agents skills")
            .join(CONDUCTOR_SKILL)
            .join("SKILL.md");
        assert!(paths.skill_record("codex").is_file());

        std::fs::write(&skill, b"my own codex notes\n").expect("user edit");
        let status = install_codex();
        assert_eq!(status.notes.len(), 1, "{:?}", status.notes);
        assert!(
            status.notes[0].contains("kept your modified"),
            "{:?}",
            status.notes
        );
        let removed = remove_integration_at(&paths, "codex").expect("remove");
        assert_eq!(removed.notes.len(), 1, "{:?}", removed.notes);
        assert_eq!(
            std::fs::read(&skill).expect("kept"),
            b"my own codex notes\n"
        );

        std::fs::remove_file(&skill).expect("user deletes the copy");
        install_codex();
        assert!(skill.is_file());
        let removed = remove_integration_at(&paths, "codex").expect("remove");
        assert!(removed.notes.is_empty(), "{:?}", removed.notes);
        assert!(!skill.exists());
        assert!(!paths.skill_record("codex").exists());
    }

    #[test]
    fn an_update_replaces_only_an_unmodified_skill_and_remove_keeps_a_modified_one() {
        let (_directory, paths, binaries) = fixture();
        install_claude(&paths, &binaries);
        let skill = conductor_skill_path(&paths);
        std::fs::write(
            &skill,
            b"---\nname: paneflow-conductor\n---\nolder release copy\n",
        )
        .expect("older copy");
        write_skill_record(
            &paths,
            "claude-code",
            &skill,
            b"---\nname: paneflow-conductor\n---\nolder release copy\n",
        )
        .expect("older record");
        let status = install_claude(&paths, &binaries);
        assert!(status.notes.is_empty(), "{:?}", status.notes);
        assert_eq!(
            std::fs::read_to_string(&skill).expect("updated"),
            versioned_conductor_skill()
        );

        std::fs::write(&skill, b"my own conductor notes\n").expect("user edit");
        let status = install_claude(&paths, &binaries);
        assert_eq!(status.notes.len(), 1, "{:?}", status.notes);
        assert!(
            status.notes[0].contains("kept your modified"),
            "{:?}",
            status.notes
        );
        assert_eq!(
            std::fs::read(&skill).expect("kept"),
            b"my own conductor notes\n"
        );

        let removed = remove_integration_at(&paths, "claude-code").expect("remove");
        assert_eq!(removed.notes.len(), 1, "{:?}", removed.notes);
        assert_eq!(
            std::fs::read(&skill).expect("still kept"),
            b"my own conductor notes\n"
        );

        std::fs::remove_file(&skill).expect("user deletes the copy");
        install_claude(&paths, &binaries);
        assert!(skill.is_file());
        let removed = remove_integration_at(&paths, "claude-code").expect("remove");
        assert!(removed.notes.is_empty(), "{:?}", removed.notes);
        assert!(!skill.exists());
        assert!(!paths.skill_record("claude-code").exists());
    }

    #[test]
    fn account_skill_updates_keep_the_opt_in_until_it_is_explicitly_disabled() {
        let (_directory, mut paths, binaries) = fixture();
        let skill = conductor_skill_path(&paths);

        install_claude(&paths, &binaries);
        assert!(!std::fs::read_to_string(&skill)
            .unwrap()
            .contains("--session-naming"));

        paths.session_naming = Some(true);
        install_claude(&paths, &binaries);
        let enabled = std::fs::read_to_string(&skill).unwrap();
        assert!(enabled.contains("paneflow api guide --session-naming"));

        paths.session_naming = None;
        install_claude(&paths, &binaries);
        assert_eq!(std::fs::read_to_string(&skill).unwrap(), enabled);

        paths.session_naming = Some(false);
        install_claude(&paths, &binaries);
        assert!(!std::fs::read_to_string(&skill)
            .unwrap()
            .contains("--session-naming"));
    }

    #[test]
    fn an_unwritable_skills_dir_fails_only_the_skill() {
        let (_directory, paths, binaries) = fixture();
        std::fs::create_dir_all(paths.claude_skills.parent().expect("claude dir"))
            .expect("claude dir");
        std::fs::write(
            &paths.claude_skills,
            b"a file where the skills directory belongs",
        )
        .expect("blocker");
        let status = install_claude(&paths, &binaries);
        assert_eq!(status.state, IntegrationState::Installed);
        assert_eq!(status.notes.len(), 1, "{:?}", status.notes);
        assert!(
            status.notes[0].contains("skill was not installed"),
            "{:?}",
            status.notes
        );
        let settings: Value =
            serde_json::from_slice(&std::fs::read(&paths.claude_settings).expect("settings"))
                .expect("settings JSON");
        assert!(settings["hooks"]["Stop"].is_array());
        assert!(!paths.claude_global.exists());
        assert!(!paths.skill_record("claude-code").exists());
    }

    fn session_reporter_groups(root: &Value, key: &str) -> Vec<Value> {
        root["hooks"]["SessionStart"]
            .as_array()
            .expect("SessionStart")
            .iter()
            .filter(|group| {
                group["hooks"][0][key]
                    .as_str()
                    .is_some_and(|command| command.contains(RESUME_HELPER))
            })
            .cloned()
            .collect()
    }

    fn user_session_start_hook() -> Value {
        json!({"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "my-session-hook"}]}]}})
    }

    #[test]
    fn the_claude_install_adds_a_session_start_reporter_and_keeps_the_users_own_hook() {
        let (_directory, paths, binaries) = fixture();
        write_settings(&paths, &user_session_start_hook());
        install_claude(&paths, &binaries);
        install_claude(&paths, &binaries);
        let root = read_settings(&paths);
        let reporters = session_reporter_groups(&root, "command");
        assert_eq!(reporters.len(), 1, "{root}");
        let hook = &reporters[0]["hooks"][0];
        assert_eq!(
            hook["command"],
            binaries.resume_binary().display().to_string()
        );
        assert_eq!(hook["args"], json!(["program-resume", "claude-code"]));
        assert!(root["hooks"]["SessionStart"]
            .as_array()
            .expect("SessionStart")
            .iter()
            .any(|group| group["hooks"][0]["command"] == "my-session-hook"));
        remove_integration_at(&paths, "claude-code").expect("remove");
        let removed = read_settings(&paths);
        assert!(!removed.to_string().contains(RESUME_HELPER), "{removed}");
        assert_eq!(
            removed["hooks"]["SessionStart"][0]["hooks"][0]["command"],
            "my-session-hook"
        );
    }

    #[test]
    fn the_codex_install_adds_a_session_start_reporter_for_both_shells() {
        let (_directory, paths, binaries) = fixture();
        install_integration_at(&paths, "codex", &binaries, None, InstallMode::default())
            .expect("install");
        let root: Value =
            serde_json::from_slice(&std::fs::read(&paths.codex_hooks).expect("hooks"))
                .expect("JSON");
        let reporters = session_reporter_groups(&root, "command");
        assert_eq!(reporters.len(), 1, "{root}");
        let binary = binaries.resume_binary().display().to_string();
        let hook = &reporters[0]["hooks"][0];
        assert_eq!(
            hook["command"],
            format!("{} program-resume codex", sh_command_word(&binary))
        );
        assert_eq!(
            hook["command_windows"],
            format!("{} program-resume codex", cmd_command_word(&binary))
        );
    }

    #[test]
    fn a_settings_file_that_does_not_parse_is_left_unchanged_and_named() {
        let (_directory, paths, binaries) = fixture();
        std::fs::create_dir_all(paths.claude_settings.parent().expect("parent"))
            .expect("config directory");
        std::fs::write(&paths.claude_settings, b"{ not json").expect("invalid settings");
        let error = install_integration_at(
            &paths,
            "claude-code",
            &binaries,
            None,
            InstallMode::default(),
        )
        .expect_err("an unparsable settings file is refused");
        assert!(format!("{error:#}").contains("settings.json"), "{error:#}");
        assert_eq!(
            std::fs::read(&paths.claude_settings).expect("settings"),
            b"{ not json"
        );
    }

    #[test]
    fn a_refresh_adds_the_session_reporter_to_an_earlier_install() {
        let (_directory, paths, binaries) = fixture();
        install_claude(&paths, &binaries);
        let mut earlier = read_settings(&paths);
        earlier["hooks"]["SessionStart"]
            .as_array_mut()
            .expect("SessionStart")
            .retain(|group| !group.to_string().contains(RESUME_HELPER));
        write_settings(&paths, &earlier);
        assert!(session_reporter_groups(&read_settings(&paths), "command").is_empty());
        let results = adopt_and_refresh_installed_at(&paths, &binaries, InstallMode::default());
        assert!(
            results
                .iter()
                .any(|(slug, result)| slug == "claude-code" && result.is_ok()),
            "{results:?}"
        );
        assert_eq!(
            session_reporter_groups(&read_settings(&paths), "command").len(),
            1
        );
    }

    fn user_stop_hook() -> Value {
        json!({"theme": "dark", "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "my-hook"}]}]}})
    }

    fn write_settings(paths: &ConfigPaths, root: &Value) {
        std::fs::create_dir_all(paths.claude_settings.parent().expect("parent"))
            .expect("config directory");
        std::fs::write(
            &paths.claude_settings,
            merge::json_to_bytes(root).expect("bytes"),
        )
        .expect("settings");
    }

    fn read_settings(paths: &ConfigPaths) -> Value {
        serde_json::from_slice(&std::fs::read(&paths.claude_settings).expect("settings"))
            .expect("settings JSON")
    }

    fn settings_from_the_old_hooks_command(binaries: &IntegrationBinaries) -> Value {
        let mut root = user_stop_hook();
        let hooks = root["hooks"].as_object_mut().expect("hooks");
        for event in CLAUDE_EVENTS.iter().chain(CLAUDE_RETIRED_EVENTS) {
            hooks
                .entry(event.to_string())
                .or_insert_with(|| json!([]))
                .as_array_mut()
                .expect("event")
                .push(json!({
                    MANAGED_MARKER: true,
                    "hooks": [{
                        "type": "command",
                        "command": paneflow_agent_config::claude_hooks::render_hook_command(
                            &binaries.hook_binary,
                            event,
                        ),
                        "timeout": 5,
                    }],
                }));
        }
        root
    }

    fn settings_from_the_integrations_command(binaries: &IntegrationBinaries) -> Value {
        let (_directory, paths, _) = fixture();
        write_settings(&paths, &user_stop_hook());
        install_integration_at(
            &paths,
            "claude-code",
            binaries,
            None,
            InstallMode::default(),
        )
        .expect("install");
        let root = read_settings(&paths);
        assert_eq!(
            root["hooks"]
                .as_object()
                .expect("hooks")
                .values()
                .filter(|entries| entries
                    .as_array()
                    .is_some_and(|entries| entries.iter().any(is_owned_group)))
                .count(),
            CLAUDE_EVENTS.len()
        );
        root
    }

    #[test]
    fn hooks_from_either_command_converge_to_one_managed_set_and_keep_user_hooks() {
        let (_directory, paths, binaries) = fixture();
        let mut converged = Vec::new();
        for starting in [
            settings_from_the_old_hooks_command(&binaries),
            settings_from_the_integrations_command(&binaries),
        ] {
            write_settings(&paths, &starting);
            std::fs::remove_file(paths.marker("claude-code")).ok();
            install_integration_at(
                &paths,
                "claude-code",
                &binaries,
                None,
                InstallMode::default(),
            )
            .expect("install");
            let root = read_settings(&paths);
            assert_eq!(root["theme"], "dark");
            assert!(root["hooks"]["Stop"]
                .as_array()
                .is_some_and(|entries| entries
                    .iter()
                    .any(|entry| entry["hooks"][0]["command"] == "my-hook")));
            assert!(root["hooks"].get("PostToolUse").is_none());
            converged.push(root);
        }
        assert_eq!(converged[0], converged[1]);
    }

    #[test]
    fn user_handlers_sharing_a_group_with_paneflow_survive_install_and_removal() {
        let (_directory, paths, binaries) = fixture();
        let mut marked = json!({
            MANAGED_MARKER: true,
            "matcher": "Write",
            "hooks": [
                {"type": "command", "command": "/old/bin/paneflow-ai-hook.sh", "args": ["Stop"]},
                {"type": "command", "command": "my-hook"},
            ],
        });
        let unmarked = json!({
            "hooks": [
                {"type": "command", "command": "/old/bin/paneflow-ai-hook Notification"},
                {"type": "command", "command": "their-hook"},
            ],
        });
        write_settings(
            &paths,
            &json!({"hooks": {"Stop": [marked.clone()], "Notification": [unmarked]}}),
        );

        install_integration_at(
            &paths,
            "claude-code",
            &binaries,
            None,
            InstallMode::default(),
        )
        .expect("install");
        let installed = read_settings(&paths);
        install_integration_at(
            &paths,
            "claude-code",
            &binaries,
            None,
            InstallMode::default(),
        )
        .expect("reinstall");
        assert_eq!(read_settings(&paths), installed);
        let stop = installed["hooks"]["Stop"].as_array().expect("Stop");
        assert_eq!(stop.len(), 2);
        assert_eq!(stop[0]["matcher"], "Write");
        assert_eq!(
            stop[0]["hooks"],
            json!([{"type": "command", "command": "my-hook"}])
        );
        assert!(stop[0].get(MANAGED_MARKER).is_none());
        assert_eq!(stop[1][MANAGED_MARKER], true);

        remove_integration_at(&paths, "claude-code").expect("remove");
        marked
            .as_object_mut()
            .expect("group")
            .remove(MANAGED_MARKER);
        marked["hooks"].as_array_mut().expect("hooks").remove(0);
        assert_eq!(
            read_settings(&paths),
            json!({"hooks": {
                "Stop": [marked],
                "Notification": [{"hooks": [{"type": "command", "command": "their-hook"}]}],
            }})
        );
    }

    #[test]
    fn removal_from_either_starting_state_leaves_only_user_hooks() {
        let (_directory, paths, binaries) = fixture();
        for starting in [
            settings_from_the_old_hooks_command(&binaries),
            settings_from_the_integrations_command(&binaries),
        ] {
            write_settings(&paths, &starting);
            remove_integration_at(&paths, "claude-code").expect("remove");
            assert_eq!(read_settings(&paths), user_stop_hook());
        }
    }

    fn space_target(paths: &ConfigPaths, space: &str) -> IntegrationTarget {
        let root = paths.marker_home.parent().expect("root").join(space);
        IntegrationTarget::for_space(
            &paths.marker_home,
            space,
            Some(paneflow_agent_config::ClaudePaths {
                config_dir: root.join(".claude"),
                global_config: root.join(".claude").join(".claude.json"),
            }),
            Some(root.join(".codex")),
        )
    }

    fn reporter_events(settings: &Path) -> Vec<String> {
        let root: Value =
            serde_json::from_slice(&std::fs::read(settings).expect("settings")).expect("json");
        root["hooks"]
            .as_object()
            .expect("hooks")
            .iter()
            .filter(|(_, groups)| {
                groups
                    .as_array()
                    .is_some_and(|groups| groups.iter().any(is_owned_group))
            })
            .map(|(event, _)| event.clone())
            .collect()
    }

    #[test]
    fn a_space_target_installs_into_its_own_directories_and_markers() {
        let (_directory, paths, binaries) = fixture();
        let target = space_target(&paths, "550e8400-e29b-41d4-a716-446655440001");
        for slug in ["claude-code", "codex"] {
            install_target_integration(&target, slug, &binaries).expect("space install");
        }
        let claude = target.claude.clone().expect("claude");
        let events = reporter_events(&claude.settings());
        for event in [
            "UserPromptSubmit",
            "PreToolUse",
            "PermissionRequest",
            "Notification",
            "Stop",
        ] {
            assert!(
                events.iter().any(|e| e == event),
                "{event} reaches the reporter"
            );
        }
        assert!(target
            .codex_home
            .as_ref()
            .expect("codex")
            .join("hooks.json")
            .is_file());
        assert!(target.marker_dir.join("claude-code.json").is_file());
        assert!(target.marker_dir.join("codex.json").is_file());
        assert!(
            target.marker_dir.ends_with(Path::new(
                "integrations/spaces/550e8400-e29b-41d4-a716-446655440001"
            )),
            "{}",
            target.marker_dir.display()
        );
        assert!(
            !paths.marker("claude-code").exists(),
            "the default marker is untouched"
        );
        assert!(
            !paths.claude_settings.exists(),
            "the default directory is untouched"
        );
        let states: Vec<_> = list_target_integrations(&target)
            .into_iter()
            .map(|status| (status.slug, status.state))
            .collect();
        assert_eq!(
            states,
            vec![
                ("claude-code", IntegrationState::Installed),
                ("codex", IntegrationState::Installed)
            ]
        );
    }

    #[test]
    fn a_space_lists_and_installs_only_the_runtimes_whose_directory_it_moves() {
        let (_directory, paths, binaries) = fixture();
        let mut target = space_target(&paths, "space-claude-only");
        target.codex_home = None;
        let slugs: Vec<_> = list_target_integrations(&target)
            .into_iter()
            .map(|status| status.slug)
            .collect();
        assert_eq!(slugs, vec!["claude-code"]);
        let error = install_target_integration(&target, "codex", &binaries).unwrap_err();
        assert!(
            error.contains("keeps its default config directory"),
            "{error}"
        );
    }

    #[test]
    fn saving_a_space_mirrors_the_runtimes_installed_for_the_default_space() {
        let (_directory, paths, binaries) = fixture();
        let target = space_target(&paths, "space-mirror");
        let mut installed = list_integrations_in(&paths);
        for status in &mut installed {
            if status.slug == "claude-code" {
                status.state = IntegrationState::Installed;
            }
        }
        let results = mirror_installed_integrations(&installed, &target, &binaries);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].0, "claude-code");
        assert!(results[0].1.is_ok(), "{:?}", results[0].1);
        assert!(target.marker_dir.join("claude-code.json").is_file());
        assert!(!target.marker_dir.join("codex.json").exists());
    }

    #[test]
    fn spaces_sharing_a_directory_refresh_it_once_and_each_keep_a_marker() {
        let (_directory, paths, binaries) = fixture();
        let first = space_target(&paths, "space-a");
        let second = IntegrationTarget {
            marker_dir: paths
                .marker_home
                .join("integrations")
                .join("spaces")
                .join("space-b"),
            ..first.clone()
        };
        assert!(first.same_directories(&second));
        install_target_integration(&first, "claude-code", &binaries).expect("install");
        let results = refresh_target_integrations(&[first.clone(), second.clone()], &binaries);
        assert!(
            results.iter().all(|(_, result)| result.is_ok()),
            "{results:?}"
        );
        assert_eq!(
            results
                .iter()
                .filter(|(slug, _)| slug == "claude-code")
                .count(),
            2,
            "one refresh plus one marker for the space sharing the directory"
        );
        assert!(second.marker_dir.join("claude-code.json").is_file());
        assert_eq!(
            list_target_integrations(&second)[0].state,
            IntegrationState::Installed
        );
    }

    #[test]
    fn a_space_refresh_leaves_the_runtimes_it_does_not_move_to_the_default_space() {
        let (_directory, paths, binaries) = fixture();
        install_integration_at(&paths, "codex", &binaries, None, InstallMode::default())
            .expect("default codex install");
        let mut target = space_target(&paths, "space-claude-only");
        target.codex_home = None;
        let claude = target.claude.clone().expect("claude");
        let space_paths = ConfigPaths {
            marker_dir: target.marker_dir.clone(),
            marker_home: target.marker_dir.clone(),
            launch_time_evidence: false,
            claude_skills: claude.config_dir.join("skills"),
            claude_settings: claude.settings(),
            claude_global: claude.global_config.clone(),
            ..paths.clone()
        };
        install_integration_at(
            &space_paths,
            "claude-code",
            &binaries,
            None,
            InstallMode::default(),
        )
        .expect("space claude install");
        let results = adopt_and_refresh_runtimes_at(
            &space_paths,
            &binaries,
            InstallMode::default(),
            |runtime| target.covers(runtime),
        );
        let slugs: Vec<_> = results.iter().map(|(slug, _)| slug.as_str()).collect();
        assert_eq!(slugs, vec!["claude-code"]);
        assert!(
            !target.marker_dir.join("codex.json").exists(),
            "the default Codex hooks are not adopted into the space"
        );
        remove_integration_at(&paths, "codex").expect("default codex removal");
        adopt_and_refresh_runtimes_at(&space_paths, &binaries, InstallMode::default(), |runtime| {
            target.covers(runtime)
        });
        assert!(
            !owned_hooks_present(&paths, integration_runtime("codex").expect("codex")),
            "a later space refresh does not reinstall a removed default integration"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_space_directory_reports_the_cause_and_installs_once_writable() {
        use std::os::unix::fs::PermissionsExt;
        let (_directory, paths, binaries) = fixture();
        let target = space_target(&paths, "space-readonly");
        let claude_dir = target.claude.clone().expect("claude").config_dir;
        std::fs::create_dir_all(&claude_dir).expect("claude dir");
        std::fs::set_permissions(&claude_dir, std::fs::Permissions::from_mode(0o500))
            .expect("read only");
        if std::fs::write(claude_dir.join("probe"), b"").is_ok() {
            return;
        }
        let error = install_target_integration(&target, "claude-code", &binaries).unwrap_err();
        assert!(
            error.contains(&claude_dir.display().to_string()) || error.contains("ermission"),
            "{error}"
        );
        assert_eq!(
            list_target_integrations(&target)[0].state,
            IntegrationState::NotInstalled
        );
        std::fs::set_permissions(&claude_dir, std::fs::Permissions::from_mode(0o700))
            .expect("writable");
        install_target_integration(&target, "claude-code", &binaries).expect("retry");
    }

    fn expected_status_line(binaries: &IntegrationBinaries) -> String {
        let unix_reporter = binaries
            .hook_binary
            .parent()
            .expect("bin")
            .join("paneflow-ai-hook.sh");
        status_line_command(
            reporter_for_current_platform(&unix_reporter, &binaries.hook_binary),
            paneflow_agent_config::home_dir().as_deref(),
        )
    }

    fn try_install_claude(
        paths: &ConfigPaths,
        binaries: &IntegrationBinaries,
    ) -> Result<IntegrationStatus> {
        install_integration_at(paths, "claude-code", binaries, None, InstallMode::default())
    }

    fn status_line_state_of(
        settings: &Value,
    ) -> paneflow_agent_config::usage::status_line::StatusLineState {
        paneflow_agent_config::usage::status_line::status_line_state(settings)
    }

    #[test]
    fn claude_install_adds_a_managed_status_line_and_keeps_the_rest() {
        use paneflow_agent_config::usage::status_line::StatusLineState;
        let (_directory, paths, binaries) = fixture();
        write_settings(&paths, &user_stop_hook());
        install_claude(&paths, &binaries);
        let settings = read_settings(&paths);
        assert_eq!(
            settings["statusLine"],
            json!({
                "type": "command",
                "command": expected_status_line(&binaries),
                MANAGED_MARKER: true,
            })
        );
        assert!(expected_status_line(&binaries).ends_with(" StatusLine"));
        assert_eq!(settings["theme"], "dark");
        assert_eq!(
            settings["hooks"]["Stop"][0],
            user_stop_hook()["hooks"]["Stop"][0]
        );
        assert_eq!(status_line_state_of(&settings), StatusLineState::Managed);
    }

    #[test]
    fn claude_install_never_touches_a_foreign_status_line() {
        use paneflow_agent_config::usage::status_line::StatusLineState;
        let (_directory, paths, binaries) = fixture();
        let foreign = json!({"type": "command", "command": "bash ~/.claude/statusline.sh", "refreshInterval": 5});
        let mut starting = user_stop_hook();
        starting["statusLine"] = foreign.clone();
        write_settings(&paths, &starting);
        install_claude(&paths, &binaries);
        let settings = read_settings(&paths);
        assert_eq!(settings["statusLine"], foreign);
        assert_eq!(
            status_line_state_of(&settings),
            StatusLineState::ForeignStatusLine
        );
        remove_integration_at(&paths, "claude-code").expect("remove");
        assert_eq!(read_settings(&paths)["statusLine"], foreign);
    }

    #[test]
    fn claude_install_repoints_a_managed_status_line_from_an_old_reporter() {
        let (_directory, paths, binaries) = fixture();
        let mut starting = user_stop_hook();
        starting["statusLine"] = json!({
            "type": "command",
            "command": "/opt/old/bin/paneflow-ai-hook StatusLine",
            MANAGED_MARKER: true,
        });
        write_settings(&paths, &starting);
        install_claude(&paths, &binaries);
        assert_eq!(
            read_settings(&paths)["statusLine"]["command"],
            expected_status_line(&binaries)
        );
    }

    #[test]
    fn disabled_plan_limits_remove_the_managed_status_line_and_install_none() {
        let (_directory, paths, binaries) = fixture();
        write_settings(&paths, &user_stop_hook());
        install_claude(&paths, &binaries);
        assert!(read_settings(&paths).get("statusLine").is_some());

        std::fs::write(
            paneflow_home::config_path_in(&paths.marker_home),
            br#"{"usage": {"plan_limits": false}}"#,
        )
        .expect("paneflow.json");
        let resolved = ConfigPaths::resolve(paths.marker_home.clone()).expect("resolved paths");
        assert!(!resolved.plan_limits);
        let paths = ConfigPaths {
            plan_limits: resolved.plan_limits,
            ..paths
        };
        install_claude(&paths, &binaries);
        let settings = read_settings(&paths);
        assert!(settings.get("statusLine").is_none(), "{settings}");
        assert_eq!(settings["theme"], "dark");
    }

    #[test]
    fn plan_limits_default_to_on_for_a_missing_or_unrelated_config() {
        let directory = tempfile::tempdir().expect("temp directory");
        let config = directory.path().join("paneflow.json");
        assert!(plan_limits_enabled(&config));
        for body in [
            &br#"{"usage": {}}"#[..],
            br#"{"usage": {"plan_limits": true}}"#,
            br#"{"usage": {"plan_limits": "no"}}"#,
            b"{broken",
        ] {
            std::fs::write(&config, body).expect("config");
            assert!(plan_limits_enabled(&config));
        }
    }

    #[test]
    fn a_space_target_reads_plan_limits_from_its_paneflow_home() {
        let (_directory, paths, binaries) = fixture();
        let target = space_target(&paths, "space-off");
        assert_eq!(
            target.config_file,
            paneflow_home::config_path_in(&paths.marker_home)
        );
        let settings = target.claude.as_ref().expect("claude").settings();
        install_target_integration(&target, "claude-code", &binaries).expect("install");
        let installed: Value =
            serde_json::from_slice(&std::fs::read(&settings).expect("settings")).expect("json");
        assert_eq!(installed["statusLine"][MANAGED_MARKER], true);

        std::fs::write(&target.config_file, br#"{"usage": {"plan_limits": false}}"#)
            .expect("paneflow.json");
        install_target_integration(&target, "claude-code", &binaries).expect("reinstall");
        let reinstalled: Value =
            serde_json::from_slice(&std::fs::read(&settings).expect("settings")).expect("json");
        assert!(reinstalled.get("statusLine").is_none(), "{reinstalled}");
    }

    #[test]
    fn removing_the_claude_integration_removes_the_managed_status_line() {
        let (_directory, paths, binaries) = fixture();
        write_settings(&paths, &user_stop_hook());
        install_claude(&paths, &binaries);
        remove_integration_at(&paths, "claude-code").expect("remove");
        assert_eq!(read_settings(&paths), user_stop_hook());
    }

    #[test]
    fn disabled_hooks_still_get_the_status_line_and_report_their_state() {
        use paneflow_agent_config::usage::status_line::StatusLineState;
        let (_directory, paths, binaries) = fixture();
        let mut starting = user_stop_hook();
        starting["disableAllHooks"] = json!(true);
        write_settings(&paths, &starting);
        install_claude(&paths, &binaries);
        let settings = read_settings(&paths);
        assert_eq!(settings["statusLine"][MANAGED_MARKER], true);
        assert_eq!(
            status_line_state_of(&settings),
            StatusLineState::HooksDisabled
        );
    }

    #[test]
    fn an_invalid_settings_file_is_never_written_and_the_install_fails() {
        let (_directory, paths, binaries) = fixture();
        std::fs::create_dir_all(paths.claude_settings.parent().expect("parent"))
            .expect("config directory");
        let broken: &[u8] = b"{\"theme\": \"dark\", // a comment\n}";
        std::fs::write(&paths.claude_settings, broken).expect("settings");
        let error = try_install_claude(&paths, &binaries).expect_err("refused");
        assert!(format!("{error:#}").contains("settings.json"), "{error:#}");
        assert_eq!(
            std::fs::read(&paths.claude_settings).expect("settings"),
            broken
        );
    }

    fn managed_group<'a>(root: &'a Value, event: &str) -> &'a Value {
        root["hooks"][event]
            .as_array()
            .and_then(|entries| entries.iter().find(|entry| entry[MANAGED_MARKER] == true))
            .expect("a managed group")
    }

    fn answering(paths: ConfigPaths) -> ConfigPaths {
        std::fs::write(
            paneflow_home::config_path_in(&paths.marker_home),
            br#"{"agent_prompts": "paneflow"}"#,
        )
        .expect("paneflow.json");
        let resolved = ConfigPaths::resolve(paths.marker_home.clone()).expect("resolved paths");
        assert!(
            resolved.agent_prompts,
            "agent_prompts is read from paneflow.json"
        );
        ConfigPaths {
            agent_prompts: resolved.agent_prompts,
            ..paths
        }
    }

    #[test]
    fn agent_prompts_paneflow_gives_the_claude_question_and_permission_hooks_600_seconds() {
        let (_directory, paths, binaries) = fixture();
        write_settings(&paths, &user_stop_hook());
        install_claude(&paths, &binaries);
        let native = read_settings(&paths);
        for event in ["PermissionRequest", "PreToolUse", "Stop"] {
            let hook = &managed_group(&native, event)["hooks"][0];
            assert_eq!(hook["timeout"], 5, "{event}");
            assert_eq!(hook["args"], json!([event]), "{event}");
        }
        let paths = answering(paths);
        install_claude(&paths, &binaries);
        let opted = read_settings(&paths);
        for event in ["PermissionRequest", "PreToolUse"] {
            let hook = &managed_group(&opted, event)["hooks"][0];
            assert_eq!(hook["timeout"], ANSWERING_HOOK_TIMEOUT_SECS, "{event}");
            assert_eq!(hook["args"], json!([event, ANSWER_ARG]), "{event}");
        }
        assert_eq!(
            managed_group(&opted, "PreToolUse")["matcher"],
            "AskUserQuestion"
        );
        assert_eq!(managed_group(&opted, "Stop")["hooks"][0]["timeout"], 5);
        assert!(
            opted["hooks"]["Stop"]
                .as_array()
                .expect("Stop")
                .contains(&user_stop_hook()["hooks"]["Stop"][0]),
            "an entry not marked as managed is untouched: {opted}"
        );
        assert!(!paths.claude_global.exists());
    }

    #[test]
    fn agent_prompts_paneflow_opts_only_the_codex_permission_hook_in() {
        let (_directory, paths, binaries) = fixture();
        let paths = answering(paths);
        install_integration_at(&paths, "codex", &binaries, None, InstallMode::default())
            .expect("install");
        let root: Value =
            serde_json::from_slice(&std::fs::read(&paths.codex_hooks).expect("hooks"))
                .expect("JSON");
        let permission = &managed_group(&root, "PermissionRequest")["hooks"][0];
        assert_eq!(permission["timeout"], ANSWERING_HOOK_TIMEOUT_SECS);
        for key in ["command", "command_windows"] {
            assert!(
                permission[key]
                    .as_str()
                    .is_some_and(|command| command.ends_with(" PermissionRequest answer")),
                "{key}: {permission}"
            );
        }
        let question = &managed_group(&root, "PreToolUse")["hooks"][0];
        assert_eq!(question["timeout"], 5, "no Codex question is intercepted");
        assert!(
            question["command"]
                .as_str()
                .is_some_and(|command| command.ends_with(" PreToolUse")),
            "{question}"
        );
    }

    #[test]
    fn the_previous_release_restores_its_own_entries_over_answering_ones() {
        let (_directory, paths, binaries) = fixture();
        write_settings(&paths, &user_stop_hook());
        install_claude(&paths, &binaries);
        let native = read_settings(&paths);
        let mut root = native.clone();
        let reporter = managed_group(&native, "Stop")["hooks"][0]["command"]
            .as_str()
            .expect("reporter")
            .to_string();
        reconcile_claude_hooks(&mut root, Path::new(&reporter), true).expect("answering");
        assert_ne!(root, native);
        reconcile_claude_hooks(&mut root, Path::new(&reporter), false)
            .expect("the previous release's own reconcile, which writes native entries");
        let mut previous = native.clone();
        previous["hooks"]["SessionStart"]
            .as_array_mut()
            .expect("SessionStart")
            .retain(|group| !group.to_string().contains(RESUME_HELPER));
        assert_eq!(
            root, previous,
            "the managed marker lets either release replace the other's entries"
        );
    }

    #[test]
    fn an_invalid_settings_file_stays_untouched_with_agent_prompts_paneflow() {
        let (_directory, paths, binaries) = fixture();
        let paths = answering(paths);
        std::fs::create_dir_all(paths.claude_settings.parent().expect("parent"))
            .expect("config directory");
        std::fs::write(&paths.claude_settings, b"{ not json").expect("invalid settings");
        let error = install_integration_at(
            &paths,
            "claude-code",
            &binaries,
            None,
            InstallMode::default(),
        )
        .expect_err("invalid settings refused");
        assert!(
            format!("{error:#}").contains(&paths.claude_settings.display().to_string()),
            "{error:#}"
        );
        assert_eq!(
            std::fs::read(&paths.claude_settings).expect("settings after"),
            b"{ not json"
        );
    }

    #[test]
    fn agent_prompts_is_off_unless_paneflow_json_says_paneflow() {
        let directory = tempfile::tempdir().expect("temp directory");
        let config = directory.path().join("paneflow.json");
        assert!(!agent_prompts_in_paneflow(&config));
        for body in [
            &br#"{}"#[..],
            br#"{"agent_prompts": "native"}"#,
            br#"{"agent_prompts": true}"#,
            b"{broken",
        ] {
            std::fs::write(&config, body).expect("config");
            assert!(!agent_prompts_in_paneflow(&config));
        }
        std::fs::write(&config, br#"{"agent_prompts": "paneflow"}"#).expect("config");
        assert!(agent_prompts_in_paneflow(&config));
    }

    const BRIDGE: &str = "/home/alice/.paneflow/bin/paneflow-mcp";

    fn seed_legacy_entries(paths: &ConfigPaths) -> Vec<LegacyMcpFile> {
        let root = paths.marker_home.parent().expect("root").to_path_buf();
        std::fs::write(
            &paths.claude_global,
            format!(
                r#"{{"theme":"dark","mcpServers":{{"paneflow":{{"type":"stdio","command":"{BRIDGE}"}},"paneflow-dev":{{"command":"{BRIDGE}"}},"mine":{{"command":"mine"}}}}}}"#
            ),
        )
        .expect("claude.json");
        std::fs::create_dir_all(paths.codex_config.parent().expect("codex")).expect("codex");
        std::fs::write(
            &paths.codex_config,
            format!(
                "# mine\nmodel = \"gpt-6\"\n\n[mcp_servers.paneflow]\ncommand = \"{BRIDGE}\"\n"
            ),
        )
        .expect("config.toml");
        let others = [
            (legacy_mcp::LegacyAgent::Gemini, root.join(".gemini").join("settings.json"), format!("{{\n  // keep\n  \"mcpServers\": {{ \"paneflow\": {{ \"command\": \"{BRIDGE}\" }} }}\n}}\n")),
            (legacy_mcp::LegacyAgent::OpenCode, root.join(".config").join("opencode").join("opencode.json"), format!(r#"{{"mcp":{{"paneflow":{{"type":"local","command":["{BRIDGE}"]}}}}}}"#)),
            (legacy_mcp::LegacyAgent::Fx, root.join(".fx").join("mcp.json"), format!(r#"{{"mcp":{{"paneflow":{{"type":"local","command":["{BRIDGE}"]}}}}}}"#)),
        ];
        others
            .into_iter()
            .map(|(agent, path, text)| {
                std::fs::create_dir_all(path.parent().expect("parent")).expect("directory");
                std::fs::write(&path, text).expect("config");
                LegacyMcpFile::new(agent, path)
            })
            .collect()
    }

    fn assert_no_bridge_entry(paths: &ConfigPaths, others: &[LegacyMcpFile]) {
        for path in [&paths.claude_global, &paths.codex_config]
            .into_iter()
            .chain(others.iter().map(|file| &file.path))
        {
            let text = std::fs::read_to_string(path).expect("config");
            assert!(!text.contains("paneflow-mcp"), "{}: {text}", path.display());
        }
        let claude: Value =
            serde_json::from_slice(&std::fs::read(&paths.claude_global).expect("claude.json"))
                .expect("claude JSON");
        assert_eq!(claude["theme"], json!("dark"));
        assert_eq!(claude["mcpServers"]["mine"]["command"], json!("mine"));
        assert!(std::fs::read_to_string(&paths.codex_config)
            .expect("config.toml")
            .starts_with("# mine\nmodel"));
    }

    #[test]
    fn an_integrations_install_purges_every_legacy_mcp_entry_of_the_default_home() {
        let (_directory, paths, binaries) = fixture();
        let others = seed_legacy_entries(&paths);

        let status = install_purging_at(
            &paths,
            "claude-code",
            &binaries,
            InstallMode::default(),
            &others,
            None,
        )
        .expect("install");

        assert_eq!(status.state, IntegrationState::Installed);
        assert_no_bridge_entry(&paths, &others);
        let removed: Vec<&String> = status
            .notes
            .iter()
            .filter(|note| note.starts_with("removed the "))
            .collect();
        assert_eq!(removed.len(), 6, "{:?}", status.notes);
        assert!(status
            .notes
            .iter()
            .any(|note| note.contains(&paths.codex_config.display().to_string())));
    }

    #[test]
    fn an_integrations_remove_purges_every_legacy_mcp_entry_of_the_default_home() {
        let (_directory, paths, binaries) = fixture();
        install_integration_at(&paths, "codex", &binaries, None, InstallMode::default())
            .expect("install");
        let others = seed_legacy_entries(&paths);

        let status = remove_purging_at(&paths, "codex", &others, None).expect("remove");

        assert_eq!(status.state, IntegrationState::NotInstalled);
        assert_no_bridge_entry(&paths, &others);
        assert_eq!(
            status
                .notes
                .iter()
                .filter(|note| note.starts_with("removed the "))
                .count(),
            6,
            "{:?}",
            status.notes
        );
    }

    #[test]
    fn a_space_account_refresh_purges_the_entries_in_its_own_directories() {
        let (_directory, paths, binaries) = fixture();
        let installed = space_target(&paths, "work");
        let bare = space_target(&paths, "home");
        for target in [&installed, &bare] {
            let claude = target.claude.as_ref().expect("claude");
            std::fs::create_dir_all(&claude.config_dir).expect("claude dir");
            std::fs::write(
                &claude.global_config,
                format!(r#"{{"mcpServers":{{"paneflow":{{"command":"{BRIDGE}"}}}}}}"#),
            )
            .expect("account claude.json");
            let codex = target.codex_home.as_ref().expect("codex");
            std::fs::create_dir_all(codex).expect("codex dir");
            std::fs::write(
                codex.join("config.toml"),
                format!("[mcp_servers.paneflow]\ncommand = \"{BRIDGE}\"\n"),
            )
            .expect("account config.toml");
        }
        install_target_integration(&installed, "claude-code", &binaries).expect("install");
        let report = purge_target_legacy_mcp(&[installed.clone(), bare.clone()]);

        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        for target in [&installed, &bare] {
            let claude = target.claude.as_ref().expect("claude");
            let codex = target
                .codex_home
                .as_ref()
                .expect("codex")
                .join("config.toml");
            for path in [&claude.global_config, &codex] {
                let text = std::fs::read_to_string(path).expect("config");
                assert!(!text.contains("paneflow-mcp"), "{}: {text}", path.display());
            }
        }
        assert_eq!(report.removed.len(), 4, "{:?}", report.removed);
        assert!(!paths.claude_global.exists());
    }

    fn antigravity_hooks(paths: &ConfigPaths) -> Value {
        let path = paths.antigravity_hooks.as_ref().expect("hooks path");
        serde_json::from_slice(&std::fs::read(path).expect("hooks.json")).expect("valid JSON")
    }

    fn expected_antigravity_command(binaries: &IntegrationBinaries) -> String {
        program_resume_hook_command(&binaries.resume_binary(), "antigravity", cfg!(windows))
    }

    #[test]
    fn the_antigravity_install_writes_one_paneflow_entry_per_descriptor_event() {
        let (_directory, paths, binaries) = fixture();
        install_integration_at(
            &paths,
            "antigravity",
            &binaries,
            None,
            InstallMode::default(),
        )
        .expect("install");
        let root = antigravity_hooks(&paths);
        let entry = root["paneflow"].as_object().expect("paneflow entry");
        let events: Vec<&str> = entry.keys().map(String::as_str).collect();
        let mut declared = runtime_by_slug("antigravity")
            .and_then(|runtime| runtime.program_resume_hook)
            .expect("hook table")
            .events
            .to_vec();
        declared.sort_unstable();
        let mut written = events.clone();
        written.sort_unstable();
        assert_eq!(written, declared);
        assert_eq!(written, ["PreInvocation", "SessionStart"]);
        let command = expected_antigravity_command(&binaries);
        for event in events {
            assert_eq!(
                entry[event],
                json!([{"type": "command", "command": command, "timeout": 5}]),
                "{event}"
            );
        }
        assert!(
            command.ends_with(" program-resume antigravity"),
            "{command}"
        );
    }

    #[test]
    fn the_antigravity_command_quotes_the_resume_reporter_on_every_platform() {
        let windows = program_resume_hook_command(
            Path::new(r"C:\Users\Jean Dupont\.paneflow\bin\paneflow-resume.exe"),
            "antigravity",
            true,
        );
        assert_eq!(
            windows,
            r#""C:\Users\Jean Dupont\.paneflow\bin\paneflow-resume.exe" program-resume antigravity"#
        );
        let plain = program_resume_hook_command(
            Path::new(r"C:\Users\u\.paneflow\bin\paneflow-resume.exe"),
            "antigravity",
            true,
        );
        assert_eq!(
            plain,
            r#""C:\Users\u\.paneflow\bin\paneflow-resume.exe" program-resume antigravity"#
        );
        let unix = program_resume_hook_command(
            Path::new("/home/u/.paneflow/bin/paneflow-resume"),
            "antigravity",
            false,
        );
        assert_eq!(
            unix,
            "/home/u/.paneflow/bin/paneflow-resume program-resume antigravity"
        );
        let spaced = program_resume_hook_command(
            Path::new("/home/Jean Dupont/.paneflow/bin/paneflow-resume"),
            "antigravity",
            false,
        );
        assert_eq!(
            spaced,
            "'/home/Jean Dupont/.paneflow/bin/paneflow-resume' program-resume antigravity"
        );
    }

    #[test]
    fn an_antigravity_install_without_the_resume_reporter_is_refused() {
        let (_directory, paths, binaries) = fixture();
        std::fs::remove_file(binaries.resume_binary()).expect("remove the resume reporter");
        let error = install_integration_at(
            &paths,
            "antigravity",
            &binaries,
            None,
            InstallMode::default(),
        )
        .expect_err("a missing reporter is refused");
        assert!(
            error.to_string().contains("resume reporter is missing"),
            "{error:#}"
        );
        assert!(!paths.marker("antigravity").exists());
        assert!(!paths.antigravity_hooks.as_ref().expect("path").exists());
    }

    #[test]
    fn the_antigravity_install_keeps_every_other_named_entry() {
        let (_directory, paths, binaries) = fixture();
        let path = paths.antigravity_hooks.clone().expect("hooks path");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("config dir");
        let mine = json!({
            "PreInvocation": [{"type": "command", "command": "my-audit", "timeout": 3}],
            "Custom": {"nested": [1, 2, 3]}
        });
        std::fs::write(
            &path,
            serde_json::to_vec(&json!({"mine": mine, "other": "value"})).expect("json"),
        )
        .expect("write");
        install_integration_at(
            &paths,
            "antigravity",
            &binaries,
            None,
            InstallMode::default(),
        )
        .expect("install");
        let root = antigravity_hooks(&paths);
        assert_eq!(root["mine"], mine);
        assert_eq!(root["other"], "value");
        assert!(root["paneflow"].is_object());
        remove_integration_at(&paths, "antigravity").expect("remove");
        let root = antigravity_hooks(&paths);
        assert_eq!(root, json!({"mine": mine, "other": "value"}));
    }

    fn write_stale_antigravity_entry(paths: &ConfigPaths) -> String {
        let path = paths.antigravity_hooks.clone().expect("hooks path");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("config dir");
        let stale = paths
            .marker_home
            .join("old")
            .join("bin")
            .join("paneflow-ai-hook");
        let stale = format!("{} program-resume antigravity", stale.display());
        std::fs::write(
            &path,
            serde_json::to_vec(&json!({"paneflow": {
                "SessionStart": [{"type": "command", "command": stale, "timeout": 5}],
                "PreInvocation": [{"type": "command", "command": stale, "timeout": 5}],
                "Retired": [{"type": "command", "command": stale, "timeout": 5}],
            }}))
            .expect("json"),
        )
        .expect("write");
        stale
    }

    fn assert_one_current_antigravity_entry(paths: &ConfigPaths, binaries: &IntegrationBinaries) {
        let text = std::fs::read_to_string(paths.antigravity_hooks.as_ref().expect("path"))
            .expect("hooks.json");
        assert_eq!(text.matches("\"paneflow\"").count(), 1, "{text}");
        let root = antigravity_hooks(paths);
        let entry = root["paneflow"].as_object().expect("entry");
        assert_eq!(entry.len(), 2, "{entry:?}");
        let command = expected_antigravity_command(binaries);
        for hooks in entry.values() {
            assert_eq!(hooks[0]["command"], command);
            assert_eq!(hooks.as_array().expect("array").len(), 1);
        }
    }

    #[test]
    fn an_antigravity_entry_with_an_older_reporter_is_repointed_once() {
        let (_directory, paths, binaries) = fixture();
        write_stale_antigravity_entry(&paths);
        install_integration_at(
            &paths,
            "antigravity",
            &binaries,
            None,
            InstallMode::default(),
        )
        .expect("install");
        assert_one_current_antigravity_entry(&paths, &binaries);
    }

    #[test]
    fn the_desktop_refresh_repoints_an_installed_antigravity_entry() {
        let (_directory, paths, binaries) = fixture();
        write_stale_antigravity_entry(&paths);
        write_marker(&paths, "antigravity", None).expect("marker");
        let results = adopt_and_refresh_installed_at(&paths, &binaries, InstallMode::default());
        assert!(
            results
                .iter()
                .any(|(slug, result)| slug == "antigravity" && result.is_ok()),
            "{results:?}"
        );
        assert_one_current_antigravity_entry(&paths, &binaries);
    }

    #[test]
    fn a_malformed_antigravity_hooks_file_is_refused_and_left_byte_for_byte() {
        let (_directory, paths, binaries) = fixture();
        let path = paths.antigravity_hooks.clone().expect("hooks path");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("config dir");
        let broken = b"{\"mine\": [1, 2,\n";
        std::fs::write(&path, broken).expect("write");
        let error = install_integration_at(
            &paths,
            "antigravity",
            &binaries,
            None,
            InstallMode::default(),
        )
        .expect_err("a malformed file is refused");
        assert!(
            format!("{error:#}").contains(&path.display().to_string()),
            "{error:#}"
        );
        assert_eq!(std::fs::read(&path).expect("read"), broken);
        assert!(!paths.marker("antigravity").exists());
    }

    #[test]
    fn the_antigravity_row_reports_installed_or_not_installed_never_detection_only() {
        let (_directory, paths, binaries) = fixture();
        let state = |paths: &ConfigPaths| {
            list_integrations_in(paths)
                .into_iter()
                .find(|status| status.slug == "antigravity")
                .expect("listed")
        };
        let before = state(&paths);
        assert_eq!(before.state, IntegrationState::NotInstalled);
        assert_eq!(before.post_install_step, None);
        install_integration_at(
            &paths,
            "antigravity",
            &binaries,
            None,
            InstallMode::default(),
        )
        .expect("install");
        let after = state(&paths);
        assert_eq!(after.state, IntegrationState::Installed);
        assert_eq!(after.post_install_step, None);
        remove_integration_at(&paths, "antigravity").expect("remove");
        assert_eq!(state(&paths).state, IntegrationState::NotInstalled);
    }

    #[cfg(unix)]
    #[test]
    fn a_skill_only_install_writes_only_the_skill_and_keeps_a_modified_copy() {
        let (directory, paths, binaries) = fixture();
        std::fs::remove_file(&binaries.hook_binary).expect("no hook binary needed");
        let skill = paths
            .conductor_skill(runtime_by_slug("fx").expect("fx"))
            .expect("fx skill path");
        assert_eq!(
            skill,
            directory
                .path()
                .join(".agents")
                .join("skills")
                .join(CONDUCTOR_SKILL)
                .join("SKILL.md")
        );

        let status = install_integration_at(&paths, "fx", &binaries, None, InstallMode::default())
            .expect("skill-only install");
        assert_eq!(status.state, IntegrationState::Installed);
        assert!(status.notes.is_empty(), "{:?}", status.notes);
        assert_eq!(
            std::fs::read_to_string(&skill).expect("skill"),
            versioned_conductor_skill()
        );
        assert!(paths.marker("fx").is_file());
        assert!(!paths.claude_settings.exists());
        assert!(!paths.codex_hooks.exists());
        assert!(!binaries
            .hook_binary
            .with_file_name("paneflow-ai-hook.sh")
            .exists());

        std::fs::write(&skill, b"my own conductor notes\n").expect("user edit");
        let status = install_integration_at(&paths, "fx", &binaries, None, InstallMode::default())
            .expect("reinstall");
        assert_eq!(status.notes.len(), 1, "{:?}", status.notes);
        assert!(
            status.notes[0].contains("kept your modified"),
            "{:?}",
            status.notes
        );
        assert_eq!(
            std::fs::read(&skill).expect("kept"),
            b"my own conductor notes\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_skill_only_install_fails_when_the_skill_cannot_be_written() {
        let (directory, paths, binaries) = fixture();
        std::fs::write(directory.path().join(".agents"), b"a file").expect("blocking file");
        let error = install_integration_at(&paths, "fx", &binaries, None, InstallMode::default())
            .expect_err("the skill cannot be written");
        assert!(
            format!("{error:#}").contains("the paneflow-conductor skill was not installed"),
            "{error:#}"
        );
        assert!(!paths.marker("fx").exists());
        assert_eq!(
            status_for(runtime_by_slug("fx").expect("fx"), Some(&paths)).state,
            IntegrationState::NotInstalled
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_shared_skill_stays_until_the_last_integration_that_declares_its_folder_is_removed() {
        let (_directory, paths, binaries) = fixture();
        let skill = paths
            .conductor_skill(runtime_by_slug("codex").expect("codex"))
            .expect("codex skill path");
        install_integration_at(&paths, "codex", &binaries, None, InstallMode::default())
            .expect("codex");
        install_integration_at(&paths, "fx", &binaries, None, InstallMode::default()).expect("fx");

        remove_integration_at(&paths, "fx").expect("remove fx");
        assert!(skill.is_file());
        assert!(!paths.skill_record("fx").exists());

        install_integration_at(&paths, "fx", &binaries, None, InstallMode::default())
            .expect("fx again");
        remove_integration_at(&paths, "codex").expect("remove codex");
        assert!(skill.is_file());
        remove_integration_at(&paths, "fx").expect("remove fx again");
        assert!(!skill.exists());
    }

    #[cfg(unix)]
    #[test]
    fn fx_updates_an_older_copy_another_integration_recorded_in_the_shared_folder() {
        let (_directory, paths, binaries) = fixture();
        let skill = paths
            .conductor_skill(runtime_by_slug("codex").expect("codex"))
            .expect("codex skill path");
        install_integration_at(&paths, "codex", &binaries, None, InstallMode::default())
            .expect("codex");
        let older = b"the conductor skill of an earlier Paneflow\n";
        std::fs::write(&skill, older).expect("older copy");
        write_skill_record(&paths, "codex", &skill, older).expect("older record");

        let status = install_integration_at(&paths, "fx", &binaries, None, InstallMode::default())
            .expect("fx");
        assert!(status.notes.is_empty(), "{:?}", status.notes);
        assert_eq!(
            std::fs::read_to_string(&skill).expect("skill"),
            versioned_conductor_skill()
        );
        assert!(paths.skill_record("fx").is_file());

        remove_integration_at(&paths, "codex").expect("remove codex");
        remove_integration_at(&paths, "fx").expect("remove fx");
        assert!(!skill.exists());
    }

    #[test]
    fn vibe_installs_only_the_conductor_skill_in_the_agents_folder_without_the_hook_helpers() {
        let (directory, paths, binaries) = fixture();
        std::fs::remove_file(&binaries.hook_binary).expect("no hook binary needed");
        let vibe = runtime_by_slug("vibe").expect("vibe");
        assert!(is_skill_only(vibe));
        assert!(!needs_hook_helpers("vibe"));
        assert!(needs_hook_helpers("codex"));
        let skill = directory
            .path()
            .join(".agents")
            .join("skills")
            .join(CONDUCTOR_SKILL)
            .join("SKILL.md");
        assert_eq!(paths.conductor_skill(vibe), Some(skill.clone()));

        let status = install_integration_at(
            &paths,
            "vibe",
            &IntegrationBinaries::default(),
            None,
            InstallMode::default(),
        )
        .expect("skill-only install");
        assert_eq!(status.state, IntegrationState::Installed);
        assert!(status.notes.is_empty(), "{:?}", status.notes);
        assert_eq!(
            std::fs::read_to_string(&skill).expect("skill"),
            versioned_conductor_skill()
        );
        assert!(paths.marker("vibe").is_file());
        assert!(!paths.claude_settings.exists());
        assert!(!paths.codex_hooks.exists());

        remove_integration_at(&paths, "vibe").expect("remove vibe");
        assert!(!skill.exists());
        assert!(!paths.marker("vibe").exists());
        assert_eq!(
            status_for(vibe, Some(&paths)).state,
            IntegrationState::NotInstalled
        );
    }

    #[test]
    fn a_goose_install_over_an_agents_skills_file_fails_and_writes_nothing() {
        let (directory, paths, _binaries) = fixture();
        let agents = directory.path().join(".agents");
        std::fs::create_dir_all(&agents).expect("agents folder");
        let skills = agents.join("skills");
        std::fs::write(&skills, b"a file").expect("blocking file");
        let error = install_integration_at(
            &paths,
            "goose",
            &IntegrationBinaries::default(),
            None,
            InstallMode::default(),
        )
        .expect_err("the skill cannot be written");
        let message = format!("{error:#}");
        assert!(
            message.contains("the paneflow-conductor skill was not installed"),
            "{message}"
        );
        assert_eq!(std::fs::read(&skills).expect("file kept"), b"a file");
        assert!(!paths.marker("goose").exists());
        assert!(!paths.skill_record("goose").exists());
        assert_eq!(
            status_for(runtime_by_slug("goose").expect("goose"), Some(&paths)).state,
            IntegrationState::NotInstalled
        );
    }

    #[test]
    fn removing_vibe_keeps_the_skill_while_codex_still_records_it() {
        let (_directory, paths, binaries) = fixture();
        let skill = paths
            .conductor_skill(runtime_by_slug("vibe").expect("vibe"))
            .expect("vibe skill path");
        install_integration_at(&paths, "codex", &binaries, None, InstallMode::default())
            .expect("codex");
        install_integration_at(&paths, "vibe", &binaries, None, InstallMode::default())
            .expect("vibe");
        remove_integration_at(&paths, "vibe").expect("remove vibe");
        assert!(skill.is_file());
        assert!(!paths.skill_record("vibe").exists());
        remove_integration_at(&paths, "codex").expect("remove codex");
        assert!(!skill.exists());
    }

    #[test]
    fn a_vibe_install_into_an_unwritable_skills_folder_fails_naming_it_and_writes_no_marker() {
        let (directory, paths, _binaries) = fixture();
        let agents = directory.path().join(".agents");
        std::fs::write(&agents, b"a file").expect("blocking file");
        let error = install_integration_at(
            &paths,
            "vibe",
            &IntegrationBinaries::default(),
            None,
            InstallMode::default(),
        )
        .expect_err("the skill cannot be written");
        let message = format!("{error:#}");
        assert!(
            message.contains("the paneflow-conductor skill was not installed"),
            "{message}"
        );
        assert!(
            message.contains(&agents.join("skills").display().to_string()),
            "{message}"
        );
        assert!(!paths.marker("vibe").exists());
        assert!(!paths.skill_record("vibe").exists());
        assert_eq!(
            status_for(runtime_by_slug("vibe").expect("vibe"), Some(&paths)).state,
            IntegrationState::NotInstalled
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_runtime_with_neither_hooks_nor_a_skills_dir_offers_detection_only() {
        let (_directory, paths, binaries) = fixture();
        let error = install_integration_at(&paths, "pi", &binaries, None, InstallMode::default())
            .expect_err("pi has no installer");
        assert_eq!(error.to_string(), "Pi offers detection only");
    }

    #[cfg(windows)]
    #[test]
    fn fx_integration_is_refused_on_windows() {
        let (_directory, paths, binaries) = fixture();
        let error = install_integration_at(&paths, "fx", &binaries, None, InstallMode::default())
            .expect_err("fx does not run on Windows");
        assert_eq!(
            error.to_string(),
            "fx integration is not supported on this platform"
        );
    }

    #[test]
    fn grok_is_listed_as_supported_on_every_platform() {
        let (_directory, paths, _binaries) = fixture();
        let grok = list_integrations_in(&paths)
            .into_iter()
            .find(|status| status.slug == "grok")
            .expect("grok is listed");
        assert_ne!(grok.state, IntegrationState::UnsupportedPlatform);
        assert_ne!(state_label(grok.state), "not supported on this platform");
    }

    #[test]
    fn grok_installs_only_the_conductor_skill_in_the_agents_folder() {
        let (directory, paths, binaries) = fixture();
        let grok = runtime_by_slug("grok").expect("grok");
        assert!(is_skill_only(grok));
        let skill = paths.conductor_skill(grok).expect("grok skill path");
        assert_eq!(
            skill,
            directory
                .path()
                .join(".agents")
                .join("skills")
                .join(CONDUCTOR_SKILL)
                .join("SKILL.md")
        );
        let before: Vec<PathBuf> = walk(directory.path());

        let status =
            install_integration_at(&paths, "grok", &binaries, None, InstallMode::default())
                .expect("grok install");
        assert_eq!(status.state, IntegrationState::Installed);
        assert!(status.notes.is_empty(), "{:?}", status.notes);
        assert_eq!(
            std::fs::read_to_string(&skill).expect("skill"),
            versioned_conductor_skill()
        );
        let listed = list_integrations_in(&paths)
            .into_iter()
            .find(|status| status.slug == "grok")
            .expect("grok is listed");
        assert_eq!(
            state_label(listed.state),
            state_label(IntegrationState::Installed)
        );
        assert!(!directory.path().join(".grok").join("hooks").exists());
        let written: Vec<PathBuf> = walk(directory.path())
            .into_iter()
            .filter(|path| !before.contains(path))
            .collect();
        assert!(
            written
                .iter()
                .all(|path| path.starts_with(directory.path().join(".agents"))
                    || path.starts_with(&paths.marker_home)),
            "{written:?}"
        );
        assert!(
            written
                .iter()
                .all(|path| !path.to_string_lossy().contains("paneflow-ai-hook.")),
            "{written:?}"
        );
    }

    fn walk(root: &Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(dir) = pending.pop() {
            for entry in std::fs::read_dir(&dir).expect("read dir").flatten() {
                let path = entry.path();
                if path.is_dir() {
                    pending.push(path.clone());
                }
                found.push(path);
            }
        }
        found
    }

    #[test]
    fn a_grok_install_keeps_a_conductor_skill_the_user_modified() {
        let (_directory, paths, binaries) = fixture();
        let skill = paths
            .conductor_skill(runtime_by_slug("grok").expect("grok"))
            .expect("grok skill path");
        std::fs::create_dir_all(skill.parent().expect("skill folder")).expect("skill folder");
        std::fs::write(&skill, b"my own conductor notes\n").expect("user edit");
        let status =
            install_integration_at(&paths, "grok", &binaries, None, InstallMode::default())
                .expect("grok install");
        assert_eq!(
            std::fs::read(&skill).expect("kept"),
            b"my own conductor notes\n"
        );
        assert!(
            status
                .notes
                .iter()
                .any(|note| note.contains("kept your modified")),
            "{:?}",
            status.notes
        );
    }

    #[test]
    fn a_grok_install_removes_the_hook_file_paneflow_0_16_left_behind() {
        let (directory, paths, binaries) = fixture();
        let user = directory.path().join("user");
        let hooks = user.join(".grok").join("hooks");
        std::fs::create_dir_all(&hooks).expect("hooks folder");
        let file = hooks.join("paneflow.json");
        std::fs::write(
            &file,
            br#"{"hooks":{"Stop":[{"hooks":[{"command":"/x/paneflow-ai-hook Stop","timeout":5,"type":"command"}]}]}}"#,
        )
        .expect("legacy file");
        let status = install_purging_at(
            &paths,
            "grok",
            &binaries,
            InstallMode::default(),
            &[],
            Some(&user),
        )
        .expect("grok install");
        assert!(!file.exists());
        assert!(
            status
                .notes
                .iter()
                .any(|note| note.contains(&file.display().to_string())),
            "{:?}",
            status.notes
        );

        std::fs::write(
            &file,
            br#"{"hooks":{"Stop":[{"hooks":[{"command":"/x/paneflow-ai-hook Stop","type":"command"}]}]}}"#,
        )
        .expect("legacy file again");
        remove_purging_at(&paths, "grok", &[], Some(&user)).expect("grok remove");
        assert!(!file.exists());
    }

    #[test]
    fn a_launch_time_upgrade_never_adopts_a_skill_only_integration() {
        let (_directory, paths, binaries) = fixture();
        with_launch_time_install_evidence(&paths);
        let fx = integration_runtime("fx").expect("fx runtime");
        assert!(is_skill_only(fx));
        let results = adopt_and_refresh_detected_at(
            &paths,
            &binaries,
            InstallMode::default(),
            |runtime| runtime.slug == "fx",
            |_, _| true,
        );
        assert!(results.iter().all(|(slug, _)| slug != "fx"), "{results:?}");
        assert!(!paths.marker("fx").exists());
    }
}
