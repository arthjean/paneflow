use gpui::{Bounds, Modifiers, MouseButton, Pixels, Point, point, px};

use super::tabs::order;
use super::*;

impl Lab {
    fn hold(&mut self, from: &str, to: Point<Pixels>) {
        let start = self.painted(from).expect(from).center();
        let (button, none) = (MouseButton::Left, Modifiers::none());
        self.cx.simulate_mouse_down(start, button, none);
        let nudged = point(start.x + px(6.), start.y);
        self.cx.simulate_mouse_move(nudged, button, none);
        self.cx.simulate_mouse_move(to, button, none);
        self.cx.run_until_parked_with_frame();
    }

    fn let_go(&mut self, at: Point<Pixels>) {
        self.cx
            .simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        self.cx.run_until_parked_with_frame();
    }

    fn bounds(&mut self, selector: &str) -> Bounds<Pixels> {
        self.painted(selector).expect(selector)
    }

    pub(super) fn a_second_session(&mut self) -> u64 {
        call(
            &self.server.as_ref().unwrap().endpoint,
            "workspace.create",
            json!({"name": "Beyond", "cwd": self.home.path()}),
            PATIENCE,
        );
        let first = self.workspace;
        self.pump("the second session", |app, _| {
            let host = &app.remote_hosts.hosts[0];
            host.sync.is_settled()
                && host.rows().len() == 2
                && host
                    .rows()
                    .iter()
                    .all(|row| host.layout(row.workspace_id).is_some())
        });
        self.app.read_with(&self.cx, |app, _| {
            let rows = app.remote_hosts.hosts[0].rows();
            let other = rows.iter().find(|row| row.workspace_id != first);
            other.unwrap().workspace_id
        })
    }

    pub(super) fn sessions(&mut self) -> Vec<u64> {
        self.app.read_with(&self.cx, |app, _| {
            let rows = app.remote_hosts.hosts[0].rows();
            rows.iter().map(|row| row.workspace_id).collect()
        })
    }

    fn at_rest(&mut self) {
        self.pump("nothing left to confirm", |app, _| {
            app.remote_hosts.hosts[0].sync.is_settled()
        });
    }
}

#[gpui::test]
fn a_remote_tab_follows_the_pointer_and_lands_where_it_is_let_go(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_remote_tab_follows_the_pointer_and_lands_where_it_is_let_go) {
        return;
    }
    let mut lab = Lab::open(cx);
    lab.still_motion();
    let [first, second] = lab.open_a_second_tab();
    let ids = order(&lab.session("both tabs", |_| true));
    let (above, below) = (lab.bounds(&first), lab.bounds(&second));

    lab.hold(&first, below.center());
    assert_eq!(lab.bounds(&first).top(), below.top(), "it is held there");
    assert_eq!(
        lab.bounds(&second).top(),
        above.top(),
        "the other made room"
    );
    assert_eq!(order(&lab.session("the old order", |_| true)), ids);
    lab.let_go(below.center());
    assert_eq!(
        lab.bounds(&first).top(),
        below.top(),
        "it stays there until the server answers"
    );
    lab.session("the moved tab", |ws| order(ws) == [ids[1], ids[0]]);
    assert_eq!(lab.bounds(&first).top(), below.top());
    assert_eq!(lab.bounds(&second).top(), above.top());

    lab.hold(&first, above.center());
    lab.cx.simulate_keystrokes("escape");
    lab.let_go(above.center());
    lab.at_rest();
    let kept = order(&lab.session("the kept order", |_| true));
    assert_eq!(kept, [ids[1], ids[0]], "Escape leaves the tabs alone");
    lab.leave();
}

#[gpui::test]
fn a_remote_tab_moves_to_another_session_of_its_computer_only(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_remote_tab_moves_to_another_session_of_its_computer_only) {
        return;
    }
    let mut lab = Lab::open(cx);
    lab.still_motion();
    let [_, second] = lab.open_a_second_tab();
    let ids = order(&lab.session("both tabs", |_| true));
    let other = lab.a_second_session();

    let local = lab.app.read_with(&lab.cx, |app, _| {
        format!("ws-heading-{}", app.workspaces[0].id)
    });
    let here = lab.bounds(&local).center();
    lab.hold(&second, here);
    assert!(lab.painted("sidebar-tab-gap").is_none());
    lab.let_go(here);
    lab.at_rest();
    assert_eq!(order(&lab.session("both tabs kept", |_| true)).len(), 2);
    let locals = lab
        .app
        .read_with(&lab.cx, |app, _| app.workspaces[0].tabs().len());
    assert_eq!(locals, 1);

    let heading = lab.bounds(&format!("remote-{LAB}-{other}")).center();
    lab.hold(&second, heading);
    assert!(lab.painted("sidebar-tab-gap").is_some(), "a place opens");
    lab.let_go(heading);
    let left = order(&lab.session("the tab gone", |ws| ws.tabs.len() == 1));
    lab.pump("the tab in the other session", |app, _| {
        let host = &app.remote_hosts.hosts[0];
        host.sync.is_settled() && host.layout(other).is_some_and(|ws| ws.tabs.len() == 2)
    });
    let (shown, moved) = lab.app.read_with(&lab.cx, |app, _| {
        let layout = app.remote_hosts.hosts[0].layout(other).unwrap();
        (app.remote_hosts.selected(LAB, other), order(layout)[0])
    });
    assert!(ids.contains(&moved) && !left.contains(&moved));
    assert!(shown, "the moved tab is shown");
    assert!(lab.painted("sidebar-tab-gap").is_none());
    assert!(lab.painted(&second).is_some());
    lab.leave();
}

#[gpui::test]
fn a_remote_session_moves_among_those_of_its_computer(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_remote_session_moves_among_those_of_its_computer) {
        return;
    }
    let mut lab = Lab::open(cx);
    lab.still_motion();
    lab.a_second_session();
    let [upper, lower] = <[u64; 2]>::try_from(lab.sessions()).unwrap();
    let names = [upper, lower].map(|id| format!("remote-{LAB}-{id}"));
    let end = lab.bounds(&names[1]);

    let past = point(end.center().x, end.bottom() + px(40.));
    lab.hold(&names[0], past);
    assert!(
        lab.bounds(&names[1]).top() < end.top(),
        "the other made room"
    );
    assert_eq!(lab.sessions(), [upper, lower]);
    lab.let_go(past);
    lab.pump("the moved session", |app, _| {
        let host = &app.remote_hosts.hosts[0];
        host.sync.is_settled() && host.rows()[0].workspace_id == lower
    });
    assert!(lab.bounds(&names[1]).top() < lab.bounds(&names[0]).top());
    lab.leave();
}

#[gpui::test]
fn a_remote_tab_moves_along_the_strip(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_remote_tab_moves_along_the_strip) {
        return;
    }
    let mut lab = Lab::open(cx);
    lab.still_motion();
    lab.open_a_second_tab();
    let ids = order(&lab.session("both tabs", |_| true));
    lab.app.update(&mut lab.cx, |app, cx| {
        app.cached_config.tab_placement = Some(TabPlacement::Above);
        cx.notify();
    });
    let first = format!("strip-tab-{LAB}-{}", ids[0]);
    let second = format!("strip-tab-{LAB}-{}", ids[1]);
    let (left, right) = (lab.bounds(&first), lab.bounds(&second));
    lab.hold(&first, right.center());
    lab.let_go(right.center());
    lab.session("the moved tab", |ws| order(ws) == [ids[1], ids[0]]);
    assert_eq!(lab.bounds(&second).left(), left.left());
    lab.leave();
}

#[gpui::test]
fn a_tab_of_a_server_that_is_cut_off_stays_in_place(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_tab_of_a_server_that_is_cut_off_stays_in_place) {
        return;
    }
    let mut lab = Lab::open(cx);
    lab.still_motion();
    let [first, second] = lab.open_a_second_tab();
    let ids = order(&lab.session("both tabs", |_| true));
    lab.cut_the_control_link();
    let (above, below) = (lab.bounds(&first), lab.bounds(&second));
    lab.hold(&first, below.center());
    assert_eq!(lab.bounds(&first).top(), above.top());
    lab.let_go(below.center());
    lab.come_back();
    assert_eq!(order(&lab.session("both tabs kept", |_| true)), ids);
    lab.leave();
}
