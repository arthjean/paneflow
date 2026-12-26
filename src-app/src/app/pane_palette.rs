use gpui::{
    AnyElement, ClickEvent, Context, CursorStyle, Div, Entity, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, MouseUpEvent, ParentElement, Role, ScrollHandle,
    SharedString, Stateful, Styled, Toggled, WeakEntity, Window, deferred, div, prelude::*, px,
    svg,
};
use paneflow_config::schema::{ButtonCommand, PaneFlowConfig, TerminalSurfaceProfile};

use crate::PaneFlowApp;
use crate::agent_launcher::AgentLaunch;
use crate::app::workspace_ops::SurfaceLaunch;
use crate::layout::SplitDirection;
use crate::pane_group::PaneGroup;
use crate::settings::components::{
    menu_divider_color, menu_row, select_item, select_menu, with_alpha,
};
use crate::ui_primitives::action_menu::MenuGlyph;
use crate::ui_primitives::squircle::squircle_fill;
use crate::ui_primitives::{AccessibleControlExt, squircle_skin};
use crate::widgets::text_input::TextInput;

pub(crate) const PALETTE_TITLE: &str = "New pane";
pub(crate) const PALETTE_TAB_TITLE: &str = "New tab";
pub(crate) const SHELL_PRESET_LABEL: &str = "Terminal";
const NEW_BRANCH_TITLE: &str = "New branch";
const NEW_BRANCH_ROW: &str = "New branch…";

const PICKER_WIDTH: f32 = 260.0;

pub(crate) enum PalettePlacement {
    Tab {
        tab_id: u64,
    },
    Split {
        target: WeakEntity<PaneGroup>,
        direction: SplitDirection,
    },
}

#[derive(Clone)]
enum BranchTarget {
    Branch(String),
    Checkout(std::path::PathBuf),
}

struct BranchOption {
    target: BranchTarget,
    label: String,
    selected: bool,
    needs_checkout: bool,
}

#[derive(Debug, Clone)]
pub(crate) enum PresetSource {
    Shell,
    Catalog(Box<crate::app::surface_creator::SurfaceChoice>),
    RemoteTerminal(String),
    Agent(AgentLaunch),
    Custom(ButtonCommand),
    Listed(paneflow_config::schema::Shell),
}

pub(crate) enum PresetIcon {
    Path(SharedString),
    Agent(crate::agent_launcher::TerminalAgent),
    Shell(crate::app::shells::ShellIcon),
}

const PRESET_ICON_SIZE: f32 = 14.;

#[derive(Debug, Clone)]
pub(crate) struct Preset {
    pub(crate) label: String,
    pub(crate) source: PresetSource,
}

impl Preset {
    pub(crate) fn icon(&self) -> PresetIcon {
        match &self.source {
            PresetSource::Shell | PresetSource::RemoteTerminal(_) => {
                PresetIcon::Path("icons/terminal.svg".into())
            }
            PresetSource::Catalog(choice) => PresetIcon::Path(choice.icon().into()),
            PresetSource::Agent(launch) => PresetIcon::Agent(launch.agent()),
            PresetSource::Custom(button) => PresetIcon::Path(if button.icon.is_empty() {
                "icons/terminal.svg".into()
            } else {
                SharedString::from(button.icon.clone())
            }),
            PresetSource::Listed(shell) => {
                PresetIcon::Shell(crate::app::shells::ShellIcon::of(shell))
            }
        }
    }

    pub(crate) fn menu_glyph(&self) -> MenuGlyph {
        if let PresetSource::Catalog(choice) = &self.source
            && choice.icon().starts_with("icons/tiles/")
        {
            let path = choice.icon();
            return MenuGlyph::Element(std::rc::Rc::new(move || {
                crate::device_svg::stretched_device_svg(path, gpui::size(1., 1.))
            }));
        }
        match self.icon() {
            PresetIcon::Path(path) => MenuGlyph::Icon(path),
            PresetIcon::Shell(icon) => {
                MenuGlyph::Element(std::rc::Rc::new(move || icon.render(PRESET_ICON_SIZE)))
            }
            PresetIcon::Agent(agent) => MenuGlyph::Element(std::rc::Rc::new(move || {
                let light = crate::theme::active_palette().background.l > 0.5;
                crate::pane_group::agent_round_icon(agent, px(PRESET_ICON_SIZE), light)
            })),
        }
    }

    pub(crate) fn profile(&self) -> TerminalSurfaceProfile {
        match &self.source {
            PresetSource::Agent(_) => TerminalSurfaceProfile::Agent,
            _ => TerminalSurfaceProfile::Normal,
        }
    }

    fn command(&self, config: &PaneFlowConfig) -> Option<String> {
        match &self.source {
            PresetSource::Shell
            | PresetSource::Listed(_)
            | PresetSource::RemoteTerminal(_)
            | PresetSource::Catalog(_) => None,
            PresetSource::Agent(launch) => Some(launch.launch_command(config)),
            PresetSource::Custom(button) => Some(button.command.clone()),
        }
    }

    fn env(
        &self,
        config: &PaneFlowConfig,
    ) -> Result<Option<std::collections::HashMap<String, String>>, String> {
        match &self.source {
            PresetSource::Agent(launch) => launch.launch_env(config),
            _ => Ok(None),
        }
    }

    pub(crate) fn is_listed_shell(&self) -> bool {
        matches!(self.source, PresetSource::Listed(_))
    }

    pub(crate) fn admin_shell(&self) -> Option<&paneflow_config::schema::Shell> {
        match &self.source {
            PresetSource::Listed(shell) if shell.admin => Some(shell),
            _ => None,
        }
    }

    fn shell(&self) -> Option<String> {
        match &self.source {
            PresetSource::Listed(shell) => Some(shell.id.clone()),
            _ => None,
        }
    }

    fn opens_a_team(&self) -> bool {
        matches!(&self.source, PresetSource::Agent(launch) if launch.tmux_compat())
    }

    pub(crate) fn ensure_launchable(&self) -> Result<(), String> {
        match &self.source {
            PresetSource::Agent(launch) if !launch.is_installed() => Err(format!(
                "{} is not installed - install its CLI, or hide it in Settings > Agents",
                launch.agent().display_name()
            )),
            PresetSource::Agent(launch) => match launch.tmux_prefix() {
                Some(Err(reason)) => Err(format!("{} cannot start: {reason}", launch.label())),
                _ => Ok(()),
            },
            _ => Ok(()),
        }
    }
}

pub(crate) struct PresetLaunch {
    pub(crate) profile: TerminalSurfaceProfile,
    pub(crate) command: Option<String>,
    pub(crate) env: Option<std::collections::HashMap<String, String>>,
    pub(crate) shell: Option<String>,
}

pub(crate) struct NewBranchDraft {
    pub(crate) name: Entity<TextInput>,
    pub(crate) base: Option<String>,
    pub(crate) base_open: bool,
    pub(crate) worktree: bool,
    pub(crate) worktrees_parent: Option<std::path::PathBuf>,
}

pub(crate) struct PanePaletteState {
    pub(crate) ws_id: u64,
    pub(crate) placement: PalettePlacement,
    pub(crate) selected: usize,
    pub(crate) error: Option<String>,
    pub(crate) restore_focus: crate::FocusReturn,
    pub(crate) scroll: ScrollHandle,
    pub(crate) branch_picker_open: bool,
    pub(crate) new_branch: Option<NewBranchDraft>,
    pub(crate) pending_launch: Option<usize>,
    pub(crate) rebound: bool,
}

impl PaneFlowApp {
    pub(crate) fn launch_preset(&mut self, preset: &Preset) -> Result<PresetLaunch, String> {
        preset.ensure_launchable()?;
        let mut env = preset.env(&self.cached_config)?;
        if preset.opens_a_team() {
            env.get_or_insert_with(Default::default).insert(
                crate::tmux_compat::TEAM_ENV.to_string(),
                self.tmux_teams.issue(),
            );
        }
        Ok(PresetLaunch {
            profile: preset.profile(),
            command: preset.command(&self.cached_config),
            env,
            shell: preset.shell(),
        })
    }

    pub(crate) fn pane_palette_presets(&self, ws_idx: usize) -> Vec<Preset> {
        let mut presets = vec![Preset {
            label: SHELL_PRESET_LABEL.to_string(),
            source: PresetSource::Shell,
        }];
        presets.extend(
            AgentLaunch::visible(&self.cached_config)
                .into_iter()
                .map(|launch| Preset {
                    label: launch.label(),
                    source: PresetSource::Agent(launch),
                }),
        );
        if let Some(ws) = self.workspaces.get(ws_idx) {
            presets.extend(ws.custom_buttons.iter().map(|button| Preset {
                label: button.name.clone(),
                source: PresetSource::Custom(button.clone()),
            }));
        }
        presets
    }

    pub(crate) fn new_tab_presets(&self, ws_idx: usize) -> Vec<Preset> {
        let mut presets = self.pane_palette_presets(ws_idx);
        presets.extend(
            crate::terminal::shell::available_shells(&self.cached_config)
                .into_iter()
                .map(|shell| Preset {
                    label: shell.name.clone(),
                    source: PresetSource::Listed(shell),
                }),
        );
        presets
    }

    pub(crate) fn remote_terminal_presets(&self) -> impl Iterator<Item = Preset> + '_ {
        self.remote_hosts.iter().map(|host| Preset {
            label: format!("Terminal on {}", host.host.label),
            source: PresetSource::RemoteTerminal(host.host.id.clone()),
        })
    }

    pub(crate) fn catalog_presets(&self) -> impl Iterator<Item = Preset> + '_ {
        self.surface_choices()
            .filter(|choice| choice.variant.variant != "terminal.shell")
            .map(|choice| Preset {
                label: choice.title.clone(),
                source: PresetSource::Catalog(Box::new(choice)),
            })
    }

    fn pane_palette_ws_idx(&self) -> Option<usize> {
        let ws_id = self.pane_palette.as_ref()?.ws_id;
        self.workspaces.iter().position(|ws| ws.id == ws_id)
    }

    pub(crate) fn ensure_pane_palette_for_empty_workspace(&mut self, cx: &mut Context<Self>) {
        if self.settings_section.is_some() {
            return;
        }
        let Some(ws_idx) = self.shown_workspace_idx() else {
            return;
        };
        let ws = &self.workspaces[ws_idx];
        let tab = ws.active_tab();
        if tab.has_panes() {
            return;
        }
        let ws_id = ws.id;
        let tab_id = tab.id;
        if self
            .pane_palette
            .as_ref()
            .is_some_and(|palette| palette.ws_id == ws_id)
        {
            return;
        }
        self.spawn_worktree_listing(ws_idx, cx);
        self.pane_palette = Some(PanePaletteState {
            ws_id,
            placement: PalettePlacement::Tab { tab_id },
            selected: 0,
            error: None,
            restore_focus: crate::FocusReturn::default(),
            scroll: ScrollHandle::new(),
            branch_picker_open: false,
            new_branch: None,
            pending_launch: None,
            rebound: false,
        });
        self.pending_palette_focus = true;
        cx.notify();
    }

    pub(crate) fn pane_palette_fills_active_tab(&self, ws_idx: usize) -> bool {
        let Some(ws) = self.workspaces.get(ws_idx) else {
            return false;
        };
        let tab = ws.active_tab();
        !tab.has_panes() && self.pane_palette.as_ref().is_some_and(|palette| {
            palette.ws_id == ws.id
                && matches!(palette.placement, PalettePlacement::Tab { tab_id } if tab_id == tab.id)
        })
    }

    fn pane_palette_holds_last_surface(&self) -> bool {
        let Some(palette) = self.pane_palette.as_ref() else {
            return false;
        };
        let PalettePlacement::Tab { tab_id } = &palette.placement else {
            return false;
        };
        self.workspaces
            .iter()
            .find(|ws| ws.id == palette.ws_id)
            .is_some_and(|ws| match ws.tabs() {
                [tab] => tab.id == *tab_id && !tab.has_panes(),
                _ => false,
            })
    }

    pub(crate) fn open_split_palette(
        &mut self,
        target: Entity<PaneGroup>,
        direction: SplitDirection,
        cx: &mut Context<Self>,
    ) {
        let ws_id = target.read(cx).workspace_id;
        self.commit_rename(cx);
        self.dismiss_transient_surfaces();
        if let Some(ws_idx) = self.workspaces.iter().position(|ws| ws.id == ws_id) {
            self.spawn_worktree_listing(ws_idx, cx);
        }
        self.pane_palette = Some(PanePaletteState {
            ws_id,
            placement: PalettePlacement::Split {
                target: target.downgrade(),
                direction,
            },
            selected: 0,
            error: None,
            restore_focus: crate::FocusReturn::default(),
            scroll: ScrollHandle::new(),
            branch_picker_open: false,
            new_branch: None,
            pending_launch: None,
            rebound: false,
        });
        self.pending_palette_focus = true;
        cx.notify();
    }

    pub(crate) fn prune_stale_split_palette(&mut self, cx: &mut Context<Self>) {
        let Some(palette) = self.pane_palette.as_ref() else {
            return;
        };
        let PalettePlacement::Split { target, .. } = &palette.placement else {
            return;
        };
        let ws_id = palette.ws_id;
        let visible = target.upgrade().is_some_and(|target| {
            self.active_workspace()
                .is_some_and(|ws| ws.id == ws_id && ws.active_tab().shows_pane(&target))
        });
        if !visible {
            self.pane_palette = None;
            cx.notify();
        }
    }

    pub(crate) fn pending_split_palette(&self) -> Option<(Entity<PaneGroup>, SplitDirection)> {
        let palette = self.pane_palette.as_ref()?;
        let PalettePlacement::Split { target, direction } = &palette.placement else {
            return None;
        };
        let target = target.upgrade()?;
        (self.active_workspace()?.id == palette.ws_id).then_some((target, *direction))
    }

    fn discard_pane_palette(&mut self, cx: &mut Context<Self>) {
        self.pane_palette = None;
        cx.notify();
    }

    pub(crate) fn close_pane_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pane_palette_holds_last_surface() {
            return;
        }
        let Some(palette) = self.pane_palette.take() else {
            return;
        };
        match &palette.placement {
            PalettePlacement::Tab { tab_id } => {
                let position = self
                    .workspaces
                    .iter()
                    .position(|ws| ws.id == palette.ws_id)
                    .and_then(|ws_idx| {
                        self.workspaces[ws_idx]
                            .tabs()
                            .iter()
                            .position(|tab| tab.id == *tab_id)
                            .map(|tab_idx| (ws_idx, tab_idx))
                    });
                if let Some((ws_idx, tab_idx)) = position {
                    self.close_workspace_tab(ws_idx, tab_idx, window, cx);
                }
                self.return_focus(&palette.restore_focus, window, cx);
            }
            PalettePlacement::Split { target, .. } => {
                if !palette.restore_focus.restore(window, cx) {
                    match target.upgrade() {
                        Some(target) => target.read(cx).focus_handle(cx).focus(window, cx),
                        None => self.focus_active_pane(window, cx),
                    }
                }
            }
        }
        cx.notify();
    }

    fn pane_palette_set_error(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        if let Some(palette) = self.pane_palette.as_mut() {
            palette.error = Some(message.into());
            cx.notify();
        }
    }

    pub(crate) fn pane_palette_launch(
        &mut self,
        idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_idx) = self.pane_palette_ws_idx() else {
            self.pane_palette_set_error("This project is no longer open", cx);
            return;
        };
        if let Some(branch) = self.pane_palette_pending_checkout() {
            self.pane_palette_set_error(format!("Checking out {branch}..."), cx);
            return;
        }
        let Some(preset) = self.pane_palette_presets(ws_idx).get(idx).cloned() else {
            return;
        };
        if let Err(message) = preset.ensure_launchable() {
            self.pane_palette_set_error(message, cx);
            return;
        }
        if self.pane_palette_create_branch_then_launch(idx, cx) {
            return;
        }
        let PresetLaunch {
            profile,
            command,
            env,
            shell,
        } = match self.launch_preset(&preset) {
            Ok(launch) => launch,
            Err(message) => {
                self.pane_palette_set_error(message, cx);
                return;
            }
        };
        let rebound_cwd = self
            .pane_palette
            .as_ref()
            .filter(|palette| palette.rebound)
            .and_then(|palette| self.pane_palette_tab(palette))
            .and_then(|(ws_idx, tab_idx)| {
                let ws = self.workspaces.get(ws_idx)?;
                ws.tabs()
                    .get(tab_idx)?
                    .worktree
                    .clone()
                    .or_else(|| (!ws.cwd.is_empty()).then(|| std::path::PathBuf::from(&ws.cwd)))
            });
        let launch = SurfaceLaunch {
            command,
            env,
            cwd: rebound_cwd,
            shell,
        };
        let placement = match self.pane_palette.as_ref() {
            Some(palette) => match &palette.placement {
                PalettePlacement::Tab { .. } => None,
                PalettePlacement::Split { target, direction } => Some((target.clone(), *direction)),
            },
            None => return,
        };

        match placement {
            None => {
                self.discard_pane_palette(cx);
                self.open_tab_with_surface(ws_idx, profile, launch, window, cx);
            }
            Some((target, direction)) => {
                let Some(target) = target.upgrade() else {
                    self.pane_palette_set_error("That pane no longer exists", cx);
                    return;
                };
                match self.split_with_target(target, direction, profile, launch, window, cx) {
                    Err(message) => self.pane_palette_set_error(message, cx),
                    Ok(_) => self.discard_pane_palette(cx),
                }
            }
        }
    }

    pub(crate) fn handle_pane_palette_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let len = self
            .pane_palette_ws_idx()
            .map_or(0, |ws_idx| self.pane_palette_presets(ws_idx).len());
        let selected = self.pane_palette.as_ref().map_or(0, |p| p.selected);
        let picker_open = self
            .pane_palette
            .as_ref()
            .is_some_and(|palette| palette.branch_picker_open);
        let base_open = self.pane_palette.as_ref().is_some_and(|palette| {
            palette
                .new_branch
                .as_ref()
                .is_some_and(|draft| draft.base_open)
        });
        let draft_open = self
            .pane_palette
            .as_ref()
            .is_some_and(|palette| palette.new_branch.is_some());
        match event.keystroke.key.as_str() {
            "escape" if picker_open => {
                if let Some(palette) = self.pane_palette.as_mut() {
                    palette.branch_picker_open = false;
                }
                cx.notify();
            }
            "escape" if base_open => {
                if let Some(draft) = self
                    .pane_palette
                    .as_mut()
                    .and_then(|palette| palette.new_branch.as_mut())
                {
                    draft.base_open = false;
                }
                cx.notify();
            }
            "escape" if draft_open => self.pane_palette_close_new_branch(window, cx),
            "escape" => self.close_pane_palette(window, cx),
            "enter" => {
                if selected < len {
                    self.pane_palette_launch(selected, window, cx);
                }
            }
            "up" if selected > 0 && selected < len => {
                self.pane_palette_select(selected - 1, cx);
            }
            "down" if selected + 1 < len => {
                self.pane_palette_select(selected + 1, cx);
            }
            _ => {}
        }
    }

    pub(crate) fn open_new_branch_for_tab(
        &mut self,
        ws_idx: usize,
        tab_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self
            .workspaces
            .get(ws_idx)
            .and_then(|ws| ws.tabs().get(tab_idx))
        else {
            return;
        };
        let tab_id = tab.id;
        if !self.pane_palette_owns_tab(tab_id) {
            let target = match tab.focused_pane(window, cx).or_else(|| tab.first_pane()) {
                Some(target) => {
                    if tab.zoom_covers(&target) {
                        self.show_toast("Unzoom before adding a pane", cx);
                        return;
                    }
                    if !tab.can_add_pane() {
                        self.show_toast(
                            crate::layout::pane_limit_message(
                                crate::layout::limits().panes_per_tab,
                            ),
                            cx,
                        );
                        return;
                    }
                    Some(target)
                }
                None => None,
            };
            self.focus_workspace_tab(ws_idx, tab_idx, window, cx);
            match target {
                Some(target) => self.open_split_palette(target, SplitDirection::Vertical, cx),
                None => {
                    let ws_id = self.workspaces[ws_idx].id;
                    self.commit_rename(cx);
                    self.dismiss_transient_surfaces();
                    self.spawn_worktree_listing(ws_idx, cx);
                    self.pane_palette = Some(PanePaletteState {
                        ws_id,
                        placement: PalettePlacement::Tab { tab_id },
                        selected: 0,
                        error: None,
                        restore_focus: crate::FocusReturn::default(),
                        scroll: ScrollHandle::new(),
                        branch_picker_open: false,
                        new_branch: None,
                        pending_launch: None,
                        rebound: false,
                    });
                }
            }
        }
        self.pending_palette_focus = false;
        self.pending_pane_focus = None;
        self.pane_palette_open_new_branch(window, cx);
    }

    pub(crate) fn pane_palette_open_new_branch(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(palette) = self.pane_palette.as_ref() else {
            return;
        };
        if palette.new_branch.is_some() {
            return;
        }
        let base = self
            .pane_palette_tab(palette)
            .map(|(ws_idx, _)| self.workspace_checkout_label(ws_idx))
            .filter(|label| !label.is_empty() && label != "Project root");
        let name = cx.new(|cx| TextInput::new("", "Branch name (optional)", cx));
        let focus = name.read(cx).focus_handle.clone();
        if let Some(palette) = self.pane_palette.as_mut() {
            palette.branch_picker_open = false;
            palette.error = None;
            palette.new_branch = Some(NewBranchDraft {
                name,
                base,
                base_open: false,
                worktree: self.cached_config.worktrees.new_branches_use_worktrees(),
                worktrees_parent: None,
            });
        }
        self.spawn_new_branch_destination(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    fn spawn_new_branch_destination(&mut self, cx: &mut Context<Self>) {
        let Some(repo_root) = self
            .pane_palette
            .as_ref()
            .and_then(|palette| self.pane_palette_tab(palette))
            .and_then(|(ws_idx, _)| self.workspaces.get(ws_idx))
            .and_then(|ws| ws.repo_root.clone())
        else {
            return;
        };
        cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                let parent =
                    smol::unblock(move || crate::workspace::worktree::worktrees_parent(&repo_root))
                        .await;
                let _ = cx.update(|cx| {
                    this.update(cx, |app: &mut Self, cx: &mut Context<Self>| {
                        if let Some(draft) = app
                            .pane_palette
                            .as_mut()
                            .and_then(|palette| palette.new_branch.as_mut())
                        {
                            draft.worktrees_parent = Some(parent);
                            cx.notify();
                        }
                    })
                });
            },
        )
        .detach();
    }

    fn pane_palette_close_new_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(palette) = self.pane_palette.as_mut() {
            palette.new_branch = None;
            palette.error = None;
        }
        window.focus(&self.pane_palette_focus, cx);
        cx.notify();
    }

    fn pane_palette_create_branch_then_launch(
        &mut self,
        preset_idx: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(palette) = self.pane_palette.as_ref() else {
            return false;
        };
        let Some(draft) = palette.new_branch.as_ref() else {
            return false;
        };
        let Some((ws_idx, tab_idx)) = self.pane_palette_tab(palette) else {
            return false;
        };
        let branch = draft.name.read(cx).value().trim().to_string();
        let base = draft.base.clone();
        let worktree = draft.worktree;
        if let Some(palette) = self.pane_palette.as_mut() {
            palette.error = None;
        }
        if worktree {
            self.create_branch_for_tab(ws_idx, tab_idx, branch, base, Some(preset_idx), cx);
        } else {
            self.switch_checkout_for_tab(ws_idx, tab_idx, branch, base, Some(preset_idx), cx);
        }
        true
    }

    pub(crate) fn pane_palette_branch_created(
        &mut self,
        tab_id: u64,
        launch_preset: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        if !self.pane_palette_owns_tab(tab_id) {
            return;
        }
        let Some(palette) = self.pane_palette.as_mut() else {
            return;
        };
        palette.new_branch = None;
        palette.error = None;
        palette.pending_launch = launch_preset;
        palette.rebound = true;
        cx.notify();
    }

    pub(crate) fn pane_palette_branch_failed(
        &mut self,
        tab_id: u64,
        message: String,
        cx: &mut Context<Self>,
    ) {
        if self.pane_palette_owns_tab(tab_id) {
            self.pane_palette_set_error(message, cx);
        } else {
            self.show_toast(message, cx);
        }
    }

    pub(crate) fn take_pane_palette_pending_launch(&mut self) -> Option<usize> {
        self.pane_palette
            .as_mut()
            .and_then(|palette| palette.pending_launch.take())
    }

    fn pane_palette_select(&mut self, idx: usize, cx: &mut Context<Self>) {
        if let Some(palette) = self.pane_palette.as_mut() {
            palette.selected = idx;
            palette.scroll.scroll_to_item(idx);
            cx.notify();
        }
    }

    pub(crate) fn render_pane_palette(
        &self,
        frame: crate::layout::CardFrame,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(palette) = self.pane_palette.as_ref() else {
            return div().into_any_element();
        };
        let ui = crate::theme::active_palette();
        let presets = self
            .pane_palette_ws_idx()
            .map(|ws_idx| self.pane_palette_presets(ws_idx))
            .unwrap_or_default();

        let draft_open = palette.new_branch.is_some();
        let mut title = div()
            .flex_none()
            .relative()
            .w(px(PICKER_WIDTH))
            .pb(px(14.))
            .flex()
            .justify_center()
            .text_size(px(13.))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(ui.text_color)
            .child(palette_title(draft_open));
        if draft_open {
            title = title.child(
                div()
                    .id("palette-new-branch-back")
                    .accessible_control(Role::Button, "Back")
                    .absolute()
                    .left(px(0.))
                    .top(px(-2.))
                    .size(px(20.))
                    .rounded(crate::ui_primitives::icon_button_radius(px(20.)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor(CursorStyle::PointingHand)
                    .hover(move |style| {
                        style.bg(crate::ui_primitives::icon_button_wash(ui.text_color))
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.pane_palette_close_new_branch(window, cx);
                        cx.stop_propagation();
                    }))
                    .child(
                        gpui::svg()
                            .path("icons/chevron-left.svg")
                            .size(px(12.))
                            .flex_none()
                            .text_color(ui.text_muted_color),
                    ),
            );
        }

        let mut buttons = div()
            .id("pane-palette-list")
            .flex()
            .flex_col()
            .gap(px(2.))
            .w(px(PICKER_WIDTH))
            .max_h(px(420.))
            .overflow_y_scroll()
            .track_scroll(&palette.scroll);
        for (idx, preset) in presets.iter().enumerate() {
            buttons = buttons.child(self.render_pane_palette_button(idx, preset, palette, ui, cx));
        }

        let mut column = div().flex().flex_col().items_center().child(title);
        if let Some(row) = self.render_palette_branch_row(palette, ui, cx) {
            column = column.child(row);
        }
        column = column.child(buttons);
        if let Some(error) = &palette.error {
            column = column.child(palette_refusal(error.clone(), ui));
        }

        div()
            .id("pane-palette")
            .role(Role::Group)
            .aria_label(palette_title(draft_open))
            .size_full()
            .relative()
            .overflow_hidden()
            .track_focus(&self.pane_palette_focus)
            .on_key_down(cx.listener(Self::handle_pane_palette_key_down))
            .map(|card| match frame {
                crate::layout::CardFrame::Card => card.child(squircle_fill(
                    crate::app::constants::PANE_RADIUS,
                    crate::theme::active_palette().background,
                )),
                crate::layout::CardFrame::Flush(edges) => card.child(crate::layout::flush_fill(
                    edges,
                    crate::theme::active_palette().background,
                )),
                crate::layout::CardFrame::Morph { outer, comfort } => {
                    card.child(crate::ui_primitives::squircle::squircle_corners_fill(
                        crate::layout::morph_corners(outer, comfort),
                        crate::theme::active_palette().background,
                    ))
                }
            })
            .child(
                div()
                    .relative()
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .child(column),
            )
            .when_some(
                match frame {
                    crate::layout::CardFrame::Card | crate::layout::CardFrame::Morph { .. } => None,
                    crate::layout::CardFrame::Flush(edges) => Some(edges),
                },
                |card, edges| card.child(crate::layout::flush_border(edges, ui.divider_color)),
            )
            .into_any_element()
    }

    fn pane_palette_pending_checkout(&self) -> Option<String> {
        let tab_id = self.pane_palette_tab_id(self.pane_palette.as_ref()?)?;
        self.branch_checkout_pending.get(&tab_id).cloned()
    }

    fn pane_palette_tab_id(&self, palette: &PanePaletteState) -> Option<u64> {
        match &palette.placement {
            PalettePlacement::Tab { tab_id } => Some(*tab_id),
            PalettePlacement::Split { target, .. } => {
                let ws = &self.workspaces[self.pane_palette_ws_idx()?];
                Some(ws.tab_for_pane(&target.upgrade()?)?.id)
            }
        }
    }

    fn pane_palette_owns_tab(&self, tab_id: u64) -> bool {
        self.pane_palette
            .as_ref()
            .and_then(|palette| self.pane_palette_tab_id(palette))
            == Some(tab_id)
    }

    fn pane_palette_tab(&self, palette: &PanePaletteState) -> Option<(usize, usize)> {
        let tab_id = self.pane_palette_tab_id(palette)?;
        let ws_idx = self.pane_palette_ws_idx()?;
        let tab_idx = self.workspaces[ws_idx]
            .tabs()
            .iter()
            .position(|tab| tab.id == tab_id)?;
        Some((ws_idx, tab_idx))
    }

    fn render_palette_branch_row(
        &self,
        palette: &PanePaletteState,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (ws_idx, tab_idx) = self.pane_palette_tab(palette)?;
        let ws = self.workspaces.get(ws_idx)?;
        let root = ws.repo_root.clone()?;
        let bound = ws.tabs().get(tab_idx)?.worktree.clone();
        let listing = self.workspace_worktree_listing(ws_idx);
        let on_branch = match bound.as_ref() {
            Some(path) => listing
                .iter()
                .find(|entry| entry.path == *path)
                .and_then(|entry| entry.branch.clone()),
            None => Some(self.workspace_checkout_label(ws_idx)),
        };

        let mut options: Vec<BranchOption> = self
            .workspace_branches(ws_idx)
            .iter()
            .map(|branch| BranchOption {
                target: BranchTarget::Branch(branch.clone()),
                label: branch.clone(),
                selected: on_branch.as_deref() == Some(branch.as_str()),
                needs_checkout: !listing
                    .iter()
                    .any(|entry| entry.branch.as_deref() == Some(branch.as_str())),
            })
            .collect();
        options.extend(
            listing
                .iter()
                .filter(|entry| entry.branch.is_none() && entry.path != root)
                .map(|entry| BranchOption {
                    label: crate::workspace::worktree::checkout_label(None, &entry.path, &root),
                    target: BranchTarget::Checkout(entry.path.clone()),
                    selected: bound.as_deref() == Some(entry.path.as_path()),
                    needs_checkout: false,
                }),
        );

        let current = self.pane_palette_pending_checkout().or_else(|| {
            options
                .iter()
                .find(|option| option.selected)
                .map(|option| option.label.clone())
        });
        let current = current
            .or(on_branch)
            .unwrap_or_else(|| self.workspace_checkout_label(ws_idx));
        if let Some(draft) = palette.new_branch.as_ref() {
            return Some(self.render_new_branch_form(draft, ws_idx, ui, cx));
        }
        let open = palette.branch_picker_open;

        let trigger = palette_branch_trigger(current, open, ui)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_activate(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                if let Some(palette) = this.pane_palette.as_mut() {
                    palette.branch_picker_open = !open;
                    cx.notify();
                }
            }))
            .when(open, |trigger| {
                let mut menu = select_menu("palette-branch-menu", ui)
                    .role(Role::Menu)
                    .aria_label("Branches")
                    .absolute()
                    .top(px(32.))
                    .left(px(0.))
                    .w(px(PICKER_WIDTH))
                    .occlude()
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseUpEvent, _w, cx| {
                            if let Some(palette) = this.pane_palette.as_mut() {
                                palette.branch_picker_open = false;
                                cx.notify();
                            }
                        }),
                    );
                menu = menu
                    .child(
                        menu_row("palette-branch-new", false, ui)
                            .role(Role::MenuItem)
                            .aria_label(NEW_BRANCH_ROW)
                            .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.pane_palette_open_new_branch(window, cx);
                                cx.stop_propagation();
                            }))
                            .child(
                                svg()
                                    .size(px(12.))
                                    .flex_none()
                                    .path("icons/plus.svg")
                                    .text_color(ui.text_color),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(ui.text_color)
                                    .child(NEW_BRANCH_ROW),
                            ),
                    )
                    .child(
                        div()
                            .h(px(1.))
                            .mx(crate::settings::components::menu_divider_inset(px(8.)))
                            .my(px(4.))
                            .bg(menu_divider_color(ui)),
                    );
                for option in options {
                    menu = menu
                        .child(self.render_palette_branch_option(option, ws_idx, tab_idx, ui, cx));
                }
                trigger.child(
                    deferred(crate::ui_primitives::menu_reveal(
                        "palette-branch-menu-reveal",
                        menu,
                    ))
                    .with_priority(3),
                )
            });

        Some(crate::ui_primitives::menu_reveal(
            "palette-branch-row-reveal",
            div().flex_none().pb(px(10.)).child(trigger),
        ))
    }

    fn render_new_branch_form(
        &self,
        draft: &NewBranchDraft,
        ws_idx: usize,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base_label = draft.base.clone().unwrap_or_else(|| "HEAD".to_string());
        let base_open = draft.base_open;
        let worktree = draft.worktree;
        let branches: Vec<String> = self.workspace_branches(ws_idx).to_vec();

        let branch_field = crate::settings::components::input_frame(
            div()
                .h(px(28.))
                .w(px(PICKER_WIDTH))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(6.)),
            &draft.name,
            false,
            ui,
        )
        .child(
            svg()
                .size(px(11.))
                .flex_none()
                .path("icons/git-branch-sidebar.svg")
                .text_color(ui.text_muted_color),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(11.))
                .text_color(ui.text_color)
                .child(draft.name.clone()),
        )
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

        let mut base_trigger = div()
            .id("palette-new-branch-base")
            .role(Role::Button)
            .aria_label(SharedString::from(format!("Base branch: {base_label}")))
            .aria_expanded(base_open)
            .relative()
            .h(px(28.))
            .w(px(PICKER_WIDTH))
            .mt(px(4.))
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(6.))
            .rounded(px(6.))
            .when(base_open, |row| {
                row.bg(with_alpha(ui.overlay_tint_color, 0.05))
            })
            .hover(|style| style.bg(with_alpha(ui.overlay_tint_color, 0.05)))
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.))
                    .text_color(ui.text_muted_color)
                    .child("from"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_x_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(11.))
                    .text_color(ui.text_color)
                    .child(base_label.clone()),
            )
            .child(
                svg()
                    .size(px(11.))
                    .flex_none()
                    .path("icons/chevron-down.svg")
                    .text_color(ui.text_muted_color),
            )
            .cursor(CursorStyle::PointingHand)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_activate(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                if let Some(draft) = this
                    .pane_palette
                    .as_mut()
                    .and_then(|palette| palette.new_branch.as_mut())
                {
                    draft.base_open = !base_open;
                    cx.notify();
                }
            }));
        if base_open {
            let mut menu = select_menu("palette-new-branch-base-menu", ui)
                .role(Role::Menu)
                .aria_label("Base branches")
                .absolute()
                .top(px(32.))
                .left(px(0.))
                .w(px(PICKER_WIDTH))
                .occlude()
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseUpEvent, _w, cx| {
                        if let Some(draft) = this
                            .pane_palette
                            .as_mut()
                            .and_then(|palette| palette.new_branch.as_mut())
                        {
                            draft.base_open = false;
                            cx.notify();
                        }
                    }),
                );
            for branch in branches {
                let selected = draft.base.as_deref() == Some(branch.as_str());
                let pick = branch.clone();
                menu = menu.child(
                    menu_row(
                        SharedString::from(format!("palette-new-branch-base-{branch}")),
                        selected,
                        ui,
                    )
                    .role(Role::MenuItemRadio)
                    .aria_label(SharedString::from(branch.clone()))
                    .aria_toggled(toggled(selected))
                    .on_activate(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                        if let Some(draft) = this
                            .pane_palette
                            .as_mut()
                            .and_then(|palette| palette.new_branch.as_mut())
                        {
                            draft.base = Some(pick.clone());
                            draft.base_open = false;
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_x_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(ui.text_color)
                            .child(branch),
                    )
                    .child(div().w(px(13.)).flex_none().child(if selected {
                        svg()
                            .size(px(13.))
                            .path("icons/check.svg")
                            .text_color(ui.text_color)
                            .into_any_element()
                    } else {
                        div().size(px(13.)).into_any_element()
                    })),
                );
            }
            base_trigger = base_trigger.child(
                deferred(crate::ui_primitives::menu_reveal(
                    "palette-new-branch-base-menu-reveal",
                    menu,
                ))
                .with_priority(3),
            );
        }

        let worktree_row = palette_worktree_switch(worktree, ui)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_activate(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                if let Some(draft) = this
                    .pane_palette
                    .as_mut()
                    .and_then(|palette| palette.new_branch.as_mut())
                {
                    draft.worktree = !worktree;
                }
                let mut next = this.cached_config.worktrees.clone();
                next.for_new_branches = Some(!worktree);
                this.persist_worktrees(next, cx);
                cx.stop_propagation();
            }));

        let destination = worktree
            .then(|| draft.worktrees_parent.clone())
            .flatten()
            .map(|parent| {
                let name = draft.name.read(cx).value();
                let name = name.trim();
                if name.is_empty() {
                    parent
                } else {
                    crate::workspace::worktree::worktree_dir_under(&parent, name)
                }
                .to_string_lossy()
                .into_owned()
            });

        let form = div()
            .flex_none()
            .w(px(PICKER_WIDTH))
            .pb(px(4.))
            .flex()
            .flex_col()
            .child(branch_field)
            .child(base_trigger)
            .child(worktree_row)
            .when_some(destination, |form, path| {
                form.child(
                    div()
                        .w(px(PICKER_WIDTH))
                        .px(px(8.))
                        .pt(px(2.))
                        .overflow_x_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(px(10.))
                        .text_color(ui.text_muted_color)
                        .child(path),
                )
            })
            .child(
                div()
                    .h(px(1.))
                    .mx(px(2.))
                    .mt(px(12.))
                    .mb(px(10.))
                    .bg(menu_divider_color(ui)),
            )
            .child(
                div()
                    .pb(px(4.))
                    .px(px(8.))
                    .text_size(px(10.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(ui.text_muted_color)
                    .child("Open with"),
            );
        crate::ui_primitives::menu_reveal("palette-new-branch-form-reveal", form)
    }

    fn render_palette_branch_option(
        &self,
        option: BranchOption,
        ws_idx: usize,
        tab_idx: usize,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let BranchOption {
            target,
            label,
            selected,
            needs_checkout,
        } = option;
        palette_branch_option_row(label, selected, needs_checkout, ui)
            .on_activate(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                match target.clone() {
                    BranchTarget::Branch(branch) => {
                        this.bind_tab_to_branch(ws_idx, tab_idx, branch, cx)
                    }
                    BranchTarget::Checkout(path) => {
                        this.bind_tab_to_checkout(ws_idx, tab_idx, path, cx)
                    }
                }
                if let Some(palette) = this.pane_palette.as_mut() {
                    palette.branch_picker_open = false;
                    palette.rebound = true;
                }
                cx.notify();
            }))
            .into_any_element()
    }

    fn render_pane_palette_button(
        &self,
        idx: usize,
        preset: &Preset,
        palette: &PanePaletteState,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        palette_preset_row(idx, preset, idx == palette.selected, ui)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_activate(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.pane_palette_launch(idx, window, cx);
                cx.stop_propagation();
            }))
            .into_any_element()
    }
}

const PRESET_NOT_INSTALLED: &str = "not installed";

fn palette_refusal(message: String, ui: crate::theme::ColorPalette) -> Stateful<Div> {
    div()
        .id("pane-palette-refusal")
        .role(Role::Status)
        .aria_label(SharedString::from(message.clone()))
        .pt(px(10.))
        .max_w(px(PICKER_WIDTH))
        .text_size(px(11.))
        .text_color(ui.deleted_color)
        .child(message)
}

fn palette_preset_row(
    idx: usize,
    preset: &Preset,
    selected: bool,
    ui: crate::theme::ColorPalette,
) -> Stateful<Div> {
    let launchable = preset.ensure_launchable().is_ok();
    let icon = match preset.icon() {
        PresetIcon::Path(path) => crate::settings::components::render_logo(
            path,
            false,
            px(PRESET_ICON_SIZE),
            ui.text_color,
        ),
        PresetIcon::Shell(icon) => icon.render(PRESET_ICON_SIZE),
        PresetIcon::Agent(agent) => {
            crate::pane_group::agent_round_icon(agent, px(PRESET_ICON_SIZE), ui.background.l > 0.5)
        }
    };
    select_item(
        SharedString::from(format!("pane-palette-row-{idx}")),
        selected,
        ui,
    )
    .role(Role::Button)
    .aria_label(SharedString::from(preset.label.clone()))
    .when(!launchable, |row| {
        row.aria_description(PRESET_NOT_INSTALLED)
    })
    .cursor(CursorStyle::PointingHand)
    .gap(px(8.))
    .h(px(34.))
    .child(icon)
    .child(
        div()
            .flex_1()
            .min_w_0()
            .overflow_x_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_color(if launchable {
                ui.text_color
            } else {
                ui.text_muted_color
            })
            .child(preset.label.clone()),
    )
    .when(!launchable, |row| {
        row.child(
            div()
                .flex_none()
                .text_size(px(10.))
                .text_color(ui.text_muted_color)
                .child(PRESET_NOT_INSTALLED),
        )
    })
}

fn palette_branch_trigger(
    current: String,
    open: bool,
    ui: crate::theme::ColorPalette,
) -> Stateful<Div> {
    let fill = with_alpha(ui.text_color, 0.05);
    squircle_skin(
        div()
            .id("palette-branch")
            .flex_none()
            .h(px(28.))
            .px(px(8.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .w(px(PICKER_WIDTH)),
        "palette-branch-group",
        crate::settings::components::menu_item_radius(),
        open.then_some(fill),
        Some(fill),
    )
    .role(Role::Button)
    .aria_label(SharedString::from(branch_trigger_label(&current)))
    .aria_expanded(open)
    .cursor(CursorStyle::PointingHand)
    .child(
        svg()
            .size(px(11.))
            .flex_none()
            .path("icons/git-branch-sidebar.svg")
            .text_color(ui.text_muted_color),
    )
    .child(
        div()
            .flex_1()
            .min_w_0()
            .overflow_x_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_size(px(11.))
            .text_color(ui.text_color)
            .child(current),
    )
    .child(
        svg()
            .size(px(11.))
            .flex_none()
            .path("icons/chevron-down.svg")
            .text_color(ui.text_muted_color),
    )
}

fn palette_worktree_switch(worktree: bool, ui: crate::theme::ColorPalette) -> Stateful<Div> {
    div()
        .id("palette-new-branch-worktree")
        .role(Role::Switch)
        .aria_label("Worktree")
        .aria_description(worktree_mode(worktree))
        .aria_toggled(toggled(worktree))
        .h(px(28.))
        .w(px(PICKER_WIDTH))
        .px(px(8.))
        .flex()
        .items_center()
        .gap(px(6.))
        .rounded(px(6.))
        .hover(|style| style.bg(with_alpha(ui.overlay_tint_color, 0.05)))
        .cursor(CursorStyle::PointingHand)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(11.))
                .text_color(ui.text_color)
                .child("Worktree"),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(10.))
                .text_color(ui.text_muted_color)
                .child(worktree_mode(worktree)),
        )
        .child(compact_toggle(worktree, ui))
}

fn palette_branch_option_row(
    label: String,
    selected: bool,
    needs_checkout: bool,
    ui: crate::theme::ColorPalette,
) -> Stateful<Div> {
    menu_row(
        SharedString::from(format!("palette-branch-option-{label}")),
        selected,
        ui,
    )
    .role(Role::MenuItemRadio)
    .aria_label(SharedString::from(label.clone()))
    .aria_toggled(toggled(selected))
    .child(
        div()
            .flex_1()
            .min_w_0()
            .overflow_x_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_color(ui.text_color)
            .child(label),
    )
    .child(div().w(px(13.)).flex_none().child(if selected {
        svg()
            .size(px(13.))
            .path("icons/check.svg")
            .text_color(ui.text_color)
            .into_any_element()
    } else if needs_checkout {
        svg()
            .size(px(13.))
            .path("icons/folder-plus.svg")
            .text_color(with_alpha(ui.text_muted_color, 0.7))
            .into_any_element()
    } else {
        div().size(px(13.)).into_any_element()
    }))
}

fn palette_title(draft_open: bool) -> &'static str {
    if draft_open {
        NEW_BRANCH_TITLE
    } else {
        PALETTE_TITLE
    }
}

fn branch_trigger_label(current: &str) -> String {
    format!("Branch: {current}")
}

fn worktree_mode(worktree: bool) -> &'static str {
    if worktree {
        "separate folder"
    } else {
        "switch this checkout"
    }
}

fn toggled(on: bool) -> Toggled {
    if on { Toggled::True } else { Toggled::False }
}

fn compact_toggle(on: bool, ui: crate::theme::ColorPalette) -> impl IntoElement {
    let track_bg = if on {
        gpui::Hsla::from(gpui::rgb(0x339cff))
    } else {
        with_alpha(ui.text_muted_color, 0.30)
    };
    div()
        .flex_none()
        .flex()
        .items_center()
        .w(px(26.))
        .h(px(16.))
        .rounded_full()
        .px(px(2.))
        .bg(track_bg)
        .when(on, |track| track.justify_end())
        .child(div().size(px(12.)).rounded_full().bg(gpui::white()))
}

#[cfg(test)]
mod tests {
    use gpui::{Role, Toggled, accesskit::Node};

    use super::*;

    fn exposed<E: gpui::Element>(element: &E) -> (Role, Node) {
        let role = element
            .a11y_role()
            .expect("the control exposes an accessibility role");
        let mut node = Node::new(role);
        element.write_a11y_info(&mut node);
        (role, node)
    }

    #[test]
    fn each_palette_preset_row_is_a_button_named_after_its_preset() {
        let ui = crate::theme::active_palette();
        let preset = Preset {
            label: "Terminal".to_string(),
            source: PresetSource::Shell,
        };
        let (role, node) = exposed(&palette_preset_row(0, &preset, true, ui));
        assert_eq!(role, Role::Button);
        assert_eq!(node.label(), Some("Terminal"));
        assert_eq!(node.description(), None);
    }

    #[test]
    fn a_refused_launch_is_a_status_that_reads_its_reason() {
        let ui = crate::theme::active_palette();
        let reason = "invalid config key agents.hermes.sandbox: Sandbox 'paneflow' is not available on macos; the agent profile hermes does not start";
        let (role, node) = exposed(&palette_refusal(reason.to_string(), ui));
        assert_eq!(role, Role::Status);
        assert_eq!(node.label(), Some(reason));
    }

    #[test]
    fn the_branch_row_is_a_button_that_names_the_branch_and_reports_its_menu() {
        let ui = crate::theme::active_palette();
        for open in [false, true] {
            let (role, node) = exposed(&palette_branch_trigger("main".to_string(), open, ui));
            assert_eq!(role, Role::Button);
            assert_eq!(node.label(), Some("Branch: main"));
            assert_eq!(node.is_expanded(), Some(open));
        }
    }

    #[test]
    fn each_branch_option_is_a_radio_menu_item_checked_when_selected() {
        let ui = crate::theme::active_palette();
        for selected in [false, true] {
            let (role, node) = exposed(&palette_branch_option_row(
                "feature/x".to_string(),
                selected,
                !selected,
                ui,
            ));
            assert_eq!(role, Role::MenuItemRadio);
            assert_eq!(node.label(), Some("feature/x"));
            assert_eq!(node.toggled(), Some(toggled(selected)));
        }
        assert_eq!(toggled(true), Toggled::True);
    }

    #[test]
    fn the_new_branch_worktree_row_is_a_switch_that_reports_its_mode() {
        let ui = crate::theme::active_palette();
        for worktree in [false, true] {
            let (role, node) = exposed(&palette_worktree_switch(worktree, ui));
            assert_eq!(role, Role::Switch);
            assert_eq!(node.label(), Some("Worktree"));
            assert_eq!(node.description(), Some(worktree_mode(worktree)));
            assert_eq!(
                node.toggled(),
                Some(if worktree {
                    Toggled::True
                } else {
                    Toggled::False
                })
            );
        }
    }
}
