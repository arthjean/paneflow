use super::*;
use gpui::Platform as _;

impl Lab {
    fn copied(&mut self) -> String {
        let copied = self
            .cx
            .platform()
            .read_clipboard(gpui::ClipboardKind::Standard);
        copied.and_then(|item| item.text()).unwrap_or_default()
    }

    fn open_link(&mut self, link: &str) {
        let app = self.app.clone();
        self.cx.update(|_, cx| {
            app.update(cx, |app, cx| {
                app.dismiss_toast(cx);
                app.open_workspace_link(link, cx);
            });
        });
        self.cx.run_until_parked_with_frame();
    }

    fn wait_out_the_link(&mut self) -> Vec<String> {
        for _ in 0..110 {
            self.cx.advance_clock(Duration::from_millis(100));
            self.cx.run_until_parked_with_frame();
        }
        self.app.read_with(&self.cx, |app, _| app.toast_messages())
    }

    fn shows_the_lab(&mut self) -> bool {
        let workspace = self.workspace;
        self.app
            .read_with(&self.cx, |app, _| app.remote_hosts.selected(LAB, workspace))
    }
}

#[gpui::test]
fn a_copied_workspace_link_brings_back_the_workspace_it_names(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_copied_workspace_link_brings_back_the_workspace_it_names) {
        return;
    }
    let mut lab = Lab::open(cx);
    lab.still_motion();
    lab.app.update(&mut lab.cx, |app, _| {
        let host = &mut app.remote_hosts.hosts[0];
        assert_eq!(host.machine(), paneflow_host::machine::host_id());
        host.machine = Some("elsewhere".into());
    });
    let heading = lab.heading();
    lab.choose(&heading, "remote-menu-copy-link");
    let far = lab.copied();
    let named = format!("paneflow://workspace/{}?host=elsewhere", lab.workspace);
    assert_eq!(far, named);

    let app = lab.app.clone();
    lab.cx.update(|window, cx| {
        app.update(cx, |app, cx| app.select_workspace(0, window, cx));
    });
    assert!(!lab.shows_the_lab());
    lab.open_link(&far);
    assert!(lab.shows_the_lab());

    let near = lab.app.update(&mut lab.cx, |app, cx| {
        let id = app.workspaces[0].id;
        app.copy_workspace_link(id, cx);
        id
    });
    let near_link = lab.copied();
    assert!(near_link.starts_with(&format!("paneflow://workspace/{near}?host=")));
    lab.open_link(&near_link);
    assert!(!lab.shows_the_lab());

    let failed = |why: &str| vec![format!("Couldn't open workspace link\n{why}")];
    lab.open_link("paneflow://workspace/987654321?host=elsewhere");
    assert_eq!(lab.wait_out_the_link(), failed("The workspace has closed."));
    lab.open_link("paneflow://workspace/1?host=unknown");
    assert_eq!(
        lab.wait_out_the_link(),
        failed(
            "This computer isn't connected to the workspace's host. \
             Add the host, or check its connection, then try again."
        )
    );
    lab.open_link("paneflow://pair?a=1");
    let said = lab.app.read_with(&lab.cx, |app, _| app.toast_messages());
    assert_eq!(said, failed("This link doesn't name a workspace."));
    lab.leave();
}
