use std::path::{Path, PathBuf};
use std::time::Duration;

use paneflow_agent_config::RuntimeUpdate;

use crate::agent_launcher::TerminalAgent;

const NPM_REGISTRY: &str = "https://registry.npmjs.org";
const PYPI_SIMPLE_INDEX: &str = "https://pypi.org/simple";
const PYPI_SIMPLE_JSON: &str = "application/vnd.pypi.simple.v1+json";
const UV_RECEIPT: &str = "uv-receipt.toml";
const REGISTRY_TIMEOUT: Duration = Duration::from_secs(6);
const LATEST_CLI_TIMEOUT: Duration = REGISTRY_TIMEOUT;
const LATEST_CLI_STDOUT_CAP: u64 = 64 * 1024;
const UPDATE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const UPDATE_STDOUT_CAP: u64 = 64 * 1024;
const PROGRESS_MAX_CHARS: usize = 120;
const SELF_UPDATER_VIA: &str = "its own updater";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UpdatePlan {
    pub(crate) via: &'static str,
    pub(crate) program: String,
    pub(crate) args: Vec<String>,
}

impl UpdatePlan {
    pub(crate) fn display_command(&self) -> String {
        std::iter::once(self.program.as_str())
            .chain(self.args.iter().map(String::as_str))
            .map(quote_for_display)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum UpdateMethod {
    Auto,
    SelfUpdate,
    Npm,
    Bun,
    Pnpm,
    Yarn,
    Uv,
    Script,
}

impl UpdateMethod {
    pub(crate) const ALL: [Self; 8] = [
        Self::Auto,
        Self::SelfUpdate,
        Self::Npm,
        Self::Bun,
        Self::Pnpm,
        Self::Yarn,
        Self::Uv,
        Self::Script,
    ];

    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::SelfUpdate => "self",
            Self::Npm => "npm",
            Self::Bun => "bun",
            Self::Pnpm => "pnpm",
            Self::Yarn => "yarn",
            Self::Uv => "uv",
            Self::Script => "script",
        }
    }

    pub(crate) fn from_id(id: Option<&str>) -> Self {
        Self::ALL
            .into_iter()
            .find(|method| Some(method.id()) == id)
            .unwrap_or(Self::Auto)
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Auto => "Automatic",
            Self::SelfUpdate => "Built-in updater",
            Self::Npm => "npm",
            Self::Bun => "bun",
            Self::Pnpm => "pnpm",
            Self::Yarn => "Yarn",
            Self::Uv => "uv",
            Self::Script if cfg!(windows) => "PowerShell installer",
            Self::Script => "curl installer",
        }
    }

    fn declared(self, update: RuntimeUpdate) -> bool {
        match self {
            Self::Auto => true,
            Self::SelfUpdate => update.self_update.is_some(),
            Self::Npm | Self::Bun | Self::Pnpm | Self::Yarn => update.npm_package.is_some(),
            Self::Uv => update.pypi_package.is_some(),
            Self::Script => script_url(update).is_some(),
        }
    }

    fn tools(self) -> &'static [&'static str] {
        match self {
            Self::Auto | Self::SelfUpdate => &[],
            Self::Npm => &["npm"],
            Self::Bun => &["bun"],
            Self::Pnpm => &["pnpm"],
            Self::Yarn => &["yarn"],
            Self::Uv => &["uv"],
            Self::Script if cfg!(windows) => &["powershell"],
            Self::Script => &["curl", "bash"],
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct AgentInspection {
    pub(crate) executable: Option<PathBuf>,
    pub(crate) latest: Option<String>,
    pub(crate) min_version: Option<&'static str>,
    pub(crate) plans: Vec<(UpdateMethod, Result<UpdatePlan, String>)>,
}

impl AgentInspection {
    pub(crate) fn plan(&self, method: UpdateMethod) -> Option<&Result<UpdatePlan, String>> {
        self.plans
            .iter()
            .find(|(candidate, _)| *candidate == method)
            .map(|(_, plan)| plan)
    }

    pub(crate) fn offered_methods(&self, selected: UpdateMethod) -> Vec<UpdateMethod> {
        self.plans
            .iter()
            .filter(|(method, plan)| {
                *method == UpdateMethod::Auto || *method == selected || plan.is_ok()
            })
            .map(|(method, _)| *method)
            .collect()
    }

    pub(crate) fn installs_second_copy(&self, selected: UpdateMethod) -> bool {
        let (Some(Ok(auto)), Some(Ok(chosen))) =
            (self.plan(UpdateMethod::Auto), self.plan(selected))
        else {
            return false;
        };
        let reinstalls_native = selected == UpdateMethod::Script && auto.via == SELF_UPDATER_VIA;
        selected != UpdateMethod::Auto && auto.via != chosen.via && !reinstalls_native
    }
}

#[derive(Clone, Debug)]
pub(crate) enum UpdatePhase {
    Running { progress: Option<String> },
    Updated { version: Option<String> },
    Unchanged,
    Failed { message: String },
}

#[derive(Clone, Debug, Default)]
pub(crate) struct AgentUpdateState {
    pub(crate) inspection: Option<AgentInspection>,
    pub(crate) phase: Option<UpdatePhase>,
}

impl AgentUpdateState {
    pub(crate) fn is_running(&self) -> bool {
        matches!(self.phase, Some(UpdatePhase::Running { .. }))
    }

    pub(crate) fn newer_version(&self, installed: Option<&str>) -> Option<&str> {
        if matches!(self.phase, Some(UpdatePhase::Unchanged)) {
            return None;
        }
        let inspection = self.inspection.as_ref()?;
        let latest = inspection.latest.as_deref()?;
        let installed = installed?;
        if self.below_min_version(Some(installed)).is_some() {
            return None;
        }
        version_is_newer(latest, installed).then_some(latest)
    }

    pub(crate) fn below_min_version(&self, installed: Option<&str>) -> Option<&'static str> {
        let min_version = self.inspection.as_ref()?.min_version?;
        installed
            .is_some_and(|installed| version_is_newer(min_version, installed))
            .then_some(min_version)
    }

    pub(crate) fn is_up_to_date(&self, installed: Option<&str>) -> bool {
        match &self.phase {
            Some(UpdatePhase::Unchanged) => true,
            Some(UpdatePhase::Running { .. }) => false,
            _ => {
                self.inspection
                    .as_ref()
                    .is_some_and(|inspection| inspection.latest.is_some())
                    && installed.is_some()
                    && self.newer_version(installed).is_none()
            }
        }
    }

    pub(crate) fn runnable_plan(&self, method: UpdateMethod) -> Option<&UpdatePlan> {
        self.inspection.as_ref()?.plan(method)?.as_ref().ok()
    }

    pub(crate) fn offered_update(
        &self,
        method: UpdateMethod,
        installed: Option<&str>,
    ) -> Option<(&UpdatePlan, &str)> {
        let plan = self.runnable_plan(method)?;
        if self.is_up_to_date(installed) {
            return None;
        }
        Some((plan, self.newer_version(installed)?))
    }
}

pub(crate) fn inspect(agent: TerminalAgent) -> AgentInspection {
    inspect_executable(
        agent.runtime().update,
        agent.real_executable(),
        agent.display_name(),
    )
}

pub(crate) fn inspect_executable(
    update: RuntimeUpdate,
    executable: Option<PathBuf>,
    label: &str,
) -> AgentInspection {
    inspect_executable_within(update, executable, label, LATEST_CLI_TIMEOUT)
}

fn inspect_executable_within(
    update: RuntimeUpdate,
    executable: Option<PathBuf>,
    label: &str,
    latest_cli_timeout: Duration,
) -> AgentInspection {
    let Some(executable) = executable else {
        return AgentInspection {
            min_version: update.min_version,
            ..AgentInspection::default()
        };
    };
    let latest = latest_version(update, &executable, latest_cli_timeout);
    let real = std::fs::canonicalize(&executable).unwrap_or_else(|_| executable.clone());
    let plans = UpdateMethod::ALL
        .into_iter()
        .filter(|method| method.declared(update))
        .map(|method| {
            let missing = method
                .tools()
                .iter()
                .find(|tool| which::which(tool).is_err());
            let plan = match missing {
                Some(tool) => Err(format!("{tool} is not on PATH.")),
                None => method_plan(
                    method,
                    &executable,
                    &real,
                    update,
                    latest.as_deref(),
                    label,
                    &|path| path.is_dir(),
                ),
            };
            (method, plan)
        })
        .collect();
    AgentInspection {
        executable: Some(executable),
        latest,
        min_version: update.min_version,
        plans,
    }
}

pub(crate) fn method_plan(
    method: UpdateMethod,
    executable: &Path,
    real: &Path,
    update: RuntimeUpdate,
    latest: Option<&str>,
    label: &str,
    is_dir: &dyn Fn(&Path) -> bool,
) -> Result<UpdatePlan, String> {
    let global = |via: &'static str, program: &str, args: &[&str]| {
        let package = update
            .npm_package
            .ok_or_else(|| format!("{label} is not published on npm."))?;
        Ok(UpdatePlan {
            via,
            program: program.into(),
            args: args
                .iter()
                .map(|arg| (*arg).to_string())
                .chain(postinstall_args(program, package, update.npm_postinstall))
                .chain(std::iter::once(format!(
                    "{package}@{}",
                    latest.unwrap_or("latest")
                )))
                .collect(),
        })
    };
    match method {
        UpdateMethod::Auto => plan_update(executable, real, update, latest, label, is_dir),
        UpdateMethod::SelfUpdate => update
            .self_update
            .map(|argv| self_update_plan(executable, argv))
            .ok_or_else(|| format!("{label} has no built-in updater.")),
        UpdateMethod::Npm => global("npm", "npm", &["install", "-g"]),
        UpdateMethod::Bun => global("bun", "bun", &["add", "-g"]),
        UpdateMethod::Pnpm => global("pnpm", "pnpm", &["add", "-g"]),
        UpdateMethod::Yarn => global("Yarn", "yarn", &["global", "add"]),
        UpdateMethod::Uv => update
            .pypi_package
            .map(uv_plan)
            .ok_or_else(|| format!("{label} is not published on PyPI.")),
        UpdateMethod::Script => {
            let url = script_url(update)
                .ok_or_else(|| format!("{label} has no official installer script."))?;
            Ok(script_plan(url, cfg!(windows)))
        }
    }
}

fn postinstall_args(program: &str, package: &str, postinstall: bool) -> Vec<String> {
    match (postinstall, program) {
        (true, "bun") => vec!["--trust".into()],
        (true, "pnpm") => vec![format!("--allow-build={package}")],
        _ => Vec::new(),
    }
}

fn script_url(update: RuntimeUpdate) -> Option<&'static str> {
    if cfg!(windows) {
        update.powershell_script
    } else {
        update.curl_script
    }
}

fn script_plan(url: &str, windows: bool) -> UpdatePlan {
    if windows {
        UpdatePlan {
            via: "its PowerShell installer",
            program: "powershell".into(),
            args: vec![
                "-NoProfile".into(),
                "-ExecutionPolicy".into(),
                "Bypass".into(),
                "-Command".into(),
                format!("irm {url} | iex"),
            ],
        }
    } else {
        UpdatePlan {
            via: "its curl installer",
            program: "bash".into(),
            args: vec!["-c".into(), format!("curl -fsSL {url} | bash")],
        }
    }
}

fn self_update_plan(executable: &Path, argv: &[&str]) -> UpdatePlan {
    UpdatePlan {
        via: SELF_UPDATER_VIA,
        program: executable.to_string_lossy().into_owned(),
        args: argv.iter().skip(1).map(|arg| (*arg).to_string()).collect(),
    }
}

pub(crate) fn run_update(
    plan: &UpdatePlan,
    mut on_progress: impl FnMut(String) + Send + 'static,
) -> Result<(), String> {
    let program =
        which::which(&plan.program).map_err(|_| format!("{} is not on PATH", plan.program))?;
    let mut command = std::process::Command::new(program);
    command.args(&plan.args);
    let mut pending = Vec::new();
    let output = paneflow_process::run_with_timeout_tapping_stderr(
        command,
        UPDATE_TIMEOUT,
        UPDATE_STDOUT_CAP,
        move |chunk| {
            pending.extend_from_slice(chunk);
            if let Some(line) = last_complete_line(&mut pending) {
                on_progress(line);
            }
        },
    )
    .map_err(|error| match error {
        paneflow_process::ProcError::Timeout => "the update timed out after 30 minutes".to_string(),
        error => error.to_string(),
    })?;
    if output.status.success() {
        return Ok(());
    }
    let reason = last_meaningful_line(&output.stderr)
        .or_else(|| last_meaningful_line(&output.stdout))
        .unwrap_or_else(|| format!("exited with {}", output.status));
    Err(reason)
}

pub(crate) fn plan_update(
    executable: &Path,
    real: &Path,
    update: RuntimeUpdate,
    latest: Option<&str>,
    label: &str,
    is_dir: &dyn Fn(&Path) -> bool,
) -> Result<UpdatePlan, String> {
    let uv_tools = uv_tool_dir(
        |name| std::env::var_os(name),
        paneflow_agent_config::home_dir(),
        cfg!(windows),
    );
    plan_update_with_uv_tools(
        executable,
        real,
        update,
        latest,
        label,
        is_dir,
        uv_tools.as_deref(),
    )
}

fn plan_update_with_uv_tools(
    executable: &Path,
    real: &Path,
    update: RuntimeUpdate,
    latest: Option<&str>,
    label: &str,
    is_dir: &dyn Fn(&Path) -> bool,
    uv_tools: Option<&Path>,
) -> Result<UpdatePlan, String> {
    let launcher = normalized(executable);
    let target = normalized(real);
    let anywhere = |needle: &str| launcher.contains(needle) || target.contains(needle);
    if anywhere("/mise/installs/") || anywhere("/mise/shims/") {
        return Err("Managed by mise: change the version mise pins.".into());
    }
    if anywhere("/microsoft/winget/") {
        return Err("Installed with WinGet: run winget upgrade.".into());
    }
    if anywhere("/chocolatey/") {
        return Err("Installed with Chocolatey: run choco upgrade as administrator.".into());
    }
    if let (Some(package), Some(tools)) = (update.pypi_package, uv_tools)
        && uv_tool_owns(executable, real, &tools.join(package))
    {
        return Ok(uv_plan(package));
    }
    if let Some(package) = update.npm_package
        && let Some(plan) = package_manager_plan(
            executable,
            real,
            package,
            update.npm_postinstall,
            latest,
            is_dir,
        )?
    {
        return Ok(plan);
    }
    if let Some((name, cask)) = homebrew_package(&target) {
        let mut args = vec!["upgrade".to_string()];
        if cask {
            args.push("--cask".into());
        }
        args.push(name);
        return Ok(UpdatePlan {
            via: "Homebrew",
            program: "brew".into(),
            args,
        });
    }
    if let Some(argv) = update.self_update {
        return Ok(self_update_plan(executable, argv));
    }
    Err(format!("Update {label} with the installer you used."))
}

fn uv_plan(package: &str) -> UpdatePlan {
    UpdatePlan {
        via: "uv",
        program: "uv".into(),
        args: vec!["tool".into(), "upgrade".into(), package.into()],
    }
}

pub(crate) fn uv_tool_dir(
    env: impl Fn(&str) -> Option<std::ffi::OsString>,
    home: Option<PathBuf>,
    windows: bool,
) -> Option<PathBuf> {
    let set = |name: &str| {
        env(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    if let Some(dir) = set("UV_TOOL_DIR") {
        return Some(dir);
    }
    if windows {
        return set("APPDATA").map(|appdata| appdata.join("uv").join("tools"));
    }
    set("XDG_DATA_HOME")
        .or_else(|| home.map(|home| home.join(".local").join("share")))
        .map(|data| data.join("uv").join("tools"))
}

fn uv_tool_owns(executable: &Path, real: &Path, tool: &Path) -> bool {
    let tool_real = std::fs::canonicalize(tool).unwrap_or_else(|_| tool.to_path_buf());
    let inside = [tool, tool_real.as_path()].into_iter().any(|tool| {
        let prefix = format!("{}/", comparable(tool).trim_end_matches('/'));
        comparable(real).starts_with(&prefix)
    });
    inside
        || std::fs::read_to_string(tool.join(UV_RECEIPT))
            .ok()
            .is_some_and(|receipt| receipt_lists(&receipt, &[executable, real]))
}

fn receipt_lists(receipt: &str, candidates: &[&Path]) -> bool {
    let Ok(receipt) = receipt.parse::<toml::Table>() else {
        return false;
    };
    let wanted: Vec<String> = candidates.iter().map(|path| comparable(path)).collect();
    receipt
        .get("tool")
        .and_then(|tool| tool.get("entrypoints"))
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.get("install-path")?.as_str())
        .any(|path| wanted.contains(&comparable(Path::new(path))))
}

fn comparable(path: &Path) -> String {
    let text = normalized(path);
    text.strip_prefix("//?/unc/")
        .map(|rest| format!("//{rest}"))
        .or_else(|| text.strip_prefix("//?/").map(str::to_string))
        .unwrap_or(text)
}

fn package_manager_plan(
    executable: &Path,
    real: &Path,
    package: &str,
    postinstall: bool,
    latest: Option<&str>,
    is_dir: &dyn Fn(&Path) -> bool,
) -> Result<Option<UpdatePlan>, String> {
    let launcher = normalized(executable);
    let target = normalized(real);
    let spec = format!("{package}@{}", latest.unwrap_or("latest"));
    let installed_segment = format!("/node_modules/{}/", package.to_ascii_lowercase());
    let plan = |via: &'static str, program: &str, args: &[&str]| {
        Ok(Some(UpdatePlan {
            via,
            program: program.into(),
            args: args
                .iter()
                .map(|arg| (*arg).to_string())
                .chain(postinstall_args(program, package, postinstall))
                .chain(std::iter::once(spec.clone()))
                .collect(),
        }))
    };

    if let Some(root) = launcher
        .find("/.bun/bin/")
        .map(|at| executable_text(executable)[..at].to_string())
    {
        let global = Path::new(&root)
            .join(".bun")
            .join("install")
            .join("global")
            .join("node_modules")
            .join(package);
        if is_dir(&global) || target.contains(&installed_segment) {
            return plan("bun", "bun", &["add", "-g"]);
        }
    }
    if launcher.contains("/.volta/bin/") || launcher.contains("/volta/bin/") {
        return plan("Volta", "volta", &["install"]);
    }
    let windows_prefix = executable
        .parent()
        .filter(|dir| is_dir(&dir.join("node_modules").join(package)));
    let under_node_modules = target.contains(&installed_segment) || windows_prefix.is_some();
    if !under_node_modules {
        return Ok(None);
    }
    if has_segment(&launcher, "pnpm") || has_segment(&target, "pnpm") || target.contains("/.pnpm/")
    {
        return plan("pnpm", "pnpm", &["add", "-g"]);
    }
    if target.contains("/yarn/global/node_modules/") || launcher.contains("/yarn/bin/") {
        return plan("Yarn", "yarn", &["global", "add"]);
    }
    if let Some(prefix) = windows_prefix {
        let prefix = prefix.to_string_lossy().into_owned();
        return plan("npm", "npm", &["install", "-g", "--prefix", &prefix]);
    }
    let lib_segment = format!("/lib{installed_segment}");
    if let Some(at) = target.find(&lib_segment) {
        let prefix = executable_text(real)[..at].to_string();
        let prefix = if prefix.is_empty() {
            "/".to_string()
        } else {
            prefix
        };
        return plan("npm", "npm", &["install", "-g", "--prefix", &prefix]);
    }
    Err("Installed inside a project's node_modules: update it from that project.".into())
}

fn homebrew_package(target: &str) -> Option<(String, bool)> {
    for (marker, cask) in [("/cellar/", false), ("/caskroom/", true)] {
        if let Some(at) = target.find(marker) {
            let name = target[at + marker.len()..].split('/').next()?;
            if !name.is_empty() {
                return Some((name.to_string(), cask));
            }
        }
    }
    None
}

fn executable_text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn normalized(path: &Path) -> String {
    executable_text(path).to_ascii_lowercase()
}

fn has_segment(path: &str, segment: &str) -> bool {
    path.split('/').any(|part| part == segment)
}

fn quote_for_display(token: &str) -> String {
    if !token.is_empty()
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./:@=\\".contains(&b))
    {
        token.to_string()
    } else {
        format!("\"{token}\"")
    }
}

fn latest_version(
    update: RuntimeUpdate,
    executable: &Path,
    cli_timeout: Duration,
) -> Option<String> {
    if let Some(package) = update.npm_package {
        return npm_latest_version(NPM_REGISTRY, package);
    }
    if let Some(package) = update.pypi_package {
        return pypi_latest_version(PYPI_SIMPLE_INDEX, package);
    }
    let (argv, pointer) = update.latest_argv.zip(update.latest_json_pointer)?;
    cli_latest_version(
        executable,
        argv.get(1..).unwrap_or_default(),
        pointer,
        cli_timeout,
    )
}

fn cli_latest_version(
    executable: &Path,
    args: &[&str],
    pointer: &str,
    timeout: Duration,
) -> Option<String> {
    let mut command = std::process::Command::new(executable);
    command.args(args);
    let output = paneflow_process::run_with_timeout(command, timeout, LATEST_CLI_STDOUT_CAP)
        .map_err(|error| {
            tracing::debug!(
                target: "paneflow_app::agent_updates",
                executable = %executable.display(),
                "latest version command failed: {error}"
            )
        })
        .ok()?;
    if !output.status.success() {
        tracing::debug!(
            target: "paneflow_app::agent_updates",
            executable = %executable.display(),
            status = %output.status,
            "latest version command exited unsuccessfully"
        );
        return None;
    }
    let body: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    let latest = body.pointer(pointer)?.as_str()?.trim();
    (!latest.is_empty()).then(|| latest.to_string())
}

fn npm_latest_version(registry: &str, package: &str) -> Option<String> {
    let url = format!("{registry}/{}/latest", package.replace('/', "%2F"));
    let mut response = paneflow_http::agent_within(REGISTRY_TIMEOUT)
        .get(&url)
        .header("Accept", "application/json")
        .call()
        .map_err(|error| tracing::debug!(target: "paneflow_app::agent_updates", %package, "npm registry lookup failed: {error}"))
        .ok()?;
    let body: serde_json::Value = response.body_mut().read_json().ok()?;
    body.get("version")?.as_str().map(str::to_string)
}

fn pypi_project_url(index: &str, package: &str) -> String {
    format!("{}/{package}/", index.trim_end_matches('/'))
}

fn pypi_latest_version(index: &str, package: &str) -> Option<String> {
    let mut response = paneflow_http::agent_within(REGISTRY_TIMEOUT)
        .get(&pypi_project_url(index, package))
        .header("Accept", PYPI_SIMPLE_JSON)
        .call()
        .map_err(|error| tracing::debug!(target: "paneflow_app::agent_updates", %package, "PyPI lookup failed: {error}"))
        .ok()?;
    let body = response.body_mut().read_to_vec().ok()?;
    latest_stable_release(&body)
}

fn latest_stable_release(body: &[u8]) -> Option<String> {
    let body: serde_json::Value = serde_json::from_slice(body).ok()?;
    body.get("files")?
        .as_array()?
        .iter()
        .filter(|file| {
            file.get("yanked")
                .is_none_or(|yanked| matches!(yanked, serde_json::Value::Bool(false)))
        })
        .filter_map(|file| distribution_version(file.get("filename")?.as_str()?))
        .filter(|version| is_stable_release(version))
        .max_by_key(|version| version_numbers(version))
        .map(str::to_string)
}

fn distribution_version(filename: &str) -> Option<&str> {
    if let Some(stem) = filename.strip_suffix(".whl") {
        return stem.split('-').nth(1);
    }
    filename
        .strip_suffix(".tar.gz")
        .or_else(|| filename.strip_suffix(".zip"))?
        .rsplit('-')
        .next()
}

fn is_stable_release(version: &str) -> bool {
    version
        .split('.')
        .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        && version_numbers(version).is_some()
}

pub(crate) fn version_is_newer(candidate: &str, installed: &str) -> bool {
    match (version_numbers(candidate), version_numbers(installed)) {
        (Some(candidate), Some(installed)) => candidate > installed,
        _ => false,
    }
}

fn version_numbers(version: &str) -> Option<Vec<u64>> {
    let core = version
        .trim()
        .trim_start_matches(['v', 'V'])
        .split(['-', '+', ' '])
        .next()?;
    let numbers = core
        .split('.')
        .map(str::parse::<u64>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    (numbers.len() >= 2).then_some(numbers)
}

fn last_complete_line(pending: &mut Vec<u8>) -> Option<String> {
    let end = pending
        .iter()
        .rposition(|byte| matches!(byte, b'\n' | b'\r'))?;
    let complete: Vec<u8> = pending.drain(..=end).collect();
    last_meaningful_line(&complete)
}

fn last_meaningful_line(bytes: &[u8]) -> Option<String> {
    let text = strip_ansi(&String::from_utf8_lossy(bytes));
    text.split(['\n', '\r'])
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .map(|line| line.chars().take(PROGRESS_MAX_CHARS).collect())
}

fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        if chars.next_if_eq(&'[').is_some() {
            for next in chars.by_ref() {
                if next.is_ascii_alphabetic() || next == '~' {
                    break;
                }
            }
        } else if chars.next_if_eq(&']').is_some() {
            while let Some(next) = chars.next() {
                if next == '\u{7}' || (next == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                    break;
                }
            }
        } else {
            chars.next();
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) enum FakeUpdateCheck<'a> {
        Prints { stdout: &'a [u8], exit_code: u8 },
        Hangs,
        RecordsItsPath,
        UpdateReadsStdin,
    }

    pub(crate) fn fake_grok(dir: &Path, check: FakeUpdateCheck<'_>) -> PathBuf {
        let (stdout, exit_code) = match check {
            FakeUpdateCheck::Prints { stdout, exit_code } => (stdout, exit_code),
            _ => (&b""[..], 0),
        };
        std::fs::write(dir.join("out.json"), stdout).unwrap();
        let windows = cfg!(windows);
        let body = match check {
            FakeUpdateCheck::Prints { .. } if windows => {
                format!("type \"%~dp0out.json\"\r\nexit /b {exit_code}")
            }
            FakeUpdateCheck::Prints { .. } => {
                format!("cat \"$(dirname \"$0\")/out.json\"\nexit {exit_code}")
            }
            FakeUpdateCheck::Hangs if windows => {
                "ping -n 120 127.0.0.1 > \"%~dp0held.txt\"".to_string()
            }
            FakeUpdateCheck::Hangs => {
                "echo $$ > \"$(dirname \"$0\")/pid.txt\"\nexec sleep 120".to_string()
            }
            FakeUpdateCheck::RecordsItsPath if windows => {
                "echo %~f0> \"%~dp0called.txt\"\r\nexit /b 0".to_string()
            }
            FakeUpdateCheck::RecordsItsPath => {
                "printf '%s' \"$0\" > \"$(dirname \"$0\")/called.txt\"\nexit 0".to_string()
            }
            FakeUpdateCheck::UpdateReadsStdin if windows => {
                "set /p line=\r\necho read> \"%~dp0updated.txt\"\r\nexit /b 0".to_string()
            }
            FakeUpdateCheck::UpdateReadsStdin => {
                "read line\necho read > \"$(dirname \"$0\")/updated.txt\"\nexit 0".to_string()
            }
        };
        if windows {
            let path = dir.join("grok.cmd");
            std::fs::write(
                &path,
                format!(
                    "@echo off\r\nif \"%1\"==\"--version\" (\r\necho grok 1.0.106\r\nexit /b 0\r\n)\r\n{body}\r\n"
                ),
            )
            .unwrap();
            path
        } else {
            let path = dir.join("grok");
            std::fs::write(
                &path,
                format!(
                    "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo grok 1.0.106; exit 0; fi\n{body}\n"
                ),
            )
            .unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            path
        }
    }

    pub(crate) fn grok_update() -> RuntimeUpdate {
        paneflow_agent_config::runtime_by_slug("grok")
            .expect("grok")
            .update
    }

    pub(crate) fn inspect_fake(executable: &Path) -> AgentInspection {
        inspect_executable(grok_update(), Some(executable.to_path_buf()), "Grok")
    }

    pub(crate) const NEWER_GROK: &[u8] = br#"{"currentVersion":"1.0.106","latestVersion":"1.0.107","updateAvailable":true,"installer":"internal","channel":"stable","autoUpdate":true,"error":null}"#;

    fn latest_from(stdout: &[u8], exit_code: u8) -> Option<String> {
        let temp = tempfile::TempDir::new().unwrap();
        let grok = fake_grok(temp.path(), FakeUpdateCheck::Prints { stdout, exit_code });
        inspect_fake(&grok).latest
    }

    fn card_offer(inspection: AgentInspection, method: UpdateMethod) -> Option<UpdatePlan> {
        let state = AgentUpdateState {
            inspection: Some(inspection),
            phase: None,
        };
        state
            .offered_update(method, Some("1.0.106"))
            .map(|(plan, _)| plan.clone())
    }

    #[test]
    fn grok_declares_its_latest_version_command_and_keeps_its_own_updater() {
        let update = grok_update();
        assert_eq!(
            update.latest_argv,
            Some(&["grok", "update", "--check", "--json"][..])
        );
        assert_eq!(update.latest_json_pointer, Some("/latestVersion"));
        assert_eq!(update.self_update, Some(&["grok", "update"][..]));
        assert_eq!(update.npm_package, None);
    }

    #[test]
    fn a_newer_release_reported_by_grok_offers_its_built_in_updater() {
        let temp = tempfile::TempDir::new().unwrap();
        let grok = fake_grok(
            temp.path(),
            FakeUpdateCheck::Prints {
                stdout: NEWER_GROK,
                exit_code: 0,
            },
        );
        assert_eq!(
            crate::agent_launcher::probe_version(&grok).as_deref(),
            Some("1.0.106")
        );
        let inspection = inspect_fake(&grok);
        assert_eq!(inspection.latest.as_deref(), Some("1.0.107"));
        let automatic = card_offer(inspection.clone(), UpdateMethod::Auto).unwrap();
        assert_eq!(automatic.via, SELF_UPDATER_VIA);
        assert_eq!(automatic.args, ["update"]);
        let built_in = card_offer(inspection, UpdateMethod::SelfUpdate).unwrap();
        assert_eq!(built_in.via, SELF_UPDATER_VIA);
        assert_eq!(UpdateMethod::SelfUpdate.label(), "Built-in updater");
    }

    #[test]
    fn an_installed_goose_plans_goose_update_and_shows_no_latest_version() {
        let temp = tempfile::TempDir::new().unwrap();
        let goose = temp
            .path()
            .join(if cfg!(windows) { "goose.exe" } else { "goose" });
        std::fs::write(&goose, b"goose").unwrap();
        let runtime = paneflow_agent_config::runtime_by_slug("goose").expect("goose");
        let inspection = inspect_executable(runtime.update, Some(goose.clone()), runtime.label);
        assert_eq!(inspection.latest, None);
        let methods: Vec<UpdateMethod> = inspection.plans.iter().map(|(m, _)| *m).collect();
        assert_eq!(methods, [UpdateMethod::Auto, UpdateMethod::SelfUpdate]);
        for method in [UpdateMethod::Auto, UpdateMethod::SelfUpdate] {
            let plan = inspection.plan(method).unwrap().as_ref().unwrap();
            assert_eq!(plan.via, SELF_UPDATER_VIA);
            assert_eq!(plan.program, goose.to_string_lossy());
            assert_eq!(plan.args, ["update"]);
        }
        let state = AgentUpdateState {
            inspection: Some(inspection),
            phase: None,
        };
        assert_eq!(state.newer_version(Some("1.63.0")), None);
        assert!(!state.is_up_to_date(Some("1.63.0")));
        assert!(
            state
                .offered_update(UpdateMethod::Auto, Some("1.63.0"))
                .is_none()
        );
    }

    #[test]
    fn a_grok_already_on_its_latest_release_offers_no_update() {
        let temp = tempfile::TempDir::new().unwrap();
        let grok = fake_grok(
            temp.path(),
            FakeUpdateCheck::Prints {
                stdout: br#"{"currentVersion":"1.0.106","latestVersion":"1.0.106","updateAvailable":false}"#,
                exit_code: 0,
            },
        );
        let inspection = inspect_fake(&grok);
        assert_eq!(inspection.latest.as_deref(), Some("1.0.106"));
        assert_eq!(card_offer(inspection, UpdateMethod::Auto), None);
    }

    #[test]
    fn a_latest_version_that_is_null_missing_or_not_json_is_absent() {
        assert_eq!(latest_from(br#"{"latestVersion":null}"#, 0), None);
        assert_eq!(latest_from(br#"{"currentVersion":"1.0.106"}"#, 0), None);
        assert_eq!(latest_from(br#"{"latestVersion":""}"#, 0), None);
        assert_eq!(latest_from(br#"{"latestVersion":107}"#, 0), None);
        assert_eq!(latest_from(b"Grok is up to date (1.0.106)", 0), None);
    }

    #[test]
    fn a_latest_version_printed_by_a_failing_command_is_ignored() {
        assert_eq!(latest_from(NEWER_GROK, 1), None);
    }

    #[test]
    fn a_latest_version_command_that_prints_more_than_64_kib_is_ignored() {
        let mut stdout = br#"{"latestVersion":"1.0.107","padding":""#.to_vec();
        stdout.extend(std::iter::repeat_n(b'x', 70 * 1024));
        stdout.extend_from_slice(br#""}"#);
        assert_eq!(latest_from(&stdout, 0), None);
    }

    #[test]
    fn a_latest_version_command_that_never_exits_is_stopped() {
        let temp = tempfile::TempDir::new().unwrap();
        let grok = fake_grok(temp.path(), FakeUpdateCheck::Hangs);
        let inspection = inspect_executable_within(
            grok_update(),
            Some(grok),
            "Grok",
            Duration::from_millis(200),
        );
        assert_eq!(inspection.latest, None);
        let returned_at = std::time::Instant::now();
        let deadline = returned_at + Duration::from_secs(30);
        let a_survivor_has_written_its_marker_by = returned_at + Duration::from_secs(2);
        loop {
            match fake_marker(temp.path()) {
                FakeMarker::Released => break,
                FakeMarker::Unwritten
                    if std::time::Instant::now() >= a_survivor_has_written_its_marker_by =>
                {
                    break;
                }
                FakeMarker::Unwritten | FakeMarker::HeldByARunningFake => {}
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the fake grok kept running after inspect returned"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    enum FakeMarker {
        Unwritten,
        HeldByARunningFake,
        Released,
    }

    fn fake_marker(dir: &Path) -> FakeMarker {
        if cfg!(windows) {
            let held = dir.join("held.txt");
            if !held.exists() {
                FakeMarker::Unwritten
            } else if std::fs::remove_file(&held).is_ok() {
                FakeMarker::Released
            } else {
                FakeMarker::HeldByARunningFake
            }
        } else {
            let pid = std::fs::read_to_string(dir.join("pid.txt")).unwrap_or_default();
            if pid.trim().is_empty() {
                return FakeMarker::Unwritten;
            }
            let running = std::process::Command::new("kill")
                .args(["-0", pid.trim()])
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap()
                .success();
            if running {
                FakeMarker::HeldByARunningFake
            } else {
                FakeMarker::Released
            }
        }
    }

    #[test]
    fn the_latest_version_command_runs_the_real_grok_and_not_the_paneflow_shim() {
        let temp = tempfile::TempDir::new().unwrap();
        let shim_dir = temp.path().join("shim");
        let real_dir = temp.path().join("real");
        std::fs::create_dir_all(&shim_dir).unwrap();
        std::fs::create_dir_all(&real_dir).unwrap();
        fake_grok(&shim_dir, FakeUpdateCheck::RecordsItsPath);
        std::fs::write(shim_dir.join("paneflow-ai-hook.exe"), b"").unwrap();
        std::fs::write(shim_dir.join("paneflow-ai-hook"), b"").unwrap();
        let real = fake_grok(&real_dir, FakeUpdateCheck::RecordsItsPath);
        let search_path = std::env::join_paths([&shim_dir, &real_dir]).unwrap();
        let resolved = crate::agent_launcher::real_executable_on("grok", Some(search_path));
        inspect_executable(grok_update(), resolved, "Grok");
        assert!(!shim_dir.join("called.txt").exists());
        let recorded = std::fs::read_to_string(real_dir.join("called.txt")).unwrap();
        assert_eq!(
            std::fs::canonicalize(recorded.trim()).unwrap(),
            std::fs::canonicalize(&real).unwrap()
        );
    }

    #[test]
    fn the_update_button_command_closes_stdin_so_an_updater_waiting_for_input_ends() {
        let temp = tempfile::TempDir::new().unwrap();
        let grok = fake_grok(temp.path(), FakeUpdateCheck::UpdateReadsStdin);
        let plan = method_plan(
            UpdateMethod::SelfUpdate,
            &grok,
            &grok,
            grok_update(),
            Some("1.0.107"),
            "Grok",
            &|_| false,
        )
        .unwrap();
        assert_eq!(plan.args, ["update"]);
        run_update(&plan, |_| {}).unwrap();
        assert!(temp.path().join("updated.txt").exists());
    }

    fn vibe_update() -> RuntimeUpdate {
        paneflow_agent_config::runtime_by_slug("vibe")
            .expect("vibe")
            .update
    }

    fn pypi_file(filename: &str, yanked: serde_json::Value) -> serde_json::Value {
        serde_json::json!({ "filename": filename, "url": format!("https://files.example/{filename}"), "hashes": {}, "yanked": yanked })
    }

    fn simple_page(files: &[serde_json::Value]) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "meta": { "api-version": "1.4" },
            "name": "mistral-vibe",
            "files": files,
        }))
        .unwrap()
    }

    fn serve_once(response: Vec<u8>) -> (String, std::thread::JoinHandle<String>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0u8; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = stream.read(&mut buffer).unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
            }
            stream.write_all(&response).unwrap();
            String::from_utf8_lossy(&request).into_owned()
        });
        (format!("http://{address}/simple"), handle)
    }

    fn http_ok(content_type: &str, body: &[u8]) -> Vec<u8> {
        let mut response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        response.extend_from_slice(body);
        response
    }

    #[test]
    fn mistral_vibe_declares_its_pypi_package_and_the_uv_method() {
        let update = vibe_update();
        assert_eq!(update.pypi_package, Some("mistral-vibe"));
        assert!(UpdateMethod::Uv.declared(update));
        assert!(!UpdateMethod::Npm.declared(update));
        assert!(!UpdateMethod::Uv.declared(CODEX));
        assert_eq!(UpdateMethod::Uv.label(), "uv");
    }

    #[test]
    fn the_latest_pypi_release_skips_pre_releases_and_yanked_files() {
        let page = simple_page(&[
            pypi_file(
                "mistral_vibe-3.2.1-py3-none-any.whl",
                serde_json::json!(false),
            ),
            pypi_file("mistral_vibe-3.2.2.tar.gz", serde_json::json!(false)),
            pypi_file(
                "mistral_vibe-3.2.2-cp312-abi3-win_amd64.whl",
                serde_json::json!(false),
            ),
            pypi_file(
                "mistral_vibe-3.3.0rc1-py3-none-any.whl",
                serde_json::json!(false),
            ),
        ]);
        assert_eq!(latest_stable_release(&page).as_deref(), Some("3.2.2"));

        let yanked_top = simple_page(&[
            pypi_file(
                "mistral_vibe-3.2.1-py3-none-any.whl",
                serde_json::json!(false),
            ),
            pypi_file(
                "mistral_vibe-3.2.2-py3-none-any.whl",
                serde_json::json!(false),
            ),
            pypi_file(
                "mistral_vibe-3.2.3-py3-none-any.whl",
                serde_json::json!(true),
            ),
            pypi_file(
                "mistral_vibe-3.2.3.tar.gz",
                serde_json::json!("broken metadata"),
            ),
        ]);
        assert_eq!(latest_stable_release(&yanked_top).as_deref(), Some("3.2.2"));
        assert_eq!(latest_stable_release(b"<html>mistral-vibe</html>"), None);
        assert_eq!(latest_stable_release(br#"{"files": "none"}"#), None);
    }

    #[test]
    fn the_pypi_request_asks_for_the_simple_json_form_of_the_public_project_page() {
        assert_eq!(
            pypi_project_url(PYPI_SIMPLE_INDEX, "mistral-vibe"),
            "https://pypi.org/simple/mistral-vibe/"
        );
        let page = simple_page(&[pypi_file(
            "mistral_vibe-3.2.2-py3-none-any.whl",
            serde_json::json!(false),
        )]);
        let (index, request) = serve_once(http_ok(PYPI_SIMPLE_JSON, &page));
        assert_eq!(
            pypi_latest_version(&index, "mistral-vibe").as_deref(),
            Some("3.2.2")
        );
        let request = request.join().unwrap().to_ascii_lowercase();
        assert!(
            request.starts_with("get /simple/mistral-vibe/ http/1.1\r\n"),
            "{request}"
        );
        assert!(
            request.contains("\r\naccept: application/vnd.pypi.simple.v1+json\r\n"),
            "{request}"
        );
    }

    #[test]
    fn a_registry_that_never_stops_answering_offers_no_update() {
        for lookup in [npm_latest_version, pypi_latest_version] {
            let registry = crate::update::verified_download::tests::never_answering_server();
            let (done, result) = std::sync::mpsc::channel();
            std::thread::spawn(move || done.send(lookup(&registry, "mistral-vibe")));
            let latest = result
                .recv_timeout(Duration::from_secs(60))
                .expect("the lookup outlived its limit");
            assert_eq!(latest, None);
        }
    }

    #[test]
    fn a_pypi_body_that_is_not_the_expected_json_or_a_network_error_offers_no_update() {
        let (index, request) = serve_once(http_ok("text/html", b"<html>mistral-vibe</html>"));
        assert_eq!(pypi_latest_version(&index, "mistral-vibe"), None);
        request.join().unwrap();

        let (dropped, request) = serve_once(Vec::new());
        assert_eq!(pypi_latest_version(&dropped, "mistral-vibe"), None);
        request.join().unwrap();

        let state = AgentUpdateState {
            inspection: Some(AgentInspection {
                executable: Some(PathBuf::from("/home/u/.local/bin/vibe")),
                latest: None,
                min_version: None,
                plans: vec![(UpdateMethod::Auto, Ok(uv_plan("mistral-vibe")))],
            }),
            phase: None,
        };
        assert_eq!(
            state.offered_update(UpdateMethod::Auto, Some("3.2.2")),
            None
        );
    }

    fn vibe_plan(executable: &Path, real: &Path, uv_tools: &Path) -> Result<UpdatePlan, String> {
        plan_update_with_uv_tools(
            executable,
            real,
            vibe_update(),
            Some("3.2.3"),
            "Mistral Vibe",
            &|_| false,
            Some(uv_tools),
        )
    }

    #[test]
    fn a_vibe_whose_real_file_lies_in_its_uv_tool_folder_is_updated_with_uv() {
        let temp = tempfile::TempDir::new().unwrap();
        let tools = temp.path().join("uv").join("tools");
        let real = tools.join("mistral-vibe").join("bin").join("vibe");
        std::fs::create_dir_all(real.parent().unwrap()).unwrap();
        std::fs::write(&real, b"launcher").unwrap();
        let link = temp.path().join(".local").join("bin").join("vibe");
        let plan = vibe_plan(&link, &real, &tools).unwrap();
        assert_eq!(plan.via, "uv");
        assert_eq!(plan.display_command(), "uv tool upgrade mistral-vibe");
        assert_eq!(
            method_plan(
                UpdateMethod::Uv,
                &link,
                &real,
                vibe_update(),
                None,
                "Mistral Vibe",
                &|_| false
            )
            .unwrap(),
            plan
        );
    }

    #[test]
    fn a_vibe_copy_that_the_uv_receipt_lists_as_an_entry_point_is_updated_with_uv() {
        let temp = tempfile::TempDir::new().unwrap();
        let tools = temp.path().join("uv").join("tools");
        let tool = tools.join("mistral-vibe");
        std::fs::create_dir_all(&tool).unwrap();
        let copy = temp.path().join(".local").join("bin").join("vibe.exe");
        std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
        std::fs::write(&copy, b"trampoline").unwrap();
        let install_path = copy.to_string_lossy().replace('\\', "/");
        std::fs::write(
            tool.join(UV_RECEIPT),
            format!(
                "[tool]\nrequirements = [{{ name = \"mistral-vibe\" }}]\npython = \"3.14\"\nentrypoints = [\n    {{ name = \"vibe\", install-path = \"{install_path}\", from = \"mistral-vibe\" }},\n]\n"
            ),
        )
        .unwrap();
        let plan = vibe_plan(&copy, &copy, &tools).unwrap();
        assert_eq!(plan.display_command(), "uv tool upgrade mistral-vibe");

        std::fs::write(tool.join(UV_RECEIPT), b"[tool\nentrypoints = ").unwrap();
        assert_eq!(
            vibe_plan(&copy, &copy, &tools).unwrap_err(),
            "Update Mistral Vibe with the installer you used."
        );
    }

    #[test]
    fn a_vibe_installed_by_neither_uv_nor_homebrew_is_refused_and_homebrew_keeps_its_rule() {
        let temp = tempfile::TempDir::new().unwrap();
        let tools = temp.path().join("uv").join("tools");
        let pip = Path::new("/home/u/.local/bin/vibe");
        assert_eq!(
            vibe_plan(pip, pip, &tools).unwrap_err(),
            "Update Mistral Vibe with the installer you used."
        );
        let brew = Path::new("/opt/homebrew/Cellar/mistral-vibe/3.2.2/libexec/bin/vibe");
        let plan = vibe_plan(Path::new("/opt/homebrew/bin/vibe"), brew, &tools).unwrap();
        assert_eq!(plan.display_command(), "brew upgrade mistral-vibe");
    }

    #[test]
    fn the_uv_tool_folder_follows_uv_tool_dir_then_the_platform_default() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| std::ffi::OsString::from(value))
            }
        };
        let home = Some(PathBuf::from("/home/u"));
        assert_eq!(
            uv_tool_dir(
                env(&[("UV_TOOL_DIR", "/opt/uv-tools"), ("XDG_DATA_HOME", "/data")]),
                home.clone(),
                false
            ),
            Some(PathBuf::from("/opt/uv-tools"))
        );
        assert_eq!(
            uv_tool_dir(
                env(&[
                    ("UV_TOOL_DIR", "D:\\tools"),
                    ("APPDATA", "C:\\Users\\u\\AppData\\Roaming")
                ]),
                home.clone(),
                true
            ),
            Some(PathBuf::from("D:\\tools"))
        );
        assert_eq!(
            uv_tool_dir(env(&[("XDG_DATA_HOME", "/data")]), home.clone(), false),
            Some(PathBuf::from("/data").join("uv").join("tools"))
        );
        assert_eq!(
            uv_tool_dir(
                env(&[("UV_TOOL_DIR", ""), ("XDG_DATA_HOME", "")]),
                home.clone(),
                false
            ),
            Some(
                PathBuf::from("/home/u")
                    .join(".local")
                    .join("share")
                    .join("uv")
                    .join("tools")
            )
        );
        assert_eq!(
            uv_tool_dir(
                env(&[
                    ("APPDATA", "C:\\Users\\u\\AppData\\Roaming"),
                    ("XDG_DATA_HOME", "/data")
                ]),
                home,
                true
            ),
            Some(
                PathBuf::from("C:\\Users\\u\\AppData\\Roaming")
                    .join("uv")
                    .join("tools")
            )
        );
    }

    const CLAUDE: RuntimeUpdate = RuntimeUpdate {
        npm_package: Some("@anthropic-ai/claude-code"),
        pypi_package: None,
        self_update: Some(&["claude", "update"]),
        curl_script: Some("https://claude.ai/install.sh"),
        powershell_script: Some("https://claude.ai/install.ps1"),
        npm_postinstall: false,
        min_version: None,
        latest_argv: None,
        latest_json_pointer: None,
    };
    const CODEX: RuntimeUpdate = RuntimeUpdate {
        npm_package: Some("@openai/codex"),
        pypi_package: None,
        self_update: None,
        curl_script: None,
        powershell_script: None,
        npm_postinstall: false,
        min_version: None,
        latest_argv: None,
        latest_json_pointer: None,
    };

    fn opencode() -> RuntimeUpdate {
        paneflow_agent_config::runtime_by_slug("opencode")
            .expect("opencode")
            .update
    }

    fn opencode_explicit(method: UpdateMethod) -> Result<UpdatePlan, String> {
        let exe = Path::new("/home/u/.local/bin/opencode");
        method_plan(
            method,
            exe,
            exe,
            opencode(),
            Some("2.6.0"),
            "OpenCode",
            &|_| false,
        )
    }

    #[test]
    fn opencode_package_managers_let_its_postinstall_link_the_binary() {
        assert_eq!(
            opencode_explicit(UpdateMethod::Npm)
                .unwrap()
                .display_command(),
            "npm install -g @opencode/cli@2.6.0"
        );
        assert_eq!(
            opencode_explicit(UpdateMethod::Bun)
                .unwrap()
                .display_command(),
            "bun add -g --trust @opencode/cli@2.6.0"
        );
        assert_eq!(
            opencode_explicit(UpdateMethod::Pnpm).unwrap().args,
            [
                "add",
                "-g",
                "--allow-build=@opencode/cli",
                "@opencode/cli@2.6.0"
            ]
        );
        assert_eq!(
            opencode_explicit(UpdateMethod::Yarn)
                .unwrap()
                .display_command(),
            "yarn global add @opencode/cli@2.6.0"
        );
    }

    #[test]
    fn an_opencode_bun_global_is_updated_with_trust_and_codex_without_it() {
        let exe = "C:/Users/u/.bun/bin/opencode.exe";
        let dirs = ["C:/Users/u/.bun/install/global/node_modules/@opencode/cli".to_string()];
        let bun = plan_update(
            Path::new(exe),
            Path::new(exe),
            opencode(),
            Some("2.6.0"),
            "OpenCode",
            &|path| dirs.contains(&path.to_string_lossy().replace('\\', "/")),
        )
        .unwrap();
        assert_eq!(
            bun.display_command(),
            "bun add -g --trust @opencode/cli@2.6.0"
        );
        let pnpm = plan_update(
            Path::new("/home/u/.local/share/pnpm/opencode"),
            Path::new("/home/u/.local/share/pnpm/global/5/node_modules/@opencode/cli/bin/opencode"),
            opencode(),
            Some("2.6.0"),
            "OpenCode",
            &|_| false,
        )
        .unwrap();
        assert_eq!(
            pnpm.args,
            [
                "add",
                "-g",
                "--allow-build=@opencode/cli",
                "@opencode/cli@2.6.0"
            ]
        );
        let codex = "C:/Users/u/.bun/bin/codex.exe";
        let codex_plan = plan(
            codex,
            codex,
            CODEX,
            &["C:/Users/u/.bun/install/global/node_modules/@openai/codex"],
        )
        .unwrap();
        assert_eq!(
            codex_plan.display_command(),
            "bun add -g @openai/codex@9.9.9"
        );
    }

    #[test]
    fn the_opencode_script_method_names_its_missing_windows_installer() {
        let plan = opencode_explicit(UpdateMethod::Script);
        if cfg!(windows) {
            assert_eq!(
                plan.unwrap_err(),
                "OpenCode has no official installer script."
            );
        } else {
            assert_eq!(
                plan.unwrap().args,
                ["-c", "curl -fsSL https://opencode.ai/v2/install | bash"]
            );
        }
    }

    #[test]
    fn an_install_below_the_minimum_version_is_offered_no_update() {
        let state = AgentUpdateState {
            inspection: Some(AgentInspection {
                executable: None,
                latest: Some("2.6.0".into()),
                min_version: opencode().min_version,
                plans: Vec::new(),
            }),
            phase: None,
        };
        assert_eq!(state.newer_version(Some("1.19.5")), None);
        assert_eq!(state.below_min_version(Some("1.19.5")), Some("2.0.0"));
        assert_eq!(state.newer_version(Some("2.5.0")), Some("2.6.0"));
        assert_eq!(state.below_min_version(Some("2.5.0")), None);
        assert_eq!(state.below_min_version(Some("2.0.0")), None);
        assert_eq!(state.below_min_version(None), None);
    }

    fn explicit(method: UpdateMethod, update: RuntimeUpdate) -> Result<UpdatePlan, String> {
        let exe = Path::new("/home/u/.local/bin/agent");
        method_plan(method, exe, exe, update, Some("9.9.9"), "Agent", &|_| false)
    }

    #[test]
    fn an_explicit_package_manager_installs_the_package_globally_with_that_tool() {
        let cases = [
            (UpdateMethod::Npm, "npm install -g @openai/codex@9.9.9"),
            (UpdateMethod::Bun, "bun add -g @openai/codex@9.9.9"),
            (UpdateMethod::Pnpm, "pnpm add -g @openai/codex@9.9.9"),
            (UpdateMethod::Yarn, "yarn global add @openai/codex@9.9.9"),
        ];
        for (method, command) in cases {
            assert_eq!(explicit(method, CODEX).unwrap().display_command(), command);
        }
        assert!(explicit(UpdateMethod::SelfUpdate, CODEX).is_err());
        assert!(explicit(UpdateMethod::Script, CODEX).is_err());
    }

    #[test]
    fn the_installer_script_runs_through_powershell_on_windows_and_curl_elsewhere() {
        let windows = script_plan("https://claude.ai/install.ps1", true);
        assert_eq!(windows.program, "powershell");
        assert_eq!(
            windows.args.last().unwrap(),
            "irm https://claude.ai/install.ps1 | iex"
        );
        let unix = script_plan("https://claude.ai/install.sh", false);
        assert_eq!(unix.program, "bash");
        assert_eq!(
            unix.args,
            ["-c", "curl -fsSL https://claude.ai/install.sh | bash"]
        );
        assert!(explicit(UpdateMethod::Script, CLAUDE).is_ok());
    }

    #[test]
    fn method_ids_round_trip_and_unknown_ones_fall_back_to_automatic() {
        for method in UpdateMethod::ALL {
            assert_eq!(UpdateMethod::from_id(Some(method.id())), method);
        }
        assert_eq!(UpdateMethod::from_id(Some("brew")), UpdateMethod::Auto);
        assert_eq!(UpdateMethod::from_id(None), UpdateMethod::Auto);
    }

    #[test]
    fn the_public_schema_accepts_every_update_method_settings_can_save() {
        let schema_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../schemas/paneflow.schema.json");
        let schema: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(schema_path).expect("schema"))
                .expect("schema JSON");
        let mut accepted: Vec<&str> =
            schema["properties"]["agents"]["properties"]["update_methods"]["additionalProperties"]
                ["enum"]
                .as_array()
                .expect("update_methods enum")
                .iter()
                .filter_map(serde_json::Value::as_str)
                .collect();
        let mut saved: Vec<&str> = UpdateMethod::ALL
            .into_iter()
            .map(UpdateMethod::id)
            .collect();
        accepted.sort_unstable();
        saved.sort_unstable();
        assert_eq!(accepted, saved);
    }

    #[test]
    fn a_second_copy_is_flagged_only_when_the_tool_differs_from_the_owner() {
        let plan_via = |via: &'static str| {
            Ok(UpdatePlan {
                via,
                program: "x".into(),
                args: Vec::new(),
            })
        };
        let inspection = AgentInspection {
            executable: None,
            latest: None,
            min_version: None,
            plans: vec![
                (UpdateMethod::Auto, plan_via(SELF_UPDATER_VIA)),
                (UpdateMethod::SelfUpdate, plan_via(SELF_UPDATER_VIA)),
                (UpdateMethod::Bun, plan_via("bun")),
                (UpdateMethod::Script, plan_via("its curl installer")),
            ],
        };
        assert!(inspection.installs_second_copy(UpdateMethod::Bun));
        assert!(!inspection.installs_second_copy(UpdateMethod::SelfUpdate));
        assert!(!inspection.installs_second_copy(UpdateMethod::Script));
        assert!(!inspection.installs_second_copy(UpdateMethod::Auto));
    }

    #[test]
    fn an_agent_is_up_to_date_only_once_the_latest_release_is_known() {
        let mut state = AgentUpdateState {
            inspection: Some(AgentInspection {
                executable: None,
                latest: Some("2.1.316".into()),
                min_version: None,
                plans: Vec::new(),
            }),
            phase: None,
        };
        assert!(state.is_up_to_date(Some("2.1.316")));
        assert!(!state.is_up_to_date(Some("2.1.300")));
        assert!(!state.is_up_to_date(None));
        state.inspection.as_mut().unwrap().latest = None;
        assert!(!state.is_up_to_date(Some("2.1.316")));
        state.phase = Some(UpdatePhase::Unchanged);
        assert!(state.is_up_to_date(Some("2.1.316")));
    }

    fn plan(
        executable: &str,
        real: &str,
        update: RuntimeUpdate,
        dirs: &[&str],
    ) -> Result<UpdatePlan, String> {
        let dirs: Vec<String> = dirs.iter().map(|dir| dir.replace('\\', "/")).collect();
        plan_update(
            Path::new(executable),
            Path::new(real),
            update,
            Some("9.9.9"),
            "Agent",
            &|path| dirs.contains(&path.to_string_lossy().replace('\\', "/")),
        )
    }

    #[test]
    fn a_native_install_uses_its_own_updater_with_the_resolved_launcher() {
        let exe = "C:/Users/u/.local/bin/claude.exe";
        let plan = plan(exe, exe, CLAUDE, &[]).unwrap();
        assert_eq!(plan.via, "its own updater");
        assert_eq!(plan.program, exe);
        assert_eq!(plan.args, ["update"]);
    }

    #[test]
    fn a_windows_npm_shim_is_updated_into_its_own_prefix() {
        let plan = plan(
            "C:/Users/u/AppData/Roaming/npm/codex.cmd",
            "C:/Users/u/AppData/Roaming/npm/codex.cmd",
            CODEX,
            &["C:/Users/u/AppData/Roaming/npm/node_modules/@openai/codex"],
        )
        .unwrap();
        assert_eq!(plan.via, "npm");
        assert_eq!(
            plan.args,
            [
                "install",
                "-g",
                "--prefix",
                "C:/Users/u/AppData/Roaming/npm",
                "@openai/codex@9.9.9"
            ]
        );
    }

    #[test]
    fn a_unix_npm_global_resolves_its_prefix_even_under_homebrew_node() {
        let plan = plan(
            "/opt/homebrew/bin/claude",
            "/opt/homebrew/lib/node_modules/@anthropic-ai/claude-code/cli.js",
            CLAUDE,
            &[],
        )
        .unwrap();
        assert_eq!(
            plan.display_command(),
            "npm install -g --prefix /opt/homebrew @anthropic-ai/claude-code@9.9.9"
        );
    }

    #[test]
    fn pnpm_yarn_and_volta_globals_go_through_their_owner() {
        let pnpm = plan(
            "/home/u/.local/share/pnpm/codex",
            "/home/u/.local/share/pnpm/global/5/node_modules/@openai/codex/bin/codex.js",
            CODEX,
            &[],
        )
        .unwrap();
        assert_eq!(pnpm.display_command(), "pnpm add -g @openai/codex@9.9.9");
        let yarn = plan(
            "/home/u/.yarn/bin/codex",
            "/home/u/.config/yarn/global/node_modules/@openai/codex/bin/codex.js",
            CODEX,
            &[],
        )
        .unwrap();
        assert_eq!(
            yarn.display_command(),
            "yarn global add @openai/codex@9.9.9"
        );
        let volta = plan(
            "/home/u/.volta/bin/codex",
            "/home/u/.volta/bin/volta-shim",
            CODEX,
            &[],
        )
        .unwrap();
        assert_eq!(volta.display_command(), "volta install @openai/codex@9.9.9");
    }

    #[test]
    fn homebrew_kegs_and_casks_are_upgraded_by_name() {
        let cask = plan(
            "/opt/homebrew/bin/codex",
            "/opt/homebrew/Caskroom/codex/0.166.0/codex-aarch64-apple-darwin",
            CODEX,
            &[],
        )
        .unwrap();
        assert_eq!(cask.display_command(), "brew upgrade --cask codex");
        let keg = plan(
            "/usr/local/bin/claude",
            "/usr/local/Cellar/claude-code/2.1.0/bin/claude",
            CLAUDE,
            &[],
        )
        .unwrap();
        assert_eq!(keg.display_command(), "brew upgrade claude-code");
    }

    #[test]
    fn installs_paneflow_cannot_own_are_left_to_the_user_with_the_reason() {
        let mise = plan(
            "/home/u/.local/share/mise/installs/node/22/bin/codex",
            "/home/u/.local/share/mise/installs/node/22/lib/node_modules/@openai/codex/bin/codex.js",
            CODEX,
            &[],
        );
        assert!(mise.unwrap_err().contains("mise"));
        let winget = plan(
            "C:/Users/u/AppData/Local/Microsoft/WinGet/Links/claude.exe",
            "C:/Users/u/AppData/Local/Microsoft/WinGet/Packages/Anthropic.ClaudeCode/claude.exe",
            CLAUDE,
            &[],
        );
        assert!(winget.unwrap_err().contains("WinGet"));
        let project = plan(
            "/work/app/node_modules/.bin/codex",
            "/work/app/node_modules/@openai/codex/bin/codex.js",
            CODEX,
            &[],
        );
        assert!(project.unwrap_err().contains("project"));
        let unknown = plan("/usr/bin/codex", "/usr/bin/codex", CODEX, &[]);
        assert_eq!(
            unknown.unwrap_err(),
            "Update Agent with the installer you used."
        );
    }

    #[test]
    fn versions_compare_numerically_and_ignore_unparsable_ones() {
        assert!(version_is_newer("2.1.320", "2.1.316"));
        assert!(version_is_newer("0.167.0", "0.166.0"));
        assert!(version_is_newer("1.10.0", "1.9.9"));
        assert!(!version_is_newer("2.1.316", "2.1.316"));
        assert!(!version_is_newer("1.4.0", "v1.4.0"));
        assert!(!version_is_newer("nightly", "1.0.0"));
    }

    #[test]
    fn progress_is_the_last_complete_line_without_escape_sequences() {
        let mut pending = b"\x1b[32mresolving\x1b[0m\r\nadded 3 packages\npartial".to_vec();
        assert_eq!(
            last_complete_line(&mut pending).as_deref(),
            Some("added 3 packages")
        );
        assert_eq!(pending, b"partial");
        assert_eq!(last_complete_line(&mut pending), None);
        assert_eq!(
            last_meaningful_line(b"\x1b]0;title\x07npm ERR! code EBUSY\n\n").as_deref(),
            Some("npm ERR! code EBUSY")
        );
    }

    #[test]
    fn display_commands_quote_paths_with_spaces() {
        let plan = UpdatePlan {
            via: "npm",
            program: "npm".into(),
            args: vec!["--prefix".into(), "C:/Program Files/nodejs".into()],
        };
        assert_eq!(
            plan.display_command(),
            "npm --prefix \"C:/Program Files/nodejs\""
        );
    }
}
