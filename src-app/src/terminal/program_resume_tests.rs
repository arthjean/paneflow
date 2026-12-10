use paneflow_config::schema::SessionGeneration;
use paneflow_host::host::SessionReconnection;
use paneflow_program_resume::CwdSource;
use serde_json::json;

use super::*;

const RECORD: u64 = 7;
const ATTEMPT: &str = "0123456789abcdef0123456789abcdef";

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_string()).collect()
}

fn candidate(items: &[&str]) -> ResumeCandidate {
    ResumeCandidate {
        record: RecordId::from(RECORD),
        argv: argv(items),
        cwd: "/home/user/project".to_string(),
        cwd_source: CwdSource::Report,
        owner_pid: 4242,
        accepted_at_ms: 1,
        settled: true,
        blocked: None,
    }
}

fn lost_with(candidate: ResumeCandidate) -> HostLinkEnd {
    HostLinkEnd::from_reconnection(SessionReconnection::Lost, SessionGeneration::FIRST)
        .with_resume_candidate(Some(candidate))
}

fn policy(settings: serde_json::Value, restore_conversations: bool) -> ResumePolicy {
    let config: PaneFlowConfig = serde_json::from_value(json!({
        "terminal": {"program_resume": settings},
        "agents": {"restore_conversations": restore_conversations},
    }))
    .unwrap();
    ResumePolicy::from_config(&config)
}

fn ask() -> ResumePolicy {
    policy(json!({"mode": "ask"}), true)
}

fn requested_record(state: &ResumeState) -> Option<RecordId> {
    state.restart_request().and_then(|request| request.record)
}

#[test]
fn auto_resumes_a_settled_record_of_a_lost_session_through_the_restart() {
    let state = restore_state(
        &policy(json!({"mode": "auto"}), true),
        &lost_with(candidate(&["htop"])),
    );
    let request = state.restart_request().expect("the restart carries resume");
    assert_eq!(request.record, Some(RecordId::from(RECORD)));
    assert!(!request.confirmed, "an automatic resume never confirms");
    assert!(state.banner_message().is_none());
}

#[test]
fn ask_resumes_a_trusted_bare_program_without_a_banner() {
    let state = restore_state(
        &policy(json!({"mode": "ask", "trusted_programs": ["nvim"]}), true),
        &lost_with(candidate(&["nvim", "-S", "session.vim"])),
    );
    assert_eq!(requested_record(&state), Some(RecordId::from(RECORD)));
    assert!(state.banner_message().is_none());
}

#[test]
fn ask_offers_an_untrusted_record_and_starts_a_plain_shell() {
    let state = restore_state(&ask(), &lost_with(candidate(&["htop"])));
    assert!(matches!(
        state,
        ResumeState::Offered {
            reason: OfferReason::Untrusted,
            ..
        }
    ));
    assert_eq!(state.restart_request(), None);
    assert!(state.offers_resume());
}

#[test]
fn an_unsettled_record_is_offered_and_never_resumed_even_in_auto() {
    let mut unsettled = candidate(&["htop"]);
    unsettled.settled = false;
    let state = restore_state(
        &policy(json!({"mode": "auto"}), true),
        &lost_with(unsettled),
    );
    assert!(matches!(
        state,
        ResumeState::Offered {
            reason: OfferReason::Unsettled,
            ..
        }
    ));
    assert_eq!(state.restart_request(), None);
    assert_eq!(
        state.banner_message().unwrap(),
        "Resume did not complete last time. Try `htop` again?"
    );
}

#[test]
fn a_session_the_user_exited_with_code_0_resumes_nothing() {
    let end = HostLinkEnd::exited(0, None).with_resume_candidate(Some(candidate(&["htop"])));
    assert_eq!(
        restore_state(&policy(json!({"mode": "auto"}), true), &end),
        ResumeState::None
    );
}

#[test]
fn mode_off_neither_resumes_nor_offers() {
    for record in [
        candidate(&["htop"]),
        candidate(&["pi", "--session", "abc_1"]),
    ] {
        assert_eq!(
            restore_state(&policy(json!({"mode": "off"}), true), &lost_with(record)),
            ResumeState::None
        );
    }
}

#[test]
fn a_blocked_summary_blocks_the_pane_and_requests_nothing() {
    for refusal in [
        ResumeRefusal::CwdMissing,
        ResumeRefusal::ShellUnsupported,
        ResumeRefusal::SandboxChanged,
        ResumeRefusal::Elevated,
    ] {
        let mut blocked = candidate(&["htop"]);
        blocked.blocked = Some(refusal);
        let state = restore_state(&policy(json!({"mode": "auto"}), true), &lost_with(blocked));
        assert!(
            matches!(&state, ResumeState::Blocked { reason, .. } if *reason == refusal),
            "{state:?}"
        );
        assert_eq!(state.restart_request(), None);
        assert!(!state.offers_resume());
    }
}

#[test]
fn a_lost_session_without_a_record_has_no_resume_state() {
    let end = HostLinkEnd::from_reconnection(SessionReconnection::Lost, SessionGeneration::FIRST);
    assert_eq!(
        restore_state(&policy(json!({"mode": "auto"}), true), &end),
        ResumeState::None
    );
}

#[test]
fn resumes_are_paced_in_reservation_order_at_least_the_spacing_apart() {
    let pacer = ResumePacer::default();
    let now = Instant::now();
    let slots: Vec<Instant> = (0..4).map(|_| pacer.reserve(now)).collect();
    assert_eq!(slots[0], now);
    for pair in slots.windows(2) {
        assert_eq!(pair[1] - pair[0], RESUME_SPACING);
    }
    let later = slots[3] + RESUME_SPACING * 3;
    assert_eq!(pacer.reserve(later), later);
}

#[test]
fn each_blocked_reason_shows_its_edge_case_message_without_a_resume_button() {
    let messages = [
        (
            ResumeRefusal::CwdMissing,
            "Not resumed: `/home/user/project` no longer exists",
        ),
        (
            ResumeRefusal::ShellUnsupported,
            "This shell cannot resume programs",
        ),
        (
            ResumeRefusal::SandboxChanged,
            "Sandbox changed; not resumed",
        ),
    ];
    for (reason, message) in messages {
        let state = ResumeState::Blocked {
            command: ResumeCommand::of(&candidate(&["htop"])),
            reason,
        };
        assert_eq!(state.banner_message().as_deref(), Some(message));
        assert!(!state.offers_resume());
        assert_eq!(state.dismissed_record(), Some(RecordId::from(RECORD)));
    }
}

#[test]
fn an_offer_quotes_the_argv_element_by_element_and_names_the_cwd() {
    let state = restore_state(
        &ask(),
        &lost_with(candidate(&["nvim", "-S", "two words", "", "it's"])),
    );
    assert_eq!(
        state.banner_message().unwrap(),
        "Resume `nvim -S 'two words' '' 'it'\\''s'`?"
    );
    assert_eq!(
        state.banner_detail(None).as_deref(),
        Some("/home/user/project")
    );
}

#[test]
fn the_offered_directory_starts_at_the_home_tilde_only_on_a_whole_component() {
    let home = std::path::Path::new("/home/user");
    let state = restore_state(&ask(), &lost_with(candidate(&["htop"])));
    assert_eq!(
        state.banner_detail(Some(home)).as_deref(),
        Some(format!("~{}project", std::path::MAIN_SEPARATOR).as_str())
    );
    assert_eq!(
        crate::terminal::program_resume::display_cwd("/home/user", Some(home)),
        "~"
    );
    assert_eq!(
        crate::terminal::program_resume::display_cwd("/home/username/x", Some(home)),
        "/home/username/x"
    );
    assert_eq!(
        crate::terminal::program_resume::display_cwd("/srv/x", None),
        "/srv/x"
    );
}

#[test]
fn a_bidi_override_is_shown_escaped_never_as_the_character() {
    let mut record = candidate(&["nvim", "evil\u{202E}txt"]);
    record.cwd = "/tmp/\u{202E}x".to_string();
    let state = restore_state(&ask(), &lost_with(record));
    let message = state.banner_message().unwrap();
    assert!(!message.contains('\u{202E}'), "{message}");
    assert!(message.contains("evil\\u{202E}txt"), "{message}");
    let detail = state.banner_detail(None).unwrap();
    assert!(!detail.contains('\u{202E}'), "{detail}");
    assert!(detail.contains("/tmp/\\u{202E}x"), "{detail}");
}

#[test]
fn a_failed_launch_names_the_command_and_the_reason() {
    let resuming = ResumeState::Resuming {
        command: ResumeCommand::of(&candidate(&["htop", "-d", "5"])),
        attempt: Some(AttemptId::parse(ATTEMPT).unwrap()),
    };
    let report = ResumeAttemptReport {
        attempt: Some(AttemptId::parse(ATTEMPT).unwrap()),
        record: Some(RecordId::from(RECORD)),
        outcome: AttemptOutcome::Failed,
        reason: Some("not_found".to_string()),
        program: Some("htop".to_string()),
        pid: None,
    };
    assert!(resuming.settled_outcome(&report));
    let failed = resuming.after_attempt(Some(&report));
    assert_eq!(
        failed.banner_message().as_deref(),
        Some("Could not resume `htop`: not found")
    );
    assert!(!failed.offers_resume());
    assert_eq!(failed.dismissed_record(), None);
}

#[test]
fn an_attempt_moves_from_prepared_to_cleared_once_started() {
    let requested = ResumeState::Resuming {
        command: ResumeCommand::of(&candidate(&["htop"])),
        attempt: None,
    };
    let mut report = ResumeAttemptReport {
        attempt: Some(AttemptId::parse(ATTEMPT).unwrap()),
        record: Some(RecordId::from(RECORD)),
        outcome: AttemptOutcome::Prepared,
        reason: None,
        program: None,
        pid: None,
    };
    let prepared = requested.after_attempt(Some(&report));
    assert_eq!(
        prepared.awaited_attempt(),
        Some(&AttemptId::parse(ATTEMPT).unwrap())
    );
    assert!(!prepared.settled_outcome(&report));
    report.outcome = AttemptOutcome::Started;
    assert!(prepared.settled_outcome(&report));
    assert_eq!(prepared.after_attempt(Some(&report)), ResumeState::None);
}

#[test]
fn a_refused_restart_turns_into_the_state_its_reason_names() {
    let refused = |reason: &str| {
        ResumeState::Resuming {
            command: ResumeCommand::of(&candidate(&["htop"])),
            attempt: None,
        }
        .after_attempt(Some(&ResumeAttemptReport {
            attempt: None,
            record: Some(RecordId::from(RECORD)),
            outcome: AttemptOutcome::Refused,
            reason: Some(reason.to_string()),
            program: None,
            pid: None,
        }))
    };
    assert!(matches!(
        refused("cwd_missing"),
        ResumeState::Blocked {
            reason: ResumeRefusal::CwdMissing,
            ..
        }
    ));
    assert!(matches!(
        refused("unsettled"),
        ResumeState::Offered {
            reason: OfferReason::Unsettled,
            ..
        }
    ));
    assert_eq!(refused("unknown_record"), ResumeState::None);
    assert_eq!(
        refused("launcher_missing").banner_message().as_deref(),
        Some(
            "Could not resume `htop`: the resume launcher is not installed beside the host's helpers"
        )
    );
}

#[test]
fn the_banner_types_only_the_quoted_launcher_and_handoff_then_enter() {
    let launcher = "/home/u/.paneflow/cache/bin/0.20.0/paneflow-resume";
    let handoff = "/home/u/my sessions/resume-1.handoff";
    assert_eq!(
        launcher_input(ShellQuoting::Posix, launcher, handoff, false),
        format!("{launcher} '{handoff}'\r").into_bytes()
    );
    assert_eq!(
        launcher_input(ShellQuoting::Posix, launcher, handoff, true),
        format!("\x15{launcher} '{handoff}'\r").into_bytes()
    );
    assert_eq!(
        launcher_input(ShellQuoting::PowerShell, launcher, handoff, false),
        format!("& {launcher} '{handoff}'\r").into_bytes()
    );
}

#[test]
fn a_pi_record_in_a_declared_shape_resumes_without_a_banner_in_ask_mode() {
    let sessions = if cfg!(windows) {
        r"C:\Users\user\.pi\sessions"
    } else {
        "/home/user/.pi/sessions"
    };
    for record in [
        candidate(&["pi", "--session", "abc_1"]),
        candidate(&["pi", "--session-dir", sessions, "--session", "abc_1"]),
    ] {
        let state = restore_state(&ask(), &lost_with(record));
        assert_eq!(
            requested_record(&state),
            Some(RecordId::from(RECORD)),
            "{state:?}"
        );
    }
}

#[test]
fn a_pi_record_outside_the_declared_shapes_is_offered() {
    for record in [
        candidate(&["pi", "--extension", "x.js"]),
        candidate(&["pi", "--session", "-rf"]),
        candidate(&["pi", "--session-dir", "relative", "--session", "abc_1"]),
        candidate(&["pi", "--session", "abc_1", "--extra"]),
    ] {
        let state = restore_state(&policy(json!({"mode": "auto"}), true), &lost_with(record));
        assert!(
            matches!(
                state,
                ResumeState::Offered {
                    reason: OfferReason::AgentShape,
                    ..
                }
            ),
            "{state:?}"
        );
    }
}

#[test]
fn turning_conversation_restore_off_offers_a_pi_record() {
    let state = restore_state(
        &policy(json!({"mode": "auto"}), false),
        &lost_with(candidate(&["pi", "--session", "abc_1"])),
    );
    assert!(matches!(
        state,
        ResumeState::Offered {
            reason: OfferReason::AgentsDisabled,
            ..
        }
    ));
}

#[test]
fn an_absolute_pi_is_not_the_pi_runtime_and_is_offered_in_ask_mode() {
    let state = restore_state(
        &ask(),
        &lost_with(candidate(&["/tmp/pi", "--session", "abc"])),
    );
    assert!(matches!(
        state,
        ResumeState::Offered {
            reason: OfferReason::Untrusted,
            ..
        }
    ));
    assert_eq!(agent_of(&argv(&["/tmp/pi"])), None);
    assert!(agent_of(&argv(&["pi"])).is_some());
}

#[test]
fn every_record_state_takes_the_pane_from_a_catalog_conversation() {
    let resumes = restore_state(&ask(), &lost_with(candidate(&["pi", "--session", "abc_1"])));
    let offered = restore_state(&ask(), &lost_with(candidate(&["htop"])));
    assert!(resumes.yields_conversation());
    assert!(offered.yields_conversation());
    assert!(!ResumeState::None.yields_conversation());
}

#[test]
fn an_agy_conversation_reported_by_its_hook_resumes_without_a_banner_in_ask_mode() {
    let state = restore_state(
        &ask(),
        &lost_with(candidate(&[
            "agy",
            "--conversation",
            "89169f59-ed6b-4397-b314-c3cea259fb35",
        ])),
    );
    assert_eq!(
        requested_record(&state),
        Some(RecordId::from(RECORD)),
        "{state:?}"
    );
    assert!(state.banner_message().is_none(), "{state:?}");
}

#[test]
fn an_agy_id_outside_the_uuid_pattern_is_offered_and_not_run() {
    let state = restore_state(
        &policy(json!({"mode": "auto"}), true),
        &lost_with(candidate(&["agy", "--conversation", "89169f59"])),
    );
    assert!(
        matches!(
            state,
            ResumeState::Offered {
                reason: OfferReason::AgentShape,
                ..
            }
        ),
        "{state:?}"
    );
    assert_eq!(requested_record(&state), None);
}

#[test]
fn turning_conversation_restore_off_offers_an_agy_conversation() {
    let state = restore_state(
        &policy(json!({"mode": "auto"}), false),
        &lost_with(candidate(&[
            "agy",
            "--conversation",
            "89169f59-ed6b-4397-b314-c3cea259fb35",
        ])),
    );
    assert!(
        matches!(
            state,
            ResumeState::Offered {
                reason: OfferReason::AgentsDisabled,
                ..
            }
        ),
        "{state:?}"
    );
    assert_eq!(requested_record(&state), None);
}

const X_RESUME: paneflow_agent_config::RuntimeResume = paneflow_agent_config::RuntimeResume {
    session_argv: &["x", "--resume", "{session_id}"],
    continue_argv: None,
    fork_argv: None,
    session_id_pattern: "^[A-Za-z0-9_][A-Za-z0-9_-]{11}$",
    failure_markers: &[],
    native_argv: &[&["x", "--resume", "{session_dir}"]],
    session_dir_parent: &["sessions", "v2"],
};

fn x_accepts_session_id(id: &str) -> bool {
    crate::agent_sessions::is_valid_session_id(id)
        && regex::Regex::new(X_RESUME.session_id_pattern)
            .unwrap()
            .is_match(id)
}

fn x_recorded_program(argv: &[String]) -> RecordedProgram {
    match argv.first() {
        Some(program)
            if paneflow_config::schema::is_bare_program_name(program) && program == "x" =>
        {
            if matches_resume_templates(&X_RESUME, argv, x_accepts_session_id) {
                RecordedProgram::AgentInDeclaredShape
            } else {
                RecordedProgram::AgentInOtherShape
            }
        }
        _ => RecordedProgram::Program,
    }
}

fn native_absolute(path: &str) -> String {
    if cfg!(windows) && path.starts_with('/') {
        format!("C:{}", path.replace('/', "\\"))
    } else {
        path.to_string()
    }
}

fn x_restore(items: &[&str]) -> ResumeState {
    restore_state_for(&ask(), &lost_with(candidate(items)), x_recorded_program)
}

#[test]
fn a_session_dir_record_of_a_declared_shape_resumes_in_ask_mode_without_reading_the_disk() {
    let folder = native_absolute("/home/u/.x/sessions/v2/9s89xjvfNpIu");
    assert!(!std::path::Path::new(&folder).exists());
    let state = x_restore(&["x", "--resume", &folder]);
    assert_eq!(
        requested_record(&state),
        Some(RecordId::from(RECORD)),
        "{state:?}"
    );
    assert!(state.banner_message().is_none());
}

#[test]
fn a_session_dir_record_outside_the_declared_shape_is_offered_as_an_agent_shape() {
    for folder in [
        native_absolute("/tmp/x/sessions/v1/9s89xjvfNpIu"),
        native_absolute("/home/u/.x/sessions/v2/../v2/9s89xjvfNpIu"),
        native_absolute("/home/u/.x/sessions/v2/./9s89xjvfNpIu"),
        native_absolute("/home/u/.x//sessions/v2/9s89xjvfNpIu"),
        native_absolute("/home/u/.x/sessions//v2/9s89xjvfNpIu"),
        native_absolute("/home/u/.x/sessions/v2/9s89xjvfNpIu/"),
        native_absolute("/home/u/.x/sessions/v2/-s89xjvfNpIu"),
        native_absolute("/home/u/.x/sessions/v2/9s89xjvfNpI"),
        native_absolute("/home/u/.x/sessions/v2/9s89xjvf.pIu"),
        native_absolute("/sessions/v2"),
        ".x/sessions/v2/9s89xjvfNpIu".to_string(),
    ] {
        let state = x_restore(&["x", "--resume", &folder]);
        assert!(
            matches!(
                state,
                ResumeState::Offered {
                    reason: OfferReason::AgentShape,
                    ..
                }
            ),
            "{folder}: {state:?}"
        );
    }
}

#[test]
fn a_session_dir_record_whose_program_is_a_path_is_offered_as_untrusted() {
    let folder = native_absolute("/home/u/.x/sessions/v2/9s89xjvfNpIu");
    let program = native_absolute("/home/u/.local/bin/x");
    let state = x_restore(&[&program, "--resume", &folder]);
    assert!(
        matches!(
            state,
            ResumeState::Offered {
                reason: OfferReason::Untrusted,
                ..
            }
        ),
        "{state:?}"
    );
}

#[cfg(windows)]
#[test]
fn a_windows_session_dir_record_resumes_in_ask_mode() {
    for folder in [
        r"C:\Users\u\.x\sessions\v2\9s89xjvfNpIu",
        "C:/Users/u/.x/sessions/v2/9s89xjvfNpIu",
    ] {
        let state = x_restore(&["x", "--resume", folder]);
        assert_eq!(
            requested_record(&state),
            Some(RecordId::from(RECORD)),
            "{folder}: {state:?}"
        );
    }
    for folder in [
        r"C:\Users\u\.x\sessions\v2\..\v2\9s89xjvfNpIu",
        r"\Users\u\.x\sessions\v2\9s89xjvfNpIu",
        r"C:Users\u\.x\sessions\v2\9s89xjvfNpIu",
    ] {
        let state = x_restore(&["x", "--resume", folder]);
        assert!(
            matches!(
                state,
                ResumeState::Offered {
                    reason: OfferReason::AgentShape,
                    ..
                }
            ),
            "{folder}: {state:?}"
        );
    }
}

fn fx_home_session(id: &str) -> String {
    native_absolute(&format!("/home/u/.fx/sessions/v2/{id}"))
}

#[test]
fn an_fx_report_naming_its_session_folder_resumes_without_a_banner_in_ask_mode() {
    for record in [
        candidate(&["fx", "--resume", &fx_home_session("a-b_c1234567")]),
        candidate(&["fx", "--resume", &fx_home_session("9s89xjvfNpIu")]),
        candidate(&["fx", "--resume", "a-b_c1234567"]),
        candidate(&["fx", "--resume", "1733750400-1-0123456789abcdef"]),
    ] {
        let state = restore_state(&ask(), &lost_with(record));
        assert_eq!(
            requested_record(&state),
            Some(RecordId::from(RECORD)),
            "{state:?}"
        );
        assert!(state.banner_message().is_none());
    }
}

#[test]
fn an_fx_report_outside_its_declared_shapes_is_offered() {
    for record in [
        candidate(&["fx", "--resume", &fx_home_session("-bcdefghijkl")]),
        candidate(&[
            "fx",
            "--resume",
            &native_absolute("/home/u/.fx/sessions/v1/a-b_c1234567"),
        ]),
        candidate(&["fx", "--resume", ".fx/sessions/v2/a-b_c1234567"]),
        candidate(&["fx", "--continue"]),
    ] {
        let state = restore_state(&ask(), &lost_with(record));
        assert!(
            matches!(
                state,
                ResumeState::Offered {
                    reason: OfferReason::AgentShape,
                    ..
                }
            ),
            "{state:?}"
        );
    }
}

const ALPHA_RESUME: paneflow_agent_config::RuntimeResume = paneflow_agent_config::RuntimeResume {
    session_argv: &["alpha", "--session", "{session_id}"],
    continue_argv: None,
    fork_argv: None,
    session_id_pattern: "^[a-z0-9]+$",
    failure_markers: &[],
    native_argv: &[&["alpha"], &["alpha", "--session", "{session_id}"]],
    session_dir_parent: &[],
};

fn alpha_recorded_program(argv: &[String]) -> RecordedProgram {
    match argv.first() {
        Some(program)
            if paneflow_config::schema::is_bare_program_name(program) && program == "alpha" =>
        {
            let accepts = |id: &str| {
                regex::Regex::new(ALPHA_RESUME.session_id_pattern)
                    .unwrap()
                    .is_match(id)
            };
            if matches_resume_templates(&ALPHA_RESUME, argv, accepts) {
                RecordedProgram::AgentInDeclaredShape
            } else {
                RecordedProgram::AgentInOtherShape
            }
        }
        _ => RecordedProgram::Program,
    }
}

fn alpha_restore(items: &[&str]) -> ResumeState {
    restore_state_for(&ask(), &lost_with(candidate(items)), alpha_recorded_program)
}

#[test]
fn an_exact_template_resumes_only_the_identical_argv() {
    for items in [&["alpha"][..], &["alpha", "--session", "abc1"][..]] {
        let state = alpha_restore(items);
        assert_eq!(
            requested_record(&state),
            Some(RecordId::from(RECORD)),
            "{items:?}: {state:?}"
        );
        assert!(state.banner_message().is_none());
    }
    let state = alpha_restore(&["alpha", "--verbose"]);
    assert!(
        matches!(
            state,
            ResumeState::Offered {
                reason: OfferReason::AgentShape,
                ..
            }
        ),
        "{state:?}"
    );
    let state = alpha_restore(&["/usr/bin/alpha"]);
    assert!(
        matches!(
            state,
            ResumeState::Offered {
                reason: OfferReason::Untrusted,
                ..
            }
        ),
        "{state:?}"
    );
}

const OPENCODE_SESSION: &str = "ses_0123456789abABCDEFGHIJKLMN";

#[test]
fn an_opencode_report_of_a_declared_shape_resumes_without_a_banner_in_ask_mode() {
    for record in [
        candidate(&["opencode", "--session", OPENCODE_SESSION]),
        candidate(&["opencode", "--session", OPENCODE_SESSION, "--standalone"]),
        candidate(&["opencode"]),
    ] {
        let state = restore_state(&ask(), &lost_with(record));
        assert_eq!(
            requested_record(&state),
            Some(RecordId::from(RECORD)),
            "{state:?}"
        );
        assert!(state.banner_message().is_none());
    }
}

#[test]
fn an_opencode_report_outside_its_declared_shapes_is_offered() {
    for record in [
        candidate(&[
            "opencode",
            "--session",
            OPENCODE_SESSION,
            "--server",
            "http://127.0.0.1:4096",
        ]),
        candidate(&["opencode", "--session", "-x"]),
    ] {
        let state = restore_state(&ask(), &lost_with(record));
        assert!(
            matches!(
                state,
                ResumeState::Offered {
                    reason: OfferReason::AgentShape,
                    ..
                }
            ),
            "{state:?}"
        );
    }
}
