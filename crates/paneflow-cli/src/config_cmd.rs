use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::{Args, Subcommand};
use paneflow_api::methods::config::{
    ActionList, ClientKeymap, ConfigProblem, ConfigStatus, Severity,
};
use paneflow_script::{Level, Options, Runtime, Sink};
use serde_json::{Value, json};

use super::do_cmd::CliBackend;
use super::{CliError, EXIT_OK, EXIT_RUNTIME};

#[derive(Subcommand, Debug)]
pub enum ConfigCommand {
    #[command(
        about = "Load init.lua in the worker again now and print its status; a failed load keeps the previous configuration"
    )]
    Reload {
        #[arg(long, help = "Print the config.status result as JSON")]
        json: bool,
    },
    #[command(
        about = "Load a configuration file in this process and print what it found",
        long_about = "Load a configuration file in this process and print what it found: its key bindings, modes, actions, handlers, timers and plugins, then its problems with file and line.\n\nAn entry with a mistake is left out with a warning. The command exits 1 only when a problem is an error."
    )]
    Check {
        #[arg(
            value_name = "PATH",
            help = "The file to check, init.lua of the Paneflow home by default"
        )]
        path: Option<PathBuf>,
        #[arg(long, help = "Print the validation result as JSON")]
        json: bool,
    },
}

#[derive(Args, Debug)]
pub(super) struct KeymapArgs {
    #[arg(
        long,
        value_name = "FILE",
        help = "Read the keymap request from a JSON file, or - for stdin"
    )]
    request: Option<PathBuf>,
    #[arg(long, help = "Print the client.keymap result as JSON")]
    json: bool,
}

pub(super) fn keymap(client: &super::server::Server, args: KeymapArgs) -> Result<i32, CliError> {
    let params = if let Some(path) = args.request {
        let request = if path.as_os_str() == "-" {
            std::io::read_to_string(std::io::stdin().lock())
        } else {
            std::fs::read_to_string(&path)
        }
        .map_err(|error| CliError::runtime(format!("{}: {error}", path.display())))?;
        serde_json::from_str::<Value>(&request)
            .map_err(|error| CliError::runtime(format!("invalid keymap request: {error}")))?
    } else {
        json!({})
    };
    let value = super::run_cmd::call(client, "client.keymap", params)?;
    if args.json {
        super::print_json(&value)?;
    } else {
        print_keymap(decode(value)?);
    }
    Ok(EXIT_OK)
}

fn print_keymap(keymap: ClientKeymap) {
    for entry in keymap.bindings {
        let binding = entry.binding;
        let args = binding
            .args
            .map_or_else(String::new, |args| format!(" {}", Value::Object(args)));
        println!(
            "{}\t{}{args}\t{}",
            binding.key, binding.action, binding.source
        );
    }
    for mode in keymap.modes {
        let behavior = if mode.exclusive {
            "exclusive"
        } else {
            "non-exclusive"
        };
        println!("Mode {} ({behavior})", mode.name);
    }
    for problem in keymap.diagnostics {
        println!("{}", problem_line(&problem));
    }
}

pub(super) fn problem_line(problem: &ConfigProblem) -> String {
    let severity = match problem.severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
    };
    match (&problem.file, problem.line) {
        (Some(file), Some(line)) => format!("{file}:{line}: {severity}: {}", problem.message),
        (Some(file), None) => format!("{file}: {severity}: {}", problem.message),
        _ => format!("{severity}: {}", problem.message),
    }
}

fn call_worker(method: &str) -> Result<Value, CliError> {
    super::server::call(method, json!({}))
}

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, CliError> {
    serde_json::from_value(value)
        .map_err(|error| CliError::runtime(format!("the worker sent an unexpected reply: {error}")))
}

fn print_status(status: &ConfigStatus) {
    if !status.found {
        println!("{}: no file; nothing is loaded", status.path);
        return;
    }
    let state = if status.ok {
        "loaded"
    } else {
        "failed to load; the previous configuration stays active"
    };
    println!(
        "{}: {state} ({} actions, {} bindings, {} handlers, {} timers)",
        status.path, status.actions, status.bindings, status.handlers, status.timers
    );
    for problem in &status.problems {
        println!("{}", problem_line(problem));
    }
}

pub(super) fn run(command: ConfigCommand) -> Result<i32, CliError> {
    match command {
        ConfigCommand::Reload { json } => {
            let value = call_worker("config.reload")?;
            if json {
                super::print_json(&value)?;
            } else {
                print_status(&decode::<ConfigStatus>(value.clone())?);
            }
            let status: ConfigStatus = decode(value)?;
            Ok(if status.ok { EXIT_OK } else { EXIT_RUNTIME })
        }
        ConfigCommand::Check { path, json } => check(path, json),
    }
}

struct CheckSink;

impl Sink for CheckSink {
    fn log(&self, level: Level, message: &str) {
        eprintln!("[{}] {message}", level.label());
    }

    fn report(&self, message: &str) {
        eprintln!("{message}");
    }
}

fn found(path: &Path, report: &paneflow_script::LoadReport) -> String {
    let mut lines = vec![
        format!("path: {}", path.display()),
        format!("bindings: {}", report.keymap.bindings.len()),
        format!("removals: {}", report.keymap.unbound.len()),
        format!("modes: {}", report.keymap.modes.len()),
        format!("actions: {}", report.actions.len()),
        format!("handlers: {}", report.handlers),
        format!("timers: {}", report.timers),
        format!("plugins: {}", report.plugins.len()),
    ];
    lines.extend(report.plugins.iter().map(|plugin| {
        let runs = match &plugin.lua_source {
            Some(module) => format!("Lua module {}", module.display()),
            None => plugin.program.display().to_string(),
        };
        let state = if plugin.enabled { "" } else { ", disabled" };
        format!("  {}: {runs}{state} ({})", plugin.name, plugin.source)
    }));
    lines.extend(report.problems.iter().map(problem_line));
    lines.join("\n")
}

fn check(path: Option<PathBuf>, json: bool) -> Result<i32, CliError> {
    let chosen = match path {
        Some(_) => None,
        None => paneflow_home::requested_config()
            .map_err(CliError::runtime)?
            .and_then(|chosen| Some((paneflow_home::paneflow_home()?, chosen))),
    };
    if let Some((_, chosen)) = &chosen {
        paneflow_home::readable_config(chosen).map_err(CliError::runtime)?;
    }
    let path = match path.or_else(|| Some(chosen.as_ref()?.1.clone())) {
        Some(path) => path,
        None => paneflow_home::init_lua_path_in(
            &paneflow_home::state_home().map_err(CliError::runtime)?,
        ),
    };
    let source = std::fs::read(&path)
        .map_err(|error| CliError::runtime(format!("{}: {error}", path.display())))?;
    let root = match chosen
        .as_ref()
        .map(|(home, _)| home.as_path())
        .or(path.parent())
    {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let mut options = Options::new(Arc::new(CheckSink));
    options.config_root = Some(root.clone());
    options.lua_dir = Some(root.join(paneflow_home::LUA_DIR_NAME));
    options.serving = true;
    options.memory_limit = Some(paneflow_serve::config_runtime::MEMORY_LIMIT);
    let catalog = paneflow_api::catalog().map_err(|error| CliError::runtime(error.to_string()))?;
    let backend = Arc::new(CliBackend::new(catalog));
    let runtime = Runtime::new(backend, options).map_err(CliError::runtime)?;
    let name = path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().to_string(),
    );
    let mut report = match runtime.compile(&source, &format!("@{name}")) {
        Ok(chunk) => {
            runtime.attach().map_err(CliError::runtime)?;
            let interrupter = runtime.interrupter();
            let _ = ctrlc::set_handler(move || interrupter.interrupt());
            runtime.load(chunk)
        }
        Err(message) => paneflow_script::LoadReport {
            ok: false,
            problems: vec![paneflow_script::config::problem_from_message(
                Severity::Error,
                &message,
            )],
            error: Some(message),
            ..Default::default()
        },
    };
    paneflow_serve::config_runtime::check_settings(&mut report);
    let ok = report.ok && !report.has_errors();
    if json {
        super::print_json(&json!({"path":path,"ok":ok,"problems":report.problems,
            "actions":report.actions.len(),"bindings":report.keymap.bindings.len(),
            "handlers":report.handlers,"timers":report.timers,
            "plugins":report.plugins.iter().map(|plugin| json!({
                "name":plugin.name,"program":plugin.program,"module":plugin.lua_source,
                "enabled":plugin.enabled,"source":plugin.source
            })).collect::<Vec<_>>()}))?;
    } else {
        println!("{}", found(&path, &report));
    }
    Ok(if ok { EXIT_OK } else { EXIT_RUNTIME })
}

pub(super) fn actions(json_output: bool) -> Result<i32, CliError> {
    let value = call_worker("action.list")?;
    if json_output {
        super::print_json(&value)?;
        return Ok(EXIT_OK);
    }
    let list: ActionList = decode(value)?;
    if list.actions.is_empty() {
        println!("no actions; declare them in init.lua with paneflow.action{{ ... }}");
        return Ok(EXIT_OK);
    }
    let width = list
        .actions
        .iter()
        .map(|action| action.name.len())
        .max()
        .unwrap_or(0);
    for action in &list.actions {
        println!(
            "{:<width$}  {}  [{}]  {}",
            action.name, action.title, action.category, action.source
        );
    }
    Ok(EXIT_OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_problem_prints_its_file_line_and_severity() {
        let problem = ConfigProblem {
            file: Some("init.lua".into()),
            line: Some(4),
            severity: Severity::Error,
            message: "unexpected symbol".into(),
            action: None,
            key: None,
            mode: None,
        };
        assert_eq!(
            problem_line(&problem),
            "init.lua:4: error: unexpected symbol"
        );
    }

    #[test]
    fn check_exits_one_on_an_error_and_zero_on_a_clean_file() {
        let dir = tempfile::tempdir().unwrap();
        let broken = dir.path().join("init.lua");
        std::fs::write(
            &broken,
            "paneflow.action{ name = 'Bad', title = 'x', run = function() end }",
        )
        .unwrap();
        assert_eq!(check(Some(broken.clone()), false).unwrap(), EXIT_RUNTIME);
        std::fs::write(&broken, "paneflow.action{ name = 'x' title = 'y' }").unwrap();
        assert_eq!(check(Some(broken.clone()), false).unwrap(), EXIT_RUNTIME);
        std::fs::write(
            &broken,
            "paneflow.action{ name = 'good', title = 'Good', run = function() end }\npaneflow.bind('ctrl-alt-g', 'good')",
        )
        .unwrap();
        assert_eq!(check(Some(broken), false).unwrap(), EXIT_OK);
    }
}
