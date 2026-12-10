use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{App, AppContext as _, Context, Entity, PlatformInput, Window, WindowHandle};
use paneflow_api::methods::debug::{ReplayView, ScrollReplayParams, ScrollReplayed};

use super::registry::Call;
use super::{IpcReply, JsonRpcError};
use crate::PaneFlowApp;
use crate::widgets::scrollbar::ScrollableHandle;
use crate::widgets::smooth_scroll::SmoothScroll;

const RETURN_TO_BOTTOM_SETTLE: Duration = Duration::from_millis(250);
const VIEW_READY_TIMEOUT: Duration = Duration::from_secs(8);
const VIEW_READY_POLL: Duration = Duration::from_millis(50);
const VIEW_READY_SETTLE: Duration = Duration::from_millis(600);

type ReplayScroll = (Box<dyn ScrollableHandle>, SmoothScroll);

fn boxed<H: ScrollableHandle + 'static>((handle, smooth): (H, SmoothScroll)) -> ReplayScroll {
    (Box::new(handle), smooth)
}

fn center_of(handle: &dyn ScrollableHandle) -> Option<gpui::Point<gpui::Pixels>> {
    let viewport = handle.viewport();
    (viewport.size.height > gpui::px(0.) && viewport.size.width > gpui::px(0.))
        .then(|| viewport.center())
}

fn settings_section_named(name: &str) -> Option<crate::SettingsSection> {
    use crate::SettingsSection as Section;
    Some(match name {
        "general" => Section::General,
        "appearance" => Section::Appearance,
        "shortcuts" => Section::Shortcuts,
        "terminal" => Section::Terminal,
        "editor" => Section::Editor,
        "agents" => Section::Agents,
        "usage" => Section::Usage,
        "workspaces" => Section::Workspaces,
        "spaces" => Section::Spaces,
        "worktrees" => Section::Worktrees,
        _ => return None,
    })
}

impl PaneFlowApp {
    fn markdown_view_for(
        &self,
        path: &Path,
        cx: &App,
    ) -> Option<Entity<crate::markdown::MarkdownView>> {
        self.markdown_surfaces()
            .find(|view| view.read(cx).path == path)
            .cloned()
    }

    fn code_view_for(
        &self,
        path: Option<&Path>,
        cx: &App,
    ) -> Option<Entity<crate::app::diff_dock::code::view::CodeView>> {
        self.diff_dock.diff_tabs.iter().find_map(|tab| match tab {
            crate::app::diff_dock::DiffDockTab::File(view)
                if path.is_none_or(|path| view.read(cx).path() == path) =>
            {
                Some(view.clone())
            }
            _ => None,
        })
    }

    fn replay_scroll(
        &self,
        view: ReplayView,
        open: Option<&Path>,
        cx: &App,
    ) -> Option<ReplayScroll> {
        match view {
            ReplayView::Terminal => None,
            ReplayView::Markdown => self
                .markdown_view_for(open?, cx)
                .map(|view| boxed(view.read(cx).replay_scroll())),
            ReplayView::Code => self
                .code_view_for(open, cx)
                .map(|view| boxed(view.read(cx).replay_scroll())),
            ReplayView::Diff => (self.diff_dock.open
                && matches!(
                    self.diff_dock.diff_tabs.get(self.diff_dock.diff_active_tab),
                    Some(crate::app::diff_dock::DiffDockTab::Changes)
                ))
            .then(|| boxed((self.diff_dock.scroll.clone(), self.diff_dock.smooth.clone()))),
            ReplayView::Files => (self.files_sidebar_open && self.diff_dock.open)
                .then(|| boxed(self.files_sidebar.read(cx).replay_scroll())),
            ReplayView::Settings => self
                .settings_section
                .is_some_and(|section| !section.owns_its_scroll())
                .then(|| boxed((self.settings_scroll.clone(), self.settings_glide.clone()))),
            ReplayView::Shortcuts => (self.settings_section
                == Some(crate::SettingsSection::Shortcuts))
            .then(|| boxed((self.shortcut_list.clone(), self.shortcut_scroll.clone()))),
        }
    }

    fn open_replay_view(
        &mut self,
        view: ReplayView,
        open: Option<&Path>,
        terminal: &Entity<crate::terminal::TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.replay_scroll(view, open, cx).is_some() {
            return Ok(());
        }
        match view {
            ReplayView::Terminal => {}
            ReplayView::Markdown => {
                let path = open.ok_or("a markdown replay needs `open`: the file to show")?;
                self.open_markdown_in_pane(terminal, path.to_path_buf(), cx);
            }
            ReplayView::Code => {
                let path = open.ok_or("a code replay needs `open`: the file to show")?;
                let root = path
                    .parent()
                    .map_or_else(|| PathBuf::from("/"), Path::to_path_buf);
                self.open_file_in_diff_dock(path.to_path_buf(), root, window, cx);
            }
            ReplayView::Diff => {
                let repository =
                    open.ok_or("a diff replay needs `open`: the repository to diff")?;
                if self.settings_section.is_some() {
                    self.close_settings(cx);
                }
                self.diff_dock.picker = false;
                self.diff_dock.picked = true;
                self.open_diff_changes_tab(cx);
                self.open_diff_dock_panel(repository.to_string_lossy().into_owned(), cx);
            }
            ReplayView::Files => {
                self.handle_toggle_files_sidebar(&crate::ToggleFilesSidebar, window, cx);
            }
            ReplayView::Settings | ReplayView::Shortcuts => {
                let section = match (view, open) {
                    (ReplayView::Shortcuts, _) => crate::SettingsSection::Shortcuts,
                    (_, Some(name)) => settings_section_named(&name.to_string_lossy())
                        .ok_or_else(|| format!("{} names no settings section", name.display()))?,
                    (_, None) => crate::SettingsSection::General,
                };
                self.open_settings_at(section, window, cx);
            }
        }
        cx.notify();
        Ok(())
    }

    pub(super) fn debug_scroll_replay_reply(
        &mut self,
        call: Call<'_, ScrollReplayParams>,
        cx: &mut Context<Self>,
    ) -> IpcReply {
        let ready = |error: JsonRpcError| IpcReply::Ready(error.into_value());
        let ScrollReplayParams {
            surface_id,
            events,
            from_bottom,
            view,
            open,
            ..
        } = call.params;
        let view = view.unwrap_or_default();
        let open = open.map(PathBuf::from);
        if let Err(message) = crate::scroll_probe::replay_bounds(&events) {
            return ready(JsonRpcError::invalid_params(message));
        }
        let Some(terminal) = self.terminal_for_surface(surface_id) else {
            return ready(JsonRpcError::invalid_params(format!(
                "surface {surface_id} not found; surface.list names the terminal surfaces"
            )));
        };
        if let Err(error) = self.authorize_surface_write(call.raw, surface_id, cx) {
            return ready(error);
        }
        let Some(window) = cx
            .windows()
            .into_iter()
            .find_map(|handle| handle.downcast::<PaneFlowApp>())
        else {
            return ready(JsonRpcError::internal("no Paneflow window is open"));
        };
        let app = cx.entity();
        IpcReply::Async(cx.spawn(async move |_, cx: &mut gpui::AsyncApp| {
            let target =
                match prepare_view(view, open.as_deref(), &app, &terminal, window, cx).await {
                    Ok(target) => target,
                    Err(message) => return JsonRpcError::invalid_params(message).into_value(),
                };
            if from_bottom.unwrap_or(false) {
                match &target {
                    Some((handle, smooth)) => smooth.rest_at_end(handle.as_ref()),
                    None => {
                        terminal.update(cx, |view, cx| view.return_to_live_bottom_for_replay(cx));
                    }
                }
                app.update(cx, |_, cx| cx.notify());
                cx.background_executor()
                    .timer(RETURN_TO_BOTTOM_SETTLE)
                    .await;
            }
            let center = match &target {
                Some((handle, _)) => center_of(handle.as_ref()),
                None => terminal.read_with(cx, |view, _| view.scroll_replay_point()),
            };
            let Some(center) = center else {
                return JsonRpcError::invalid_params(format!(
                    "surface {surface_id} has not been drawn; show it before replaying"
                ))
                .into_value();
            };
            let probe_surface = target.as_ref().map(|(_, smooth)| smooth.probe_surface());
            let start_px = target
                .as_ref()
                .map(|(handle, _)| SmoothScroll::position(handle.as_ref()));
            let start = Instant::now();
            let mut dispatched = 0;
            for event in &events {
                let due = start + Duration::from_micros(event.t_us);
                let now = Instant::now();
                if due > now {
                    let wait = due - now;
                    cx.background_executor()
                        .spawn(async move { std::thread::sleep(wait) })
                        .await;
                }
                let input = crate::scroll_probe::replay_scroll_event(event, center);
                let delivered = cx.update_window(window.into(), |_, window, cx| {
                    window.dispatch_event(PlatformInput::Scroll(input), cx);
                });
                if delivered.is_err() {
                    break;
                }
                dispatched += 1;
            }
            let replayed = ScrollReplayed {
                surface_id,
                dispatched,
                started_us: crate::scroll_probe::since_epoch_us(start),
                finished_us: crate::scroll_probe::since_epoch_us(Instant::now()),
                probe_surface,
                start_px,
                line_px: target.as_ref().map(|(_, smooth)| smooth.line_px()),
            };
            serde_json::to_value(replayed).unwrap_or_else(|error| {
                JsonRpcError::internal(format!("the replay result did not serialize: {error}"))
                    .into_value()
            })
        }))
    }
}

async fn prepare_view(
    view: ReplayView,
    open: Option<&Path>,
    app: &Entity<PaneFlowApp>,
    terminal: &Entity<crate::terminal::TerminalView>,
    window: WindowHandle<PaneFlowApp>,
    cx: &mut gpui::AsyncApp,
) -> Result<Option<ReplayScroll>, String> {
    if view == ReplayView::Terminal {
        return Ok(None);
    }
    window
        .update(cx, |app, window, cx| {
            app.open_replay_view(view, open, terminal, window, cx)
        })
        .map_err(|error| format!("the Paneflow window is gone: {error}"))??;
    let deadline = Instant::now() + VIEW_READY_TIMEOUT;
    loop {
        let shown = app.read_with(cx, |app, cx| app.replay_scroll(view, open, cx));
        let seen = shown
            .as_ref()
            .map(|(handle, _)| (handle.viewport().size, handle.max_offset().y));
        if let Some((handle, smooth)) = shown
            && center_of(handle.as_ref()).is_some()
            && handle.max_offset().y > gpui::px(0.)
        {
            cx.background_executor().timer(VIEW_READY_SETTLE).await;
            return Ok(Some((handle, smooth)));
        }
        if Instant::now() >= deadline {
            let state = seen.map_or_else(
                || "it is not shown".to_string(),
                |(size, max)| format!("its viewport is {size:?} and it scrolls {max:?}"),
            );
            return Err(format!(
                "the {view:?} view did not show scrollable content within {} s: {state}",
                VIEW_READY_TIMEOUT.as_secs()
            ));
        }
        app.update(cx, |_, cx| cx.notify());
        cx.background_executor().timer(VIEW_READY_POLL).await;
    }
}
