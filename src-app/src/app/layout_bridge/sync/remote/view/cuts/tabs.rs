use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent};

use super::*;

impl Lab {
    fn right_click(&mut self, selector: &str) {
        let position = self.painted(selector).expect(selector).center();
        let button = MouseButton::Right;
        self.cx.simulate_event(MouseDownEvent {
            button,
            position,
            click_count: 1,
            ..Default::default()
        });
        self.cx.simulate_event(MouseUpEvent {
            button,
            position,
            click_count: 1,
            ..Default::default()
        });
        self.cx.run_until_parked_with_frame();
    }

    pub(super) fn choose(&mut self, row: &str, entry: &str) {
        self.right_click(row);
        self.click(entry);
    }

    fn pick(&mut self, selector: &str) {
        let target = self.painted(selector).expect(selector);
        let at = target.left() + gpui::px(30.);
        self.cx
            .simulate_click(gpui::point(at, target.center().y), Modifiers::none());
        self.cx.run_until_parked_with_frame();
    }

    fn close_from_the_row(&mut self, row: &str) {
        let at = self.painted(row).expect(row).center();
        self.cx.simulate_mouse_move(at, None, Modifiers::none());
        self.cx.run_until_parked_with_frame();
        self.click(&row.replace("remote-tab-", "remote-tab-close-"));
    }

    fn type_a_name(&mut self, name: &str) {
        self.painted("tab-rename-field").expect("the name field");
        let app = self.app.clone();
        self.cx.update(|_, cx| {
            app.update(cx, |app, cx| {
                app.rename_input
                    .update(cx, |input, cx| input.set_value(name.to_owned(), cx));
            });
        });
        self.cx.simulate_keystrokes("enter");
        self.cx.run_until_parked_with_frame();
    }

    pub(super) fn session(&mut self, what: &str, done: impl Fn(&Workspace) -> bool) -> Workspace {
        let id = self.workspace;
        self.pump(what, |app, _| {
            let host = &app.remote_hosts.hosts[0];
            host.sync.is_settled() && host.layout(id).is_some_and(&done)
        });
        self.app.read_with(&self.cx, |app, _| {
            app.remote_hosts.hosts[0].layout(id).unwrap().clone()
        })
    }

    pub(super) fn still_motion(&mut self) {
        self.cx
            .update(|_, cx| crate::ui_primitives::set_reduce_motion(true, cx));
    }

    pub(super) fn heading(&self) -> String {
        format!("remote-{LAB}-{}", self.workspace)
    }

    pub(super) fn open_a_second_tab(&mut self) -> [String; 2] {
        self.click(&format!("remote-new-tab-{}", self.heading()));
        let layout = self.session("the new tab", |ws| ws.tabs.len() == 2 && ws.active_tab == 1);
        self.wait_for_panes(1);
        [0, 1].map(|at| format!("remote-tab-{LAB}-{}", layout.tabs[at].id.0))
    }
}

pub(super) fn order(layout: &Workspace) -> Vec<u64> {
    layout.tabs.iter().map(|tab| tab.id.0).collect()
}

#[gpui::test]
fn the_tabs_of_another_server_are_opened_named_muted_moved_and_closed(cx: &mut TestAppContext) {
    if ran_in_its_own_home(the_tabs_of_another_server_are_opened_named_muted_moved_and_closed) {
        return;
    }
    let mut lab = Lab::open(cx);
    lab.still_motion();
    let [first, second] = lab.open_a_second_tab();
    let ids = order(&lab.session("both tabs", |_| true));
    assert!(lab.painted(&second).is_some());

    lab.pick(&first);
    lab.session("the first tab shown", |ws| ws.active_tab == 0);
    lab.wait_for_panes(2);

    lab.choose(&first, "remote-menu-rename");
    lab.type_a_name("Build");
    lab.session("the name", |ws| ws.tabs[0].name.as_deref() == Some("Build"));
    assert!(lab.painted("tab-rename-field").is_none());
    assert!(
        lab.pane_with_the_focus().is_some(),
        "the terminal has the keyboard again"
    );

    let app = lab.app.clone();
    let filter = |lab: &mut Lab, text: &str| {
        lab.cx.update(|_, cx| {
            app.update(cx, |app, cx| {
                app.sidebar_filter_input
                    .update(cx, |input, cx| input.set_value(text.to_owned(), cx));
            });
        });
    };
    filter(&mut lab, "build");
    assert!(lab.painted(&first).is_some());
    assert!(lab.painted(&second).is_none());
    filter(&mut lab, "");

    lab.choose(&first, "remote-menu-mute");
    lab.session("the muted tab", |ws| ws.tabs[0].extras.muted);
    assert!(lab.painted("remote-tab-muted-glyph").is_some());

    lab.choose(&first, "remote-menu-move-down");
    lab.session("the moved tab", |ws| order(ws) == [ids[1], ids[0]]);
    lab.choose(&first, "remote-menu-move-up");
    lab.session("the tab back in place", |ws| order(ws) == ids);

    lab.choose(&first, "remote-menu-restore-name");
    lab.session("the generated name", |ws| ws.tabs[0].name.is_none());

    lab.close_from_the_row(&second);
    lab.session("the closed tab", |ws| order(ws) == [ids[0]]);
    assert!(lab.painted(&second).is_none());
    lab.leave();
}

#[gpui::test]
fn a_session_of_another_server_folds_and_is_renamed_from_the_sidebar(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_session_of_another_server_folds_and_is_renamed_from_the_sidebar) {
        return;
    }
    let mut lab = Lab::open(cx);
    lab.still_motion();
    let [first, _] = lab.open_a_second_tab();
    let heading = lab.heading();

    lab.pick(&heading);
    assert!(lab.painted(&first).is_none(), "the session is folded");
    lab.pick(&heading);
    assert!(lab.painted(&first).is_some(), "the session is unfolded");

    lab.choose(&heading, "remote-menu-rename");
    lab.type_a_name("Bench");
    lab.session("the new title", |ws| ws.title == "Bench");
    lab.choose(&heading, "remote-menu-mute");
    lab.session("the muted session", |ws| ws.extras.muted);

    let width = lab.app.read_with(&lab.cx, |app, _| app.sidebar_width());
    assert!(width > 120.);
    lab.app.update(&mut lab.cx, |app, _| {
        app.sidebar_resize = crate::app::sidebar::SidebarResize::restored(Some(44.), false);
    });
    let tile = lab.painted(&first).expect("a tile for each tab");
    let divider = lab.painted(&heading).expect("a line above the session");
    assert!(divider.bottom() <= tile.top());
    assert_eq!(divider.size.height, gpui::px(13.));
    assert!(tile.size.width <= gpui::px(32.), "{tile:?}");
    lab.leave();
}

#[gpui::test]
fn a_finished_program_of_another_server_is_marked_until_its_tab_is_seen(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_finished_program_of_another_server_is_marked_until_its_tab_is_seen) {
        return;
    }
    const DONE: &str = "sidebar-pane-fan-done-dot";
    let mut lab = Lab::open(cx);
    lab.still_motion();
    let pane = lab.shown_panes()[0];
    let session = lab.session_of(pane);
    let [first, _] = lab.open_a_second_tab();
    assert!(lab.painted(DONE).is_none());

    let program = std::env::current_exe().unwrap();
    let program = program.to_str().unwrap();
    let set = if cfg!(windows) {
        "set PANEFLOW_TEST_DECLARED_APP=fx&set PANEFLOW_TEST_DECLARED_STATE=done&"
    } else {
        "PANEFLOW_TEST_DECLARED_APP=fx PANEFLOW_TEST_DECLARED_STATE=done "
    };
    let started = format!(
        "{set}\"{program}\" an_agent_that_declares_itself_and_waits --nocapture --test-threads=1\r"
    );
    let host = lab.server.as_ref().unwrap().host();
    host.input(&session, None, started.into()).unwrap();
    lab.pump("the finished program", |app, _| {
        app.remote_hosts
            .every_record()
            .any(|(_, records)| records.iter().any(|record| record.state == "done"))
    });
    assert!(lab.painted(DONE).is_some(), "the hidden tab says so");

    lab.pick(&first);
    lab.wait_for_panes(2);
    lab.pump("the result seen", |_, _| true);
    assert!(lab.painted(DONE).is_none(), "looking at it clears the mark");

    lab.choose(&first, "remote-menu-mark-unread");
    assert!(lab.painted(DONE).is_some(), "it is unread again");
    lab.leave();
}

#[gpui::test]
fn a_tab_of_a_server_that_is_cut_off_is_kept_and_says_why(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_tab_of_a_server_that_is_cut_off_is_kept_and_says_why) {
        return;
    }
    let mut lab = Lab::open(cx);
    lab.still_motion();
    let [first, second] = lab.open_a_second_tab();
    lab.cut_the_control_link();
    lab.close_from_the_row(&second);
    let said = lab.app.read_with(&lab.cx, |app, _| {
        app.toast.as_ref().map(|toast| toast.message.clone())
    });
    assert_eq!(said.as_deref(), Some("That server is not connected."));
    assert!(lab.painted(&first).is_some());
    assert!(lab.painted(&second).is_some());
    lab.come_back();
    lab.session("both tabs kept", |ws| ws.tabs.len() == 2);
    lab.leave();
}

#[gpui::test]
fn the_other_sessions_of_a_computer_close_once_their_question_is_answered(cx: &mut TestAppContext) {
    if ran_in_its_own_home(the_other_sessions_of_a_computer_close_once_their_question_is_answered) {
        return;
    }
    const QUESTION: &str = "close-other-workspaces";
    let mut lab = Lab::open(cx);
    lab.still_motion();
    let heading = lab.heading();
    lab.choose(&heading, "remote-menu-close-others");
    assert!(lab.painted(QUESTION).is_none(), "nothing else to close");
    lab.cx.simulate_keystrokes("escape");

    let kept = lab.workspace;
    lab.a_second_session();
    lab.choose(&heading, "remote-menu-close-others");
    assert!(lab.painted(QUESTION).is_some());
    lab.cx.simulate_keystrokes("escape");
    lab.pump("the question dismissed", |_, _| true);
    assert!(lab.painted(QUESTION).is_none());
    assert_eq!(lab.sessions().len(), 2);

    lab.choose(&heading, "remote-menu-close-others");
    lab.painted(QUESTION).unwrap();
    lab.cx.simulate_keystrokes("enter");
    lab.pump("the other session closed", |app, _| {
        let host = &app.remote_hosts.hosts[0];
        host.sync.is_settled() && host.rows().len() == 1
    });
    assert_eq!(lab.sessions(), [kept]);
    let locals = lab.app.read_with(&lab.cx, |app, _| app.workspaces.len());
    assert_eq!(locals, 1, "the workspaces of this computer stay");
    lab.leave();
}
