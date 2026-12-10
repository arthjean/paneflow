#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use paneflow_program_resume::rules::{
    EvaluationContext, Matcher, PathStyle, Rule, UntrustedReason, Verdict, evaluate_reported,
};
use proptest::prelude::*;
use serde_json::{Value, json};

const UUID: &str = "0199abcd-0000-4000-8000-000000000000";

fn rule(name: &str, value: Value) -> Rule {
    Rule::from_json(name, &value, name, PathStyle::Unix).unwrap()
}

fn claude() -> Rule {
    rule(
        "claude",
        json!({
            "command": ["claude", "--resume", {"match": "uuid"}],
            "flags": {
                "--model": {"action": "keep", "values": 1},
                "--debug": {"action": "keep", "values": "optional"},
                "--add-dir": {"action": "drop", "values": "many"},
                "--verbose": "keep",
                "--continue": {"action": "drop", "aliases": ["-c"]},
                "--print": "refuse"
            },
            "except": ["mcp", "agents"]
        }),
    )
}

fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

fn unix() -> EvaluationContext<'static> {
    EvaluationContext::new(PathStyle::Unix)
        .with_home("/home/u")
        .with_cwd("/home/u/code/app")
}

fn reported(rules: &[Rule], words: &[&str]) -> Verdict {
    evaluate_reported(rules, &argv(words), &unix())
}

fn trusted(words: &[&str]) -> Verdict {
    Verdict::Trusted {
        rule: "claude".to_owned(),
        command: argv(words),
    }
}

fn untrusted(reason: UntrustedReason) -> Verdict {
    Verdict::Untrusted {
        rule: Some("claude".to_owned()),
        reason,
    }
}

#[test]
fn a_kept_flag_is_trusted_with_the_reported_command() {
    assert_eq!(
        reported(
            &[claude()],
            &["claude", "--resume", UUID, "--model", "opus"]
        ),
        trusted(&["claude", "--resume", UUID, "--model", "opus"])
    );
}

#[test]
fn a_dropped_flag_and_a_prompt_are_left_out_of_a_trusted_command() {
    assert_eq!(
        reported(
            &[claude()],
            &[
                "claude",
                "--resume",
                UUID,
                "--add-dir",
                "a",
                "b",
                "--model",
                "opus",
                "fix the tests"
            ]
        ),
        trusted(&["claude", "--resume", UUID, "--model", "opus"])
    );
}

#[test]
fn a_refused_flag_is_flag_refused() {
    assert_eq!(
        reported(&[claude()], &["claude", "--resume", UUID, "--print"]),
        untrusted(UntrustedReason::FlagRefused)
    );
}

#[test]
fn an_unlisted_flag_is_flag_not_listed() {
    assert_eq!(
        reported(&[claude()], &["claude", "--resume", UUID, "--foo"]),
        untrusted(UntrustedReason::FlagNotListed)
    );
}

#[test]
fn a_flag_without_its_value_is_flag_value() {
    assert_eq!(
        reported(&[claude()], &["claude", "--resume", UUID, "--model"]),
        untrusted(UntrustedReason::FlagValue)
    );
    assert_eq!(
        reported(&[claude()], &["claude", "--resume", UUID, "--verbose=yes"]),
        untrusted(UntrustedReason::FlagValue)
    );
}

#[test]
fn a_value_given_with_equals_comes_from_the_same_argument() {
    assert_eq!(
        reported(
            &[claude()],
            &["claude", "--resume", UUID, "--model=opus", "prompt"]
        ),
        trusted(&["claude", "--resume", UUID, "--model=opus"])
    );
}

#[test]
fn values_one_takes_the_next_argument_even_when_it_starts_with_a_dash() {
    assert_eq!(
        reported(&[claude()], &["claude", "--resume", UUID, "--model", "-x"]),
        trusted(&["claude", "--resume", UUID, "--model", "-x"])
    );
}

#[test]
fn an_optional_value_stops_at_a_dash() {
    assert_eq!(
        reported(
            &[claude()],
            &[
                "claude",
                "--resume",
                UUID,
                "--debug",
                "--verbose",
                "--debug",
                "api"
            ]
        ),
        trusted(&[
            "claude",
            "--resume",
            UUID,
            "--debug",
            "--verbose",
            "--debug",
            "api"
        ])
    );
}

#[test]
fn an_alias_follows_the_action_of_its_flag() {
    assert_eq!(
        reported(
            &[claude()],
            &["claude", "--resume", UUID, "-c", "--verbose"]
        ),
        trusted(&["claude", "--resume", UUID, "--verbose"])
    );
}

#[test]
fn an_excepted_first_plain_argument_is_word_excepted() {
    assert_eq!(
        reported(
            &[claude()],
            &["claude", "--resume", UUID, "--verbose", "mcp", "list"]
        ),
        untrusted(UntrustedReason::WordExcepted)
    );
    assert_eq!(
        reported(&[claude()], &["claude", "--resume", UUID, "--model", "mcp"]),
        trusted(&["claude", "--resume", UUID, "--model", "mcp"])
    );
    assert_eq!(
        reported(
            &[claude()],
            &["claude", "--resume", UUID, "--", "mcp", "--foo"]
        ),
        trusted(&["claude", "--resume", UUID])
    );
    assert_eq!(
        reported(&[claude()], &["claude", "--resume", UUID, "fix", "mcp"]),
        trusted(&["claude", "--resume", UUID])
    );
}

#[test]
fn a_cwd_outside_dir_is_dir_not_allowed() {
    let rule = rule(
        "claude",
        json!({"command": ["claude", "--resume", {"match": "uuid"}], "dir": "~/code"}),
    );
    let inside = unix();
    let outside = EvaluationContext::new(PathStyle::Unix)
        .with_home("/home/u")
        .with_cwd("/home/u/other");
    let words = argv(&["claude", "--resume", UUID]);
    assert!(matches!(
        evaluate_reported(std::slice::from_ref(&rule), &words, &inside),
        Verdict::Trusted { .. }
    ));
    assert_eq!(
        evaluate_reported(std::slice::from_ref(&rule), &words, &outside),
        untrusted(UntrustedReason::DirNotAllowed)
    );
    let exact = EvaluationContext::new(PathStyle::Unix)
        .with_home("/home/u")
        .with_cwd("/home/u/code");
    assert!(matches!(
        evaluate_reported(std::slice::from_ref(&rule), &words, &exact),
        Verdict::Trusted { .. }
    ));
    let sibling = EvaluationContext::new(PathStyle::Unix)
        .with_home("/home/u")
        .with_cwd("/home/u/codex");
    assert_eq!(
        evaluate_reported(std::slice::from_ref(&rule), &words, &sibling),
        untrusted(UntrustedReason::DirNotAllowed)
    );
    let unknown = EvaluationContext::new(PathStyle::Unix).with_home("/home/u");
    assert_eq!(
        evaluate_reported(&[rule], &words, &unknown),
        untrusted(UntrustedReason::DirNotAllowed)
    );
}

#[test]
fn a_windows_dir_ignores_case_and_slash_direction() {
    let rule = Rule::from_json(
        "claude",
        &json!({"command": ["claude", "--resume", {"match": "uuid"}], "dir": "C:\\Code"}),
        "claude",
        PathStyle::Windows,
    )
    .unwrap();
    let context = EvaluationContext::new(PathStyle::Windows).with_cwd("c:/code/app");
    assert!(matches!(
        evaluate_reported(
            std::slice::from_ref(&rule),
            &argv(&["claude", "--resume", UUID]),
            &context
        ),
        Verdict::Trusted { .. }
    ));
    let elsewhere = EvaluationContext::new(PathStyle::Windows).with_cwd("D:\\code\\app");
    assert_eq!(
        evaluate_reported(&[rule], &argv(&["claude", "--resume", UUID]), &elsewhere),
        untrusted(UntrustedReason::DirNotAllowed)
    );
}

#[test]
fn a_windows_path_counts_as_its_program_name() {
    let rule = Rule::from_json(
        "codex",
        &json!({"command": ["codex", "resume", {"match": "uuid"}]}),
        "codex",
        PathStyle::Windows,
    )
    .unwrap();
    let context = EvaluationContext::new(PathStyle::Windows);
    let verdict = evaluate_reported(
        std::slice::from_ref(&rule),
        &argv(&["C:\\Tools\\Codex.EXE", "resume", UUID]),
        &context,
    );
    assert_eq!(
        verdict,
        Verdict::Trusted {
            rule: "codex".to_owned(),
            command: argv(&["C:\\Tools\\Codex.EXE", "resume", UUID]),
        }
    );
    assert_eq!(
        evaluate_reported(&[rule], &argv(&[".\\codex", "resume", UUID]), &context).reason(),
        Some(UntrustedReason::NoRule)
    );
}

#[test]
fn a_windows_path_counts_as_its_program_name_only_from_a_drive_letter() {
    let rule = Rule::from_json(
        "codex",
        &json!({"command": ["codex", "resume", {"match": "uuid"}]}),
        "codex",
        PathStyle::Windows,
    )
    .unwrap();
    let context = EvaluationContext::new(PathStyle::Windows);
    for program in ["\\\\server\\share\\codex.exe", "//server/share/codex.exe"] {
        assert_eq!(
            evaluate_reported(
                std::slice::from_ref(&rule),
                &argv(&[program, "resume", UUID]),
                &context,
            )
            .reason(),
            Some(UntrustedReason::NoRule),
            "{program}"
        );
    }
}

#[test]
fn a_program_name_that_is_not_ascii_is_judged_without_panicking() {
    let rule = Rule::from_json(
        "codex",
        &json!({"command": ["codex", "resume", {"match": "uuid"}]}),
        "codex",
        PathStyle::Windows,
    )
    .unwrap();
    for (pathext, program) in [
        (None, "\u{e9}a\u{e9}"),
        (None, "C:\\x\\\u{e9}a\u{e9}"),
        (Some(".\u{e9}"), "a\u{e9}\u{e9}"),
    ] {
        let context = EvaluationContext::new(PathStyle::Windows);
        let context = match pathext {
            Some(pathext) => context.with_pathext(pathext),
            None => context,
        };
        assert_eq!(
            evaluate_reported(
                std::slice::from_ref(&rule),
                &argv(&[program, "resume", UUID]),
                &context,
            )
            .reason(),
            Some(UntrustedReason::NoRule),
            "{program}"
        );
    }
}

#[test]
fn a_rule_naming_the_path_is_tried_before_a_rule_naming_the_program() {
    let by_name = rule(
        "codex",
        json!({"command": ["codex", "resume", {"match": "uuid"}]}),
    );
    let by_path = rule(
        "own-codex",
        json!({"command": ["/opt/codex", "resume", {"match": "uuid"}], "flags": {"--x": "keep"}}),
    );
    let verdict = reported(&[by_name, by_path], &["/opt/codex", "resume", UUID, "--x"]);
    assert_eq!(
        verdict,
        Verdict::Trusted {
            rule: "own-codex".to_owned(),
            command: argv(&["/opt/codex", "resume", UUID, "--x"]),
        }
    );
}

#[test]
fn no_rule_naming_the_program_is_no_rule() {
    assert_eq!(
        reported(&[claude()], &["nvim", "-S", "s.vim"]),
        Verdict::Untrusted {
            rule: None,
            reason: UntrustedReason::NoRule
        }
    );
    assert_eq!(
        reported(&[claude()], &["claude", "--resume", "not-a-uuid"]).reason(),
        Some(UntrustedReason::NoRule)
    );
    assert_eq!(
        reported(&[claude()], &["./claude", "--resume", UUID]).reason(),
        Some(UntrustedReason::NoRule)
    );
}

#[test]
fn a_rule_without_flags_and_an_extra_flag_is_flags_differ() {
    let codex = rule(
        "codex",
        json!({"command": ["codex", "resume", {"match": "uuid"}]}),
    );
    assert_eq!(
        reported(
            std::slice::from_ref(&codex),
            &["codex", "resume", UUID, "--yolo"]
        ),
        Verdict::Untrusted {
            rule: Some("codex".to_owned()),
            reason: UntrustedReason::FlagsDiffer
        }
    );
    assert!(matches!(
        reported(&[codex], &["codex", "resume", UUID]),
        Verdict::Trusted { .. }
    ));
}

#[test]
fn a_detect_rule_never_trusts_a_report() {
    let ssh = rule(
        "ssh",
        json!({"command": ["ssh", {"match": "any"}], "detect": true}),
    );
    assert_eq!(
        reported(&[ssh], &["ssh", "devbox"]).reason(),
        Some(UntrustedReason::NoRule)
    );
}

fn matches(matcher: Matcher, argument: &str) -> bool {
    matcher.matches(argument, PathStyle::Unix, Some("/home/u"))
}

#[test]
fn uuid_matches_the_8_4_4_4_12_form_in_either_case() {
    let uuid = || Matcher::Uuid {
        prefix: String::new(),
    };
    assert!(matches(uuid(), "0199ABCD-0000-4000-8000-000000000000"));
    assert!(matches(uuid(), UUID));
    assert!(!matches(uuid(), "0199ABCD-0000-4000-8000-00000000000"));
    assert!(!matches(uuid(), "0199ABCD00000-4000-8000-000000000000"));
    assert!(!matches(uuid(), "0199ABCG-0000-4000-8000-000000000000"));
}

#[test]
fn id_matches_letters_digits_and_underscores() {
    let id = || Matcher::Id {
        prefix: String::new(),
    };
    assert!(matches(id(), "a_1"));
    assert!(!matches(id(), "a-1"));
    assert!(!matches(id(), ""));
    assert!(matches(id(), &"a".repeat(128)));
    assert!(!matches(id(), &"a".repeat(129)));
}

#[test]
fn name_rejects_a_dash_a_root_and_a_parent_component() {
    let name = || Matcher::Name {
        prefix: String::new(),
    };
    assert!(matches(name(), "deploy/web"));
    assert!(matches(name(), "1234.tty.host"));
    assert!(matches(name(), "my-proj"));
    assert!(!matches(name(), "-x"));
    assert!(!matches(name(), "a/../b"));
    assert!(!matches(name(), "/abs"));
    assert!(!matches(name(), "a b"));
}

#[test]
fn a_prefix_must_match_exactly_case_included() {
    let id = Matcher::Id {
        prefix: "ses_".to_owned(),
    };
    assert!(matches(id.clone(), "ses_abc"));
    assert!(!matches(id.clone(), "SES_abc"));
    assert!(!matches(id, "ses_"));
}

#[test]
fn under_matches_a_path_strictly_inside_its_dir_as_text() {
    let under = || Matcher::Under {
        dir: "/home/u/s".to_owned(),
    };
    assert!(matches(under(), "/home/u/s/x"));
    assert!(!matches(under(), "/home/u/s"));
    assert!(!matches(under(), "/home/u/s/../t"));
    assert!(!matches(under(), "/home/u/sx"));
    assert!(!matches(under(), "s/x"));
    let home = Matcher::Under {
        dir: "~/s".to_owned(),
    };
    assert!(matches(home.clone(), "/home/u/s/x"));
    assert!(!home.matches("/home/u/s/x", PathStyle::Unix, None));
}

fn token() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec![
        "--model",
        "opus",
        "--model=fast",
        "--debug",
        "--debug=api",
        "--add-dir",
        "a",
        "b",
        "--verbose",
        "--continue",
        "-c",
        "prompt",
        "mcp",
        "agents",
        "--",
        "-",
        "",
        "--print",
        "--foo",
    ])
}

proptest! {
    #[test]
    fn a_trusted_command_is_trusted_again_with_the_same_command(
        tail in prop::collection::vec(token(), 0..10)
    ) {
        let rules = [claude()];
        let mut words = vec!["claude", "--resume", UUID];
        words.extend(tail);
        if let Verdict::Trusted { command, .. } = reported(&rules, &words) {
            let again = evaluate_reported(&rules, &command, &unix());
            prop_assert_eq!(again.command(), Some(command.as_slice()));
        }
    }
}
