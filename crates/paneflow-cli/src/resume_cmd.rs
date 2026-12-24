use std::path::Path;

use clap::Subcommand;
use paneflow_host::Probe;
use paneflow_host::protocol::ClientHello;
use paneflow_host::resume_rules::{ResumeConfig, builtin_rules};
use paneflow_program_resume::rules::NotInForceCause;
use serde_json::{Value, json};

use super::{CliError, EXIT_OK, EXIT_RUNTIME};

const CLIENT_NAME: &str = "paneflow-cli";

#[derive(Subcommand, Debug)]
pub enum ResumeCommand {
    #[command(
        about = "List every OSC 7577 record the host keeps, with whether a restore would run it, under which rule, and the command it would run",
        long_about = "List every OSC 7577 record the host keeps, with whether a restore would run it, under which rule, and the command it would run. An untrusted record shows only its program name as command when a rule names that program, and the reason it is not trusted. The names of the variables a restore sets follow; their values appear only with --json, and never to a sandboxed pane.\n\nExamples:\n  paneflow resume records\n  paneflow resume records --json\n  paneflow resume records --session 123e4567-e89b-42d3-a456-426614174000"
    )]
    Records {
        #[arg(long, help = "Print the records as JSON")]
        json: bool,
        #[arg(long, help = "List only the records of this session id")]
        session: Option<String>,
    },
    #[command(
        about = "List the resume rules in force, built-in, from init.lua and from paneflow.json, without a running host; exits 1 when a rule of yours is invalid",
        long_about = "List the resume rules in force: the built-in rules of each agent and the rules of terminal.program_resume.rules in init.lua and paneflow.json, marking the ones your config adds or changes, then the rules your config turned off. Runs without a host. An invalid rule is named by its JSON path and the command exits 1.\n\nExamples:\n  paneflow resume rules\n  paneflow resume rules --json"
    )]
    Rules {
        #[arg(long, help = "Print the rules as JSON")]
        json: bool,
    },
}

pub fn run(command: ResumeCommand) -> Result<i32, CliError> {
    let home = paneflow_home::paneflow_home().ok_or_else(|| {
        CliError::runtime("cannot resolve the Paneflow state home; set PANEFLOW_HOME")
    })?;
    match command {
        ResumeCommand::Records { json, session } => records(&home, session.as_deref(), json),
        ResumeCommand::Rules { json } => rules(&home, json),
    }
}

fn records(home: &Path, session: Option<&str>, as_json: bool) -> Result<i32, CliError> {
    let listed = records_report(home, session)?;
    if as_json {
        super::print_json(&listed)?;
        return Ok(EXIT_OK);
    }
    let records = listed["records"].as_array().cloned().unwrap_or_default();
    if records.is_empty() {
        println!("No resume record.");
    }
    for record in &records {
        println!("{}", record_line(record));
    }
    Ok(EXIT_OK)
}

fn records_report(home: &Path, session: Option<&str>) -> Result<Value, CliError> {
    if paneflow_home::paneflow_home().as_deref() != Some(home)
        || super::server::running_server().is_none()
    {
        probe_home(home)?;
    }
    let params = match session {
        Some(session) => json!({"session": session}),
        None => json!({}),
    };
    super::server::call("session.resume_records", params)
}

fn probe_home(home: &Path) -> Result<(), CliError> {
    let endpoint = paneflow_host::endpoint::host_endpoint_path(home);
    let hello = ClientHello::local(CLIENT_NAME);
    match paneflow_host::probe(home, &endpoint, &hello) {
        Probe::Running(_) => {}
        Probe::Unreachable(error) => {
            return Err(CliError::runtime(format!(
                "no Paneflow host is running for {}: {error}",
                home.display()
            )));
        }
        Probe::Incompatible(message)
        | Probe::Busy(message)
        | Probe::Unanswered(message)
        | Probe::HungUp(message)
        | Probe::Faulted(message) => {
            return Err(CliError::runtime(format!(
                "the Paneflow host for {} does not answer: {message}",
                home.display()
            )));
        }
    }
    Ok(())
}

fn words(value: &Value) -> Option<String> {
    value.as_array().map(|words| {
        words
            .iter()
            .filter_map(Value::as_str)
            .map(paneflow_program_resume::escape_for_display)
            .collect::<Vec<_>>()
            .join(" ")
    })
}

fn record_line(record: &Value) -> String {
    let marker = if record["chosen"].as_bool() == Some(true) {
        "*"
    } else {
        " "
    };
    let text = |key: &str| {
        paneflow_program_resume::escape_for_display(record[key].as_str().unwrap_or_default())
    };
    let session = text("session");
    let program = text("program");
    let verdict = if record["trusted"].as_bool() == Some(true) {
        format!(
            "trusted by {}: {}",
            text("rule"),
            words(&record["command"]).unwrap_or_default()
        )
    } else {
        let reason = record["untrusted_reason"]
            .as_str()
            .map_or_else(|| "untrusted".to_owned(), |_| text("untrusted_reason"));
        match record["rule"].as_str() {
            Some(_) => format!("untrusted ({reason}), rule {}", text("rule")),
            None => format!("untrusted ({reason})"),
        }
    };
    format!(
        "{marker} {session} #{} {program} in {}: {verdict}{}",
        record["record"],
        text("cwd"),
        restored_variables(record)
    )
}

fn restored_variables(record: &Value) -> String {
    if record["env_withheld"].as_bool() == Some(true) {
        return " (sets variables this terminal may not read)".to_owned();
    }
    let names: Vec<String> = record["env"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|variable| variable.as_str()?.split_once('='))
        .map(|(name, _)| paneflow_program_resume::escape_for_display(name))
        .collect();
    if names.is_empty() {
        String::new()
    } else {
        format!(" (sets {})", names.join(", "))
    }
}

fn cause_text(cause: NotInForceCause) -> &'static str {
    match cause {
        NotInForceCause::Removed => "removed by your config",
        NotInForceCause::DefaultsOff => "built-in rules turned off (defaults: false)",
        NotInForceCause::AgentRestoreOff => "agents.restore_conversations is false",
        NotInForceCause::Mistake => "invalid",
    }
}

fn rules(home: &Path, as_json: bool) -> Result<i32, CliError> {
    let report = rules_report(home)?;
    if as_json {
        super::print_json(&report)?;
    } else {
        println!("Resume is {}.", report["mode"].as_str().unwrap_or_default());
        for rule in report["rules"].as_array().into_iter().flatten() {
            println!(
                "{} ({}): {}",
                rule["name"].as_str().unwrap_or_default(),
                rule["origin"].as_str().unwrap_or_default(),
                rule["rule"]
            );
        }
        for rule in report["not_in_force"].as_array().into_iter().flatten() {
            println!(
                "not in force: {} ({})",
                rule["name"].as_str().unwrap_or_default(),
                rule["cause"].as_str().unwrap_or_default()
            );
        }
        for warning in report["invalid"].as_array().into_iter().flatten() {
            eprintln!(
                "paneflow: invalid resume rule {}: {}",
                warning["path"].as_str().unwrap_or_default(),
                warning["message"].as_str().unwrap_or_default()
            );
        }
    }
    Ok(rules_exit_code(&report))
}

fn rules_exit_code(report: &Value) -> i32 {
    if report["invalid"].as_array().is_none_or(Vec::is_empty) {
        EXIT_OK
    } else {
        EXIT_RUNTIME
    }
}

fn rules_report(home: &Path) -> Result<Value, CliError> {
    let config = ResumeConfig::load(home);
    if config.incomplete {
        return Err(CliError::runtime(format!(
            "{} or {} does not load, so no resume rule is in force",
            home.join("paneflow.json").display(),
            paneflow_config::declared::path_in(home).display()
        )));
    }
    let builtins: Vec<String> = builtin_rules().into_iter().map(|rule| rule.name).collect();
    let origin = |name: &str| match (
        builtins.iter().any(|builtin| builtin == name),
        config.rules.changed.iter().any(|changed| changed == name),
    ) {
        (true, true) => "built-in, changed by your config",
        (true, false) => "built-in",
        (false, _) => "yours",
    };
    let in_force: Vec<Value> = config
        .rules
        .rules
        .iter()
        .map(|rule| {
            json!({
                "name": rule.name,
                "origin": origin(&rule.name),
                "changed": config.rules.changed.contains(&rule.name),
                "rule": rule.to_json(),
            })
        })
        .collect();
    let not_in_force: Vec<Value> = config
        .rules
        .not_in_force
        .iter()
        .map(|rule| json!({"name": rule.name, "cause": cause_text(rule.cause)}))
        .collect();
    let invalid: Vec<Value> = config
        .rules
        .warnings
        .iter()
        .map(|warning| json!({"path": warning.path, "message": warning.message}))
        .collect();
    Ok(json!({
        "mode": config.mode.as_str(),
        "rules": in_force,
        "not_in_force": not_in_force,
        "invalid": invalid,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home_with(config: Option<&str>) -> tempfile::TempDir {
        let home = tempfile::tempdir().expect("home");
        if let Some(config) = config {
            std::fs::write(home.path().join("paneflow.json"), config).expect("config");
        }
        home
    }

    #[test]
    fn records_without_a_running_host_fail_with_one_line() {
        let home = home_with(None);
        let error = records_report(home.path(), None).expect_err("no host");
        assert_eq!(error.code, EXIT_RUNTIME);
        assert!(!error.message.contains('\n'), "{}", error.message);
        assert!(
            error.message.starts_with("no Paneflow host is running"),
            "{}",
            error.message
        );
    }

    #[test]
    fn a_record_line_names_the_restored_variables_and_never_their_values() {
        let mut record = json!({
            "session": "s", "record": 1, "program": "claude", "cwd": "/w", "chosen": true,
            "trusted": true, "rule": "claude-resume", "command": ["claude"],
            "env": ["CLAUDE_CONFIG_DIR=/secret", "TOKEN=hunter2=x"]
        });
        assert_eq!(
            record_line(&record),
            "* s #1 claude in /w: trusted by claude-resume: claude (sets CLAUDE_CONFIG_DIR, TOKEN)"
        );
        record["env"] = Value::Null;
        record["env_withheld"] = json!(true);
        assert!(record_line(&record).ends_with("(sets variables this terminal may not read)"));
    }

    #[test]
    fn a_record_line_shows_reported_text_with_its_controls_disarmed() {
        let line = record_line(&json!({
            "session": "s",
            "record": 3,
            "program": "nv\u{202E}im",
            "cwd": "/home/u/\u{202E}gpj.exe",
            "chosen": true,
            "trusted": false,
            "rule": "nvim",
            "untrusted_reason": "flag_not_listed"
        }));
        assert!(!line.contains('\u{202E}'), "{line}");
        assert!(line.contains(r"in /home/u/\u{202E}gpj.exe"), "{line}");
        assert!(
            line.ends_with("untrusted (flag_not_listed), rule nvim"),
            "{line}"
        );
    }

    #[test]
    fn rules_list_the_rules_in_force_and_mark_what_the_config_changed() {
        let home = home_with(Some(
            r#"{"terminal": {"program_resume": {"rules": {
                "nvim": {"command": ["nvim", {"match": "under", "dir": "~/notes"}]},
                "claude-code": {"flags": {"--model": {"values": 1}}},
                "codex": false
            }}}}"#,
        ));
        let report = rules_report(home.path()).expect("rules load without a host");
        assert_eq!(rules_exit_code(&report), EXIT_OK);
        let rule = |name: &str| {
            report["rules"]
                .as_array()
                .unwrap()
                .iter()
                .find(|rule| rule["name"] == name)
                .cloned()
        };
        let nvim = rule("nvim").expect("the user rule is in force");
        assert_eq!(nvim["origin"], "yours");
        assert_eq!(nvim["rule"]["command"][0], "nvim");
        let claude = rule("claude-code").expect("the built-in stays");
        assert_eq!(claude["origin"], "built-in, changed by your config");
        assert_eq!(claude["changed"], true);
        assert_eq!(claude["rule"]["command"][0], "claude");
        assert_eq!(rule("opencode").expect("built-in")["origin"], "built-in");
        assert!(rule("codex").is_none());
        assert!(
            report["not_in_force"]
                .as_array()
                .unwrap()
                .iter()
                .any(|rule| rule["name"] == "codex" && rule["cause"] == "removed by your config"),
            "{report}"
        );
        assert_eq!(report["invalid"], json!([]));
    }

    #[test]
    fn an_invalid_rule_is_named_by_its_json_path_and_exits_1() {
        let home = home_with(Some(
            r#"{"terminal": {"program_resume": {"rules": {
                "nvim": {"command": ["nvim"]},
                "broken": {"command": ["x", {"match": "any"}]}
            }}}}"#,
        ));
        let report = rules_report(home.path()).expect("rules load");
        assert_eq!(rules_exit_code(&report), EXIT_RUNTIME);
        let invalid = report["invalid"].as_array().unwrap();
        assert_eq!(invalid.len(), 1, "{report}");
        assert!(
            invalid[0]["path"]
                .as_str()
                .unwrap()
                .starts_with("terminal.program_resume.rules.broken"),
            "{report}"
        );
        assert!(
            report["rules"]
                .as_array()
                .unwrap()
                .iter()
                .any(|rule| rule["name"] == "nvim")
        );
    }

    #[test]
    fn a_config_that_does_not_parse_fails_the_rules_listing() {
        let home = home_with(Some("{ not json"));
        let error = rules_report(home.path()).expect_err("no rule is in force");
        assert_eq!(error.code, EXIT_RUNTIME);
        assert!(error.message.contains("no resume rule is in force"));
    }
}
