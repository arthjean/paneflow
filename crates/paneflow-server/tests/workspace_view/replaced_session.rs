use paneflow_config::schema::SessionId;

use super::*;

fn replacing(surface: u64, session: &str, folder: &Path) -> Value {
    json!({
        "session": session,
        "surface_id": surface,
        "shell": if cfg!(windows) { "cmd.exe" } else { "/bin/sh" },
        "cwd": folder,
    })
}

fn is_live(link: &Link, session: &str) -> bool {
    session_row(link, session).is_some_and(|row| row["live"] == true)
}

fn sweep(link: &Link) -> Value {
    call(link, "layout.sweep", json!({"live": true}))["stopped"].clone()
}

#[test]
fn a_session_that_replaces_another_stays_the_program_of_its_surface_after_a_restart() {
    let home = configured_home();
    let mut server = start_server(home.path());
    let (window, _events) = open_link(&server, "app");
    let workspace = create_workspace(&window, "replaced", None);
    let surface = first_surface(&view(&window, workspace));
    let before = bound_session(&window, workspace);
    call(&window, "session.stop", json!({"session": before}));

    let after = SessionId::new().to_string();
    call(
        &window,
        "session.create",
        replacing(surface, &after, home.path()),
    );
    assert_eq!(bound_session(&window, workspace), after);
    assert_eq!(sweep(&window), json!([]));
    assert!(is_live(&window, &after));

    let refused = refusal(
        &window,
        "session.create",
        replacing(surface, &SessionId::new().to_string(), home.path()),
    );
    assert_eq!(refused.reason(), Some("surface_taken"), "{refused:?}");
    assert_eq!(refused.data.as_ref().unwrap()["session"], after);
    let refused = refusal(
        &window,
        "session.create",
        replacing(u64::MAX >> 12, &SessionId::new().to_string(), home.path()),
    );
    assert_eq!(refused.reason(), Some("surface_gone"), "{refused:?}");
    window.close();
    server.stop();

    let server = restart_server(home.path());
    let (window, _events) = open_link(&server, "app");
    assert_eq!(bound_session(&window, workspace), after);
    let deadline = Instant::now() + PATIENCE;
    while !is_live(&window, &after) {
        assert!(Instant::now() < deadline, "the program never came back");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!is_live(&window, &before));
    assert_eq!(sweep(&window), json!([]));
    assert!(is_live(&window, &after));
    window.close();
}

#[test]
fn two_windows_that_replace_one_session_at_once_start_one_program() {
    let home = configured_home();
    let server = start_server(home.path());
    let (window, _events) = open_link(&server, "app");
    let workspace = create_workspace(&window, "raced", None);
    let surface = first_surface(&view(&window, workspace));
    let before = bound_session(&window, workspace);
    call(&window, "session.stop", json!({"session": before}));

    let answers: Vec<_> = std::thread::scope(|scope| {
        let asking: Vec<_> = (0..2)
            .map(|_| {
                scope.spawn(|| {
                    let (link, _events) = open_link(&server, "app");
                    let session = SessionId::new().to_string();
                    let params = replacing(surface, &session, home.path());
                    let deadline = Instant::now() + PATIENCE;
                    let answer = loop {
                        let answer = link.call("session.create", params.clone(), PATIENCE);
                        let waits = matches!(&answer, Err(error) if error.reason() == Some("launch_pending"));
                        if !waits || Instant::now() >= deadline {
                            break answer;
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    };
                    link.close();
                    (session, answer)
                })
            })
            .collect();
        asking.into_iter().map(|ask| ask.join().unwrap()).collect()
    });
    let shown = bound_session(&window, workspace);
    let (started, refused): (Vec<_>, Vec<_>) =
        answers.into_iter().partition(|(_, answer)| answer.is_ok());
    assert_eq!(started.len(), 1, "{refused:?}");
    assert_eq!(started[0].0, shown);
    let (loser, Err(error)) = &refused[0] else {
        panic!("{refused:?}");
    };
    assert_eq!(error.reason(), Some("surface_taken"), "{error:?}");
    assert_eq!(error.data.as_ref().unwrap()["session"], shown);
    assert!(session_row(&window, loser).is_none());
    window.close();
}

#[test]
fn only_a_window_chooses_the_surface_of_a_session() {
    let home = configured_home();
    let server = start_server(home.path());
    let (script, _events) = open_link(&server, "cli");
    let workspace = create_workspace(&script, "guarded", None);
    let surface = first_surface(&view(&script, workspace));
    let before = bound_session(&script, workspace);
    let refused = refusal(
        &script,
        "session.create",
        replacing(surface, &SessionId::new().to_string(), home.path()),
    );
    assert_eq!(refused.reason(), Some("principal_refused"), "{refused:?}");
    assert_eq!(bound_session(&script, workspace), before);
    script.close();
}
