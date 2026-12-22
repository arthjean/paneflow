#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use paneflow_program_resume::rules::{
    EvaluationContext, PathStyle, Rule, UntrustedReason, Verdict, evaluate_detected,
};
use serde_json::{Value, json};

fn rule(name: &str, value: Value) -> Rule {
    Rule::from_json(name, &value, name, PathStyle::Unix).unwrap()
}

fn grok() -> Rule {
    rule(
        "grok.detect",
        json!({
            "command": ["grok"],
            "flags": {"--model": {"action": "keep", "values": 1}},
            "detect": true,
            "run": ["grok", "--continue"]
        }),
    )
}

fn ssh() -> Rule {
    rule(
        "ssh",
        json!({
            "command": ["ssh", {"match": "any"}],
            "flags": {"-A": "keep", "-p": {"action": "keep", "values": 1}, "-q": "drop"},
            "except": ["run"],
            "detect": true
        }),
    )
}

fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

fn context() -> EvaluationContext<'static> {
    EvaluationContext::new(PathStyle::Unix)
        .with_home("/home/u")
        .with_cwd("/home/u/code/project")
}

fn detected(rules: &[Rule], words: &[&str]) -> Verdict {
    evaluate_detected(rules, &argv(words), &context())
}

fn restores(rules: &[Rule], words: &[&str]) -> Option<Vec<String>> {
    detected(rules, words).command().map(<[String]>::to_vec)
}

#[test]
fn a_matching_argv_restores_exactly_run() {
    assert_eq!(
        detected(&[grok()], &["grok", "--model", "x"]),
        Verdict::Trusted {
            rule: "grok.detect".to_owned(),
            command: argv(&["grok", "--continue"]),
        }
    );
    assert_eq!(
        restores(&[grok()], &["/usr/local/bin/grok", "--model=x", "", ""]),
        Some(argv(&["grok", "--continue"]))
    );
}

#[test]
fn listed_flags_may_come_before_between_and_after_the_words() {
    let rules = [ssh()];
    assert_eq!(
        restores(&rules, &["ssh", "-A", "devbox"]),
        Some(argv(&["ssh", "-A", "devbox"]))
    );
    assert_eq!(
        restores(&rules, &["ssh", "-p", "2200", "-q", "devbox", "-A"]),
        Some(argv(&["ssh", "-p", "2200", "devbox", "-A"]))
    );
    let words = rule(
        "kubectl-logs",
        json!({"command": ["kubectl", "logs", {"match": "name"}], "flags": {"-f": "keep"}, "detect": true}),
    );
    assert_eq!(
        restores(&[words], &["/usr/bin/kubectl", "logs", "-f", "web"]),
        Some(argv(&["kubectl", "logs", "-f", "web"]))
    );
}

#[test]
fn an_unlisted_argument_is_extra_argument() {
    assert_eq!(
        detected(&[ssh()], &["ssh", "devbox", "ls"]),
        Verdict::Untrusted {
            rule: Some("ssh".to_owned()),
            reason: UntrustedReason::ExtraArgument
        }
    );
    assert_eq!(
        detected(&[grok()], &["grok", "fix the tests"]).reason(),
        Some(UntrustedReason::ExtraArgument)
    );
}

#[test]
fn an_unlisted_flag_is_flag_not_listed() {
    assert_eq!(
        detected(&[ssh()], &["ssh", "-v", "devbox"]).reason(),
        Some(UntrustedReason::FlagNotListed)
    );
    assert_eq!(
        detected(&[ssh()], &["ssh", "-p2200", "devbox"]).reason(),
        Some(UntrustedReason::FlagNotListed)
    );
    let htop = rule("htop", json!({"command": ["htop"], "detect": true}));
    assert_eq!(
        detected(std::slice::from_ref(&htop), &["htop", "-d", "10"]).reason(),
        Some(UntrustedReason::FlagNotListed)
    );
    assert_eq!(restores(&[htop], &["htop"]), Some(argv(&["htop"])));
}

#[test]
fn an_excepted_first_plain_argument_does_not_match() {
    assert_eq!(
        detected(&[ssh()], &["ssh", "-A", "run"]).reason(),
        Some(UntrustedReason::WordExcepted)
    );
}

#[test]
fn any_refuses_an_argument_that_starts_with_a_dash() {
    assert!(detected(&[ssh()], &["ssh", "-x"]).command().is_none());
    assert_eq!(
        detected(&[ssh()], &["ssh", "-A"]).reason(),
        Some(UntrustedReason::NoRule)
    );
}

#[test]
fn a_trust_rule_never_matches_a_foreground_argv() {
    let claude = rule(
        "claude",
        json!({"command": ["claude", "--resume", {"match": "uuid"}]}),
    );
    let lazygit = rule("lazygit", json!({"command": ["lazygit"]}));
    assert_eq!(
        detected(&[claude, lazygit], &["lazygit"]),
        Verdict::Untrusted {
            rule: None,
            reason: UntrustedReason::NoRule
        }
    );
}

#[test]
fn literal_alternatives_and_word_mismatch() {
    let hosts = rule(
        "ssh-hosts",
        json!({"command": ["ssh", ["devbox", "build1"]], "detect": true}),
    );
    assert!(
        detected(std::slice::from_ref(&hosts), &["ssh", "build1"])
            .command()
            .is_some()
    );
    assert_eq!(
        detected(std::slice::from_ref(&hosts), &["ssh", "prod"]).reason(),
        Some(UntrustedReason::NoRule)
    );
    assert_eq!(
        detected(&[hosts], &["ssh"]).reason(),
        Some(UntrustedReason::NoRule)
    );
}

#[test]
fn under_matches_a_path_relative_to_the_working_directory_in_a_detect_rule() {
    let nvim = rule(
        "nvim",
        json!({"command": ["nvim", {"match": "under", "dir": "~/code"}], "detect": true}),
    );
    assert_eq!(
        restores(std::slice::from_ref(&nvim), &["nvim", "main.go"]),
        Some(argv(&["nvim", "main.go"]))
    );
    assert!(
        detected(
            std::slice::from_ref(&nvim),
            &["nvim", "../../.ssh/id_ed25519"]
        )
        .command()
        .is_none()
    );
    let home = EvaluationContext::new(PathStyle::Unix)
        .with_home("/home/u")
        .with_cwd("/home/u");
    assert!(
        evaluate_detected(&[nvim], &argv(&["nvim", "main.go"]), &home)
            .command()
            .is_none()
    );
}

#[test]
fn a_windows_rooted_or_drive_relative_path_is_never_under_the_working_directory() {
    let tool = Rule::from_json(
        "tool",
        &json!({"command": ["tool", {"match": "under", "dir": "C:\\work"}], "detect": true}),
        "tool",
        PathStyle::Windows,
    )
    .unwrap();
    let context = EvaluationContext::new(PathStyle::Windows).with_cwd("C:\\work");
    assert_eq!(
        evaluate_detected(
            std::slice::from_ref(&tool),
            &argv(&["tool", "main.go"]),
            &context
        )
        .command(),
        Some(argv(&["tool", "main.go"]).as_slice())
    );
    for argument in [
        "\\Windows\\System32\\config",
        "/Windows/System32/config",
        "D:secret",
        "c:secret",
    ] {
        assert_eq!(
            evaluate_detected(
                std::slice::from_ref(&tool),
                &argv(&["tool", argument]),
                &context
            )
            .reason(),
            Some(UntrustedReason::NoRule),
            "{argument}"
        );
    }
}

#[test]
fn a_refused_flag_and_a_dir_apply_to_detection_too() {
    let watch = rule(
        "watch",
        json!({"command": ["watch"], "flags": {"--danger": "refuse", "-n": {"values": 1}}, "dir": "/srv", "detect": true}),
    );
    assert_eq!(
        detected(std::slice::from_ref(&watch), &["watch", "--danger"]).reason(),
        Some(UntrustedReason::FlagRefused)
    );
    assert_eq!(
        detected(std::slice::from_ref(&watch), &["watch", "-n"]).reason(),
        Some(UntrustedReason::FlagValue)
    );
    assert_eq!(
        detected(&[watch], &["watch", "-n", "2"]).reason(),
        Some(UntrustedReason::DirNotAllowed)
    );
}
