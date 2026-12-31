mod catalog;
pub(crate) mod matcher;
mod search;

use std::ops::Range;
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, MouseMoveEvent, ParentElement, Pixels, Point, Role, ScrollStrategy, SharedString,
    Stateful, StatefulInteractiveElement, Styled, UniformListScrollHandle, Window, deferred, div,
    px, svg, uniform_list,
};

use crate::PaneFlowApp;
use crate::app::port_forwards::NO_PORT_FORWARDS;
use crate::pane::PaneSurface;
use crate::settings::components::with_alpha;
use crate::ui_primitives::compact_pick::{
    self, FIELD_HEIGHT, FIELD_MARGIN, GLYPH_SIZE, LIST_PADDING, ROW_HEIGHT,
};
use crate::ui_primitives::filter_field;
use crate::ui_primitives::interface_style::with_rounded_shape;
use crate::ui_primitives::quick_pick;
use crate::ui_primitives::squircle::squircle_fill;

use crate::ui_primitives::AccessibleControlExt as _;
use catalog::{Apply, COMMANDS, Command, FORWARD_ICON, Kind, Needs, ScopeValue};
pub(crate) use catalog::{Scope, Section};

const PALETTE_WIDTH: f32 = 560.;
const PALETTE_PLACEHOLDER: &str = "Search commands…";
const PALETTE_LABEL: &str = "Command palette";
const PALETTE_LIST_LABEL: &str = "Commands";
const PALETTE_EMPTY: &str = "No matching command";
const PALETTE_MAX_ROWS: usize = 14;
const PALETTE_MARGIN: f32 = 12.;
const CHIP_HEIGHT: f32 = 22.;
const CHIP_RADIUS: Pixels = px(4.);
const PALETTE_TOP_MARGIN: f32 = 96.;
const LUA_CATEGORY_ICON: &str = "icons/palette/source-code.svg";
const LUA_ACTION_ICON: &str = "icons/palette/command-line.svg";
const CONFIG_COMMAND_ICON: &str = "icons/palette/computer-terminal-01.svg";

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PaletteContext {
    terminal: bool,
    terminal_search: bool,
    conversation_fork: bool,
    markdown: bool,
    markdown_search: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Trailing {
    None,
    Chevron,
    Check,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Source {
    Command(usize),
    Value(usize),
    SurfaceType(usize),
    Section(Section),
    LuaCategory(usize),
    LuaAction(usize),
    ConfigCommand(usize),
}

struct PaletteRow {
    source: Source,
    icon: Option<&'static str>,
    label: String,
    highlights: Vec<Range<usize>>,
    value: Option<String>,
    shortcut: Option<String>,
    trailing: Trailing,
}

pub(super) fn visible_rows(window: &Window) -> usize {
    compact_pick::whole_rows(
        window.viewport_size().height - px(PALETTE_TOP_MARGIN + PALETTE_MARGIN),
        PALETTE_MAX_ROWS,
    )
}

impl PaneFlowApp {
    pub(crate) fn open_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.prompts.shown.is_some() {
            return;
        }
        if self.command_palette_open {
            self.close_command_palette(window, cx);
            return;
        }
        let context = self.capture_palette_context(window, cx);
        let restore = window.focused(cx);
        self.dismiss_transient_surfaces();
        self.cancel_shortcut_recording();
        self.command_palette_open = true;
        self.command_palette_scope = None;
        self.command_palette_section = None;
        self.command_palette_lua_category = None;
        self.command_palette_context = context;
        self.command_palette_restore_focus = restore;
        self.command_palette_selected = 0;
        self.command_palette_pointer = window.mouse_position();
        self.command_palette_scroll = UniformListScrollHandle::new();
        self.reset_palette_input(cx);
        let focus = self.command_palette_input.read(cx).focus_handle.clone();
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn close_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.command_palette_open {
            return;
        }
        self.cancel_shortcut_recording();
        self.command_palette_open = false;
        self.command_palette_scope = None;
        self.command_palette_section = None;
        self.command_palette_lua_category = None;
        self.command_palette_selected = 0;
        self.reset_palette_input(cx);
        if let Some(handle) = self.command_palette_restore_focus.take() {
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    pub(crate) fn handle_open_command_palette(
        &mut self,
        _: &crate::OpenCommandPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_command_palette(window, cx);
    }

    pub(crate) fn handle_open_terminal_host_picker(
        &mut self,
        _: &crate::OpenTerminalHostPicker,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.local_workspace().is_none() {
            return;
        }
        if self.remote_hosts.iter().next().is_none() {
            self.show_toast("Add a remote host first.", cx);
            return;
        }
        self.open_palette_at(Scope::TerminalHost, window, cx);
    }

    pub(crate) fn open_add_remote_host(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_palette_at(Scope::AddRemoteHost, window, cx);
    }

    pub(crate) fn open_palette_at(
        &mut self,
        scope: Scope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.command_palette_open {
            self.open_command_palette(window, cx);
        }
        if self.command_palette_open {
            self.command_palette_section = None;
            self.command_palette_lua_category = None;
            self.enter_palette_scope(scope, cx);
        }
    }

    fn reset_palette_input(&mut self, cx: &mut Context<Self>) {
        let placeholder = match (
            self.command_palette_scope,
            self.command_palette_section,
            self.command_palette_lua_category.as_deref(),
        ) {
            (Some(Scope::ForwardPort), _, _) => self.forward_port_placeholder(),
            (Some(scope), _, _) => scope.placeholder(),
            (None, Some(section), _) => section.placeholder(),
            (None, None, Some(category)) => format!("Search {}…", category.to_lowercase()),
            (None, None, None) => PALETTE_PLACEHOLDER.to_string(),
        };
        self.command_palette_input.update(cx, |input, cx| {
            input.clear(cx);
            input.set_placeholder(placeholder, cx);
            input.set_completion(None, cx);
            input.settle_caret_trail();
        });
        self.command_palette_query_seen.clear();
    }

    fn palette_query(&self, cx: &App) -> String {
        self.command_palette_input.read(cx).value()
    }

    fn capture_palette_context(&self, window: &Window, cx: &App) -> PaletteContext {
        let Some(pane) = self
            .shown_tab()
            .and_then(|tab| tab.focused_pane(window, cx))
        else {
            return PaletteContext::default();
        };
        let pane = pane.read(cx);
        match pane.surface() {
            PaneSurface::Terminal(view) => {
                let view = view.read(cx);
                PaletteContext {
                    terminal: true,
                    terminal_search: view.search_active(),
                    conversation_fork: view.can_fork_conversation(),
                    ..PaletteContext::default()
                }
            }
            PaneSurface::Markdown(view) => PaletteContext {
                markdown: true,
                markdown_search: view.read(cx).search_active(),
                ..PaletteContext::default()
            },
            PaneSurface::Unsupported(_) => PaletteContext::default(),
        }
    }

    fn section_is_available(&self, section: Section) -> bool {
        section
            .commands()
            .any(|(_, command)| self.command_is_available(command))
    }

    fn command_is_available(&self, command: &Command) -> bool {
        match command.needs {
            Needs::Always => true,
            Needs::Terminal => self.command_palette_context.terminal,
            Needs::TerminalSearch => self.command_palette_context.terminal_search,
            Needs::ForkableConversation => self.command_palette_context.conversation_fork,
            Needs::Markdown => self.command_palette_context.markdown,
            Needs::MarkdownSearch => self.command_palette_context.markdown_search,
            Needs::Workspace => self.shown_workspace().is_some(),
            Needs::GitRepo => self
                .active_workspace()
                .is_some_and(|workspace| workspace.is_git_repo),
            Needs::ManyWorkspaces => self.workspaces.len() > 1,
            Needs::Spaces => !self.cached_config.spaces.is_empty(),
            Needs::ManyTabs => self
                .shown_workspace()
                .is_some_and(|workspace| workspace.tab_count() > 1),
            Needs::TerminalHosts => {
                self.local_workspace().is_some() && self.remote_hosts.iter().next().is_some()
            }
            Needs::RemoteHosts => self.remote_hosts.iter().next().is_some(),
            Needs::RemoteWorkspace => self.remote_hosts.active(),
            Needs::PortForwards => !self.remote_hosts.forwards(None).is_empty(),
            Needs::SurfaceCatalog => {
                self.remote_hosts.shown().is_none()
                    && self.active_workspace().is_some()
                    && self.surface_choices().next().is_some()
            }
        }
    }

    fn palette_shortcut(&self, name: &'static str) -> Option<String> {
        use crate::settings::tabs::shortcuts::{LISTENING_FACE, PageNote};
        if self.recording_shortcut != Some(name) {
            return self.shortcut_for_action(name).map(str::to_string);
        }
        Some(match &self.shortcut_conflict {
            Some(conflict) => PageNote::Taken {
                keys: &conflict.label,
                owner: &conflict.owner,
            }
            .text(),
            None => LISTENING_FACE.to_string(),
        })
    }

    fn editable_palette_action(&self, source: Source) -> Option<&'static str> {
        let Source::Command(idx) = source else {
            return None;
        };
        let Kind::Action(name) = COMMANDS[idx].kind else {
            return None;
        };
        (!self.remote_hosts.active()
            && self
                .effective_shortcuts
                .iter()
                .any(|entry| entry.action_name == name))
        .then_some(name)
    }

    fn command_palette_rows(&self, cx: &App) -> Vec<PaletteRow> {
        let query = self.palette_query(cx);
        let query = query.trim();
        let mut ranked: Vec<(i64, PaletteRow)> = Vec::new();

        match self.command_palette_scope {
            Some(scope) => {
                for (idx, value) in scope.values(self, cx).into_iter().enumerate() {
                    let (source, icon, details, keywords) = match &value.apply {
                        Apply::PortForward(choice) => (
                            Source::Value(idx),
                            Some(FORWARD_ICON),
                            Some(choice.detail.clone()).filter(|detail| !detail.is_empty()),
                            choice.keywords(),
                        ),
                        Apply::CreateSurface(choice) => (
                            Source::SurfaceType(idx),
                            Some(choice.icon()),
                            choice.unavailable.clone(),
                            choice.variant.variant.as_str(),
                        ),
                        _ => (Source::Value(idx), None, None, ""),
                    };
                    let typed = matches!(&value.apply,
                        Apply::PortForward(choice) if choice.is_what_was_typed());
                    let query = if typed { "" } else { query };
                    let Some(matched) = search::search(
                        &value.label,
                        keywords,
                        details.as_deref().unwrap_or_default(),
                        "",
                        query,
                    ) else {
                        continue;
                    };
                    ranked.push((
                        if typed { i64::MAX } else { matched.score },
                        PaletteRow {
                            source,
                            icon,
                            label: value.label,
                            highlights: matched.highlights,
                            value: details,
                            shortcut: None,
                            trailing: if value.current {
                                Trailing::Check
                            } else {
                                Trailing::None
                            },
                        },
                    ));
                }
            }
            None if self.command_palette_lua_category.is_some() => {
                self.push_lua_action_rows(
                    self.command_palette_lua_category.as_deref(),
                    query,
                    &mut ranked,
                );
            }
            None => {
                let section = self.command_palette_section;
                let browsing = section.is_none() && query.is_empty();
                for (idx, command) in COMMANDS.iter().enumerate() {
                    let listed = match section {
                        Some(section) => command.section == section,
                        None => true,
                    };
                    if !listed || !self.command_is_available(command) {
                        continue;
                    }
                    let value = match command.kind {
                        Kind::Scope(scope) => scope.current(self, cx),
                        _ => None,
                    };
                    let Some(matched) = search::search(
                        command.label,
                        &command.keywords.replace(' ', "|"),
                        value.as_deref().unwrap_or_default(),
                        if section.is_none() {
                            command.section.title()
                        } else {
                            ""
                        },
                        query,
                    ) else {
                        continue;
                    };
                    let trailing = match command.kind {
                        Kind::Scope(_) => Trailing::Chevron,
                        Kind::Toggle { read, .. } if read(self) => Trailing::Check,
                        _ => Trailing::None,
                    };
                    ranked.push((
                        matched.score,
                        PaletteRow {
                            source: Source::Command(idx),
                            icon: command.icon,
                            label: command.label.to_string(),
                            highlights: matched.highlights,
                            value,
                            shortcut: match command.kind {
                                Kind::Action(name) => self.palette_shortcut(name),
                                _ => None,
                            },
                            trailing,
                        },
                    ));
                }
                if section.is_none() {
                    if !browsing {
                        self.push_lua_action_rows(None, query, &mut ranked);
                    }
                    self.push_config_command_rows(query, &mut ranked);
                }
                if browsing {
                    for (idx, category) in self.lua_config.categories().into_iter().enumerate() {
                        ranked.push((
                            0,
                            PaletteRow {
                                source: Source::LuaCategory(idx),
                                icon: Some(LUA_CATEGORY_ICON),
                                label: category,
                                highlights: Vec::new(),
                                value: None,
                                shortcut: None,
                                trailing: Trailing::Chevron,
                            },
                        ));
                    }
                    for section in Section::ALL {
                        if !self.section_is_available(section) {
                            continue;
                        }
                        ranked.push((
                            0,
                            PaletteRow {
                                source: Source::Section(section),
                                icon: Some(section.icon()),
                                label: section.title().to_string(),
                                highlights: Vec::new(),
                                value: None,
                                shortcut: None,
                                trailing: Trailing::Chevron,
                            },
                        ));
                    }
                }
            }
        }

        if !query.is_empty() {
            ranked.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
            let mut rows = Vec::new();
            let mut groups: Vec<(&str, Vec<PaletteRow>)> = Vec::new();
            for (_, row) in ranked {
                let name = match row.source {
                    Source::Command(idx) if self.command_palette_section.is_none() => {
                        COMMANDS[idx].section.title()
                    }
                    Source::LuaAction(idx) if self.command_palette_lua_category.is_none() => {
                        self.lua_config.actions[idx].category.as_str()
                    }
                    _ => "",
                };
                if name.is_empty() {
                    rows.push(row);
                } else if let Some((_, group)) =
                    groups.iter_mut().find(|(section, _)| *section == name)
                {
                    group.push(row);
                } else {
                    groups.push((name, vec![row]));
                }
            }
            for (_, group) in groups {
                rows.extend(group);
            }
            return rows;
        }

        ranked.into_iter().map(|(_, row)| row).collect()
    }

    fn push_lua_action_rows(
        &self,
        category: Option<&str>,
        query: &str,
        ranked: &mut Vec<(i64, PaletteRow)>,
    ) {
        for (idx, action) in self.lua_config.actions.iter().enumerate() {
            if category.is_some_and(|category| category != action.category) {
                continue;
            }
            let keywords = std::iter::once(action.name.as_str())
                .chain(action.keywords.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join("|");
            let value = category.is_none().then(|| action.category.clone());
            let Some(matched) = search::search(
                &action.title,
                &keywords,
                action.description.as_deref().unwrap_or_default(),
                value.as_deref().unwrap_or_default(),
                query,
            ) else {
                continue;
            };
            ranked.push((
                matched.score,
                PaletteRow {
                    source: Source::LuaAction(idx),
                    icon: Some(LUA_ACTION_ICON),
                    label: action.title.clone(),
                    highlights: matched.highlights,
                    value,
                    shortcut: match self.remote_hosts.shortcuts() {
                        Some(_) => None,
                        None => self.lua_config.shortcuts.lua_label(&action.name),
                    },
                    trailing: Trailing::None,
                },
            ));
        }
    }

    fn push_config_command_rows(&self, query: &str, ranked: &mut Vec<(i64, PaletteRow)>) {
        if self.shown_workspace_idx().is_none() {
            return;
        }
        for (idx, command) in self.cached_config.commands.iter().enumerate() {
            let Some(shell) = command.shell_command() else {
                continue;
            };
            let value = command
                .description
                .as_deref()
                .map(str::trim)
                .filter(|description| !description.is_empty())
                .map(str::to_string);
            let keywords = command
                .keywords
                .iter()
                .map(String::as_str)
                .chain(std::iter::once(shell))
                .collect::<Vec<_>>()
                .join("|");
            let Some(matched) = search::search(
                &command.name,
                &keywords,
                value.as_deref().unwrap_or_default(),
                "",
                query,
            ) else {
                continue;
            };
            ranked.push((
                matched.score,
                PaletteRow {
                    source: Source::ConfigCommand(idx),
                    icon: Some(CONFIG_COMMAND_ICON),
                    label: command.name.clone(),
                    highlights: matched.highlights,
                    value,
                    shortcut: None,
                    trailing: Trailing::None,
                },
            ));
        }
    }

    fn run_config_palette_command(
        &mut self,
        idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(shell) = self
            .cached_config
            .commands
            .get(idx)
            .and_then(|command| command.shell_command().map(str::to_string))
        else {
            return;
        };
        self.close_command_palette(window, cx);
        let Some(ws_idx) = self.shown_workspace_idx() else {
            return;
        };
        self.open_tab_with_surface(
            ws_idx,
            paneflow_config::schema::TerminalSurfaceProfile::Normal,
            crate::app::workspace_ops::SurfaceLaunch {
                command: Some(shell),
                env: None,
                cwd: None,
                shell: None,
            },
            window,
            cx,
        );
    }

    fn enter_lua_category(&mut self, idx: usize, cx: &mut Context<Self>) {
        let Some(category) = self.lua_config.categories().into_iter().nth(idx) else {
            return;
        };
        self.command_palette_lua_category = Some(category);
        self.command_palette_section = None;
        self.command_palette_scope = None;
        self.reset_palette_input(cx);
        self.command_palette_select(0, cx);
    }

    fn leave_lua_category(&mut self, cx: &mut Context<Self>) {
        let Some(category) = self.command_palette_lua_category.take() else {
            return;
        };
        self.reset_palette_input(cx);
        let position = self
            .lua_config
            .categories()
            .iter()
            .position(|known| *known == category);
        match position {
            Some(idx) => self.select_palette_row(Source::LuaCategory(idx), cx),
            None => self.command_palette_select(0, cx),
        }
    }

    fn run_lua_palette_action(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(action) = self.lua_config.actions.get(idx) else {
            return;
        };
        let name = action.name.clone();
        self.close_command_palette(window, cx);
        self.invoke_lua_action(name, None, "palette", window, cx);
    }

    pub(crate) fn command_palette_select(&mut self, idx: usize, cx: &mut Context<Self>) {
        self.command_palette_selected = idx;
        let completion = self
            .command_palette_rows(cx)
            .get(idx)
            .map(|row| SharedString::from(row.label.clone()));
        self.command_palette_input
            .update(cx, |input, cx| input.set_completion(completion, cx));
        self.command_palette_scroll
            .scroll_to_item(idx, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn command_palette_step(&mut self, target: usize, window: &mut Window, cx: &mut Context<Self>) {
        if target != self.command_palette_selected {
            self.command_palette_select(target, cx);
            self.preview_palette_value(window, cx);
        }
    }

    fn command_palette_point_at(
        &mut self,
        idx: usize,
        pointer: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let moved = std::mem::replace(&mut self.command_palette_pointer, pointer) != pointer;
        if moved && self.recording_shortcut.is_none() && idx != self.command_palette_selected {
            self.command_palette_select(idx, cx);
        }
    }

    fn command_palette_complete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.command_palette_selected;
        let rows = self.command_palette_rows(cx);
        let Some(row) = rows.get(selected) else {
            return;
        };
        if row.trailing == Trailing::Chevron {
            self.command_palette_run(selected, window, cx);
            return;
        }
        if self.command_palette_scope == Some(Scope::ForwardPort) {
            return;
        }
        let label = row.label.clone();
        self.command_palette_input
            .update(cx, |input, cx| input.set_value(label, cx));
    }

    fn preview_palette_value(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(scope) = self.command_palette_scope else {
            return;
        };
        let Some(Source::Value(source)) = self
            .command_palette_rows(cx)
            .get(self.command_palette_selected)
            .map(|row| row.source)
        else {
            return;
        };
        let Some(value) = scope.values(self, cx).into_iter().nth(source) else {
            return;
        };
        if value.current || !value.apply.applies_in_place() {
            return;
        }
        self.apply_scope_value(value, window, cx);
    }

    pub(crate) fn open_move_workspace_to_space_palette(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.cached_config.spaces.is_empty() || self.shown_workspace_idx().is_none() {
            return;
        }
        if !self.command_palette_open {
            self.open_command_palette(window, cx);
        }
        if !self.command_palette_open {
            return;
        }
        self.command_palette_section = None;
        self.enter_palette_scope(Scope::MoveToSpace, cx);
    }

    pub(crate) fn open_workspace_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_command_palette(window, cx);
        if self.command_palette_open {
            self.command_palette_section = None;
            self.enter_palette_scope(Scope::Workspace, cx);
        }
    }

    fn enter_palette_section(&mut self, section: Section, cx: &mut Context<Self>) {
        self.command_palette_section = Some(section);
        self.command_palette_scope = None;
        self.reset_palette_input(cx);
        self.command_palette_select(0, cx);
    }

    fn leave_palette_section(&mut self, cx: &mut Context<Self>) {
        let Some(section) = self.command_palette_section.take() else {
            return;
        };
        self.reset_palette_input(cx);
        self.select_palette_row(Source::Section(section), cx);
    }

    fn select_palette_row(&mut self, source: Source, cx: &mut Context<Self>) {
        let selected = self
            .command_palette_rows(cx)
            .iter()
            .position(|row| row.source == source)
            .unwrap_or(0);
        self.command_palette_select(selected, cx);
    }

    fn leave_palette_level(&mut self, cx: &mut Context<Self>) -> bool {
        if self.command_palette_scope.is_some() {
            self.leave_palette_scope(cx);
            true
        } else if self.command_palette_section.is_some() {
            self.leave_palette_section(cx);
            true
        } else if self.command_palette_lua_category.is_some() {
            self.leave_lua_category(cx);
            true
        } else {
            false
        }
    }

    fn enter_palette_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        self.command_palette_scope = Some(scope);
        self.reset_palette_input(cx);
        let selected = scope
            .values(self, cx)
            .iter()
            .position(|value| value.current)
            .unwrap_or(0);
        self.command_palette_select(selected, cx);
    }

    fn leave_palette_scope(&mut self, cx: &mut Context<Self>) {
        let Some(scope) = self.command_palette_scope.take() else {
            return;
        };
        self.reset_palette_input(cx);
        let owner = COMMANDS
            .iter()
            .position(|command| matches!(command.kind, Kind::Scope(other) if other == scope));
        match owner {
            Some(owner) => self.select_palette_row(Source::Command(owner), cx),
            None => self.command_palette_select(0, cx),
        }
    }

    fn apply_scope_value(
        &mut self,
        value: ScopeValue,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match value.apply {
            Apply::Setting { key, nested, value } => self.persist_setting(nested, key, value, cx),
            Apply::Theme(idx) => {
                if let Some(palette) = crate::theme::palettes().get(idx) {
                    self.show_theme(palette.name, window.appearance(), cx);
                }
            }
            Apply::Mode(mode) => self.apply_theme_mode(mode, window.appearance(), cx),
            Apply::BackgroundStyle(style) => self.apply_background_style(style, cx),
            Apply::Workspace(idx) => self.select_workspace(idx, window, cx),
            Apply::Space(space) => {
                self.activate_space(space, Some(window), cx);
            }
            Apply::MoveToSpace(space) => {
                if let Some(idx) = self.shown_workspace_idx() {
                    self.move_workspace_to_space(idx, space, window, cx);
                }
            }
            Apply::MoveToNewSpace => {
                if let Some(idx) = self.shown_workspace_idx() {
                    self.move_workspace_to_new_space(idx, window, cx);
                }
            }
            Apply::Tab(idx) => {
                if let Some(workspace) = self.shown_workspace_idx() {
                    self.select_workspace_tab(workspace, idx, window, cx);
                } else {
                    self.select_remote_tab_at(idx, cx);
                }
            }
            Apply::Action(name) => {
                if let Some(action) = crate::keybindings::action_for_name(name) {
                    window.dispatch_action(action, cx);
                }
            }
            Apply::Shell(shell) => self.open_listed_shell(shell, window, cx),
            Apply::Settings(section) => self.open_settings_at(section, window, cx),
            Apply::Surface(surface_id) => self.open_activity_row(surface_id, window, cx),
            Apply::CreateSurface(choice) => {
                self.pick_surface(&choice.variant.variant, None, cx);
            }
            Apply::AddRemoteHost(typed) => match crate::app::remote_hosts::host_address(&typed) {
                Ok(address) => self.add_remote_host(address, cx),
                Err(reason) => self.show_toast(reason, cx),
            },
            Apply::RemoveRemoteHost(host) => self.ask_to_remove_host(&host, window, cx),
            Apply::PortForward(choice) => self.choose_port_forward(choice, cx),
            Apply::TerminalOn(host) => {
                if let Some(target) = self.focused_local_pane() {
                    if let Err(message) = self.open_terminal_in_pane_on(
                        &host,
                        &target,
                        Some(crate::layout::SplitDirection::Vertical),
                        cx,
                    ) {
                        self.show_toast(message, cx);
                    }
                } else {
                    self.open_terminal_on(&host, cx);
                }
            }
        }
    }

    fn command_palette_run(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = self.command_palette_rows(cx).get(idx).map(|row| row.source) else {
            return;
        };
        self.command_palette_select(idx, cx);

        let command = match (source, self.command_palette_scope) {
            (Source::Value(value) | Source::SurfaceType(value), Some(scope)) => {
                let Some(value) = scope.values(self, cx).into_iter().nth(value) else {
                    return;
                };
                if value.apply.applies_in_place() {
                    self.apply_scope_value(value, window, cx);
                    return;
                }
                if let Apply::CreateSurface(choice) = &value.apply
                    && let Some(reason) = &choice.unavailable
                {
                    self.show_toast(reason.clone(), cx);
                    return;
                }
                if let Apply::AddRemoteHost(typed) = &value.apply
                    && let Err(reason) = crate::app::remote_hosts::host_address(typed)
                {
                    self.show_toast(reason, cx);
                    return;
                }
                self.close_command_palette(window, cx);
                self.apply_scope_value(value, window, cx);
                return;
            }
            (Source::Section(section), _) => {
                self.enter_palette_section(section, cx);
                return;
            }
            (Source::LuaCategory(idx), _) => {
                self.enter_lua_category(idx, cx);
                return;
            }
            (Source::LuaAction(idx), _) => {
                self.run_lua_palette_action(idx, window, cx);
                return;
            }
            (Source::ConfigCommand(idx), _) => {
                self.run_config_palette_command(idx, window, cx);
                return;
            }
            (Source::Command(command), _) => command,
            (Source::Value(_) | Source::SurfaceType(_), None) => return,
        };

        let Some(command) = COMMANDS.get(command) else {
            return;
        };
        match command.kind {
            Kind::Scope(scope) => {
                let refusal = (scope == Scope::ForwardPort)
                    .then(|| self.refusal_to_forward())
                    .flatten();
                match refusal {
                    Some(reason) => self.show_toast(reason, cx),
                    None => self.enter_palette_scope(scope, cx),
                }
            }
            Kind::Action(name) => {
                let action = crate::keybindings::action_for_name(name);
                self.close_command_palette(window, cx);
                if let Some(action) = action {
                    window.dispatch_action(action, cx);
                }
            }
            Kind::Run(run) => {
                self.close_command_palette(window, cx);
                run(self, window, cx);
            }
            Kind::Toggle { read, write } => {
                let next = !read(self);
                write(self, next, cx);
            }
        }
    }

    fn handle_command_palette_capture_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.recording_shortcut.is_some() {
            self.handle_shortcut_recording(&event.keystroke, window, cx);
            cx.stop_propagation();
            return;
        }
        if event.keystroke.key != "backspace" || !self.palette_query(cx).is_empty() {
            return;
        }
        if self.leave_palette_level(cx) {
            cx.stop_propagation();
        }
    }

    pub(crate) fn handle_command_palette_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = self.command_palette_rows(cx);
        let len = rows.len();
        let last = len.saturating_sub(1);
        let page = visible_rows(window);
        let selected = self.command_palette_selected;
        match event.keystroke.key.as_str() {
            "escape" => {
                if !self.leave_palette_level(cx) {
                    self.close_command_palette(window, cx);
                }
                cx.stop_propagation();
            }
            "enter"
                if event.keystroke.modifiers == gpui::Modifiers::control()
                    || event.keystroke.modifiers == gpui::Modifiers::shift() =>
            {
                if let Some(name) = rows
                    .get(selected)
                    .and_then(|row| self.editable_palette_action(row.source))
                {
                    self.start_shortcut_recording(name);
                    cx.notify();
                }
                cx.stop_propagation();
            }
            "enter" => {
                if selected < len {
                    self.command_palette_run(selected, window, cx);
                }
                cx.stop_propagation();
            }
            "tab" => {
                self.command_palette_complete(window, cx);
                cx.stop_propagation();
            }
            "up" => {
                self.command_palette_step(selected.checked_sub(1).unwrap_or(last), window, cx);
                cx.stop_propagation();
            }
            "down" => {
                self.command_palette_step(
                    if selected >= last { 0 } else { selected + 1 },
                    window,
                    cx,
                );
                cx.stop_propagation();
            }
            "pageup" => {
                self.command_palette_step(selected.saturating_sub(page), window, cx);
                cx.stop_propagation();
            }
            "pagedown" => {
                self.command_palette_step((selected + page).min(last), window, cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn render_palette_field(
        &self,
        ui: crate::theme::ColorPalette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let focus = self.command_palette_input.read(cx).focus_handle.clone();
        let focused = focus.is_focused(window);
        let has_query = !self.palette_query(cx).is_empty();
        let chip_inset = px((FIELD_HEIGHT - CHIP_HEIGHT) / 2.);
        let chip = match (self.command_palette_scope, self.command_palette_section) {
            (Some(scope), _) => Some(scope.title()),
            (None, Some(section)) => Some(section.title()),
            (None, None) => None,
        };
        let prefix = chip.map(|title| {
            div()
                .relative()
                .flex_none()
                .h(px(CHIP_HEIGHT))
                .px(px(8.))
                .flex()
                .items_center()
                .child(squircle_fill(
                    CHIP_RADIUS,
                    with_alpha(ui.overlay_tint_color, 0.18),
                ))
                .child(
                    div()
                        .relative()
                        .text_color(ui.text_color)
                        .child(SharedString::from(title)),
                )
                .into_any_element()
        });
        let prefix_shown = prefix.is_some();

        filter_field(
            "command-palette-field",
            "command-palette-field-clear",
            "Search the command palette",
            ui,
            compact_pick::field_style(),
            focused,
            has_query,
            true,
            prefix,
            self.command_palette_input.clone(),
            cx.listener(|this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.command_palette_input
                    .update(cx, |input, cx| input.clear(cx));
                let focus = this.command_palette_input.read(cx).focus_handle.clone();
                window.focus(&focus, cx);
            }),
        )
        .when(prefix_shown, |field| field.pl(chip_inset))
        .flex_none()
        .m(px(FIELD_MARGIN))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            window.focus(&focus, cx);
            cx.stop_propagation();
        })
        .into_any_element()
    }

    fn render_palette_row(
        &self,
        idx: usize,
        row: &PaletteRow,
        count: usize,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        palette_option(
            idx,
            row,
            count,
            idx == self.command_palette_selected,
            ui,
            cx.listener(move |this, _: &ClickEvent, window, cx| {
                if this.recording_shortcut.is_some() {
                    this.cancel_shortcut_recording();
                    cx.notify();
                } else {
                    this.command_palette_run(idx, window, cx);
                }
                cx.stop_propagation();
            }),
            self.editable_palette_action(row.source)
                .map(|name| (&mut *cx, name)),
        )
        .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
            this.command_palette_point_at(idx, event.position, cx);
        }))
        .into_any_element()
    }

    pub(crate) fn palette_empty_notice(&self, cx: &App) -> SharedString {
        match self.command_palette_scope {
            Some(Scope::Activity) if Scope::Activity.values(self, cx).is_empty() => {
                crate::app::activity::NOTHING_NEEDS_YOU.into()
            }
            Some(Scope::AddRemoteHost) => crate::app::remote_hosts::ENTER_AN_ADDRESS.into(),
            Some(Scope::ForwardPort) => self.forward_port_notice().into(),
            Some(Scope::ClosePortForward) => NO_PORT_FORWARDS.into(),
            _ => PALETTE_EMPTY.into(),
        }
    }

    fn command_palette_list_label(&self) -> SharedString {
        match (
            self.command_palette_scope,
            self.command_palette_section,
            self.command_palette_lua_category.as_deref(),
        ) {
            (Some(scope), _, _) => scope.title().into(),
            (None, Some(section), _) => section.title().into(),
            (None, None, Some(category)) => SharedString::from(category.to_string()),
            (None, None, None) => PALETTE_LIST_LABEL.into(),
        }
    }

    pub(crate) fn render_command_palette(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        with_rounded_shape(|| self.build_command_palette(window, cx))
    }

    fn build_command_palette(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let ui = crate::theme::active_palette();
        let rows = Rc::new(self.command_palette_rows(cx));
        let viewport = window.viewport_size();
        let shown = visible_rows(window);

        let list = if rows.is_empty() {
            compact_pick::notice("command-palette-empty", self.palette_empty_notice(cx), ui)
                .into_any_element()
        } else {
            let items = rows.clone();
            let count = rows.len();
            quick_pick::list_box("command-palette-options", self.command_palette_list_label())
                .child(
                    uniform_list(
                        "command-palette-list",
                        count,
                        cx.processor(move |this, range: Range<usize>, _, cx| {
                            range
                                .filter_map(|idx| {
                                    let row = items.get(idx)?;
                                    Some(with_rounded_shape(|| {
                                        this.render_palette_row(idx, row, count, ui, cx)
                                    }))
                                })
                                .collect::<Vec<_>>()
                        }),
                    )
                    .w_full()
                    .h(px(ROW_HEIGHT) * count.min(shown) as f32)
                    .track_scroll(&self.command_palette_scroll),
                )
                .into_any_element()
        };

        let panel = compact_pick::panel(
            "command-palette",
            compact_pick::width_within(PALETTE_WIDTH, viewport, PALETTE_MARGIN),
            ui,
        )
        .role(Role::Group)
        .aria_label(PALETTE_LABEL)
        .capture_key_down(cx.listener(Self::handle_command_palette_capture_key_down))
        .on_key_down(cx.listener(Self::handle_command_palette_key_down))
        .on_mouse_down_out(cx.listener(|this, _, window, cx| {
            this.close_command_palette(window, cx);
        }))
        .child(self.render_palette_field(ui, window, cx))
        .child(
            div()
                .flex_none()
                .px(px(LIST_PADDING))
                .pb(px(LIST_PADDING))
                .child(list),
        );

        deferred(
            div()
                .id("command-palette-backdrop")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_start()
                .justify_center()
                .pt(px(PALETTE_TOP_MARGIN))
                .child(panel),
        )
        .with_priority(7)
        .into_any_element()
    }
}

impl PaletteRow {
    fn checked(&self) -> Option<bool> {
        let checkable = match self.source {
            Source::Value(_) => true,
            Source::Command(idx) => COMMANDS
                .get(idx)
                .is_some_and(|command| matches!(command.kind, Kind::Toggle { .. })),
            Source::Section(_)
            | Source::LuaCategory(_)
            | Source::LuaAction(_)
            | Source::SurfaceType(_)
            | Source::ConfigCommand(_) => false,
        };
        checkable.then_some(self.trailing == Trailing::Check)
    }

    fn pick_option(&self, idx: usize, count: usize, selected: bool) -> quick_pick::PickOption {
        quick_pick::PickOption::new(self.label.clone(), idx, count)
            .selected(selected)
            .description(self.value.clone())
            .shortcut(self.shortcut.clone())
            .checked(self.checked())
    }
}

fn palette_option(
    idx: usize,
    row: &PaletteRow,
    count: usize,
    selected: bool,
    ui: crate::theme::ColorPalette,
    on_press: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    edit: Option<(&mut Context<PaneFlowApp>, &'static str)>,
) -> Stateful<Div> {
    let muted_color = ui.text_muted_color;
    let mut element = compact_pick::row(
        SharedString::from(format!("command-palette-row-{idx}")),
        row.pick_option(idx, count, selected),
        ui,
    )
    .on_activate(on_press);
    if let Some(icon) = row.icon {
        element = element.child(div().relative().flex_none().size(px(GLYPH_SIZE)).child(
            crate::app::surface_creator::catalog_tile(icon).unwrap_or_else(|| {
                svg()
                    .size_full()
                    .path(icon)
                    .text_color(muted_color)
                    .into_any_element()
            }),
        ));
    }
    element = element.child(compact_pick::label(row.label.clone(), &row.highlights, ui));

    if let Some(value) = &row.value {
        element = element.child(
            div()
                .relative()
                .flex_none()
                .max_w(px(200.))
                .overflow_x_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(muted_color)
                .child(SharedString::from(value.clone())),
        );
    }

    if let Some(shortcut) = &row.shortcut {
        let keys = div()
            .relative()
            .flex_none()
            .max_w(px(260.))
            .overflow_x_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_color(muted_color);
        let shortcut = SharedString::from(shortcut.clone());
        element = if let Some((cx, name)) = edit {
            element.child(
                keys.id(("palette-shortcut", idx))
                    .child(crate::ui_primitives::button_hover())
                    .child(shortcut)
                    .role(Role::Button)
                    .aria_label(format!("Edit shortcut for {}", row.label))
                    .on_activate(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        if this.recording_shortcut == Some(name) {
                            this.cancel_shortcut_recording();
                        } else {
                            this.command_palette_select(idx, cx);
                            this.start_shortcut_recording(name);
                        }
                        let focus = this.command_palette_input.read(cx).focus_handle.clone();
                        window.focus(&focus, cx);
                        cx.notify();
                    })),
            )
        } else {
            element.child(keys.child(shortcut))
        };
    }

    match row.trailing {
        Trailing::Chevron => element.child(
            svg()
                .relative()
                .flex_none()
                .size(px(12.))
                .path("icons/chevron-right.svg")
                .text_color(muted_color),
        ),
        Trailing::Check => element.child(
            svg()
                .relative()
                .flex_none()
                .size(px(13.))
                .path("icons/check.svg")
                .text_color(ui.text_color),
        ),
        Trailing::None => element,
    }
}

#[cfg(test)]
impl PaneFlowApp {
    pub(crate) fn command_palette_entries(&self, cx: &App) -> Vec<(String, Option<String>)> {
        self.command_palette_rows(cx)
            .into_iter()
            .map(|row| (row.label, row.value))
            .collect()
    }

    pub(crate) fn command_palette_filter(&mut self, query: &str, cx: &mut Context<Self>) {
        let query = query.to_string();
        self.command_palette_input
            .update(cx, |input, cx| input.set_value(query, cx));
    }

    pub(crate) fn command_palette_choose(
        &mut self,
        label: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let idx = self
            .command_palette_rows(cx)
            .iter()
            .position(|row| row.label == label)
            .unwrap_or_else(|| panic!("no palette row labelled {label}"));
        self.command_palette_run(idx, window, cx);
    }

    pub(crate) fn command_palette_is_open(&self) -> bool {
        self.command_palette_open
    }

    pub(crate) fn command_palette_exposed_options(&self, cx: &App) -> Vec<gpui::accesskit::Node> {
        let rows = self.command_palette_rows(cx);
        let count = rows.len();
        rows.iter()
            .enumerate()
            .map(|(idx, row)| {
                exposed(&palette_option(
                    idx,
                    row,
                    count,
                    idx == self.command_palette_selected,
                    crate::theme::active_palette(),
                    |_, _, _| {},
                    None,
                ))
            })
            .collect()
    }
}

#[cfg(test)]
fn exposed<E: gpui::Element>(element: &E) -> gpui::accesskit::Node {
    let role = element
        .a11y_role()
        .expect("the element exposes an accessibility role");
    let mut node = gpui::accesskit::Node::new(role);
    element.write_a11y_info(&mut node);
    node
}

#[cfg(test)]
mod tests {
    use super::{
        COMMANDS, Kind, PALETTE_EMPTY, PALETTE_LABEL, PaletteRow, Source, Trailing, exposed,
        palette_option,
    };
    use crate::ui_primitives::{compact_pick, quick_pick};
    use gpui::accesskit::{Action, Role, Toggled};

    fn row(source: Source, label: &str, trailing: Trailing) -> PaletteRow {
        PaletteRow {
            source,
            icon: None,
            label: label.to_string(),
            highlights: Vec::new(),
            value: None,
            shortcut: None,
            trailing,
        }
    }

    fn toggle_command() -> usize {
        COMMANDS
            .iter()
            .position(|command| matches!(command.kind, Kind::Toggle { .. }))
            .expect("the catalog holds a toggle")
    }

    fn scope_command() -> usize {
        COMMANDS
            .iter()
            .position(|command| matches!(command.kind, Kind::Scope(_)))
            .expect("the catalog holds a scope")
    }

    fn action_command() -> usize {
        COMMANDS
            .iter()
            .position(|command| matches!(command.kind, Kind::Action(_)))
            .expect("the catalog holds an action")
    }

    fn options(rows: &[PaletteRow], selected: usize) -> Vec<gpui::accesskit::Node> {
        rows.iter()
            .enumerate()
            .map(|(idx, row)| {
                exposed(&palette_option(
                    idx,
                    row,
                    rows.len(),
                    idx == selected,
                    crate::theme::active_palette(),
                    |_, _, _| {},
                    None,
                ))
            })
            .collect()
    }

    #[test]
    fn every_palette_row_is_an_option_named_numbered_and_pressable() {
        let mut shortcut = row(
            Source::Command(action_command()),
            "Split right",
            Trailing::None,
        );
        shortcut.shortcut = Some("⌘D".to_string());
        let mut scope = row(Source::Command(scope_command()), "Theme", Trailing::Chevron);
        scope.value = Some("Default Dark".to_string());
        let rows = vec![
            shortcut,
            scope,
            row(
                Source::Command(toggle_command()),
                "Word wrap",
                Trailing::Check,
            ),
            row(
                Source::Command(toggle_command()),
                "Line numbers",
                Trailing::None,
            ),
            row(Source::Value(0), "Light", Trailing::None),
            row(Source::Value(1), "Dark", Trailing::Check),
            row(Source::LuaAction(0), "Deploy", Trailing::None),
        ];
        let nodes = options(&rows, 1);
        for (idx, (row, node)) in rows.iter().zip(&nodes).enumerate() {
            let label = row.label.as_str();
            assert_eq!(node.role(), Role::ListBoxOption, "{label}");
            assert_eq!(node.label(), Some(label));
            assert_eq!(node.is_selected(), Some(idx == 1), "{label}");
            assert_eq!(node.position_in_set(), Some(idx + 1), "{label}");
            assert_eq!(node.size_of_set(), Some(rows.len()), "{label}");
            assert!(node.supports_action(Action::Click), "{label}");
        }
        assert_eq!(nodes[0].keyboard_shortcut(), Some("⌘D"));
        assert_eq!(nodes[1].description(), Some("Default Dark"));
        let checked: Vec<Option<Toggled>> = nodes.iter().map(|node| node.toggled()).collect();
        assert_eq!(
            checked,
            [
                None,
                None,
                Some(Toggled::True),
                Some(Toggled::False),
                Some(Toggled::False),
                Some(Toggled::True),
                None,
            ]
        );
    }

    #[test]
    fn a_filtered_palette_numbers_its_options_among_the_rows_it_keeps() {
        let kept = vec![
            row(
                Source::Command(action_command()),
                "Close pane",
                Trailing::None,
            ),
            row(Source::LuaAction(2), "Close all", Trailing::None),
        ];
        let nodes = options(&kept, 0);
        let exposed: Vec<_> = nodes
            .iter()
            .map(|node| {
                (
                    node.label(),
                    node.position_in_set(),
                    node.size_of_set(),
                    node.is_selected(),
                )
            })
            .collect();
        assert_eq!(
            exposed,
            [
                (Some("Close pane"), Some(1), Some(2), Some(true)),
                (Some("Close all"), Some(2), Some(2), Some(false)),
            ]
        );
    }

    #[test]
    fn the_palette_lists_its_options_in_a_named_list_box_and_says_when_nothing_matches() {
        let list = exposed(&quick_pick::list_box("command-palette-options", "Commands"));
        assert_eq!(list.role(), Role::ListBox);
        assert_eq!(list.label(), Some("Commands"));
        let empty = exposed(&compact_pick::notice(
            "command-palette-empty",
            PALETTE_EMPTY,
            crate::theme::active_palette(),
        ));
        assert_eq!(empty.role(), Role::Label);
        assert_eq!(empty.label(), Some(PALETTE_EMPTY));
        assert!(!PALETTE_LABEL.is_empty());
    }
}
