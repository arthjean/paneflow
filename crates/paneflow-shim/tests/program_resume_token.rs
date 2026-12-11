#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg(unix)]

use std::path::Path;
use std::process::Command;

const SHIM: &str = env!("CARGO_BIN_EXE_paneflow-shim");
const TOKEN: &str = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG";

struct Fixture {
    shim_dir: tempfile::TempDir,
    real_dir: tempfile::TempDir,
}

impl Fixture {
    fn new(tools: &[&str]) -> Self {
        let fixture = Self {
            shim_dir: tempfile::TempDir::new().unwrap(),
            real_dir: tempfile::TempDir::new().unwrap(),
        };
        for tool in tools {
            std::fs::copy(SHIM, fixture.shim_dir.path().join(tool)).unwrap();
        }
        fixture
    }

    fn real(self, tool: &str, script: &str) -> Self {
        write_script(self.real_dir.path(), tool, script);
        self
    }

    fn run(&self, tool: &str) -> String {
        self.run_with(tool, &[])
    }

    fn run_with(&self, tool: &str, args: &[&str]) -> String {
        self.launch(tool, args, None)
    }

    fn run_in_pane_with(&self, tool: &str, args: &[&str]) -> String {
        self.launch(tool, args, Some("pane-session-1"))
    }

    fn launch(&self, tool: &str, args: &[&str], pane_session: Option<&str>) -> String {
        let path = std::env::join_paths([self.shim_dir.path(), self.real_dir.path()]).unwrap();
        let mut command = Command::new(self.shim_dir.path().join(tool));
        command
            .args(args)
            .env("PANEFLOW_AGENT_ARGV", "inherited")
            .current_dir(self.real_dir.path())
            .env("PATH", path)
            .env("OSC7577_TOKEN", TOKEN)
            .env_remove("PANEFLOW_SHIM_TARGET")
            .env_remove("PANEFLOW_SHIM_CHAIN")
            .env_remove("PANEFLOW_SHIM_CHAIN_TARGETS")
            .env_remove("PANEFLOW_SESSION_ID");
        if let Some(session) = pane_session {
            command.env("PANEFLOW_SESSION_ID", session);
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }
}

fn write_script(dir: &Path, name: &str, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn token_dump(tool: &str) -> String {
    format!("#!/bin/sh\nprintf '{tool}<%s>\\n' \"${{OSC7577_TOKEN-unset}}\"\n")
}

#[test]
fn pi_reports_natively_and_keeps_the_token() {
    let fixture = Fixture::new(&["pi"]).real("pi", &token_dump("pi"));
    assert_eq!(fixture.run("pi").trim(), format!("pi<{TOKEN}>"));
}

#[test]
fn claude_and_codex_report_through_their_hook_and_keep_the_token() {
    for tool in ["claude", "codex"] {
        let fixture = Fixture::new(&[tool]).real(tool, &token_dump(tool));
        assert_eq!(fixture.run(tool).trim(), format!("{tool}<{TOKEN}>"));
    }
}

#[test]
fn a_tool_that_reports_nothing_loses_the_token() {
    let fixture = Fixture::new(&["gemini"]).real("gemini", &token_dump("gemini"));
    assert_eq!(fixture.run("gemini").trim(), "gemini<unset>");
}

#[test]
fn a_nested_shim_never_adds_back_the_token_an_outer_shim_stripped() {
    let fixture = Fixture::new(&["gemini", "pi"])
        .real(
            "gemini",
            "#!/bin/sh\nprintf 'gemini<%s>\\n' \"${OSC7577_TOKEN-unset}\"\nexec pi\n",
        )
        .real("pi", &token_dump("pi"));
    let lines: Vec<String> = fixture.run("gemini").lines().map(str::to_owned).collect();
    assert_eq!(lines, ["gemini<unset>", "pi<unset>"]);
}

#[test]
fn a_hook_reported_agent_receives_the_argv_the_user_typed() {
    let fixture = Fixture::new(&["claude"]).real(
        "claude",
        "#!/bin/sh\nprintf '%s\\n' \"${PANEFLOW_AGENT_ARGV-unset}\"\n",
    );
    let encoded = fixture.run_with("claude", &["--model", "opus", "fix it"]);
    assert_eq!(
        paneflow_agent_config::agent_argv::decode_agent_argv(encoded.trim()).unwrap(),
        ["claude", "--model", "opus", "fix it"]
    );
    let fixture = Fixture::new(&["gemini"]).real(
        "gemini",
        "#!/bin/sh\nprintf '%s\\n' \"${PANEFLOW_AGENT_ARGV-unset}\"\n",
    );
    assert_eq!(fixture.run_with("gemini", &["x"]).trim(), "unset");
}

#[test]
fn a_codex_in_a_pane_runs_without_the_daemon_and_reports_only_what_the_user_typed() {
    let fixture = Fixture::new(&["codex"]).real(
        "codex",
        "#!/bin/sh\nprintf '%s\\n' \"$*\" \"${PANEFLOW_AGENT_ARGV-unset}\"\n",
    );
    let output = fixture.run_in_pane_with("codex", &["-m", "gpt-5.5", "fix it"]);
    let mut lines = output.lines();
    assert_eq!(lines.next(), Some("--no-daemon -m gpt-5.5 fix it"));
    assert_eq!(
        paneflow_agent_config::agent_argv::decode_agent_argv(lines.next().unwrap()).unwrap(),
        ["codex", "-m", "gpt-5.5", "fix it"]
    );
}

#[test]
fn a_hook_reported_agent_keeps_the_token_for_its_hooks() {
    let fixture = Fixture::new(&["agy"]).real("agy", &token_dump("agy"));
    assert_eq!(fixture.run("agy").trim(), format!("agy<{TOKEN}>"));
}

#[test]
fn vibe_reports_natively_and_keeps_the_token() {
    let fixture = Fixture::new(&["vibe"]).real("vibe", &token_dump("vibe"));
    assert_eq!(fixture.run("vibe").trim(), format!("vibe<{TOKEN}>"));
}
