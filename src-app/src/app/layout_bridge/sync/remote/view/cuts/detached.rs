use gpui::Modifiers;

use super::*;
use crate::app::layout_bridge::sync::{Incoming, RemoteWorkspace};

impl Lab {
    fn detach(&mut self, pane: u64) -> u64 {
        let surface = self.surface_of(pane);
        call(
            &self.server.as_ref().unwrap().endpoint,
            "surface.detach",
            json!({"surface_id": surface}),
            PATIENCE,
        );
        let workspace = self.workspace;
        self.pump("the terminal leaving its tab", |app, _| {
            let host = &app.remote_hosts.hosts[0];
            let held = host.detached(workspace);
            host.sync.is_settled() && held.len() == 1 && held[0].1.is_some_and(|row| row.live)
        });
        surface
    }

    pub(super) fn painted(&mut self, selector: &str) -> Option<gpui::Bounds<gpui::Pixels>> {
        self.app.update(&mut self.cx, |_, cx| cx.notify());
        self.cx.run_until_parked_with_frame();
        let selector: &'static str = Box::leak(selector.to_owned().into_boxed_str());
        self.cx.update(|window, cx| window.draw(cx));
        self.cx.debug_bounds(selector)
    }

    pub(super) fn click(&mut self, selector: &str) {
        let target = self.painted(selector).expect(selector).center();
        self.cx.simulate_click(target, Modifiers::none());
        self.cx.run_until_parked_with_frame();
    }

    fn ask_to_close(&mut self) {
        let app = self.app.clone();
        self.cx.update(|window, cx| {
            app.update(cx, |app, cx| app.close_shown_workspace(window, cx));
        });
        self.cx.run_until_parked_with_frame();
    }

    fn closes_sent(&mut self) -> usize {
        self.app.read_with(&self.cx, |app, _| {
            let sent = app.remote_hosts.hosts[0].sync.changes_sent();
            sent.iter()
                .filter(|change| *change == "close_workspace")
                .count()
        })
    }

    fn workspaces_at_the_server(&self) -> usize {
        let listed = call(
            &self.server.as_ref().unwrap().endpoint,
            "workspace.list",
            json!({}),
            PATIENCE,
        );
        listed["workspaces"].as_array().unwrap().len()
    }
}

#[gpui::test]
fn a_workspace_of_another_server_keeps_the_menu_and_the_window_controls(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_workspace_of_another_server_keeps_the_menu_and_the_window_controls) {
        return;
    }
    let mut lab = Lab::open(cx);
    let page = lab.painted("main-panel").expect("the remote page");
    let controls = lab.painted("wc-close-r");
    assert!(lab.painted("title-bar-main-menu-trigger").is_some());
    assert_eq!(controls.is_some(), cfg!(target_os = "windows"));

    lab.show_the_local_workspace();
    assert_eq!(lab.painted("main-panel"), Some(page));
    assert_eq!(lab.painted("wc-close-r"), controls);
    lab.leave();
}

#[gpui::test]
fn a_detached_terminal_of_another_server_is_listed_put_back_and_closed(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_detached_terminal_of_another_server_is_listed_put_back_and_closed) {
        return;
    }
    let mut lab = Lab::open(cx);
    let second = lab.shown_panes()[1];
    let surface = lab.detach(second);
    let row = format!("detached-row-{LAB}-{surface}");
    assert!(lab.painted(&row).is_some(), "the sidebar lists it");

    lab.click(&row);
    lab.pump("the terminal back in a tab", |app, _| {
        let host = &app.remote_hosts.hosts[0];
        let page = host.page.workspace.as_ref();
        host.sync.is_settled()
            && page.is_some_and(|(_, ws)| ws.tabs.len() == 2 && ws.active_tab == 1)
            && host.page.terminals.contains_key(&SurfaceId(surface))
    });
    assert!(lab.painted(&row).is_none(), "the row leaves with it");

    let pane = lab.shown_panes()[0];
    assert_eq!(lab.surface_of(pane), surface);
    lab.detach(pane);
    lab.click(&format!("detached-close-{LAB}-{surface}"));
    let workspace = lab.workspace;
    lab.pump("the terminal closing", |app, _| {
        let host = &app.remote_hosts.hosts[0];
        host.sync.is_settled() && host.detached(workspace).is_empty()
    });
    assert!(lab.painted(&row).is_none());
    lab.leave();
}

#[gpui::test]
fn a_detached_terminal_of_another_server_whose_program_ends_says_so(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_detached_terminal_of_another_server_whose_program_ends_says_so) {
        return;
    }
    let mut lab = Lab::open(cx);
    let second = lab.shown_panes()[1];
    let session = lab.session_of(second);
    lab.detach(second);
    let host = lab.server.as_ref().unwrap().host();
    host.input(&session, None, "exit\r".into()).unwrap();
    let workspace = lab.workspace;
    lab.pump("the ended mark", |app, _| {
        let held = app.remote_hosts.hosts[0].detached(workspace);
        held[0].1.is_some_and(|row| !row.live)
    });
    lab.leave();
}

#[gpui::test]
fn closing_a_workspace_of_another_server_names_its_detached_terminals_first(
    cx: &mut TestAppContext,
) {
    if ran_in_its_own_home(closing_a_workspace_of_another_server_names_its_detached_terminals_first)
    {
        return;
    }
    let mut lab = Lab::open(cx);
    let second = lab.shown_panes()[1];
    lab.detach(second);
    lab.ask_to_close();
    assert!(lab.painted("selection-close-detached").is_some());
    assert_eq!(lab.closes_sent(), 0);
    lab.cx.simulate_keystrokes("escape");
    lab.cx.run_until_parked_with_frame();
    assert!(lab.painted("selection-close-detached").is_none());

    let first = lab.shown_panes()[0];
    let target = lab.terminal_of(first).entity_id().as_u64();
    lab.app.update(&mut lab.cx, |app, _| {
        let host = &mut app.remote_hosts.hosts[0];
        let asked = host.receive(Incoming::RemoteAction {
            target,
            action: "close_workspace".into(),
        });
        let crate::app::layout_bridge::sync::remote::Received::CloseAsked(workspace) = asked else {
            panic!("the shortcut of the server asks the window");
        };
        app.remote_hosts.close_asked = Some(RemoteWorkspace {
            host: LAB.into(),
            workspace,
        });
    });
    lab.pump("the question", |_, _| true);
    assert!(lab.painted("selection-close-detached").is_some());
    assert_eq!(lab.closes_sent(), 0);
    assert_eq!(lab.workspaces_at_the_server(), 1);
    lab.cx.simulate_keystrokes("enter");
    lab.pump("the workspace closing", |app, _| {
        app.remote_hosts.hosts[0].rows().is_empty()
    });
    assert_eq!(lab.workspaces_at_the_server(), 0);
    lab.leave();
}

#[gpui::test]
fn a_server_that_does_not_send_its_detached_terminals_closes_a_workspace_as_before(
    cx: &mut TestAppContext,
) {
    if ran_in_its_own_home(
        a_server_that_does_not_send_its_detached_terminals_closes_a_workspace_as_before,
    ) {
        return;
    }
    let mut lab = Lab::open(cx);
    let second = lab.shown_panes()[1];
    let surface = lab.detach(second);
    let workspace = lab.workspace;
    lab.app.update(&mut lab.cx, |app, _| {
        let host = &mut app.remote_hosts.hosts[0];
        let view = host.sync.views.get_mut(&workspace).unwrap();
        view.layout.0.remove("detached");
        host.read_the_layout_again(workspace);
    });
    assert!(
        lab.painted(&format!("detached-row-{LAB}-{surface}"))
            .is_none()
    );
    lab.ask_to_close();
    assert!(lab.painted("selection-close-detached").is_none());
    assert_eq!(lab.closes_sent(), 1);
    lab.pump("the workspace closing", |app, _| {
        app.remote_hosts.hosts[0].rows().is_empty()
    });
    lab.leave();
}
