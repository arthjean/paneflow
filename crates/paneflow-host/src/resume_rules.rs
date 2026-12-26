use std::path::{Path, PathBuf};

use paneflow_config::schema::{PROGRAM_RESUME_RULES_KEY, PaneFlowConfig, ProgramResumeMode};
use paneflow_program_resume::rules::{
    self, BuiltinRule, CombineOptions, DEFAULT_PATHEXT, EvaluationContext, FileView, PathStyle,
    RuleError, RuleSet, UntrustedReason, Verdict,
};
use paneflow_program_resume::{Record, RecordSource};
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct ResumeConfig {
    pub mode: ProgramResumeMode,
    pub rules: RuleSet,
    pub incomplete: bool,
    pub handoffs: Vec<ExecHandoff>,
    config: PaneFlowConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecHandoff {
    pub aliases: Vec<String>,
    pub exec_into: Vec<String>,
}

pub fn catalog_handoffs() -> Vec<ExecHandoff> {
    paneflow_agent_config::RUNTIMES
        .iter()
        .filter_map(|runtime| {
            let resume = paneflow_agent_config::runtime_resume(runtime.id)?;
            (!resume.exec_into.is_empty()).then(|| ExecHandoff {
                aliases: runtime
                    .detection
                    .command_aliases
                    .iter()
                    .map(|alias| (*alias).to_owned())
                    .collect(),
                exec_into: resume
                    .exec_into
                    .iter()
                    .map(|name| (*name).to_owned())
                    .collect(),
            })
        })
        .collect()
}

impl ResumeConfig {
    pub fn load(home: &Path) -> Self {
        let path = home.join("paneflow.json");
        match paneflow_config::loader::read_config_string(&path) {
            Ok(text) => match paneflow_config::declared::load_resume_rules(home) {
                Ok(declared) => Self::layered(text.as_deref(), declared),
                Err(error) => {
                    log::warn!(
                        "paneflow-host: {}: {error}; no resume rule is in force",
                        paneflow_config::declared::path_in(home).display()
                    );
                    Self::incomplete()
                }
            },
            Err(error) => {
                log::warn!("paneflow-host: {error}; no resume rule is in force");
                Self::incomplete()
            }
        }
    }

    pub fn from_text(text: Option<&str>) -> Self {
        Self::layered(text, None)
    }

    fn layered(text: Option<&str>, declared: Option<Value>) -> Self {
        let Some(text) = text else {
            return Self::from_layers(PaneFlowConfig::default(), declared);
        };
        match paneflow_config::loader::try_parse_and_validate(text) {
            Ok(config) => Self::from_layers(config, declared),
            Err(error) => {
                log::warn!("paneflow-host: invalid config: {error}; no resume rule is in force");
                Self::incomplete()
            }
        }
    }

    pub fn from_config(config: PaneFlowConfig) -> Self {
        Self::from_layers(config, None)
    }

    fn from_layers(config: PaneFlowConfig, declared: Option<Value>) -> Self {
        let mut settings = config.program_resume_settings();
        if let Some(mut rules) = declared {
            if let Some(written) = settings.rules.take() {
                paneflow_config::declared::merge(&mut rules, written);
            }
            settings.rules = Some(rules);
        }
        let agent_builtins = config
            .agents
            .clone()
            .unwrap_or_default()
            .resolved_restore_conversations();
        let rules = rules::combine(
            &builtin_rules(),
            settings.rules.as_ref(),
            PROGRAM_RESUME_RULES_KEY,
            CombineOptions {
                defaults: settings.defaults,
                agent_builtins,
                style: PathStyle::host(),
            },
        );
        for warning in &rules.warnings {
            log::warn!("paneflow-host: resume rule {warning}");
        }
        Self {
            mode: settings.mode,
            rules,
            incomplete: false,
            handoffs: catalog_handoffs(),
            config,
        }
    }

    fn incomplete() -> Self {
        Self {
            mode: ProgramResumeMode::default(),
            rules: RuleSet::default(),
            incomplete: true,
            handoffs: Vec::new(),
            config: PaneFlowConfig::default(),
        }
    }

    pub fn exec_into(&self, program: &str) -> Vec<&str> {
        let style = PathStyle::host();
        let name = program_name(program);
        self.handoffs
            .iter()
            .filter(|handoff| {
                handoff
                    .aliases
                    .iter()
                    .any(|alias| style.same_name(alias, &name))
            })
            .flat_map(|handoff| handoff.exec_into.iter().map(String::as_str))
            .collect()
    }

    pub fn launch_flags(&self, program: &str) -> Vec<String> {
        let name = program_name(program);
        paneflow_agent_config::RUNTIMES
            .iter()
            .find(|runtime| runtime.detection.command_aliases.contains(&name.as_str()))
            .map(|runtime| {
                self.config
                    .agent_launch_flags(runtime.id)
                    .into_iter()
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }
}

pub fn problems_in(rules: &Value) -> Vec<RuleError> {
    rules::combine(
        &builtin_rules(),
        Some(rules),
        PROGRAM_RESUME_RULES_KEY,
        CombineOptions {
            defaults: true,
            agent_builtins: true,
            style: PathStyle::host(),
        },
    )
    .warnings
}

pub fn builtin_rules() -> Vec<BuiltinRule> {
    paneflow_agent_config::RUNTIME_TRUST_RULES
        .iter()
        .filter(|rule| rule.supports_current_platform())
        .filter_map(|rule| match serde_json::from_str(rule.spec) {
            Ok(spec) => Some(BuiltinRule {
                name: rule.name.to_owned(),
                agent: true,
                spec,
            }),
            Err(error) => {
                log::warn!(
                    "paneflow-host: the built-in resume rule {} is not JSON ({error}); it is left out",
                    rule.name
                );
                None
            }
        })
        .collect()
}

pub fn program_name(program: &str) -> String {
    let style = PathStyle::host();
    let file_name = if style.is_absolute(program) {
        style.file_name(program)
    } else {
        program
    };
    style.program_name(file_name, None).to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Trusted {
        rule: String,
        command: Vec<String>,
        program_path: String,
        variables: Vec<(String, String)>,
    },
    Untrusted {
        rule: Option<String>,
        reason: UntrustedReason,
    },
}

fn context<'a>(
    cwd: &'a str,
    home: Option<&'a str>,
    pathext: Option<&'a str>,
) -> EvaluationContext<'a> {
    let mut context = EvaluationContext::new(PathStyle::host()).with_cwd(cwd);
    if let Some(home) = home {
        context = context.with_home(home);
    }
    if let Some(pathext) = pathext {
        context = context.with_pathext(pathext);
    }
    context
}

pub fn detected(
    config: &ResumeConfig,
    argv: &[String],
    cwd: &str,
    home: Option<&str>,
    pathext: Option<&str>,
) -> Verdict {
    if config.incomplete {
        return Verdict::Untrusted {
            rule: None,
            reason: UntrustedReason::ConfigIncomplete,
        };
    }
    rules::evaluate_detected(&config.rules.rules, argv, &context(cwd, home, pathext))
}

pub fn has_detect_rules(config: &ResumeConfig) -> bool {
    config.rules.rules.iter().any(|rule| rule.detect)
}

pub fn runs_fixed_words(config: &ResumeConfig, rule: &str) -> bool {
    config
        .rules
        .rule(rule)
        .is_some_and(|rule| rule.detect && rule.run.is_some())
}

pub fn decide(
    config: &ResumeConfig,
    record: &Record,
    home: Option<&str>,
    files: &dyn FileView,
) -> Decision {
    if config.incomplete {
        return Decision::Untrusted {
            rule: None,
            reason: UntrustedReason::ConfigIncomplete,
        };
    }
    let style = PathStyle::host();
    let context = context(&record.cwd, home, record.facts.pathext.as_deref());
    let verdict = match record.source {
        RecordSource::Reported => {
            rules::evaluate_reported(&config.rules.rules, &record.argv, &context)
        }
        RecordSource::Detected => {
            rules::evaluate_detected(&config.rules.rules, &record.argv, &context)
        }
    };
    match verdict {
        Verdict::Untrusted { rule, reason } => Decision::Untrusted { rule, reason },
        Verdict::Trusted { rule, mut command } => {
            let Some(program) = command.first().cloned() else {
                return Decision::Untrusted {
                    rule: Some(rule),
                    reason: UntrustedReason::NoRule,
                };
            };
            let exec_into = config.exec_into(record.argv.first().map_or(&program, String::as_str));
            match rules::check_program(&program, &record.facts, style, files, &exec_into) {
                Err(reason) => Decision::Untrusted {
                    rule: Some(rule),
                    reason,
                },
                Ok(check) => {
                    if record.source == RecordSource::Reported {
                        command.extend(config.launch_flags(&program));
                    }
                    Decision::Trusted {
                        variables: restored_variables(config, &rule, record),
                        rule,
                        command,
                        program_path: check.program_path,
                    }
                }
            }
        }
    }
}

fn restored_variables(config: &ResumeConfig, rule: &str, record: &Record) -> Vec<(String, String)> {
    if record.source == RecordSource::Detected {
        return Vec::new();
    }
    config
        .rules
        .rule(rule)
        .into_iter()
        .flat_map(rules::Rule::kept_variables)
        .filter_map(|name| {
            let value = record.facts.variable(name, PathStyle::host())?;
            Some((name.to_owned(), value.to_owned()))
        })
        .collect()
}

const MAX_KEPT_VALUE_BYTES: usize = 4096;
const MAX_KEPT_VARIABLES_BYTES: usize = 8192;

pub fn variables_to_keep(
    config: &ResumeConfig,
    environment: &[String],
) -> std::collections::BTreeMap<String, String> {
    let style = PathStyle::host();
    let mut kept = std::collections::BTreeMap::new();
    let mut total = 0;
    for name in config
        .rules
        .rules
        .iter()
        .flat_map(rules::Rule::kept_variables)
    {
        let Some(value) = environment.iter().find_map(|variable| {
            let (held, value) = variable.split_once('=')?;
            style.same_variable(held, name).then_some(value)
        }) else {
            continue;
        };
        if kept.contains_key(name) {
            continue;
        }
        let size = name.len() + value.len();
        let restorable = value.len() <= MAX_KEPT_VALUE_BYTES && !value.contains(['\0', '\u{FFFD}']);
        if !restorable || total + size > MAX_KEPT_VARIABLES_BYTES {
            log::warn!(
                "paneflow-host: {name} is not kept for a restart: its value is too long or not text"
            );
            continue;
        }
        total += size;
        kept.insert(name.to_owned(), value.to_owned());
    }
    kept
}

pub fn user_home() -> Option<String> {
    std::env::home_dir().map(|home| home.display().to_string())
}

pub struct HostFiles<'a> {
    pub helper_dir: Option<&'a Path>,
    pub path: Option<&'a str>,
    pub pathext: Option<&'a str>,
}

impl<'a> HostFiles<'a> {
    pub fn for_record(record: &'a Record, helper_dir: Option<&'a Path>) -> Self {
        Self {
            helper_dir,
            path: record.facts.path.known().and_then(Option::as_deref),
            pathext: record.facts.pathext.as_deref(),
        }
    }

    fn in_helper_dir(&self, path: &Path) -> bool {
        self.helper_dir
            .is_some_and(|helper_dir| is_directly_in(path, helper_dir))
    }
}

pub(crate) fn is_directly_in(path: &Path, dir: &Path) -> bool {
    path.parent().is_some_and(|parent| same_path(parent, dir))
}

fn canonical(path: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(path).ok()
}

fn without_verbatim_prefix(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        path.to_owned()
    }
}

pub(crate) fn same_path(left: &Path, right: &Path) -> bool {
    match (canonical(left), canonical(right)) {
        (Some(left), Some(right)) if cfg!(windows) => left
            .to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy()),
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

impl FileView for HostFiles<'_> {
    fn is_file(&self, path: &str) -> bool {
        Path::new(path).is_file()
    }

    fn same_file(&self, left: &str, right: &str) -> bool {
        same_path(Path::new(left), Path::new(right))
    }

    #[cfg(windows)]
    fn managed_node_launcher(&self, program: &str, entry: &str) -> Option<String> {
        crate::managed_pi::launcher_for_program(Path::new(program), Path::new(entry))?
            .to_str()
            .map(str::to_owned)
    }

    fn real_path(&self, path: &str) -> Option<String> {
        let canonical = canonical(Path::new(path))?;
        let text = canonical.to_str()?;
        Some(without_verbatim_prefix(text))
    }

    fn shim_target(&self, path: &str) -> Option<String> {
        let shim = Path::new(path);
        if !self.in_helper_dir(shim) {
            return None;
        }
        let style = PathStyle::host();
        let name = program_name(path);
        let names: Vec<String> = match style {
            PathStyle::Unix => vec![name],
            PathStyle::Windows => self
                .pathext
                .unwrap_or(DEFAULT_PATHEXT)
                .split(';')
                .filter(|extension| !extension.is_empty())
                .map(|extension| format!("{name}{extension}"))
                .collect(),
        };
        self.path?
            .split(style.path_list_separator())
            .filter(|entry| style.is_absolute(entry) && !style.has_parent_component(entry))
            .filter(|entry| {
                !self
                    .helper_dir
                    .is_some_and(|dir| same_path(Path::new(entry), dir))
            })
            .flat_map(|entry| names.iter().map(move |name| style.join(entry, name)))
            .find(|candidate| Path::new(candidate).is_file())
    }
}

#[cfg(test)]
#[path = "resume_rules_tests.rs"]
mod tests;
