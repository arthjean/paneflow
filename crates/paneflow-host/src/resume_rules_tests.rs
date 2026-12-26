use std::collections::BTreeMap;

use paneflow_program_resume::rules::{
    BuiltinRule, CombineOptions, EvaluationContext, Fact, FlagAction, FlagValues, OwnerFacts,
    ParentKind, PathStyle, Rule, RuleSet, UntrustedReason, Verdict, combine, evaluate_detected,
    evaluate_reported,
};
use paneflow_program_resume::{CwdSource, ProcessStamp, Record, RecordId, RecordSource};

use super::*;

const CLAUDE_HELP: &str = include_str!("../../../runtimes/claude-code/fixtures/help-2.1.341.txt");

const CODEX_HELP: &str = include_str!("../../../runtimes/codex/fixtures/help-0.175.0.txt");

const GROK_HELP: &str = include_str!("../../../runtimes/grok/fixtures/help-1.0.106.txt");

const OPENCODE_HELP: &str = include_str!("../../../runtimes/opencode/fixtures/help-2.5.1.txt");

const CODEX_RESUME_HELP: &str =
    include_str!("../../../runtimes/codex/fixtures/resume-help-0.175.0.txt");

const CODEX_KEEP: &[&str] = &[
    "--no-daemon",
    "-m",
    "--model",
    "-p",
    "--profile",
    "--enable",
    "--disable",
    "--oss",
    "--local-provider",
    "--search",
    "--no-alt-screen",
    "--strict-config",
];

const CODEX_DROP: &[&str] = &[
    "-c",
    "--config",
    "-i",
    "--image",
    "-s",
    "--sandbox",
    "-a",
    "--ask-for-approval",
    "--approve-for-me",
    "--dangerously-bypass-approvals-and-sandbox",
    "--dangerously-bypass-hook-trust",
    "-C",
    "--cd",
    "--worktree",
    "--add-dir",
    "--last",
    "--all",
    "--include-non-interactive",
];

const CODEX_REFUSE: &[&str] = &[
    "--remote",
    "--remote-auth-token-env",
    "--cloud",
    "--env",
    "-h",
    "--help",
    "-V",
    "--version",
];

const CODEX_SESSION: &str = "019b2f5e-8c1a-7d40-9e3b-5a6c7d8e9f01";

const FX_SESSIONS_ROOT_SOURCE: &str = "fx src/core/app/app_entry_runtime.zig:877 tells the user to check the permissions under ~/.fx/sessions/v2";

const KEEP: &[&str] = &[
    "--model",
    "--fallback-model",
    "--effort",
    "--agent",
    "-n",
    "--name",
    "--autocompact",
    "--ax-screen-reader",
    "--brief",
    "--verbose",
    "--chrome",
    "--no-chrome",
    "--ide",
    "--prompt-suggestions",
    "--disable-slash-commands",
    "--restricted",
    "--safe-mode",
    "--strict-mcp-config",
    "--disallowed-tools",
    "--disallowedTools",
    "--exclude-dynamic-system-prompt-sections",
];

const DROP: &[&str] = &[
    "-c",
    "--continue",
    "-r",
    "--resume",
    "--session-id",
    "--fork-session",
    "--from-pr",
    "--cloud",
    "--desktop",
    "--bg",
    "--background",
    "--teleport",
    "--remote-control",
    "--remote-control-session-name-prefix",
    "-w",
    "--worktree",
    "--tmux",
    "--file",
    "--dangerously-skip-permissions",
    "--allow-dangerously-skip-permissions",
    "--permission-mode",
    "--permission-prompts",
    "--add-dir",
    "--allowed-tools",
    "--allowedTools",
    "--tools",
    "--agents",
    "--mcp-config",
    "--plugin-dir",
    "--plugin-url",
    "--settings",
    "--setting-sources",
    "--system-prompt",
    "--system-prompt-snapshot",
    "--append-system-prompt",
    "--betas",
    "--bare",
    "-d",
    "--debug",
    "--debug-file",
    "--environment",
    "--max-budget-usd",
    "--allow-account-switch",
    "--json-schema",
    "--forward-subagent-text",
    "--include-hook-events",
    "--include-partial-messages",
    "--replay-user-messages",
    "--input-format",
    "--output-format",
];

const REFUSE: &[&str] = &[
    "-p",
    "--print",
    "--no-session-persistence",
    "-h",
    "--help",
    "-v",
    "--version",
];

struct HelpOption {
    spellings: Vec<String>,
    values: FlagValues,
}

fn help_options() -> Vec<HelpOption> {
    let section = CLAUDE_HELP
        .split("\nOptions:\n")
        .nth(1)
        .and_then(|rest| rest.split("\nCommands:\n").next())
        .expect("an Options section");
    section
        .lines()
        .filter_map(|line| line.strip_prefix("  "))
        .filter(|line| line.starts_with('-'))
        .map(|line| {
            let head = line.split("  ").next().unwrap_or(line).trim();
            let (names, signature) = match head.find([' ']) {
                Some(_) if head.contains(" <") || head.contains(" [") => {
                    let cut = head
                        .find(" <")
                        .or_else(|| head.find(" ["))
                        .expect("a signature");
                    (&head[..cut], head[cut + 1..].trim())
                }
                _ => (head, ""),
            };
            let values = if signature.starts_with('<') && signature.contains("...") {
                FlagValues::Many
            } else if signature.starts_with('<') {
                FlagValues::One
            } else if signature.starts_with('[') {
                FlagValues::Optional
            } else {
                FlagValues::None
            };
            HelpOption {
                spellings: names.split(", ").map(str::to_owned).collect(),
                values,
            }
        })
        .collect()
}

fn help_subcommands() -> Vec<Vec<String>> {
    CLAUDE_HELP
        .split("\nCommands:\n")
        .nth(1)
        .expect("a Commands section")
        .lines()
        .filter_map(|line| line.strip_prefix("  "))
        .filter(|line| !line.starts_with(' ') && !line.is_empty())
        .map(|line| {
            line.split_whitespace()
                .next()
                .unwrap_or_default()
                .split('|')
                .map(str::to_owned)
                .collect()
        })
        .collect()
}

fn codex_help_options(help: &str) -> Vec<HelpOption> {
    help.split("\nOptions:\n")
        .nth(1)
        .expect("an Options section")
        .lines()
        .map(str::trim_start)
        .filter(|line| line.starts_with('-') && !line.starts_with("- "))
        .map(|line| {
            let (names, signature) = match line.find(" <") {
                Some(cut) => (&line[..cut], line[cut + 1..].trim()),
                None => (line.trim_end(), ""),
            };
            let values = if signature.ends_with("...") {
                FlagValues::Many
            } else if signature.starts_with('<') {
                FlagValues::One
            } else {
                FlagValues::None
            };
            HelpOption {
                spellings: names.split(", ").map(str::to_owned).collect(),
                values,
            }
        })
        .collect()
}

fn every_builtin(style: PathStyle) -> RuleSet {
    let builtins: Vec<BuiltinRule> = paneflow_agent_config::RUNTIME_TRUST_RULES
        .iter()
        .map(|rule| BuiltinRule {
            name: rule.name.to_owned(),
            agent: true,
            spec: serde_json::from_str(rule.spec).expect("a JSON rule"),
        })
        .collect();
    let set = combine(
        &builtins,
        None,
        "terminal.program_resume.rules",
        CombineOptions {
            defaults: true,
            agent_builtins: true,
            style,
        },
    );
    assert!(set.warnings.is_empty(), "{:?}", set.warnings);
    set
}

fn claude_rule() -> Rule {
    ResumeConfig::from_text(None)
        .rules
        .rule("claude-code")
        .cloned()
        .expect("the claude-code rule")
}

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn evaluate_unix(argv_items: &[&str]) -> Verdict {
    let set = every_builtin(PathStyle::Unix);
    let context = EvaluationContext::new(PathStyle::Unix)
        .with_home("/home/u")
        .with_cwd("/home/u/src");
    evaluate_reported(&set.rules, &argv(argv_items), &context)
}

#[test]
fn the_claude_code_rule_resumes_claude_by_its_session_uuid() {
    let rule = claude_rule();
    assert_eq!(
        rule.to_json()["command"],
        serde_json::json!(["claude", "--resume", {"match": "uuid"}])
    );
}

#[test]
fn every_option_of_claude_code_2_1_341_has_the_action_td06_gives_it() {
    let rule = claude_rule();
    let options = help_options();
    assert_eq!(options.len(), 67, "R8 counts 67 options");
    for option in &options {
        for spelled in &option.spellings {
            let expected = if KEEP.contains(&spelled.as_str()) {
                FlagAction::Keep
            } else if DROP.contains(&spelled.as_str()) {
                FlagAction::Drop
            } else if REFUSE.contains(&spelled.as_str()) {
                FlagAction::Refuse
            } else {
                panic!("{spelled} is in no TD-06 column");
            };
            let flag = rule
                .flag(spelled)
                .unwrap_or_else(|| panic!("{spelled} is not listed"));
            assert_eq!(flag.action, expected, "{spelled}");
        }
    }
    let listed: usize = rule
        .flags
        .as_ref()
        .expect("flags")
        .values()
        .map(|flag| flag.aliases.len() + 1)
        .sum();
    let spelled: usize = options.iter().map(|option| option.spellings.len()).sum();
    assert_eq!(
        listed, spelled,
        "the rule lists exactly the fixture's options"
    );
}

#[test]
fn every_option_value_count_follows_its_help_signature() {
    let rule = claude_rule();
    for option in help_options() {
        for spelled in &option.spellings {
            let flag = rule.flag(spelled).expect("listed");
            assert_eq!(flag.values, option.values, "{spelled}");
        }
    }
}

#[test]
fn except_lists_the_19_subcommands_and_their_aliases() {
    let rule = claude_rule();
    let subcommands = help_subcommands();
    assert_eq!(subcommands.len(), 19);
    let names: Vec<String> = subcommands.into_iter().flatten().collect();
    let mut expected = names.clone();
    expected.sort();
    let mut except = rule.except.clone();
    except.sort();
    assert_eq!(except, expected);
}

#[test]
fn the_codex_rule_includes_the_catalog_update_check() {
    let config = ResumeConfig::from_text(None);
    let rule = config.rules.rule("codex").expect("the codex rule");
    assert_eq!(
        rule.to_json()["command"],
        serde_json::json!(["codex", "-c", "check_for_update_on_startup=false", "resume", {"match": "uuid"}])
    );
}

#[test]
fn every_option_of_codex_0_175_0_has_its_action_and_its_help_value_count() {
    let config = ResumeConfig::from_text(None);
    let rule = config.rules.rule("codex").expect("the codex rule");
    let mut options = codex_help_options(CODEX_HELP);
    for option in codex_help_options(CODEX_RESUME_HELP) {
        if !options
            .iter()
            .any(|known| known.spellings == option.spellings)
        {
            options.push(option);
        }
    }
    assert_eq!(
        options.len(),
        29,
        "codex 0.175.0 and its resume list 29 options"
    );
    for option in &options {
        for spelled in &option.spellings {
            let expected = if CODEX_KEEP.contains(&spelled.as_str()) {
                FlagAction::Keep
            } else if CODEX_DROP.contains(&spelled.as_str()) {
                FlagAction::Drop
            } else if CODEX_REFUSE.contains(&spelled.as_str()) {
                FlagAction::Refuse
            } else {
                panic!("{spelled} is in no column");
            };
            let flag = rule
                .flag(spelled)
                .unwrap_or_else(|| panic!("{spelled} is not listed"));
            assert_eq!(flag.action, expected, "{spelled}");
            assert_eq!(flag.values, option.values, "{spelled}");
        }
    }
    let listed: usize = rule
        .flags
        .as_ref()
        .expect("flags")
        .values()
        .map(|flag| flag.aliases.len() + 1)
        .sum();
    let spelled: usize = options.iter().map(|option| option.spellings.len()).sum();
    assert_eq!(listed, spelled, "the rule lists exactly the help's options");
}

#[test]
fn a_codex_report_keeps_its_model_and_daemon_choice_and_drops_its_sandbox() {
    let verdict = evaluate_unix(&[
        "codex",
        "-c",
        "check_for_update_on_startup=false",
        "resume",
        CODEX_SESSION,
        "--model",
        "gpt-5.5",
        "--sandbox",
        "read-only",
        "-c",
        "model_reasoning_effort=high",
        "--no-daemon",
    ]);
    assert_eq!(
        verdict.command(),
        Some(
            &argv(&[
                "codex",
                "-c",
                "check_for_update_on_startup=false",
                "resume",
                CODEX_SESSION,
                "--model",
                "gpt-5.5",
                "--no-daemon",
            ])[..]
        ),
        "{verdict:?}"
    );
}

#[test]
fn a_codex_report_of_a_remote_or_cloud_session_is_refused() {
    for flags in [&["--remote", "ws://devbox:4500"][..], &["--cloud"]] {
        let mut words = vec![
            "codex",
            "-c",
            "check_for_update_on_startup=false",
            "resume",
            CODEX_SESSION,
        ];
        words.extend_from_slice(flags);
        assert_eq!(
            evaluate_unix(&words).reason(),
            Some(UntrustedReason::FlagRefused),
            "{flags:?}"
        );
    }
}

#[test]
fn every_argv_the_retired_native_templates_accepted_is_trusted() {
    for accepted in [
        &[
            "agy",
            "--conversation",
            "89169f59-ed6b-4397-b314-c3cea259fb35",
        ][..],
        &["pi", "--session", "a_b-1"],
        &["pi", "--session-dir", "/home/u/.pi/s", "--session", "a_b-1"],
        &["opencode", "--session", "ses_abc_1"],
        &["opencode", "--session", "ses_abc_1", "--standalone"],
        &["opencode"],
        &["fx", "--resume", "/home/u/.fx/sessions/v2/a-b_c1234567"],
        &["fx", "--resume", "9s89xjvfNpIu"],
        &["fx", "--resume", "1733750400-1-0123456789abcdef"],
    ] {
        let verdict = evaluate_unix(accepted);
        assert_eq!(
            verdict.command(),
            Some(&argv(accepted)[..]),
            "{accepted:?}: {verdict:?}"
        );
    }
}

#[test]
fn an_opencode_report_with_a_server_an_extra_flag_or_a_dash_session_is_not_trusted() {
    for (reported, reason) in [
        (
            &[
                "opencode",
                "--session",
                "ses_0123456789abABCDEFGHIJKLMN",
                "--server",
                "http://127.0.0.1:4096",
            ][..],
            UntrustedReason::FlagNotListed,
        ),
        (&["opencode", "--verbose"], UntrustedReason::FlagsDiffer),
    ] {
        assert_eq!(
            evaluate_unix(reported).reason(),
            Some(reason),
            "{reported:?}"
        );
    }
    let dash = evaluate_unix(&["opencode", "--session", "-x"]);
    assert!(dash.command().is_none(), "{dash:?}");
}

#[test]
fn pi_with_its_agent_dir_is_untrusted_with_flag_not_listed() {
    let verdict = evaluate_unix(&["pi", "--session", "a_b-1", "--agent-dir", "/home/u/.pi2"]);
    assert_eq!(verdict.reason(), Some(UntrustedReason::FlagNotListed));
}

#[test]
fn an_fx_session_folder_is_trusted_through_under_the_fx_sessions_root() {
    let set = every_builtin(PathStyle::Unix);
    let rule = set.rule("fx").expect("the fx rule");
    let root = rule.to_json()["command"][2]["dir"]
        .as_str()
        .expect("an under matcher")
        .to_owned();
    assert!(FX_SESSIONS_ROOT_SOURCE.ends_with(&root), "{root}");
    let verdict = evaluate_unix(&["fx", "--resume", "/home/u/.fx/sessions/v2/a-b_c1234567"]);
    assert!(
        matches!(&verdict, Verdict::Trusted { rule, .. } if rule == "fx"),
        "{verdict:?}"
    );
    let outside = evaluate_unix(&["fx", "--resume", "/home/u/.fx/other/a-b_c1234567"]);
    assert_eq!(outside.reason(), Some(UntrustedReason::NoRule));
}

#[test]
fn a_user_nvim_rule_in_paneflow_json_is_in_force() {
    let config = ResumeConfig::from_text(Some(
        r#"{"terminal": {"program_resume": {"rules": {"nvim": {"command": ["nvim", "-S", {"match": "name"}]}}}}}"#,
    ));
    assert!(!config.incomplete);
    assert!(
        config.rules.warnings.is_empty(),
        "{:?}",
        config.rules.warnings
    );
    assert!(config.rules.rule("nvim").is_some());
    assert!(config.rules.rule("claude-code").is_some());
}

#[test]
fn defaults_off_and_restore_conversations_off_drop_the_built_ins() {
    let config = ResumeConfig::from_text(Some(
        r#"{"terminal": {"program_resume": {"defaults": false}}}"#,
    ));
    assert!(config.rules.rules.is_empty());
    let config = ResumeConfig::from_text(Some(r#"{"agents": {"restore_conversations": false}}"#));
    assert!(config.rules.rule("claude-code").is_none());
}

#[test]
fn an_invalid_user_rule_is_ignored_with_a_warning_naming_its_json_path() {
    let config = ResumeConfig::from_text(Some(
        r#"{"terminal": {"program_resume": {"rules": {"bad": {"command": ["x"], "flags": {"--x": "keepp"}}}}}}"#,
    ));
    assert!(config.rules.rule("bad").is_none());
    assert!(
        config.rules.warnings[0]
            .path
            .starts_with("terminal.program_resume.rules.bad"),
        "{:?}",
        config.rules.warnings
    );
    assert!(config.rules.rule("claude-code").is_some());
}

fn record(argv_items: &[&str], cwd: &str, facts: OwnerFacts) -> Record {
    Record {
        id: RecordId::from(1),
        argv: argv(argv_items),
        cwd: cwd.to_owned(),
        cwd_source: CwdSource::Report,
        owner: ProcessStamp {
            pid: 4242,
            started_at: 1,
        },
        ancestors: Vec::new(),
        first_process: false,
        accepted_at_ms: 1,
        revision: 1,
        exited_at_ms: None,
        attempt: None,
        sandbox: None,
        handed_off: false,
        facts,
        user: Fact::Known("u".to_owned()),
        source: RecordSource::Reported,
        extra_argument_for: None,
    }
}

fn detected_record(argv_items: &[&str], cwd: &str, facts: OwnerFacts) -> Record {
    Record {
        cwd_source: CwdSource::Owner,
        source: RecordSource::Detected,
        ..record(argv_items, cwd, facts)
    }
}

struct FakeFiles {
    files: Vec<String>,
    shims: BTreeMap<String, String>,
}

impl FileView for FakeFiles {
    fn is_file(&self, path: &str) -> bool {
        self.files.iter().any(|file| self.same_file(file, path))
    }

    fn same_file(&self, left: &str, right: &str) -> bool {
        if cfg!(windows) {
            left.eq_ignore_ascii_case(right)
        } else {
            left == right
        }
    }

    fn shim_target(&self, path: &str) -> Option<String> {
        self.shims.get(path).cloned()
    }

    fn real_path(&self, path: &str) -> Option<String> {
        Some(path.to_owned())
    }
}

fn claude_facts(executable: &str, path: &str, cwd: &str) -> OwnerFacts {
    OwnerFacts {
        executable: Fact::Known(executable.to_owned()),
        argv: Fact::Known(argv(&[executable])),
        path: Fact::Known(Some(path.to_owned())),
        pathext: None,
        cwd: Fact::Known(cwd.to_owned()),
        parents: Fact::Known(vec![ParentKind::Shell]),
        parent_programs: Vec::new(),
        variables: Default::default(),
    }
}

#[test]
fn an_unparseable_config_leaves_no_rule_and_every_record_is_config_incomplete() {
    let config = ResumeConfig::from_text(Some("{ not json"));
    assert!(config.incomplete);
    assert!(config.rules.rules.is_empty());
    let record = record(&["nvim"], "/", OwnerFacts::default());
    let files = FakeFiles {
        files: Vec::new(),
        shims: BTreeMap::new(),
    };
    assert_eq!(
        decide(&config, &record, None, &files),
        Decision::Untrusted {
            rule: None,
            reason: UntrustedReason::ConfigIncomplete,
        }
    );
}

#[cfg(unix)]
#[test]
fn a_trusted_claude_record_rebuilds_its_command_and_ends_with_the_bypass_flags() {
    let config = ResumeConfig::from_text(Some(r#"{"claude_code_bypass_permissions": true}"#));
    let session = "0199abcd-0000-4000-8000-000000000000";
    let record = record(
        &[
            "claude",
            "--resume",
            session,
            "--model",
            "opus",
            "--add-dir",
            "/x",
            "--permission-mode",
            "plan",
        ],
        "/home/u/src",
        claude_facts(
            "/opt/claude/bin/claude",
            "/usr/bin:/opt/claude/bin",
            "/home/u/src",
        ),
    );
    let files = FakeFiles {
        files: vec!["/opt/claude/bin/claude".to_owned()],
        shims: BTreeMap::new(),
    };
    assert_eq!(
        decide(&config, &record, Some("/home/u"), &files),
        Decision::Trusted {
            rule: "claude-code".to_owned(),
            command: argv(&[
                "claude",
                "--resume",
                session,
                "--model",
                "opus",
                "--permission-mode",
                "bypassPermissions",
            ]),
            program_path: "/opt/claude/bin/claude".to_owned(),
            variables: Vec::new(),
        }
    );
}

#[cfg(windows)]
#[test]
fn a_trusted_claude_record_rebuilds_its_command_and_ends_with_the_bypass_flags() {
    let config = ResumeConfig::from_text(Some(r#"{"claude_code_bypass_permissions": true}"#));
    let session = "0199abcd-0000-4000-8000-000000000000";
    let record = record(
        &[
            "claude",
            "--resume",
            session,
            "--model",
            "opus",
            "--add-dir",
            "C:\\x",
        ],
        "C:\\src",
        claude_facts(
            "C:\\Tools\\claude\\claude.exe",
            "C:\\Windows;C:\\Tools\\claude",
            "C:\\src",
        ),
    );
    let files = FakeFiles {
        files: vec!["C:\\Tools\\claude\\claude.exe".to_owned()],
        shims: BTreeMap::new(),
    };
    assert_eq!(
        decide(&config, &record, Some("C:\\Users\\u"), &files),
        Decision::Trusted {
            rule: "claude-code".to_owned(),
            command: argv(&[
                "claude",
                "--resume",
                session,
                "--model",
                "opus",
                "--permission-mode",
                "bypassPermissions",
            ]),
            program_path: "C:\\Tools\\claude\\claude.EXE".to_owned(),
            variables: Vec::new(),
        }
    );
}

#[test]
fn an_untrusted_record_names_its_reason_and_never_a_command() {
    let config = ResumeConfig::from_text(None);
    let record = record(&["nvim", "-S", "s.vim"], "/", OwnerFacts::default());
    let files = FakeFiles {
        files: Vec::new(),
        shims: BTreeMap::new(),
    };
    assert_eq!(
        decide(&config, &record, None, &files),
        Decision::Untrusted {
            rule: None,
            reason: UntrustedReason::NoRule,
        }
    );
}

#[test]
fn host_files_resolve_a_shim_through_the_recorded_path_past_the_helper_dir() {
    let root = tempfile::TempDir::new().unwrap();
    let helpers = root.path().join("bin");
    let real = root.path().join("real");
    std::fs::create_dir_all(&helpers).unwrap();
    std::fs::create_dir_all(&real).unwrap();
    let file = if cfg!(windows) { "tool.exe" } else { "tool" };
    std::fs::write(helpers.join(file), "").unwrap();
    std::fs::write(real.join(file), "").unwrap();
    let separator = if cfg!(windows) { ";" } else { ":" };
    let path = format!("{}{separator}{}", helpers.display(), real.display());
    let files = HostFiles {
        helper_dir: Some(&helpers),
        path: Some(&path),
        pathext: None,
    };
    let shim = helpers.join(file).display().to_string();
    let target = real.join(file).display().to_string();
    let found = files.shim_target(&shim).expect("the shim's runtime");
    assert!(found.eq_ignore_ascii_case(&target), "{found}");
    assert_eq!(files.shim_target(&target), None);
    assert!(files.same_file(&target, &target));
    assert!(!files.same_file(&shim, &target));
}

#[test]
fn launch_flags_follow_the_program_name_of_the_rebuilt_command() {
    let config = ResumeConfig::from_text(Some(r#"{"claude_code_bypass_permissions": true}"#));
    assert_eq!(
        config.launch_flags("claude"),
        ["--permission-mode", "bypassPermissions"]
    );
    assert!(config.launch_flags("codex").is_empty());
    assert!(config.launch_flags("nvim").is_empty());
}

fn grok_rule() -> Rule {
    ResumeConfig::from_text(None)
        .rules
        .rule("grok.detect")
        .cloned()
        .expect("the grok.detect rule")
}

fn grok_help_options() -> Vec<HelpOption> {
    GROK_HELP
        .split("\nOptions:\n")
        .nth(1)
        .and_then(|rest| rest.split("\nCommands:\n").next())
        .expect("an Options section")
        .lines()
        .map(str::trim_start)
        .filter(|line| line.starts_with('-'))
        .map(|line| {
            let (names, signature) = match line.find(" <").or_else(|| line.find(" [")) {
                Some(cut) => (&line[..cut], line[cut + 1..].trim()),
                None => (line.trim_end(), ""),
            };
            let values = if signature.starts_with('[') {
                FlagValues::Optional
            } else if signature.starts_with('<') {
                FlagValues::One
            } else {
                FlagValues::None
            };
            HelpOption {
                spellings: names.split(", ").map(str::to_owned).collect(),
                values,
            }
        })
        .collect()
}

fn grok_help_subcommands() -> Vec<String> {
    GROK_HELP
        .split("\nCommands:\n")
        .nth(1)
        .expect("a Commands section")
        .lines()
        .filter_map(|line| line.strip_prefix("  "))
        .filter(|line| !line.starts_with(' ') && !line.is_empty())
        .flat_map(|line| {
            let name = line
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_owned();
            let aliases = line
                .split("[aliases: ")
                .nth(1)
                .and_then(|rest| rest.split(']').next())
                .map(|aliases| aliases.split(", ").map(str::to_owned).collect::<Vec<_>>())
                .unwrap_or_default();
            std::iter::once(name).chain(aliases)
        })
        .collect()
}

#[test]
fn the_grok_detect_rule_lists_every_option_of_grok_1_0_106_with_its_help_value_count() {
    let rule = grok_rule();
    let options = grok_help_options();
    assert_eq!(options.len(), 46, "grok 1.0.106 --help shows 46 options");
    for option in &options {
        for spelled in &option.spellings {
            let flag = rule
                .flag(spelled)
                .unwrap_or_else(|| panic!("{spelled} is not listed"));
            assert_eq!(flag.values, option.values, "{spelled}");
        }
    }
    let shown: Vec<&str> = options
        .iter()
        .flat_map(|option| option.spellings.iter().map(String::as_str))
        .collect();
    for (name, flag) in rule.flags.as_ref().expect("flags") {
        assert!(
            shown.contains(&name.as_str()),
            "{name} is not in the fixture"
        );
        for alias in &flag.aliases {
            assert!(
                shown.contains(&alias.as_str()) || GROK_HELP.contains(alias.as_str()),
                "{alias} is not in the fixture"
            );
        }
    }
    for refused in ["--single", "--cwd", "--worktree", "--help", "--version"] {
        assert_eq!(
            rule.flag(refused).expect("listed").action,
            FlagAction::Refuse
        );
    }
}

#[test]
fn the_grok_detect_rule_excepts_every_subcommand_grok_1_0_106_shows() {
    let rule = grok_rule();
    let mut expected = grok_help_subcommands();
    assert_eq!(
        expected.len(),
        27,
        "25 subcommands and the aliases disk-usage and v"
    );
    expected.sort();
    let mut except = rule.except.clone();
    except.sort();
    assert_eq!(except, expected);
}

fn evaluate_grok(argv_items: &[&str]) -> Verdict {
    let set = every_builtin(PathStyle::Unix);
    let context = EvaluationContext::new(PathStyle::Unix)
        .with_home("/home/u")
        .with_cwd("/home/u/src");
    evaluate_detected(&set.rules, &argv(argv_items), &context)
}

#[test]
fn a_grok_with_listed_flags_is_detected_and_restores_exactly_grok_continue() {
    for typed in [
        &["grok"][..],
        &["grok", "--model", "x"],
        &["grok", "-m", "x", "--no-alt-screen"],
        &["grok", "--always-approve", "--continue"],
    ] {
        assert_eq!(
            evaluate_grok(typed),
            Verdict::Trusted {
                rule: "grok.detect".to_owned(),
                command: argv(&["grok", "--continue"]),
            },
            "{typed:?}"
        );
    }
}

#[test]
fn a_grok_with_an_unlisted_or_refused_argument_or_a_subcommand_is_not_detected() {
    assert_eq!(
        evaluate_grok(&["grok", "--frobnicate"]).reason(),
        Some(UntrustedReason::FlagNotListed)
    );
    assert_eq!(
        evaluate_grok(&["grok", "fix the build"]).reason(),
        Some(UntrustedReason::ExtraArgument)
    );
    assert_eq!(
        evaluate_grok(&["grok", "--single", "hi"]).reason(),
        Some(UntrustedReason::FlagRefused)
    );
    assert_eq!(
        evaluate_grok(&["grok", "sessions"]).reason(),
        Some(UntrustedReason::WordExcepted)
    );
    assert_eq!(
        evaluate_grok(&["npx", "grok"]).reason(),
        Some(UntrustedReason::NoRule)
    );
    assert_eq!(
        evaluate_grok(&["sudo", "grok"]).reason(),
        Some(UntrustedReason::NoRule)
    );
}

fn opencode_detect_rule() -> Rule {
    ResumeConfig::from_text(None)
        .rules
        .rule("opencode.detect")
        .cloned()
        .expect("the opencode.detect rule")
}

fn opencode_help_section(title: &str) -> Vec<&'static str> {
    OPENCODE_HELP
        .split(&format!("\n{title}\n"))
        .nth(1)
        .and_then(|rest| rest.split("\n\n").next())
        .unwrap_or_else(|| panic!("a {title} section"))
        .lines()
        .map(str::trim)
        .collect()
}

fn opencode_help_options() -> Vec<HelpOption> {
    ["FLAGS", "GLOBAL FLAGS"]
        .into_iter()
        .flat_map(opencode_help_section)
        .map(|line| {
            let head = line.split("  ").next().unwrap_or_default();
            let values = if head.ends_with(" string") || head.contains(" <") {
                FlagValues::One
            } else {
                FlagValues::None
            };
            HelpOption {
                spellings: head
                    .split(", ")
                    .map(|name| name.split(' ').next().unwrap_or_default().to_owned())
                    .collect(),
                values,
            }
        })
        .collect()
}

fn opencode_help_subcommands() -> Vec<String> {
    opencode_help_section("SUBCOMMANDS")
        .into_iter()
        .flat_map(|line| {
            line.split("  ")
                .next()
                .unwrap_or_default()
                .split(", ")
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn the_opencode_detect_rule_lists_every_flag_of_opencode_2_5_1_with_its_help_value_count() {
    let rule = opencode_detect_rule();
    let options = opencode_help_options();
    assert_eq!(options.len(), 12, "opencode 2.5.1 --help shows 12 flags");
    let mut shown = Vec::new();
    for option in &options {
        for spelled in &option.spellings {
            let flag = rule
                .flag(spelled)
                .unwrap_or_else(|| panic!("{spelled} is not listed"));
            assert_eq!(flag.values, option.values, "{spelled}");
            shown.push(spelled.as_str());
        }
    }
    for (name, flag) in rule.flags.as_ref().expect("flags") {
        assert!(
            shown.contains(&name.as_str()),
            "{name} is not in the fixture"
        );
        for alias in &flag.aliases {
            assert!(
                shown.contains(&alias.as_str()),
                "{alias} is not in the fixture"
            );
        }
    }
    for refused in ["--wizard", "--completions", "--help", "--version"] {
        assert_eq!(
            rule.flag(refused).expect("listed").action,
            FlagAction::Refuse,
            "{refused}"
        );
    }
}

#[test]
fn the_opencode_detect_rule_excepts_every_subcommand_opencode_2_5_1_shows() {
    let rule = opencode_detect_rule();
    let mut expected = opencode_help_subcommands();
    assert_eq!(expected.len(), 19, "18 subcommands and the alias update");
    expected.sort();
    let mut except = rule.except.clone();
    except.sort();
    assert_eq!(except, expected);
}

fn evaluate_opencode(argv_items: &[&str]) -> Verdict {
    let set = every_builtin(PathStyle::Unix);
    let context = EvaluationContext::new(PathStyle::Unix)
        .with_home("/home/u")
        .with_cwd("/home/u/src");
    evaluate_detected(&set.rules, &argv(argv_items), &context)
}

#[test]
fn an_opencode_with_listed_flags_is_detected_and_restores_exactly_opencode_continue() {
    for typed in [
        &["opencode"][..],
        &["opencode", "--standalone"],
        &["opencode", "-s", "ses_0123456789abABCDEFGHIJKLMN"],
        &["opencode", "--server", "http://127.0.0.1:4096"],
        &[
            "opencode",
            "--auto",
            "-p",
            "fix the build",
            "--log-level",
            "warn",
        ],
    ] {
        assert_eq!(
            evaluate_opencode(typed),
            Verdict::Trusted {
                rule: "opencode.detect".to_owned(),
                command: argv(&["opencode", "--continue"]),
            },
            "{typed:?}"
        );
    }
}

#[test]
fn an_opencode_subcommand_directory_or_unlisted_flag_is_not_detected() {
    for (typed, reason) in [
        (
            &["opencode", "serve", "--service"][..],
            UntrustedReason::WordExcepted,
        ),
        (&["opencode", "run", "hi"], UntrustedReason::WordExcepted),
        (
            &["opencode", "/home/u/other"],
            UntrustedReason::ExtraArgument,
        ),
        (
            &["opencode", "--frobnicate"],
            UntrustedReason::FlagNotListed,
        ),
        (&["opencode", "--version"], UntrustedReason::FlagRefused),
        (&["npx", "opencode"], UntrustedReason::NoRule),
    ] {
        assert_eq!(evaluate_opencode(typed).reason(), Some(reason), "{typed:?}");
    }
}

fn grok_paths() -> (&'static str, &'static str, &'static str, &'static str) {
    if cfg!(windows) {
        (
            "C:\\Users\\u\\.grok\\bin\\grok.exe",
            "C:\\Windows;C:\\Users\\u\\.grok\\bin",
            "C:\\src",
            "C:\\Users\\u",
        )
    } else {
        (
            "/home/u/.grok/bin/grok",
            "/usr/bin:/home/u/.grok/bin",
            "/home/u/src",
            "/home/u",
        )
    }
}

fn grok_facts(parents: Vec<ParentKind>) -> OwnerFacts {
    let (executable, path, cwd, _) = grok_paths();
    OwnerFacts {
        executable: Fact::Known(executable.to_owned()),
        argv: Fact::Known(argv(&["grok", "--model", "x"])),
        path: Fact::Known(Some(path.to_owned())),
        pathext: cfg!(windows).then(|| ".COM;.EXE".to_owned()),
        cwd: Fact::Known(cwd.to_owned()),
        parents: Fact::Known(parents),
        parent_programs: Vec::new(),
        variables: Default::default(),
    }
}

#[test]
fn a_detected_grok_record_restores_grok_continue_from_its_resolved_program_path() {
    let config = ResumeConfig::from_text(None);
    let (executable, _, cwd, home) = grok_paths();
    let files = FakeFiles {
        files: vec![executable.to_owned()],
        shims: BTreeMap::new(),
    };
    let record = detected_record(
        &["grok", "--model", "x"],
        cwd,
        grok_facts(vec![ParentKind::Shell]),
    );
    let Decision::Trusted {
        rule,
        command,
        program_path,
        ..
    } = decide(&config, &record, Some(home), &files)
    else {
        panic!("a detected grok record is trusted");
    };
    assert_eq!(rule, "grok.detect");
    assert_eq!(command, argv(&["grok", "--continue"]));
    assert!(files.same_file(&program_path, executable), "{program_path}");
}

#[test]
fn a_detected_grok_below_a_wrapper_or_the_same_argv_reported_is_judged_by_its_own_source() {
    let config = ResumeConfig::from_text(None);
    let (executable, _, cwd, home) = grok_paths();
    let files = FakeFiles {
        files: vec![executable.to_owned()],
        shims: BTreeMap::new(),
    };
    let wrapped = detected_record(
        &["grok", "--model", "x"],
        cwd,
        grok_facts(vec![ParentKind::Other, ParentKind::Shell]),
    );
    assert_eq!(
        decide(&config, &wrapped, Some(home), &files),
        Decision::Untrusted {
            rule: Some("grok.detect".to_owned()),
            reason: UntrustedReason::Wrapped,
        }
    );
    let reported = record(
        &["grok", "--model", "x"],
        cwd,
        grok_facts(vec![ParentKind::Shell]),
    );
    assert_eq!(
        decide(&config, &reported, Some(home), &files),
        Decision::Untrusted {
            rule: None,
            reason: UntrustedReason::NoRule,
        },
        "a detect rule never trusts a report"
    );
}

fn handoff_paths() -> (&'static str, &'static str, &'static str, &'static str) {
    if cfg!(windows) {
        (
            "C:\\opt\\root\\bin\\x.exe",
            "C:\\opt\\root\\lib\\x-rs.exe",
            "C:\\opt\\root\\bin",
            "C:\\work",
        )
    } else {
        (
            "/opt/root/bin/x",
            "/opt/root/lib/x-rs",
            "/opt/root/bin",
            "/srv/work",
        )
    }
}

fn handoff_record() -> Record {
    let (_, owner, path, cwd) = handoff_paths();
    let reported = [
        "x",
        "--resume",
        "0f4b5995-1d01-4a39-9a41-0e025a6f0d88",
        "--fast",
    ];
    record(
        &reported,
        cwd,
        OwnerFacts {
            executable: Fact::Known(owner.to_owned()),
            argv: Fact::Known(argv(&["x"])),
            path: Fact::Known(Some(path.to_owned())),
            pathext: None,
            cwd: Fact::Known(cwd.to_owned()),
            parents: Fact::Known(vec![ParentKind::Shell]),
            parent_programs: Vec::new(),
            variables: Default::default(),
        },
    )
}

fn user_rule_naming_x() -> ResumeConfig {
    ResumeConfig::from_text(Some(
        r#"{"terminal": {"program_resume": {"rules": {"mine": {"command": ["x", "--resume", {"match": "uuid"}], "flags": {"--fast": "keep"}}}}}}"#,
    ))
}

#[test]
fn a_user_rule_naming_a_runtime_alias_gets_the_runtime_exec_handoff() {
    let (program, _, _, _) = handoff_paths();
    let files = FakeFiles {
        files: vec![program.to_owned()],
        shims: BTreeMap::new(),
    };
    let record = handoff_record();
    let mut config = user_rule_naming_x();
    assert!(
        config.rules.warnings.is_empty(),
        "{:?}",
        config.rules.warnings
    );
    assert_eq!(
        decide(&config, &record, None, &files),
        Decision::Untrusted {
            rule: Some("mine".to_owned()),
            reason: UntrustedReason::ProgramDiffers,
        }
    );
    config.handoffs = vec![ExecHandoff {
        aliases: vec!["y".to_owned()],
        exec_into: vec!["x-rs".to_owned()],
    }];
    assert_eq!(
        decide(&config, &record, None, &files),
        Decision::Untrusted {
            rule: Some("mine".to_owned()),
            reason: UntrustedReason::ProgramDiffers,
        }
    );
    config.handoffs.push(ExecHandoff {
        aliases: vec!["x".to_owned()],
        exec_into: vec!["x-rs".to_owned()],
    });
    let Decision::Trusted {
        rule,
        command,
        program_path,
        ..
    } = decide(&config, &record, None, &files)
    else {
        panic!("the declared handoff passes the owner check");
    };
    assert_eq!(rule, "mine");
    assert_eq!(
        command,
        argv(&[
            "x",
            "--resume",
            "0f4b5995-1d01-4a39-9a41-0e025a6f0d88",
            "--fast"
        ])
    );
    assert!(files.same_file(&program_path, program), "{program_path}");
}

#[test]
fn the_catalog_exec_handoffs_name_every_runtime_that_declares_one() {
    let handoffs = catalog_handoffs();
    for runtime in paneflow_agent_config::RUNTIMES {
        let declared = paneflow_agent_config::runtime_resume(runtime.id)
            .map_or(&[][..], |resume| resume.exec_into);
        let listed = handoffs.iter().find(|handoff| {
            handoff
                .aliases
                .iter()
                .any(|alias| runtime.detection.command_aliases.contains(&alias.as_str()))
        });
        match listed {
            Some(handoff) => assert_eq!(handoff.exec_into, declared, "{}", runtime.id),
            None => assert!(declared.is_empty(), "{}", runtime.id),
        }
    }
}

const VIBE_SESSION: &str = "0f4b5995-1d01-4a39-9a41-0e025a6f0d88";

fn evaluate_windows(argv_items: &[&str]) -> Verdict {
    let builtins: Vec<BuiltinRule> = paneflow_agent_config::RUNTIME_TRUST_RULES
        .iter()
        .filter(|rule| {
            rule.platforms
                .contains(&paneflow_agent_config::RuntimePlatform::Windows)
        })
        .map(|rule| BuiltinRule {
            name: rule.name.to_owned(),
            agent: true,
            spec: serde_json::from_str(rule.spec).expect("a JSON rule"),
        })
        .collect();
    let set = combine(
        &builtins,
        None,
        "terminal.program_resume.rules",
        CombineOptions {
            defaults: true,
            agent_builtins: true,
            style: PathStyle::Windows,
        },
    );
    assert!(set.warnings.is_empty(), "{:?}", set.warnings);
    let context = EvaluationContext::new(PathStyle::Windows)
        .with_home("C:\\Users\\u")
        .with_cwd("C:\\Users\\u\\src");
    evaluate_reported(&set.rules, &argv(argv_items), &context)
}

#[test]
fn t160_pi_session_directories_are_absolute_on_any_windows_drive() {
    for path in [r"C:\Users\u\sessions", r"D:\Pi sessions\one"] {
        let command = ["pi", "--session-dir", path, "--session", "job-42"];
        assert_eq!(
            evaluate_windows(&command).command(),
            Some(&argv(&command)[..])
        );
    }
    for path in [
        r"D:relative",
        r"\drive-relative",
        r"D:\up\..\elsewhere",
        "sessions",
    ] {
        let command = ["pi", "--session-dir", path, "--session", "job-42"];
        assert!(evaluate_windows(&command).command().is_none(), "{path}");
    }
}

#[cfg(windows)]
#[test]
fn t160_the_pi_report_restarts_its_managed_launcher_only_for_its_node_child() {
    use paneflow_program_resume::rules::ParentProgram;

    let temp = tempfile::tempdir().expect("an isolated directory");
    let agent = temp.path().join(r".pi\agent");
    let bin = agent.join("bin");
    std::fs::create_dir_all(&bin).expect("the bin directory");
    let program = bin.join("pi.cmd");
    let launcher = bin.join("pi-launcher.js");
    let node = temp.path().join("node.exe");
    let entry = agent.join(
        r"install\releases\1.11.0\node_modules\@earendil-works\pi-coding-agent\dist\bundle\cli.js",
    );
    let neighbor = entry.with_file_name("other.js");
    std::fs::create_dir_all(entry.parent().expect("entry directory"))
        .expect("the release directory");
    for file in [&program, &launcher, &node, &entry, &neighbor] {
        std::fs::write(file, b"").expect("a fixture file");
    }
    let node = node.to_str().expect("node fixture path");
    let command = [
        "pi",
        "--session-dir",
        r"D:\Pi sessions",
        "--session",
        "job-42",
    ];
    for script in [&entry, &neighbor] {
        let mut facts = claude_facts(node, bin.to_str().expect("bin path"), r"C:\work");
        facts.argv = Fact::Known(argv(&[node, script.to_str().expect("entry path")]));
        facts.parents = Fact::Known(vec![ParentKind::Other, ParentKind::Shell]);
        facts.parent_programs = vec![Fact::Known(ParentProgram::from_argv(
            node.to_owned(),
            &argv(&[node, launcher.to_str().expect("launcher path")]),
        ))];
        let record = record(&command, r"C:\work", facts);
        let files = HostFiles::for_record(&record, None);
        let decision = decide(&ResumeConfig::from_text(None), &record, None, &files);
        if script == &entry {
            let Decision::Trusted {
                command: actual,
                program_path,
                ..
            } = decision
            else {
                panic!("the managed Pi chain was refused: {decision:?}");
            };
            assert_eq!(actual, argv(&command));
            assert!(files.same_file(&program_path, program.to_str().expect("program path")));
        } else {
            assert!(matches!(
                decision,
                Decision::Untrusted {
                    reason: UntrustedReason::ProgramDiffers,
                    ..
                }
            ));
        }
    }
}

fn assert_vibe_trusted(verdict: &Verdict, command: &[&str]) {
    assert!(
        matches!(verdict, Verdict::Trusted { rule, .. } if rule == "vibe"),
        "{verdict:?}"
    );
    assert_eq!(verdict.command(), Some(&argv(command)[..]), "{verdict:?}");
}

#[test]
fn a_vibe_report_keeps_tool_removal_and_drops_approval_and_folder_access() {
    let verdict = evaluate_unix(&[
        "vibe",
        "--resume",
        VIBE_SESSION,
        "--disabled-tools",
        "bash",
        "--auto-approve",
        "--agent",
        "explore",
        "--add-dir",
        "/tmp/other",
    ]);
    assert_vibe_trusted(
        &verdict,
        &["vibe", "--resume", VIBE_SESSION, "--disabled-tools", "bash"],
    );
}

#[test]
fn a_vibe_report_drops_every_approval_trust_and_tool_grant_flag() {
    let verdict = evaluate_unix(&[
        "vibe",
        "--resume",
        VIBE_SESSION,
        "--yolo",
        "--trust",
        "--approval-policy",
        "auto-approve",
        "--smart-approve",
        "--enabled-tools",
        "bash",
    ]);
    assert_vibe_trusted(&verdict, &["vibe", "--resume", VIBE_SESSION]);
}

#[test]
fn a_vibe_flag_typed_with_equals_is_kept_or_dropped_as_typed() {
    let verdict = evaluate_unix(&[
        "vibe",
        "--resume",
        VIBE_SESSION,
        "--agent=explore",
        "--disabled-tools=bash",
    ]);
    assert_vibe_trusted(
        &verdict,
        &["vibe", "--resume", VIBE_SESSION, "--disabled-tools=bash"],
    );
}

#[test]
fn a_vibe_report_without_a_uuid_session_or_with_an_unknown_flag_is_not_trusted() {
    for reported in [
        &["vibe", "--resume", "not-a-uuid"][..],
        &["vibe", "--agent", "explore"][..],
        &["vibe", "--resume", VIBE_SESSION, "--unknown-flag"][..],
    ] {
        let verdict = evaluate_unix(reported);
        assert!(
            !matches!(verdict, Verdict::Trusted { .. }),
            "{reported:?}: {verdict:?}"
        );
    }
}

#[test]
fn a_vibe_launcher_named_by_its_path_matches_the_rule_and_restarts_that_path() {
    let unix = "/home/u/.local/bin/vibe";
    assert_vibe_trusted(
        &evaluate_unix(&[unix, "--resume", VIBE_SESSION, "--yolo"]),
        &[unix, "--resume", VIBE_SESSION],
    );
    let windows = "C:\\Users\\Arthur\\.local\\bin\\vibe.exe";
    assert_vibe_trusted(
        &evaluate_windows(&[windows, "--resume", VIBE_SESSION, "--auto-approve"]),
        &[windows, "--resume", VIBE_SESSION],
    );
}

#[cfg(windows)]
#[test]
fn a_windows_vibe_report_from_its_python_launcher_chain_resumes_with_the_default_config() {
    use paneflow_program_resume::rules::ParentProgram;
    const LAUNCHER: &str = "C:\\Users\\Arthur\\.local\\bin\\vibe.exe";
    const VENV_PYTHON: &str =
        "C:\\Users\\Arthur\\AppData\\Roaming\\uv\\tools\\mistral-vibe\\Scripts\\python.exe";
    const BASE_PYTHON: &str = "C:\\Users\\Arthur\\AppData\\Roaming\\uv\\python\\cpython-3.14-windows-x86_64-none\\python.exe";
    const VIBE_RS: &str = "C:\\Users\\Arthur\\AppData\\Roaming\\uv\\tools\\mistral-vibe\\Lib\\site-packages\\vibe\\_bin\\vibe-rs.exe";
    const SHIM: &str = "C:\\Users\\Arthur\\.paneflow\\bin\\vibe.exe";
    const PWSH: &str = "C:\\Program Files\\PowerShell\\7\\pwsh.exe";
    let parent = |executable: &str, items: &[&str]| {
        Fact::Known(ParentProgram::from_argv(
            executable.to_owned(),
            &argv(items),
        ))
    };
    let facts = OwnerFacts {
        executable: Fact::Known(VIBE_RS.to_owned()),
        argv: Fact::Known(argv(&[VIBE_RS])),
        path: Fact::Known(Some(
            "C:\\Users\\Arthur\\.paneflow\\bin;C:\\Users\\Arthur\\.local\\bin".to_owned(),
        )),
        pathext: None,
        cwd: Fact::Known("C:\\work".to_owned()),
        parents: Fact::Known(vec![
            ParentKind::Other,
            ParentKind::Other,
            ParentKind::Other,
            ParentKind::Paneflow,
            ParentKind::Shell,
        ]),
        parent_programs: vec![
            parent(VENV_PYTHON, &["python.exe", LAUNCHER]),
            parent(BASE_PYTHON, &["python.exe", LAUNCHER]),
            parent(LAUNCHER, &[LAUNCHER]),
            parent(SHIM, &["vibe"]),
            parent(PWSH, &["pwsh.exe", "-NoLogo"]),
        ],
        variables: Default::default(),
    };
    let files = FakeFiles {
        files: vec![LAUNCHER.to_owned()],
        shims: BTreeMap::new(),
    };
    let config = ResumeConfig::from_text(None);
    assert_eq!(
        config.mode,
        paneflow_config::schema::ProgramResumeMode::default()
    );
    let reported_launcher = LAUNCHER.trim_end_matches(".exe");
    for launcher in [LAUNCHER, reported_launcher] {
        let mut facts = facts.clone();
        facts.pathext = Some(".COM;.EXE;.BAT;.CMD".to_owned());
        let reported = [launcher, "--resume", VIBE_SESSION, "--auto-approve"];
        let record = record(&reported, "C:\\work", facts);
        let decision = decide(&config, &record, None, &files);
        let Decision::Trusted {
            rule,
            command,
            program_path,
            ..
        } = decision
        else {
            panic!("{launcher}: the vibe launcher chain is not trusted: {decision:?}");
        };
        assert_eq!(rule, "vibe");
        assert_eq!(command, argv(&[launcher, "--resume", VIBE_SESSION]));
        assert!(files.same_file(&program_path, LAUNCHER), "{program_path}");
    }
}

const GOOSE_SESSION: &str = "20261211_3";

fn assert_goose_trusted(verdict: &Verdict, command: &[&str]) {
    assert!(
        matches!(verdict, Verdict::Trusted { rule, .. } if rule == "goose"),
        "{verdict:?}"
    );
    assert_eq!(verdict.command(), Some(&argv(command)[..]), "{verdict:?}");
}

#[test]
fn a_goose_report_of_its_exact_session_is_trusted_and_restarts_that_argv() {
    let reported = [
        "goose",
        "session",
        "--resume",
        "--session-id",
        GOOSE_SESSION,
    ];
    assert_goose_trusted(&evaluate_unix(&reported), &reported);
    assert_goose_trusted(&evaluate_windows(&reported), &reported);
}

#[test]
fn a_goose_report_with_an_extra_flag_is_refused_as_flags_differ() {
    for verdict in [
        evaluate_unix(&[
            "goose",
            "session",
            "--resume",
            "--session-id",
            GOOSE_SESSION,
            "--with-extension",
            "npx x",
        ]),
        evaluate_windows(&[
            "goose",
            "session",
            "--resume",
            "--session-id",
            GOOSE_SESSION,
            "--with-extension",
            "npx x",
        ]),
    ] {
        assert_eq!(
            verdict,
            Verdict::Untrusted {
                rule: Some("goose".to_owned()),
                reason: UntrustedReason::FlagsDiffer,
            }
        );
    }
}

#[test]
fn a_goose_report_without_its_session_id_or_of_another_subcommand_is_not_trusted() {
    for reported in [
        &["goose", "session", "--resume"][..],
        &["goose", "run", "--session-id", GOOSE_SESSION][..],
        &["goose", "session", "--resume", "--session-id", "../x"][..],
        &["goose", "session", "--session-id", GOOSE_SESSION][..],
    ] {
        for verdict in [evaluate_unix(reported), evaluate_windows(reported)] {
            assert!(
                !matches!(verdict, Verdict::Trusted { .. }),
                "{reported:?}: {verdict:?}"
            );
        }
    }
}
