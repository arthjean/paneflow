use crate::PaneFlowApp;

impl PaneFlowApp {
    pub(super) fn workspace_id_for_surface(&self, surface_id: u64, cx: &gpui::App) -> Option<u64> {
        self.workspaces
            .iter()
            .find(|ws| {
                ws.collect_panes().iter().any(|pane| {
                    pane.read(cx)
                        .terminals()
                        .any(|terminal| terminal.read(cx).surface_id() == surface_id)
                })
            })
            .map(|ws| ws.id)
    }
}
