use gpui::TestBackgroundExecutorExt as _;
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AppContext, Context, Entity, IntoElement, Modifiers, ParentElement, Render, StyleRefinement,
    Styled, TestAppContext, VisualTestContext, Window, div, point, px, size,
};

use super::FilesSidebar;
use super::model::{DirChange, TreeModel};
use super::projection::{FileRow, SearchRows};
use crate::app::files_git::GitStatuses;
use crate::app::files_tree::{FileNode, compare_nodes};

fn node(path: PathBuf, is_dir: bool) -> FileNode {
    FileNode {
        path,
        is_dir,
        is_hidden: false,
        is_ignored: false,
        size: 0,
    }
}

struct Snapshot {
    root: PathBuf,
    expanded: std::collections::HashSet<PathBuf>,
    children: std::collections::HashMap<PathBuf, Vec<FileNode>>,
    unreadable: std::collections::HashSet<PathBuf>,
}

impl Snapshot {
    fn root_shell(root: PathBuf) -> Self {
        Self {
            expanded: std::collections::HashSet::from([root.clone()]),
            root,
            children: std::collections::HashMap::new(),
            unreadable: std::collections::HashSet::new(),
        }
    }

    fn model(&self) -> TreeModel {
        let mut model = TreeModel::new(self.root.clone(), self.expanded.iter().cloned());
        model.apply(
            self.children
                .iter()
                .map(|(dir, nodes)| {
                    let mut nodes = nodes.clone();
                    nodes.sort_by(compare_nodes);
                    DirChange::Listing {
                        dir: dir.clone(),
                        nodes: nodes.into(),
                        diff: None,
                        unreadable: self.unreadable.contains(dir),
                    }
                })
                .collect(),
        );
        model
    }
}

fn all_rows(panel: &FilesSidebar) -> Vec<FileRow> {
    panel.rows_in(0..panel.row_count())
}

fn tree(count: usize) -> Snapshot {
    let root = PathBuf::from("workspace");
    let mut tree = Snapshot::root_shell(root.clone());
    tree.children.insert(
        root.clone(),
        (0..count)
            .map(|ix| node(root.join(format!("file-{ix:04}.rs")), false))
            .collect(),
    );
    tree
}

fn install(panel: &mut FilesSidebar, tree: Snapshot) {
    panel.active = true;
    panel.model = tree.model();
    panel.search_rows = None;
}

struct Sibling(Rc<Cell<usize>>);

impl Render for Sibling {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.0.set(self.0.get() + 1);
        div().size_full()
    }
}

struct Harness {
    panel: Entity<FilesSidebar>,
    sibling: Entity<Sibling>,
}

impl Render for Harness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .size_full()
            .child(
                self.panel.clone().cached(
                    StyleRefinement::default()
                        .w(px(300.))
                        .h_full()
                        .flex_shrink_0(),
                ),
            )
            .child(
                self.sibling
                    .clone()
                    .cached(StyleRefinement::default().w(px(100.)).h_full()),
            )
    }
}

fn harness(
    cx: &mut TestAppContext,
    tree: Snapshot,
) -> (Entity<FilesSidebar>, Rc<Cell<usize>>, VisualTestContext) {
    let sibling_renders = Rc::new(Cell::new(0));
    let renders = sibling_renders.clone();
    let (view, mut cx) = cx.add_window_view(move |_, cx| Harness {
        panel: cx.new(|cx| {
            let mut panel = FilesSidebar::new(cx);
            install(&mut panel, tree);
            panel
        }),
        sibling: cx.new(|_| Sibling(renders)),
    });
    cx.simulate_resize(size(px(400.), px(350.)));
    cx.update(|window, cx| {
        window.draw(cx);
        window.dispatch_mouse_move(point(px(350.), px(300.)), cx);
        window.refresh();
        window.draw(cx);
    });
    let panel = view.read_with(&cx, |view, _| view.panel.clone());
    (panel, sibling_renders, cx)
}

#[gpui::test]
fn panel_hover_repaints_immediately_without_rebuilding_projection(cx: &mut TestAppContext) {
    let (panel, sibling, mut cx) = harness(cx, tree(2_000));
    let cx = &mut cx;
    let first = cx
        .debug_bounds("files-row-workspace\\file-0000.rs")
        .or_else(|| cx.debug_bounds("files-row-workspace/file-0000.rs"))
        .expect("first row");
    let second = cx
        .debug_bounds("files-row-workspace\\file-0001.rs")
        .or_else(|| cx.debug_bounds("files-row-workspace/file-0001.rs"))
        .expect("second row");
    assert_eq!(first.origin.x, px(8.));
    assert_eq!(first.size.width, px(284.));
    assert_eq!(first.size.height, px(28.));
    for (position, repaint) in [
        (point(px(9.), first.center().y), true),
        (point(px(291.), first.center().y), false),
        (point(px(291.), second.center().y), true),
        (point(px(9.), second.center().y), false),
        (point(px(350.), second.center().y), true),
    ] {
        let before = panel.read_with(cx, |panel, _| panel.render_count);
        let sibling_before = sibling.get();
        cx.update(|window, cx| window.dispatch_mouse_move(position, cx));
        cx.run_frame();
        panel.read_with(cx, |panel, _| {
            assert_eq!(panel.render_count - before, usize::from(repaint));
            assert_eq!(panel.projection_count, 0);
        });
        assert_eq!(sibling.get(), sibling_before);
    }
}

#[gpui::test]
fn panel_keyboard_reveals_selection_and_moves_between_parent_and_child(cx: &mut TestAppContext) {
    let mut snapshot = tree(100);
    let root = snapshot.root.clone();
    let dir = root.join("src");
    let child = dir.join("main.rs");
    snapshot
        .children
        .get_mut(&root)
        .unwrap()
        .insert(0, node(dir.clone(), true));
    snapshot
        .children
        .insert(dir.clone(), vec![node(child.clone(), false)]);
    let (panel, _, mut cx) = harness(cx, snapshot);
    let cx = &mut cx;
    cx.update(|window, cx| panel.update(cx, |panel, cx| panel.focus.focus(window, cx)));
    for (keys, expected) in [
        ("home", dir.clone()),
        ("right", dir.clone()),
        ("right", child),
        ("left", dir.clone()),
        ("left", dir.clone()),
        ("end", root.join("file-0099.rs")),
        ("home", dir.clone()),
    ] {
        cx.simulate_keystrokes(keys);
        cx.run_until_parked_with_frame();
        assert_eq!(
            panel.read_with(cx, |panel, _| panel.selected.clone()),
            Some(expected)
        );
    }
    assert!(!panel.read_with(cx, |panel, _| panel.model.is_expanded(&dir)));
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx);
    });
    let first = cx
        .debug_bounds("files-row-workspace\\src")
        .or_else(|| cx.debug_bounds("files-row-workspace/src"))
        .expect("home scrolls back to first row");
    cx.simulate_click(point(px(290.), first.center().y), Modifiers::default());
    cx.run_until_parked_with_frame();
    assert!(panel.read_with(cx, |panel, _| panel.model.is_expanded(&dir)));
}

fn leak(id: String) -> &'static str {
    Box::leak(id.into_boxed_str())
}

fn project_files(root: &str, paths: &[String]) -> crate::terminal::project_files::ProjectFiles {
    crate::terminal::project_files::ProjectFiles {
        root: PathBuf::from(root),
        paths: paths.to_vec(),
        complete: true,
    }
}

fn type_query(cx: &mut VisualTestContext, panel: &Entity<FilesSidebar>, query: &str) {
    cx.update(|window, cx| {
        panel.update(cx, |panel, cx| {
            panel.filter_input.update(cx, |input, cx| {
                input.set_value(query.to_string(), cx);
                input.focus_handle.focus(window, cx);
            });
        })
    });
}

fn settle_search(cx: &mut VisualTestContext) {
    cx.run_until_parked_with_frame();
    cx.advance_clock(super::search::SEARCH_DEBOUNCE);
    cx.run_until_parked_with_frame();
}

fn rel(parts: &[&str]) -> String {
    parts
        .iter()
        .collect::<PathBuf>()
        .to_string_lossy()
        .into_owned()
}

#[gpui::test]
fn project_search_finds_files_of_never_expanded_folders_with_their_parents(
    cx: &mut TestAppContext,
) {
    let (panel, _, mut cx) = harness(cx, tree(20));
    let cx = &mut cx;
    let deep = rel(&["src", "deep", "needle.rs"]);
    panel.update(cx, |panel, _| {
        panel.search.install_files(project_files(
            "workspace",
            &[deep.clone(), rel(&["README.md"]), rel(&["file-0001.rs"])],
        ))
    });
    let before = panel.read_with(cx, |panel, _| panel.model.expanded().clone());

    type_query(cx, &panel, "needle");
    cx.run_until_parked_with_frame();
    assert!(
        panel.read_with(cx, |panel, _| panel.search.hits.is_none()),
        "nothing is searched before the typing pause"
    );
    cx.advance_clock(super::search::SEARCH_DEBOUNCE - std::time::Duration::from_millis(20));
    cx.run_until_parked_with_frame();
    assert!(panel.read_with(cx, |panel, _| panel.search.hits.is_none()));
    cx.advance_clock(std::time::Duration::from_millis(20));
    cx.run_until_parked_with_frame();

    let root = PathBuf::from("workspace");
    panel.read_with(cx, |panel, _| {
        let rows: Vec<(PathBuf, usize, bool)> = all_rows(panel)
            .iter()
            .map(|row| (row.node.path.clone(), row.depth, row.expanded))
            .collect();
        assert_eq!(
            rows,
            vec![
                (root.join("src"), 0, true),
                (root.join("src").join("deep"), 1, true),
                (root.join("src").join("deep").join("needle.rs"), 2, false),
            ]
        );
        let file = &all_rows(panel)[2];
        assert_eq!(&file.label[file.highlights[0].clone()], "needle");
        assert_eq!(
            *panel.model.expanded(),
            before,
            "searching never touches the fold state"
        );
    });

    cx.simulate_keystrokes("escape");
    cx.run_until_parked_with_frame();
    panel.read_with(cx, |panel, _| {
        assert!(panel.query.is_empty());
        assert_eq!(*panel.model.expanded(), before);
        assert_eq!(panel.row_count(), 20, "the tree is back as it was");
    });
}

#[gpui::test]
fn project_search_caps_its_results_and_says_when_more_or_none_match(cx: &mut TestAppContext) {
    let (panel, _, mut cx) = harness(cx, tree(5));
    let cx = &mut cx;
    let many: Vec<String> = (0..250)
        .map(|ix| rel(&["src", &format!("view_{ix:03}.rs")]))
        .collect();
    panel.update(cx, |panel, _| {
        panel
            .search
            .install_files(project_files("workspace", &many))
    });

    type_query(cx, &panel, "view");
    settle_search(cx);
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx);
    });
    panel.read_with(cx, |panel, _| {
        let hits = panel.search.hits.as_ref().expect("results");
        assert_eq!(hits.len(), super::search::SEARCH_RESULT_LIMIT);
        assert!(panel.search.truncated);
        assert_eq!(panel.row_count(), 201, "one folder and 200 files");
    });
    assert!(cx.debug_bounds("files-search-truncated").is_some());

    type_query(cx, &panel, "zzzz");
    settle_search(cx);
    panel.read_with(cx, |panel, _| {
        assert_eq!(panel.row_count(), 0);
        assert!(!panel.search.truncated);
        assert_eq!(panel.empty_message(), "No matching files.");
    });
}

#[gpui::test]
fn a_search_result_that_arrives_after_a_new_keystroke_is_ignored(cx: &mut TestAppContext) {
    let (panel, _, mut cx) = harness(cx, tree(5));
    let cx = &mut cx;
    panel.update(cx, |panel, _| {
        panel.search.install_files(project_files(
            "workspace",
            &[rel(&["alpha.rs"]), rel(&["beta.rs"])],
        ))
    });
    type_query(cx, &panel, "alpha");
    cx.run_until_parked_with_frame();
    panel.update(cx, |panel, cx| {
        let generation = panel.search.generation;
        panel.run_search(generation, cx);
    });
    type_query(cx, &panel, "beta");
    cx.run_until_parked_with_frame();
    assert!(
        panel.read_with(cx, |panel, _| panel.search.hits.is_none()),
        "the alpha result belongs to an older query"
    );
    settle_search(cx);
    panel.read_with(cx, |panel, _| {
        let hits = panel.search.hits.as_ref().expect("results");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].rel, rel(&["beta.rs"]));
    });
}

#[gpui::test]
fn the_search_query_is_capped_at_two_hundred_fifty_six_characters(cx: &mut TestAppContext) {
    let (panel, _, mut cx) = harness(cx, tree(1));
    let cx = &mut cx;
    type_query(cx, &panel, &"a".repeat(300));
    cx.run_until_parked_with_frame();
    panel.read_with(cx, |panel, cx| {
        assert_eq!(
            panel.query.chars().count(),
            super::panel::SEARCH_QUERY_MAX_CHARS
        );
        assert_eq!(
            panel.filter_input.read(cx).value().chars().count(),
            super::panel::SEARCH_QUERY_MAX_CHARS
        );
    });
}

#[gpui::test]
fn panel_discards_pending_projection_on_close_and_keeps_the_latest_search(cx: &mut TestAppContext) {
    let panel = cx.new(|cx| {
        let mut panel = FilesSidebar::new(cx);
        install(&mut panel, tree(200));
        panel
    });
    let hit = |name: &str| super::search::SearchHit {
        rel: name.to_string(),
        highlights: Vec::new(),
    };
    panel.update(cx, |panel, cx| {
        panel.query = "0099".into();
        panel.search.hits = Some(Arc::new(vec![hit("file-0099.rs")]));
        panel.schedule_projection(true, cx);
        panel.deactivate();
    });
    cx.run_until_parked_with_frame();
    assert!(panel.read_with(cx, |panel, _| panel.search_rows.is_none()));
    panel.update(cx, |panel, cx| panel.release_snapshot(cx));
    cx.run_until_parked_with_frame();
    panel.read_with(cx, |panel, _| {
        assert!(!panel.model.root_listing_ready());
        assert_eq!(panel.row_count(), 0);
    });
    panel.update(cx, |panel, cx| {
        install(panel, tree(200));
        panel.query = "0099".into();
        panel.search.hits = Some(Arc::new(vec![hit("file-0099.rs")]));
        panel.schedule_projection(true, cx);
        panel.query = "0001".into();
        panel.search.hits = Some(Arc::new(vec![hit("file-0001.rs")]));
        panel.schedule_projection(false, cx);
    });
    cx.run_until_parked_with_frame();
    panel.read_with(cx, |panel, _| {
        assert_eq!(panel.row_count(), 1);
        assert_eq!(all_rows(panel)[0].label.as_ref(), "file-0001.rs");
        assert!(!panel.pending_reveal);
    });
}

#[gpui::test]
fn the_toolbar_holds_refresh_then_search_then_expand_all(cx: &mut TestAppContext) {
    let (panel, _, mut cx) = harness(cx, tree(3));
    let cx = &mut cx;
    let refresh = cx
        .debug_bounds("files-tree-refresh")
        .expect("refresh button");
    let search = cx
        .debug_bounds("files-sidebar-filter")
        .expect("search field");
    let expand = cx
        .debug_bounds("files-tree-expand-all")
        .expect("expand button");
    assert!(refresh.right() <= search.left());
    assert!(search.right() <= expand.left());
    panel.read_with(cx, |panel, _| {
        assert_eq!(panel.expand_toggle_label(), "Expand all");
    });
    panel.update(cx, |panel, cx| panel.toggle_expand_all(cx));
    panel.read_with(cx, |panel, _| {
        assert_eq!(panel.expand_toggle_label(), "Collapse all");
    });
    panel.update(cx, |panel, cx| panel.toggle_expand_all(cx));
    panel.read_with(cx, |panel, _| {
        assert_eq!(panel.expand_toggle_label(), "Expand all");
        assert_eq!(
            panel.model.expanded().len(),
            1,
            "collapse all keeps only the root"
        );
    });
}

#[gpui::test]
fn an_expanded_folder_without_a_listing_shows_a_loading_indicator_and_a_failed_one_its_error(
    cx: &mut TestAppContext,
) {
    let mut snapshot = tree(2);
    let root = snapshot.root.clone();
    let slow = root.join("slow");
    let broken = root.join("broken");
    let children = snapshot.children.get_mut(&root).expect("root listing");
    children.insert(0, node(slow.clone(), true));
    children.insert(0, node(broken.clone(), true));
    snapshot.expanded.insert(slow.clone());
    snapshot.expanded.insert(broken.clone());
    snapshot.children.insert(broken.clone(), Vec::new());
    snapshot.unreadable.insert(broken.clone());
    let (panel, _, mut cx) = harness(cx, snapshot);
    let cx = &mut cx;
    panel.read_with(cx, |panel, _| {
        let state = |path: &PathBuf| {
            panel
                .row_at(panel.row_index(path).expect("row"))
                .expect("row")
                .state
        };
        assert_eq!(state(&slow), super::projection::DirState::Loading);
        assert_eq!(state(&broken), super::projection::DirState::Failed);
    });
    let id = |prefix: &str, path: &PathBuf| leak(format!("{prefix}{}", path.display()));
    assert!(cx.debug_bounds(id("files-row-loading-", &slow)).is_some());
    assert!(cx.debug_bounds(id("files-row-failed-", &broken)).is_some());
}

#[test]
fn ignored_and_attribute_hidden_entries_are_dimmed_and_dotfiles_are_not() {
    let mut ignored = node(PathBuf::from("w").join("target"), true);
    ignored.is_ignored = true;
    let mut attribute_hidden = node(PathBuf::from("w").join("Thumbs.db"), false);
    attribute_hidden.is_hidden = true;
    let dotfile = node(PathBuf::from("w").join(".editorconfig"), false);
    assert!(super::row::is_dimmed(&ignored));
    assert!(super::row::is_dimmed(&attribute_hidden));
    assert!(!super::row::is_dimmed(&dotfile));
}

#[gpui::test]
fn an_ignored_file_still_opens(cx: &mut TestAppContext) {
    let mut snapshot = tree(1);
    let root = snapshot.root.clone();
    let generated = root.join("generated.log");
    let mut ignored = node(generated.clone(), false);
    ignored.is_ignored = true;
    snapshot
        .children
        .get_mut(&root)
        .expect("root")
        .insert(0, ignored);
    let (panel, _, mut cx) = harness(cx, snapshot);
    let cx = &mut cx;
    let opened = Rc::new(std::cell::RefCell::new(None));
    let sink = opened.clone();
    cx.update(|_, cx| {
        cx.subscribe(&panel, move |_, event, _| {
            if let super::FilesEvent::OpenFile { path, .. } = event {
                *sink.borrow_mut() = Some(path.clone());
            }
        })
        .detach()
    });
    let row = cx
        .debug_bounds(leak(format!("files-row-{}", generated.display())))
        .expect("ignored row");
    cx.simulate_click(row.center(), Modifiers::default());
    cx.run_until_parked_with_frame();
    assert_eq!(opened.borrow().clone(), Some(generated));
}

fn wait_for_reveal(cx: &mut VisualTestContext, panel: &Entity<FilesSidebar>) {
    cx.executor().allow_parking();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while panel.read_with(cx, |panel, _| panel.reveal_task.is_some()) {
        assert!(
            std::time::Instant::now() < deadline,
            "the ignore probe never finished"
        );
        cx.run_until_parked_with_frame();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    cx.run_until_parked_with_frame();
}

fn wait_for(
    cx: &mut VisualTestContext,
    panel: &Entity<FilesSidebar>,
    mut ready: impl FnMut(&FilesSidebar) -> bool,
) {
    cx.executor().allow_parking();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        cx.run_until_parked_with_frame();
        if panel.read_with(cx, |panel, _| ready(panel)) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the files worker never delivered the awaited update"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[gpui::test]
fn refresh_spins_until_the_reread_lands_and_expand_all_stops_at_its_limit(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("temporary directory");
    let root = temp.path().to_path_buf();
    std::fs::write(root.join(".gitignore"), "ignored/\n").expect("ignore rules");
    std::fs::create_dir_all(root.join("ignored").join("inside")).expect("ignored folder");
    let wide = root.join("wide");
    for ix in 0..super::worker::EXPAND_ALL_LIMIT + 5 {
        std::fs::create_dir_all(wide.join(format!("d{ix:04}"))).expect("folder");
    }
    let (panel, _, mut cx) = harness(cx, Snapshot::root_shell(root.clone()));
    let cx = &mut cx;
    let toasts = Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = toasts.clone();
    cx.update(|_, cx| {
        cx.subscribe(&panel, move |_, event, _| {
            if let super::FilesEvent::Toast(message) = event {
                sink.borrow_mut().push(message.clone());
            }
        })
        .detach()
    });
    cx.update(|_, cx| panel.update(cx, |panel, cx| panel.open(root.clone(), Vec::new(), cx)));
    wait_for(cx, &panel, |panel| panel.model.root_listing_ready());

    std::fs::write(root.join("late.txt"), "late").expect("late file");
    panel.update(cx, |panel, cx| panel.refresh(cx));
    assert!(panel.read_with(cx, |panel, _| panel.refreshing));
    wait_for(cx, &panel, |panel| !panel.refreshing);
    wait_for(cx, &panel, |panel| {
        panel.row_index(&root.join("late.txt")).is_some()
    });

    panel.update(cx, |panel, cx| panel.toggle_expand_all(cx));
    wait_for(cx, &panel, |panel| !panel.expanding_all);
    panel.read_with(cx, |panel, _| {
        assert_eq!(
            panel.model.expanded().len() - 1,
            super::worker::EXPAND_ALL_LIMIT
        );
        assert!(!panel.model.is_expanded(&root.join("ignored")));
    });
    assert_eq!(
        toasts.borrow().as_slice(),
        ["Expanded the first 2,000 folders".to_string()]
    );
}

#[cfg(unix)]
fn lock_folder(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).expect("lock");
}

#[cfg(unix)]
fn unlock_folder(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("unlock");
}

#[cfg(windows)]
fn lock_folder(path: &std::path::Path) {
    let status = std::process::Command::new("icacls")
        .arg(path)
        .args(["/deny", "*S-1-1-0:(OI)(CI)(RD)"])
        .stdout(std::process::Stdio::null())
        .status()
        .expect("icacls runs");
    assert!(status.success(), "icacls /deny exited with {status}");
}

#[cfg(windows)]
fn unlock_folder(path: &std::path::Path) {
    let status = std::process::Command::new("icacls")
        .arg(path)
        .args(["/remove:d", "*S-1-1-0"])
        .stdout(std::process::Stdio::null())
        .status()
        .expect("icacls runs");
    assert!(status.success(), "icacls /remove:d exited with {status}");
}

#[gpui::test]
fn a_folder_that_fails_to_load_retries_on_click(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("temporary directory");
    let root = temp.path().to_path_buf();
    let locked = root.join("locked");
    std::fs::create_dir(&locked).expect("folder");
    std::fs::write(locked.join("inside.txt"), "x").expect("file");
    lock_folder(&locked);
    if std::fs::read_dir(&locked).is_ok() {
        unlock_folder(&locked);
        return;
    }
    let (panel, _, mut cx) = harness(cx, Snapshot::root_shell(root.clone()));
    let cx = &mut cx;
    cx.update(|_, cx| {
        panel.update(cx, |panel, cx| {
            panel.open(root.clone(), vec![locked.clone()], cx)
        })
    });
    wait_for(cx, &panel, |panel| {
        panel.row_index(&locked).is_some_and(|ix| {
            panel
                .row_at(ix)
                .is_some_and(|row| row.state == super::projection::DirState::Failed)
        })
    });
    unlock_folder(&locked);
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx);
    });
    let row = cx
        .debug_bounds(leak(format!("files-row-{}", locked.display())))
        .expect("failed row");
    cx.simulate_click(row.center(), Modifiers::default());
    wait_for(cx, &panel, |panel| {
        panel.row_index(&locked.join("inside.txt")).is_some()
    });
    assert!(panel.read_with(cx, |panel, _| panel.model.is_expanded(&locked)));
}

#[gpui::test]
fn revealing_the_active_file_expands_its_parents_clears_the_search_and_keeps_focus(
    cx: &mut TestAppContext,
) {
    let mut snapshot = tree(300);
    let root = snapshot.root.clone();
    let src = root.join("src");
    let file = src.join("deep.rs");
    snapshot
        .children
        .get_mut(&root)
        .expect("root")
        .push(node(src.clone(), true));
    snapshot
        .children
        .insert(src.clone(), vec![node(file.clone(), false)]);
    let (panel, _, mut cx) = harness(cx, snapshot);
    let cx = &mut cx;
    panel.update(cx, |panel, _| {
        panel
            .search
            .install_files(project_files("workspace", &[rel(&["file-0001.rs"])]))
    });
    type_query(cx, &panel, "0001");
    settle_search(cx);
    cx.update(|window, cx| window.blur(cx));
    assert!(!panel.read_with(cx, |panel, _| panel.query.is_empty()));

    cx.update(|_, cx| panel.update(cx, |panel, cx| panel.reveal_file(&file, cx)));
    wait_for_reveal(cx, &panel);

    cx.update(|window, cx| {
        let panel = panel.read(cx);
        assert!(panel.query.is_empty());
        assert!(panel.filter_input.read(cx).value().is_empty());
        assert!(panel.model.is_expanded(&src));
        assert!(!panel.model.is_expanded(&file), "a file is never expanded");
        assert_eq!(panel.selected.as_deref(), Some(file.as_path()));
        assert!(panel.reveal_target.is_none(), "the reveal has landed");
        assert!(
            !panel.focus.is_focused(window),
            "revealing never takes focus"
        );
    });

    panel.update(cx, |panel, cx| {
        panel.selected = Some(root.join("file-0000.rs"));
        panel.refresh(cx);
        panel.schedule_projection(false, cx);
    });
    cx.run_until_parked_with_frame();
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.selected.clone()),
        Some(root.join("file-0000.rs")),
        "a refresh does not replay the last reveal"
    );

    let outside = PathBuf::from("elsewhere").join("main.rs");
    let expanded = panel.read_with(cx, |panel, _| panel.model.expanded().clone());
    cx.update(|_, cx| panel.update(cx, |panel, cx| panel.reveal_file(&outside, cx)));
    wait_for_reveal(cx, &panel);
    panel.read_with(cx, |panel, _| {
        assert_eq!(*panel.model.expanded(), expanded);
        assert_eq!(panel.selected, Some(root.join("file-0000.rs")));
    });
}

#[gpui::test]
fn the_active_file_is_revealed_once_so_each_frame_keeps_the_search_and_the_collapses(
    cx: &mut TestAppContext,
) {
    let mut snapshot = tree(300);
    let root = snapshot.root.clone();
    let src = root.join("src");
    let file = src.join("deep.rs");
    let other = root.join("file-0002.rs");
    snapshot
        .children
        .get_mut(&root)
        .expect("root")
        .push(node(src.clone(), true));
    snapshot
        .children
        .insert(src.clone(), vec![node(file.clone(), false)]);
    let (panel, _, mut cx) = harness(cx, snapshot);
    let cx = &mut cx;
    panel.update(cx, |panel, _| {
        panel
            .search
            .install_files(project_files("workspace", &[rel(&["file-0001.rs"])]))
    });
    cx.update(|_, cx| panel.update(cx, |panel, cx| panel.reveal_file(&file, cx)));
    wait_for_reveal(cx, &panel);
    assert!(panel.read_with(cx, |panel, _| panel.model.is_expanded(&src)));

    type_query(cx, &panel, "0001");
    settle_search(cx);
    cx.update(|_, cx| panel.update(cx, |panel, cx| panel.reveal_file(&file, cx)));
    wait_for_reveal(cx, &panel);
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.query.clone()),
        "0001",
        "a repeated reveal keeps the search"
    );

    cx.update(|window, cx| {
        panel.update(cx, |panel, cx| panel.clear_files_filter(window, cx));
    });
    cx.update(|_, cx| panel.update(cx, |panel, cx| panel.toggle_dir(&src, cx)));
    cx.update(|_, cx| panel.update(cx, |panel, cx| panel.reveal_file(&file, cx)));
    wait_for_reveal(cx, &panel);
    assert!(
        !panel.read_with(cx, |panel, _| panel.model.is_expanded(&src)),
        "a repeated reveal keeps the folder the user collapsed"
    );

    cx.update(|_, cx| panel.update(cx, |panel, cx| panel.reveal_file(&other, cx)));
    wait_for_reveal(cx, &panel);
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.selected.clone()),
        Some(other),
        "a newly active file is revealed"
    );
}

#[test]
fn search_rows_keep_folders_that_differ_only_by_case_apart() {
    let snapshot = Snapshot::root_shell(PathBuf::from("workspace"));
    let root = snapshot.root.clone();
    let hits = [
        super::search::SearchHit {
            rel: rel(&["Docs", "a.md"]),
            highlights: Vec::new(),
        },
        super::search::SearchHit {
            rel: rel(&["docs", "b.md"]),
            highlights: Vec::new(),
        },
    ];
    let projection = SearchRows::build(&root, &hits, &GitStatuses::default());
    let paths: Vec<PathBuf> = projection
        .rows
        .iter()
        .map(|row| row.node.path.clone())
        .collect();
    assert_eq!(
        paths,
        vec![
            root.join("Docs"),
            root.join("Docs").join("a.md"),
            root.join("docs"),
            root.join("docs").join("b.md"),
        ]
    );
}

#[gpui::test]
fn an_ignored_active_file_is_never_revealed(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("temporary directory");
    let root = temp.path().to_path_buf();
    std::fs::write(root.join(".gitignore"), "target/\n").expect("ignore rules");
    let target = root.join("target");
    let built = target.join("debug").join("app.d");
    std::fs::create_dir_all(built.parent().expect("parent")).expect("target tree");
    std::fs::write(&built, "").expect("file");
    let mut snapshot = Snapshot::root_shell(root.clone());
    let mut ignored = node(target.clone(), true);
    ignored.is_ignored = true;
    snapshot.children.insert(root.clone(), vec![ignored]);
    let (panel, _, mut cx) = harness(cx, snapshot);
    let cx = &mut cx;
    cx.update(|_, cx| panel.update(cx, |panel, cx| panel.reveal_file(&built, cx)));
    wait_for_reveal(cx, &panel);
    panel.read_with(cx, |panel, _| {
        assert!(!panel.model.is_expanded(&target));
        assert_ne!(panel.selected.as_deref(), Some(built.as_path()));
    });
}

#[test]
fn projection_stamps_git_status_onto_files_and_their_parent_directories() {
    let mut snapshot = tree(2);
    let root = snapshot.root.clone();
    let dir = root.join("src");
    let child = dir.join("main.rs");
    snapshot
        .children
        .get_mut(&root)
        .unwrap()
        .insert(0, node(dir.clone(), true));
    snapshot
        .children
        .insert(dir.clone(), vec![node(child.clone(), false)]);
    snapshot.expanded.insert(dir.clone());
    let git = GitStatuses::parse(&root, "", b" M src/main.rs\0");

    let model = snapshot.model();
    let rows: Vec<FileRow> = model
        .rows(0..model.row_count())
        .into_iter()
        .map(|row| FileRow::from_ref(row, &git))
        .collect();

    let status = |path: &PathBuf| {
        rows.iter()
            .find(|row| &row.node.path == path)
            .expect("row")
            .status
    };
    assert_eq!(status(&child).worktree.modified, 1);
    assert_eq!(status(&dir).worktree.modified, 1);
    assert!(status(&root.join("file-0000.rs")).is_unchanged());
}

#[test]
fn projection_keeps_selection_on_insert_and_recovers_visible_ancestor_on_collapse() {
    let mut snapshot = tree(3);
    let root = snapshot.root.clone();
    let selected = root.join("file-0001.rs");
    snapshot
        .children
        .get_mut(&root)
        .unwrap()
        .insert(0, node(root.join("a.rs"), false));
    let projection = snapshot.model();
    assert_eq!(
        projection.reconcile_selection(Some(&selected), 1),
        Some(selected)
    );
    let dir = root.join("src");
    snapshot
        .children
        .get_mut(&root)
        .unwrap()
        .insert(0, node(dir.clone(), true));
    let projection = snapshot.model();
    assert_eq!(
        projection.reconcile_selection(Some(&dir.join("nested/main.rs")), 3),
        Some(dir)
    );
    assert_eq!(
        projection.reconcile_selection(Some(&root.join("removed.rs")), 99),
        Some(root.join("file-0002.rs"))
    );
}

#[test]
fn the_tree_width_follows_the_pointer_within_its_bounds_and_spares_the_content() {
    use super::{FILES_TREE_DEFAULT_WIDTH, files_tree_fit};
    assert_eq!(files_tree_fit(300., 1200.), 300.);
    assert_eq!(files_tree_fit(100., 1200.), 160.);
    assert_eq!(files_tree_fit(900., 1200.), 560.);
    assert_eq!(
        files_tree_fit(400., 600.),
        344.,
        "the content keeps 256 px beside the tree"
    );
    assert_eq!(
        files_tree_fit(400., 300.),
        160.,
        "a dock too narrow for both keeps the tree at its minimum"
    );
    assert_eq!(files_tree_fit(f32::NAN, 1200.), FILES_TREE_DEFAULT_WIDTH);
}

#[test]
fn the_tree_handle_steps_by_sixteen_and_jumps_to_its_bounds() {
    use super::{FilesTreeStep, stepped_files_tree_width};
    let step = |key| FilesTreeStep::from_key(key).expect("bound key");
    assert_eq!(stepped_files_tree_width(256., step("left")), 272.);
    assert_eq!(stepped_files_tree_width(256., step("right")), 240.);
    assert_eq!(stepped_files_tree_width(256., step("home")), 160.);
    assert_eq!(stepped_files_tree_width(256., step("end")), 560.);
    assert_eq!(stepped_files_tree_width(552., step("left")), 560.);
    assert_eq!(stepped_files_tree_width(168., step("right")), 160.);
    assert_eq!(FilesTreeStep::from_key("up"), None);
}

#[gpui::test]
fn an_unreadable_root_offers_a_retry_instead_of_an_empty_tree(cx: &mut TestAppContext) {
    let mut snapshot = Snapshot::root_shell(PathBuf::from("workspace"));
    snapshot
        .children
        .insert(PathBuf::from("workspace"), Vec::new());
    snapshot.unreadable.insert(PathBuf::from("workspace"));
    let (_panel, _, mut cx) = harness(cx, snapshot);
    let cx = &mut cx;
    assert!(
        cx.debug_bounds("files-sidebar-retry").is_some(),
        "the Retry button is shown"
    );
}

#[gpui::test]
fn revealing_a_folder_expands_its_ancestors_and_selects_it(cx: &mut TestAppContext) {
    let mut snapshot = tree(400);
    let root = snapshot.root.clone();
    let src = root.join("src");
    let inner = src.join("inner");
    snapshot
        .children
        .get_mut(&root)
        .unwrap()
        .push(node(src.clone(), true));
    snapshot
        .children
        .insert(src.clone(), vec![node(inner.clone(), true)]);
    snapshot
        .children
        .insert(inner.clone(), vec![node(inner.join("deep.rs"), false)]);
    let (panel, _, mut cx) = harness(cx, snapshot);
    let cx = &mut cx;
    assert!(!panel.read_with(cx, |panel, _| panel.model.is_expanded(&src)));

    cx.update(|_, cx| panel.update(cx, |panel, cx| panel.reveal_dir(&inner, cx)));
    cx.run_until_parked_with_frame();

    panel.read_with(cx, |panel, _| {
        assert!(panel.model.is_expanded(&src));
        assert!(panel.model.is_expanded(&inner));
        assert_eq!(panel.selected.as_deref(), Some(inner.as_path()));
        assert!(panel.reveal_target.is_none(), "the reveal has landed");
        assert!(panel.row_index(&inner).is_some());
    });

    let outside = PathBuf::from("elsewhere").join("dir");
    cx.update(|_, cx| panel.update(cx, |panel, cx| panel.reveal_dir(&outside, cx)));
    cx.run_until_parked_with_frame();
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.selected.clone()),
        Some(inner),
        "a folder outside the tree leaves the selection alone"
    );
}

#[test]
fn the_project_search_walk_skips_what_git_ignores() {
    let temp = tempfile::tempdir().expect("temporary directory");
    let root = temp.path().to_path_buf();
    crate::git_fixture::init(&root);
    std::fs::write(root.join(".gitignore"), "target/\n").expect("ignore rules");
    std::fs::create_dir_all(root.join("target").join("debug")).expect("target");
    std::fs::write(root.join("target").join("debug").join("needle.rs"), "").expect("ignored");
    std::fs::create_dir_all(root.join("src").join("deep")).expect("src");
    std::fs::write(root.join("src").join("deep").join("needle.rs"), "").expect("kept");
    let files = super::search::walk_for_test(&root).expect("walked");
    let (hits, truncated) = super::search::rank_hits(&files, "needle");
    assert!(!truncated);
    assert_eq!(
        hits.iter().map(|hit| hit.rel.clone()).collect::<Vec<_>>(),
        vec![rel(&["src", "deep", "needle.rs"])]
    );
}

#[gpui::test]
fn a_burst_of_disk_changes_applies_only_the_changed_entries_and_builds_only_the_shown_rows(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("temporary directory");
    let root = temp.path().to_path_buf();
    let big = root.join("big");
    let other = root.join("other");
    std::fs::create_dir_all(&big).expect("big folder");
    std::fs::create_dir_all(&other).expect("other folder");
    std::fs::File::create(other.join("kept.rs")).expect("kept file");
    const FILES: usize = 200;
    const CHURN: usize = FILES / 4;
    for ix in 0..FILES {
        std::fs::File::create(big.join(format!("file_{ix:04}.rs"))).expect("file");
    }
    let (panel, _, mut cx) = harness(cx, Snapshot::root_shell(root.clone()));
    let cx = &mut cx;
    cx.update(|_, cx| {
        panel.update(cx, |panel, cx| {
            panel.open(root.clone(), vec![big.clone(), other.clone()], cx)
        })
    });
    wait_for(cx, &panel, |panel| panel.row_count() == 2 + FILES + 1);
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx);
    });
    let built = panel.read_with(cx, |panel, _| panel.rows_built.get());
    assert!(
        (1..=64).contains(&built),
        "one frame of {} rows built {built} rows",
        2 + FILES + 1
    );
    let (counted, other_listing) = panel.read_with(cx, |panel, _| {
        (
            panel.model.counted_entries,
            panel.model.listing_ptr(&other).expect("other listing"),
        )
    });

    for ix in (0..FILES).step_by(4) {
        std::fs::remove_file(big.join(format!("file_{ix:04}.rs"))).expect("remove");
    }
    for ix in 0..CHURN {
        std::fs::File::create(big.join(format!("new_{ix:04}.rs"))).expect("create");
    }
    wait_for(cx, &panel, |panel| {
        panel
            .row_index(&big.join(format!("new_{:04}.rs", CHURN - 1)))
            .is_some()
            && panel
                .row_index(&big.join(format!("file_{:04}.rs", FILES - 4)))
                .is_none()
            && panel.row_count() == 2 + FILES + 1
    });
    panel.read_with(cx, |panel, _| {
        assert_eq!(
            panel.model.counted_entries - counted,
            CHURN,
            "only the created entries get a fresh visible count"
        );
        assert_eq!(
            panel.model.listing_ptr(&other),
            Some(other_listing),
            "an untouched folder keeps the listing it was given"
        );
        assert_eq!(panel.row_index(&big.join("file_0001.rs")), Some(1));
        assert_eq!(
            panel.row_index(&big.join("new_0000.rs")),
            Some(1 + FILES - CHURN)
        );
    });
}

fn tree_offset(panel: &Entity<FilesSidebar>, cx: &mut VisualTestContext) -> f32 {
    panel.read_with(cx, |panel, _| {
        -f32::from(panel.scroll.0.borrow().base_handle.offset().y)
    })
}

fn advance_tree(panel: &Entity<FilesSidebar>, cx: &mut VisualTestContext, wait_ms: u64) {
    cx.update(|window, cx| {
        let panel = panel.read(cx);
        panel.smooth.advance_at(
            &panel.scroll,
            std::time::Instant::now() + std::time::Duration::from_millis(wait_ms),
            window.scale_factor(),
        );
    });
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx);
    });
}

fn gliding_tree(cx: &mut TestAppContext, rows: usize) -> (Entity<FilesSidebar>, VisualTestContext) {
    let (panel, _, cx) = harness(cx, tree(rows));
    panel.read_with(&cx, |panel, _| {
        panel
            .smooth
            .clone()
            .on_platform(paneflow_scroll::Platform::LinuxX11);
        panel.smooth.force_reduce_motion(false);
    });
    (panel, cx)
}

fn three_tree_lines(cx: &mut VisualTestContext) -> f32 {
    cx.update(|window, _| {
        let scale = window.scale_factor();
        (3. * f32::from(window.line_height()) * scale).round() / scale
    })
}

fn wheel_over_tree(cx: &mut VisualTestContext, lines: f32) {
    cx.simulate_event(gpui::ScrollEvent {
        position: point(px(150.), px(200.)),
        delta: gpui::ScrollDelta::Lines(point(0., lines)),
        ..Default::default()
    });
}

#[gpui::test]
fn files_paint_a_slim_thumb_without_a_track_border(cx: &mut TestAppContext) {
    let (_panel, mut cx) = gliding_tree(cx, 2_000);
    let cx = &mut cx;
    draw(cx);
    cx.update(|window, _| {
        let scale = window.scale_factor();
        let color = crate::theme::active_palette().scrollbar_bar_color;
        assert!(window.painted_quads().iter().any(|q| {
            q.background == gpui::Background::from(color)
                && q.bounds.size.width.0 == 6. * scale
                && q.bounds.size.height.0 == 32. * scale
                && q.corner_radii.top_left.0 == 2. * scale
                && q.border_widths.left.0 == 0.
        }));
    });
}

#[gpui::test]
fn a_notch_over_the_tree_glides_and_rests_on_a_device_pixel(cx: &mut TestAppContext) {
    let (panel, mut cx) = gliding_tree(cx, 2_000);
    let cx = &mut cx;
    let notch = three_tree_lines(cx);
    assert!(
        notch > 60.,
        "a notch moves three lines of the tree: {notch}"
    );
    wheel_over_tree(cx, -3.);
    let first = tree_offset(&panel, cx);
    assert!(
        first < notch,
        "the notch glides instead of jumping: {first}"
    );
    assert!(panel.read_with(cx, |panel, _| panel.smooth.is_moving()));
    advance_tree(&panel, cx, 30);
    let mid = tree_offset(&panel, cx);
    assert!(mid > first && mid < notch, "{first} then {mid}");
    advance_tree(&panel, cx, 5_000);
    let rest = tree_offset(&panel, cx);
    assert_eq!(rest, notch);
    let scale = cx.update(|window, _| window.scale_factor());
    assert_eq!(rest * scale, (rest * scale).round());
}

#[gpui::test]
fn a_keyboard_reveal_during_a_glide_moves_the_tree_at_once(cx: &mut TestAppContext) {
    let (panel, mut cx) = gliding_tree(cx, 2_000);
    let cx = &mut cx;
    cx.update(|window, cx| panel.update(cx, |panel, cx| panel.focus.focus(window, cx)));
    wheel_over_tree(cx, -30.);
    advance_tree(&panel, cx, 16);
    assert!(panel.read_with(cx, |panel, _| panel.smooth.is_moving()));
    cx.simulate_keystrokes("end");
    cx.run_until_parked_with_frame();
    draw(cx);
    draw(cx);
    let revealed = tree_offset(&panel, cx);
    assert!(
        revealed > 10_000.,
        "the last row is revealed at once: {revealed}"
    );
    assert!(!panel.read_with(cx, |panel, _| panel.smooth.is_moving()));
    advance_tree(&panel, cx, 5_000);
    assert_eq!(tree_offset(&panel, cx), revealed);
}

#[gpui::test]
fn a_tree_that_shrinks_under_a_glide_clamps_without_panicking(cx: &mut TestAppContext) {
    let (panel, mut cx) = gliding_tree(cx, 2_000);
    let cx = &mut cx;
    wheel_over_tree(cx, -30.);
    advance_tree(&panel, cx, 16);
    panel.update(cx, |panel, cx| {
        install(panel, tree(3));
        cx.notify();
    });
    draw(cx);
    advance_tree(&panel, cx, 32);
    draw(cx);
    advance_tree(&panel, cx, 5_000);
    draw(cx);
    let max = panel.read_with(cx, |panel, _| {
        f32::from(panel.scroll.0.borrow().base_handle.max_offset().y)
    });
    assert!(tree_offset(&panel, cx) <= max.max(0.));
    assert!(!panel.read_with(cx, |panel, _| panel.smooth.is_moving()));
}

#[gpui::test]
fn reduce_motion_makes_the_tree_jump(cx: &mut TestAppContext) {
    let (panel, mut cx) = gliding_tree(cx, 2_000);
    let cx = &mut cx;
    panel.read_with(cx, |panel, _| panel.smooth.force_reduce_motion(true));
    let notch = three_tree_lines(cx);
    wheel_over_tree(cx, -3.);
    assert_eq!(tree_offset(&panel, cx), notch);
    assert!(!panel.read_with(cx, |panel, _| panel.smooth.is_moving()));
}
