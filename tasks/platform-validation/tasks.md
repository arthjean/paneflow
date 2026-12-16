# Tasks: Prove on every platform the features already on main

Brief: [brief.md](brief.md) · Branch: chore/platform-validation · Status: todo → running → to review → accepted → delivered, or blocked

Wave 1 holds every remaining check of the eleven frozen PRDs the brief lists, grouped by the machine that runs it: Windows 11 (T1 to T7), the Scaleway Mac (T8), Fedora (T9, T10), CI (T11, T12), and goose upstream (T13). A defect a check finds is fixed in its task, with a test that fails first (R7.1).

## T1 · Replay Grok's host-loss resume on Windows through the shim
Status: todo
On Linux, Grok's resume failed when Grok was started through the Paneflow shim: the host recorded the shim in place of Grok. The fix in `SessionHost::detect_foreground_program` is OS-neutral but was never replayed on Windows (grok PRD, Changelog 1.8).
Done when: on Windows 11, in a debug instance on its own tagged home, a Grok pane started through the shim and holding one exchange comes back after the dev host is stopped by its PID with one record, runs `grok --continue` and shows the earlier exchange; the host's detect tests pass on Windows.
Depends on: none
Review: read

## T2 · Prove the host's OSC 7577 checks on Windows
Status: todo
On Windows the host decides who may report a resume command through job objects and process lineage, and protects its records with ACLs. These checks were built on Windows but only certified on Linux (program-resume EP-007, US-027 and US-028).
Done when: the two ConPTY report tests pass on Windows; a report from a process in the pane's job is accepted with its creation time, one from a process outside every pane job whose parents reach the pane's leader (Claude Code's Bun below a Store pwsh) is accepted, one from another job or with no such lineage is rejected; a report without `cwd` records the spawn directory with source `spawn`; an owner's exit removes its record 2 s later; `icacls` on the manifest and a handoff file shows only the user, SYSTEM and Administrators, or the missing ACL is added and recorded.
Depends on: none
Review: read

## T3 · Prove the PowerShell handoff and the resume launcher on Windows
Status: todo
A resumed program must run in pwsh and Windows PowerShell with its exact arguments, and the launcher must pass Ctrl+C and the exit code through (program-resume US-029).
Done when: in pwsh 7 and Windows PowerShell 5.1, a resumed record's argument dump holds the same 9 elements as on Linux; Ctrl+C reaches the program while the launcher stays alive until it exits; a program exiting with code 3 makes the launcher exit 3 and `$LASTEXITCODE` read 3.
Depends on: none
Review: read

## T4 · Install and upgrade on Windows without the MCP bridge
Status: todo
The MCP bridge is gone; a Windows install must not ship it, and an upgrade must clean what it left in the user's agent configs, as on Linux (mcp-removal US-024 and US-025).
Done when: the renamed crate's test binary starts without os error 740; the MSI built from `main` installs and starts with no `paneflow-mcp.exe` under `%USERPROFILE%\.paneflow\bin`, and `paneflow mcp install` prints the tombstone message and exits 1; upgrading a 0.20.0 install that ran `paneflow mcp install` for Claude Code and Codex leaves no Paneflow MCP entry in `.claude.json` and `.codex\config.toml` and changes nothing else in them; a `paneflow-mcp.exe` held open by an agent lets startup complete with a warning, and is deleted at the next start once released; `paneflow integrations install codex` writes `.agents\skills\paneflow-conductor\SKILL.md`.
Depends on: none
Review: read

## T5 · Build, lint and test the GPUI upgrade on Windows, and check the clipboard
Status: todo
GPUI `c016f436` and Rust 1.100 are on `main`, but `cfg(windows)` code is linted only by a Windows build, and the new GPUI converts line endings on the Windows clipboard (gpui-upgrade US-014 and US-015).
Done when: the workspace lint gate and the full test suite pass on the Windows machine, each failure also failing on the commit before the upgrade and listed as older; three lines copied from Notepad reach PowerShell 7 as three lines with no empty one, `cmd.exe` asks for confirmation and a bracketed-paste shell does not; pasting into the editor and saving keeps its line endings with no stray `\r`, and a settings field holds the text clean; a terminal selection, an editor selection and an OSC 52 copy paste into Notepad one line per line; a lone `\r` and an embedded NUL round-trip as `normalize_paste_text` predicts, each difference from the old pin listed.
Depends on: none
Review: read

## T6 · Check startup, fonts, the system report and virtual desktops on Windows
Status: todo
The upgrade ends the synchronous font refresh and changes how GPUI reports the GPU and when a window counts as presentable (gpui-upgrade US-016 and US-017).
Done when: `benchmarks/startup.ps1` run interleaved on release builds of `main` and the old pin records both first-frame totals; a font installed while Paneflow is closed draws the terminal and appears in the settings picker, a missing font falls back, with whether its first frame comes later recorded; the System Info report of both pins shows both GPU lines, the new one in DXGI form; a window streaming output shows the latest output on return from another virtual desktop and after a restore from minimized, or the stale case is fixed or recorded with the visibility event GPUI sent.
Depends on: T5
Review: read

## T7 · Compare the window on Windows against the old pin
Status: todo
GPUI changed the HLSL border code, which only a screenshot on Windows can judge (gpui-upgrade US-018).
Done when: rounded cards, outlined buttons and the focus hairline are captured on both pins at the same window size on Mica, Acrylic and an opaque window, and the terminal, the sidebar and the editor at 100 % and 150 % scale; each pair's notes give the count of differing pixels and describe every difference; each defect is fixed or recorded as blocking.
Depends on: T5
Review: read

## T8 · Prove Antigravity's hooks and resume on the Scaleway Mac
Status: todo
Antigravity's resume rests on hooks run through the Paneflow shim, observed on Linux and Windows only (antigravity EP-005).
Done when: on the Scaleway Apple silicon Mac with a signed-in agy, the notes record whether a first prompt in an untrusted folder ran the hook commands or asked for approval (quoted verbatim), whether the hook's signed report written to `/dev/tty` shows in `paneflow session inspect`, and whether the direct child of the `PANEFLOW_AI_PID` process is the real `agy`; a real agy pane shows `agy --conversation <id>` with the id agy prints at exit, and reopens that conversation after the dev host is killed by its PID; a result that differs from Linux updates the install step or blocks the stories it invalidates.
Depends on: none
Review: read

## T9 · Run every Rex protocol path live on Fedora
Status: todo
The OSC 7501 and OSC 7577 alignment with Rex was built and proven on Windows; Linux needs the same paths with real programs (rex-protocol-alignment US-030 and US-031).
Done when: in a tagged debug instance on Fedora, Claude Code, Codex, Pi, OpenCode, Antigravity and Grok each resume their session after the host is killed; `nvim` with no rule comes back as a shell with `no_rule` in `paneflow resume records`, and with a user rule for `nvim -S` resumes its session file; the notes record whether Claude Code's turn-end `msg` was empty, and the notification uses it when it is not; fx's row appears before any key; a `done` agent row stays done until a key is typed; an agent started from each available shell is not `wrapped`; a pane's record holds its `/proc` executable, `PATH`, directory and uid; run as root a pane gets no token, and with `accept_elevated: true` it does.
Depends on: none
Review: read

## T10 · Describe the resume model in CHANGELOG.md
Status: todo
The resume rules replaced native resume commands, failure markers and banners, but the unreleased changelog does not say so (rex-protocol-alignment US-029; the descriptor guide it also named no longer exists).
Done when: the unreleased section of `CHANGELOG.md` describes resume rules (`[[resume.trust]]` and `[resume.detect]`), the removed banners and `paneflow resume`; `AGENTS.md` describes none of `native_argv`, `failure_markers`, `title_prefix` or the resume banners.
Depends on: none
Review: read

## T11 · Sign the Windows release without the bridge in a dry run
Status: todo
The release workflow's Windows staging and Authenticode steps must not look for the removed bridge (mcp-removal US-024).
Done when: a release dry run signs and verifies the two helpers and `paneflow.exe` and reports no missing file.
Depends on: T4
Review: read

## T12 · Bring `run_tests` on main to green with every platform test passing
Status: todo
The CI run that proves the macOS and Windows tests of seven features at once. It waits for the Rex client/server work to land (brief, Unknowns).
Done when: `tests_pass` and every job it depends on pass on one commit of `main`; the macOS smoke build log shows a `PASS` line for fx's `worker_fx_status.rs` tests and its tests in `program_resume_launch.rs`, goose's Unix tests (its US-003 and US-009), Grok's added tests (US-003, US-004, US-006, US-007), OpenCode's Unix tests (US-002, US-012), Vibe's exec handoff and host tests (US-004, US-008) and `a_parent_started_as_an_interpreter_with_a_script_is_recorded_with_both`, and the owner-fact readers with the `KERN_PROCARGS2` read; the Windows libghostty check log shows Grok's mixed-case workspace path test, OpenCode's Windows tests (US-002, US-012) and Vibe's (US-002, US-007, US-008, US-011), and the render smoke job passes; each red job's fix lands as its own commit with a test that failed first; a flake is reported by name and not counted as a pass; `.config/nextest.toml` quarantines no goose test.
Depends on: T1, T2, T3, T4, T5, T6, T7, T8, T9, T10
Review: read

## T13 · Open goose's pull request once its issue is Ready
Status: blocked (issue #14211 is not on the Goose Issues board as Ready; the pull request also waits for Arthur's go)
goose reports nothing Paneflow can resume; the change lives on a local `local/osc7577` branch of goose, and goose accepts pull requests only for Ready issues (goose EP-006).
Done when: the branch is rebased on goose's `main` and matches the issue's scope and its requested changes; goose's gates pass; the pull request's title is a Conventional Commit and its body follows goose's template, links the issue and states the verification results; its commits carry Arthur's identity with no AI attribution; each Codex review comment has a fix or a one-line answer; once a goose release ships it, its version is in the descriptor's `[integration] summary`.
Depends on: none
Review: read

## Later

- Optional: Arthur records a few minutes of his own mouse and touchpad scrolling with `PANEFLOW_SCROLL_TRACE_OUT`, and the scroll suite gains them as real-device traces (smooth-pane-scrolling US-008).
