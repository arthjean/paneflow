use gpui::App;
use paneflow_config::schema::{LayoutNode, SurfaceDefinition};

use super::tree::{LayoutTree, SplitDirection};

impl LayoutTree {
    pub fn serialize_without_scrollback(&self, cx: &App) -> LayoutNode {
        match self {
            LayoutTree::Leaf(pane) => {
                let pane_ref = pane.read(cx);
                let active = pane_ref.active_surface_idx();
                let surfaces: Vec<SurfaceDefinition> = pane_ref
                    .surfaces()
                    .enumerate()
                    .map(|(index, tab)| {
                        let shown = match tab {
                            crate::pane::PaneSurface::Terminal(tv) => {
                                let tv_ref = tv.read(cx);
                                let name = if tv_ref.terminal.title.is_empty() {
                                    None
                                } else {
                                    Some(tv_ref.terminal.title.clone())
                                };
                                let cwd = tv_ref.terminal.current_cwd.clone().or_else(|| {
                                    tv_ref.terminal.cwd_now().map(|p| p.display().to_string())
                                });
                                SurfaceDefinition {
                                    surface_type: Some("terminal".to_string()),
                                    name,
                                    custom_name: tv_ref.terminal.custom_name.clone(),
                                    cwd,
                                    env: tv_ref.persisted_env(),
                                    focus: Some(index == active),
                                    agent: tv_ref
                                        .terminal
                                        .detected_agent
                                        .map(|a| a.tag().to_string()),
                                    font_size: tv_ref.terminal.font_size_override,
                                    session: Some(tv_ref.terminal.session_id.clone()),
                                    agent_session: tv_ref.agent_session().cloned(),
                                    shell: tv_ref.shell(),
                                    ..SurfaceDefinition::default()
                                }
                            }
                            crate::pane::PaneSurface::Markdown(markdown) => {
                                let path = markdown.read(cx).path.display().to_string();
                                SurfaceDefinition {
                                    surface_type: Some("document".to_string()),
                                    path: Some(path),
                                    focus: Some(index == active),
                                    ..SurfaceDefinition::default()
                                }
                            }
                            crate::pane::PaneSurface::Unsupported(view) => SurfaceDefinition {
                                focus: Some(index == active),
                                ..view.read(cx).definition.clone()
                            },
                        };
                        crate::surface_ui::as_declared(tab, shown, cx)
                    })
                    .collect();
                LayoutNode::Pane { surfaces }
            }
            LayoutTree::Container {
                direction,
                children,
                ..
            } => {
                let dir_str = match direction {
                    SplitDirection::Horizontal => "horizontal",
                    SplitDirection::Vertical => "vertical",
                };
                let ratios: Vec<f64> = children.iter().map(|c| c.ratio.get() as f64).collect();
                let mut child_nodes: Vec<LayoutNode> = Vec::with_capacity(children.len());
                for c in children.iter() {
                    child_nodes.push(c.node.serialize_without_scrollback(cx));
                }
                LayoutNode::Split {
                    direction: dir_str.to_string(),
                    ratio: None,
                    ratios: Some(ratios),
                    children: child_nodes,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext, Entity, TestAppContext};
    use paneflow_config::schema::LayoutNode;

    use crate::pane_group::PaneGroup;
    use crate::terminal::TerminalView;
    use crate::workspace::{Tab, Workspace};

    use super::super::tree::{LayoutTree, SplitDirection};

    fn test_pane(cx: &mut impl AppContext) -> Entity<PaneGroup> {
        let terminal = cx.new(|cx| TerminalView::display_only_for_test(1, cx));
        cx.new(|cx| PaneGroup::new(terminal, 1, cx))
    }

    fn pane_leaf_count(node: &LayoutNode) -> usize {
        match node {
            LayoutNode::Pane { .. } => 1,
            LayoutNode::Split { children, .. } => children.iter().map(pane_leaf_count).sum(),
        }
    }

    #[gpui::test]
    fn a_zoomed_tab_is_written_with_every_pane(cx: &mut TestAppContext) {
        let cx = cx.add_empty_window();
        let (a, b, c, d) = (test_pane(cx), test_pane(cx), test_pane(cx), test_pane(cx));

        let flat = LayoutTree::new_split(
            SplitDirection::Vertical,
            LayoutTree::Leaf(a.clone()),
            LayoutTree::Leaf(b.clone()),
        );
        let mut ws = Workspace::with_layout_and_id(1, "ws", std::path::PathBuf::new(), flat);

        let zoomed = Tab::zoomed_for_test(
            "zoomed",
            c.clone(),
            LayoutTree::new_split(
                SplitDirection::Horizontal,
                LayoutTree::Leaf(c.clone()),
                LayoutTree::Leaf(d.clone()),
            ),
        );
        let mut tabs = ws.take_tabs();
        tabs.push(zoomed);
        ws.project_tabs(tabs, 1);
        assert_eq!(ws.active_tab_idx(), 1);
        assert!(ws.is_zoomed(), "the active tab is the zoomed one");

        let nodes: Vec<LayoutNode> = cx.update(|_, cx| {
            ws.tabs()
                .iter()
                .map(|tab| {
                    tab.serialize_without_scrollback(cx)
                        .expect("every tab has a layout")
                })
                .collect()
        });
        assert_eq!(nodes.len(), 2, "one LayoutNode per tab");
        assert_eq!(pane_leaf_count(&nodes[0]), 2);
        assert_eq!(
            pane_leaf_count(&nodes[1]),
            2,
            "zoomed tab serializes its saved layout, not the zoomed leaf"
        );

        ws.set_active_tab(0);
        assert!(!ws.is_zoomed(), "the flat tab is not zoomed");
        ws.set_active_tab(1);
        assert!(ws.is_zoomed(), "the zoomed tab is still zoomed");
        assert_eq!(
            cx.update(|_, cx| ws
                .serialize_layout_without_scrollback(cx)
                .map(|n| pane_leaf_count(&n))),
            Some(2)
        );
    }
}
