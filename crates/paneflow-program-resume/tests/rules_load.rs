#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;

use paneflow_program_resume::rules::{
    BuiltinRule, CombineOptions, FlagAction, FlagRule, FlagValues, Matcher, NotInForceCause,
    PathStyle, Rule, Word, combine,
};
use serde_json::{Value, json};

const USER_PATH: &str = "terminal.program_resume.rules";

fn options() -> CombineOptions {
    CombineOptions {
        defaults: true,
        agent_builtins: true,
        style: PathStyle::Unix,
    }
}

fn td02_rule() -> Value {
    json!({
        "command": ["claude", "--resume", {"match": "uuid"}],
        "flags": {"--model": {"action": "keep", "values": 1}, "--continue": "drop", "--print": "refuse"},
        "except": ["mcp", "agents"],
        "dir": ["~/code"],
        "detect": true,
        "run": ["grok", "--continue"]
    })
}

fn load(value: &Value) -> Result<Rule, String> {
    Rule::from_json("test", value, "rules.test", PathStyle::Unix).map_err(|error| error.to_string())
}

fn builtins() -> Vec<BuiltinRule> {
    vec![
        BuiltinRule {
            name: "claude-code".to_owned(),
            agent: true,
            spec: json!({
                "command": ["claude", "--resume", {"match": "uuid"}],
                "flags": {"--model": {"action": "keep", "values": 1}, "--continue": {"action": "drop", "aliases": ["-c"]}},
                "except": ["mcp"]
            }),
        },
        BuiltinRule {
            name: "codex".to_owned(),
            agent: true,
            spec: json!({"command": ["codex", "resume", {"match": "uuid"}]}),
        },
        BuiltinRule {
            name: "lazygit".to_owned(),
            agent: false,
            spec: json!({"command": ["lazygit"]}),
        },
    ]
}

fn names(rules: &[Rule]) -> Vec<&str> {
    rules.iter().map(|rule| rule.name.as_str()).collect()
}

#[test]
fn every_field_of_the_td02_rule_round_trips_into_the_model() {
    let rule = load(&td02_rule()).unwrap();
    let mut flags = BTreeMap::new();
    flags.insert(
        "--model".to_owned(),
        FlagRule {
            action: FlagAction::Keep,
            values: FlagValues::One,
            aliases: Vec::new(),
        },
    );
    flags.insert(
        "--continue".to_owned(),
        FlagRule {
            action: FlagAction::Drop,
            values: FlagValues::None,
            aliases: Vec::new(),
        },
    );
    flags.insert(
        "--print".to_owned(),
        FlagRule {
            action: FlagAction::Refuse,
            values: FlagValues::None,
            aliases: Vec::new(),
        },
    );
    assert_eq!(
        rule,
        Rule {
            name: "test".to_owned(),
            command: vec![
                Word::Literal(vec!["claude".to_owned()]),
                Word::Literal(vec!["--resume".to_owned()]),
                Word::Match(Matcher::Uuid {
                    prefix: String::new()
                }),
            ],
            flags: Some(flags),
            except: vec!["mcp".to_owned(), "agents".to_owned()],
            dir: vec!["~/code".to_owned()],
            detect: true,
            run: Some(vec!["grok".to_owned(), "--continue".to_owned()]),
            variables: BTreeMap::new(),
        }
    );
    assert_eq!(load(&rule.to_json()).unwrap(), rule);
}

#[test]
fn a_rule_names_the_variables_a_restart_keeps_and_a_change_to_a_built_in_merges_them() {
    let rule = load(&json!({
        "command": ["x"],
        "env": {"KEPT": "keep", "GONE": "drop", "ALSO_GONE": false}
    }))
    .unwrap();
    assert_eq!(rule.kept_variables().collect::<Vec<_>>(), ["KEPT"]);
    assert_eq!(load(&rule.to_json()).unwrap(), rule);
    let none = load(&json!({"command": ["x"], "env": false})).unwrap();
    assert_eq!(none.kept_variables().count(), 0);

    let builtin = [BuiltinRule {
        name: "claude".to_owned(),
        agent: true,
        spec: json!({"command": ["claude"], "env": {"CLAUDE_CONFIG_DIR": "keep"}}),
    }];
    for (change, expected) in [
        (
            json!({"env": {"MORE": "keep"}}),
            vec!["CLAUDE_CONFIG_DIR", "MORE"],
        ),
        (json!({"env": {"CLAUDE_CONFIG_DIR": "drop"}}), vec![]),
        (json!({"env": false}), vec![]),
    ] {
        let set = combine(
            &builtin,
            Some(&json!({"claude": change})),
            "rules",
            CombineOptions {
                defaults: true,
                agent_builtins: true,
                style: PathStyle::Unix,
            },
        );
        assert_eq!(set.warnings, []);
        assert_eq!(set.rules[0].kept_variables().collect::<Vec<_>>(), expected);
    }
}

#[test]
fn every_matcher_flag_form_and_alternative_round_trips() {
    let value = json!({
        "command": [["agent", "cursor-agent"], ["--resume", "-r"], {"match": "id", "prefix": "ses_"}, {"match": "name"}, {"match": "under", "dir": "/srv"}, {"match": "any"}],
        "flags": {
            "--debug": {"action": "keep", "values": "optional"},
            "--add-dir": {"action": "drop", "values": "many"},
            "--yolo": false,
            "--continue": {"action": "drop", "values": "none", "aliases": ["-c"]}
        },
        "detect": true
    });
    let rule = load(&value).unwrap();
    assert_eq!(rule.flag("-c").unwrap().action, FlagAction::Drop);
    assert_eq!(rule.flag("--yolo").unwrap().action, FlagAction::Refuse);
    assert_eq!(load(&rule.to_json()).unwrap(), rule);
}

#[test]
fn any_or_run_without_detect_is_rejected_naming_its_json_path() {
    let any = load(&json!({"command": ["ssh", {"match": "any"}]})).unwrap_err();
    assert!(any.starts_with("rules.test.command[1].match:"), "{any}");
    let run = load(&json!({"command": ["npm run dev"], "run": ["npm", "run", "dev"]})).unwrap_err();
    assert!(run.starts_with("rules.test.run:"), "{run}");
    let run_false = load(&json!({"command": ["x"], "detect": false, "run": ["x"]})).unwrap_err();
    assert!(run_false.starts_with("rules.test.run:"), "{run_false}");
}

#[test]
fn except_without_flags_is_rejected() {
    let error = load(&json!({"command": ["crush"], "except": ["run"]})).unwrap_err();
    assert!(error.starts_with("rules.test.except:"), "{error}");
    assert!(load(&json!({"command": ["crush"], "flags": {}, "except": ["run"]})).is_ok());
}

#[test]
fn mistakes_are_named_at_their_json_path() {
    let cases = [
        (
            json!({"cmd": ["x"]}),
            "rules.test.cmd: unknown member \"cmd\"",
        ),
        (
            json!({"command": ["x"], "dirs": "/a"}),
            "rules.test.dirs: unknown member \"dirs\" (did you mean \"dir\"?)",
        ),
        (
            json!({"command": ["x"], "flags": {"--x": "keepp"}}),
            "rules.test.flags.--x: unknown action \"keepp\" (did you mean \"keep\"?)",
        ),
        (
            json!({"command": ["x"], "flags": {"--m": {"value": 1}}}),
            "rules.test.flags.--m.value: unknown member \"value\" (did you mean \"values\"?)",
        ),
        (
            json!({"command": ["x"], "flags": {"--m": {"values": "1"}}}),
            "rules.test.flags.--m.values: unknown values \"1\"",
        ),
        (
            json!({"command": ["x"], "flags": {"--m": {"values": 0}}}),
            "rules.test.flags.--m.values: unknown values 0",
        ),
        (
            json!({"command": ["~/bin/x"]}),
            "rules.test.command[0]: \"~/bin/x\" starts with ~",
        ),
        (
            json!({"command": ["./x"]}),
            "rules.test.command[0]: \"./x\" is neither",
        ),
        (
            json!({"command": [{"match": "uuid"}]}),
            "rules.test.command[0]: the first element",
        ),
        (
            json!({"command": ["x", {"match": "under"}]}),
            "rules.test.command[1].dir: under needs a dir",
        ),
        (
            json!({"command": ["x", {"match": "any", "prefix": "a"}], "detect": true}),
            "rules.test.command[1].prefix:",
        ),
        (
            json!({"command": ["x"], "dir": "code"}),
            "rules.test.dir: the directory \"code\" must start with / or ~",
        ),
        (
            json!({"command": ["x"], "flags": {}, "except": ["-x"]}),
            "rules.test.except:",
        ),
        (
            json!({"command": []}),
            "rules.test.command: command is a non-empty list",
        ),
        (
            json!({"flags": {}}),
            "rules.test.command: command is missing",
        ),
        (
            json!({"command": ["x"], "env": {"A": "refuse"}}),
            "rules.test.env.A: a variable is either kept or not",
        ),
        (
            json!({"command": ["x"], "env": {"1A": "keep"}}),
            "rules.test.env.1A: a variable's name holds",
        ),
        (
            json!({"command": ["x"], "env": {"paneflow_home": "keep"}}),
            "rules.test.env.paneflow_home: Paneflow sets this variable",
        ),
        (
            json!({"command": ["x"], "env": {"OSC7577_TOKEN": "keep"}}),
            "rules.test.env.OSC7577_TOKEN: Paneflow sets this variable",
        ),
        (
            json!({"command": ["x"], "env": ["A"]}),
            "rules.test.env: env is an object",
        ),
        (
            json!({"command": ["x"], "flags": {"--a": {"aliases": ["-b"]}, "-b": "keep"}}),
            "rules.test.flags.-b: \"-b\" is already a spelling",
        ),
    ];
    for (value, expected) in cases {
        let error = load(&value).unwrap_err();
        assert!(error.starts_with(expected), "{value} gave {error}");
    }
}

#[test]
fn windows_directories_need_a_drive_a_share_or_home() {
    let load_windows = |dir: &str| {
        Rule::from_json(
            "t",
            &json!({"command": ["x"], "dir": dir}),
            "t",
            PathStyle::Windows,
        )
    };
    assert!(load_windows("C:\\Code").is_ok());
    assert!(load_windows("c:/code").is_ok());
    assert!(load_windows("\\\\server\\share").is_ok());
    assert!(load_windows("~\\code").is_ok());
    assert!(load_windows("\\code").is_err());
    assert!(load_windows("C:code").is_err());
    assert!(load_windows("/C:/code").is_err());
}

#[test]
fn a_user_rule_named_like_a_built_in_with_only_flags_keeps_the_command_and_gains_the_flags() {
    let user = json!({"claude-code": {"flags": {"--verbose": "keep", "--model": "drop"}}});
    let set = combine(&builtins(), Some(&user), USER_PATH, options());
    assert!(set.warnings.is_empty(), "{:?}", set.warnings);
    assert_eq!(set.changed, vec!["claude-code"]);
    let rule = set.rule("claude-code").unwrap();
    assert_eq!(rule.command, load(&builtins()[0].spec).unwrap().command);
    assert_eq!(rule.except, vec!["mcp"]);
    assert_eq!(rule.flag("--verbose").unwrap().action, FlagAction::Keep);
    let model = rule.flag("--model").unwrap();
    assert_eq!(
        (model.action, model.values),
        (FlagAction::Drop, FlagValues::One)
    );
    assert_eq!(rule.flag("-c").unwrap().action, FlagAction::Drop);
}

#[test]
fn a_user_dir_changes_a_built_in_key_by_key() {
    let user = json!({"claude-code": {"dir": "~/code"}});
    let set = combine(&builtins(), Some(&user), USER_PATH, options());
    let rule = set.rule("claude-code").unwrap();
    assert_eq!(rule.dir, vec!["~/code"]);
    assert!(rule.flag("--model").is_some());
}

#[test]
fn a_user_rule_set_to_false_removes_the_built_in() {
    let user = json!({"codex": false});
    let set = combine(&builtins(), Some(&user), USER_PATH, options());
    assert_eq!(names(&set.rules), vec!["claude-code", "lazygit"]);
    assert_eq!(set.not_in_force[0].name, "codex");
    assert_eq!(set.not_in_force[0].cause, NotInForceCause::Removed);
    assert!(set.warnings.is_empty());
}

#[test]
fn defaults_false_leaves_only_user_rules() {
    let user = json!({"nvim": {"command": ["nvim", "-S", {"match": "under", "dir": "~/.local/state/nvim/sessions"}]}});
    let set = combine(
        &builtins(),
        Some(&user),
        USER_PATH,
        CombineOptions {
            defaults: false,
            ..options()
        },
    );
    assert_eq!(names(&set.rules), vec!["nvim"]);
    assert!(
        set.not_in_force
            .iter()
            .all(|entry| entry.cause == NotInForceCause::DefaultsOff)
    );
    assert_eq!(set.not_in_force.len(), 3);
}

#[test]
fn defaults_false_warns_about_a_change_to_a_built_in() {
    let user = json!({"codex": {"dir": "/srv"}});
    let set = combine(
        &builtins(),
        Some(&user),
        USER_PATH,
        CombineOptions {
            defaults: false,
            ..options()
        },
    );
    assert!(set.rules.is_empty());
    assert_eq!(set.warnings.len(), 1);
    assert_eq!(set.warnings[0].path, "terminal.program_resume.rules.codex");
}

#[test]
fn restore_conversations_off_drops_the_agent_built_ins_and_keeps_the_others() {
    let set = combine(
        &builtins(),
        None,
        USER_PATH,
        CombineOptions {
            agent_builtins: false,
            ..options()
        },
    );
    assert_eq!(names(&set.rules), vec!["lazygit"]);
    assert!(
        set.not_in_force
            .iter()
            .all(|entry| entry.cause == NotInForceCause::AgentRestoreOff)
    );
}

#[test]
fn one_invalid_user_rule_among_three_is_ignored_with_one_warning_naming_it() {
    let user = json!({
        "htop": {"command": ["htop"], "detect": true},
        "broken": {"command": ["x"], "flags": {"--x": "keepp"}},
        "nvim": {"command": ["nvim", "-S", {"match": "under", "dir": "/sessions"}]}
    });
    let set = combine(&[], Some(&user), USER_PATH, options());
    assert_eq!(names(&set.rules), vec!["htop", "nvim"]);
    assert_eq!(set.warnings.len(), 1);
    assert_eq!(
        set.warnings[0].path,
        "terminal.program_resume.rules.broken.flags.--x"
    );
    assert!(set.warnings[0].message.contains("ignored"));
}

#[test]
fn a_mistake_in_a_change_to_a_built_in_leaves_the_whole_built_in_out() {
    let user = json!({"claude-code": {"flags": {"--model": "keeep"}}});
    let set = combine(&builtins(), Some(&user), USER_PATH, options());
    assert_eq!(names(&set.rules), vec!["codex", "lazygit"]);
    assert_eq!(set.warnings.len(), 1);
    assert_eq!(
        set.warnings[0].path,
        "terminal.program_resume.rules.claude-code.flags.--model.action"
    );
    assert_eq!(set.not_in_force[0].cause, NotInForceCause::Mistake);
}

#[test]
fn rules_that_are_not_an_object_warn_and_keep_the_built_ins() {
    let set = combine(&builtins(), Some(&json!([1])), USER_PATH, options());
    assert_eq!(set.rules.len(), 3);
    assert_eq!(set.warnings[0].path, USER_PATH);
}
