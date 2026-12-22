use gpui::{
    AnyElement, ClickEvent, Context, Div, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Role, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px,
};
use paneflow_agent_config::usage::accounts::UsageAgent;

use super::model::{
    AccountBlock, BlockBody, UsageInputs, UsageView, WindowRow, agent_shown, usage_view,
};
use super::render::{focus_ring, runtime_logo, tabular_numerals};
use crate::settings::components::with_alpha;
use crate::settings::kit::{self, Ink, MeterTone, Text};
use crate::settings::search::{self, Block, SearchCard, SettingCopy};
use crate::theme::ColorPalette;
use crate::ui_primitives::AccessibleControlExt as _;
use crate::ui_primitives::{TooltipDelayExt, text_tooltip};
use crate::{PaneFlowApp, SettingsSection};

pub(crate) const INTRO: &str =
    "Plan limits come from Claude Code and Codex while they run in Paneflow.";
pub(crate) const NO_ACCOUNT: &str =
    "No Claude Code or Codex account found. Install an agent in Settings › Agents.";
const OPEN_AGENTS_LABEL: &str = "Open agent settings";
const METER_STACK_GAP: f32 = 4.;
const BODY_TOP: f32 = 2.;
const RESET_WIDTH: f32 = 88.;
const SWITCH_FOCUS_OUTSET: f32 = 3.;
const SWITCH_FOCUS_ALPHA: f32 = 0.35;

const fn sidebar_agent_copy(agent: UsageAgent) -> Option<&'static SettingCopy> {
    match agent {
        UsageAgent::ClaudeCode => Some(&search::USAGE_SIDEBAR_CLAUDE_CODE),
        UsageAgent::Codex => Some(&search::USAGE_SIDEBAR_CODEX),
        UsageAgent::Grok => None,
    }
}

pub(crate) fn sidebar_agent_choices(
    present: impl Fn(UsageAgent) -> bool,
    shown: impl Fn(UsageAgent) -> bool,
) -> Vec<(usize, UsageAgent)> {
    let choices: Vec<(usize, UsageAgent)> = UsageAgent::METERED
        .into_iter()
        .enumerate()
        .filter(|(_, agent)| present(*agent))
        .collect();
    let one_is_hidden = choices.iter().any(|(_, agent)| !shown(*agent));
    if choices.len() < 2 && !one_is_hidden {
        Vec::new()
    } else {
        choices
    }
}

#[derive(Clone, Copy)]
enum UsageButton {
    Refresh,
    OpenAgents,
    SidebarAgent(UsageAgent),
}

fn eyebrow_row(label: &'static str, ink: Ink, first: bool) -> Div {
    div()
        .flex()
        .flex_row()
        .items_end()
        .gap(px(10.))
        .pt(px(if first { 0. } else { kit::SECTION_GAP }))
        .pb(px(kit::SECTION_HEAD_GAP))
        .child(kit::section_head(ink, label, None).flex_1().min_w_0())
}

fn limit_meter(id: usize, row: &WindowRow, ink: Ink) -> AnyElement {
    div()
        .id(("usage-limit-meter", id))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(kit::METER_GAP))
        .font_features(tabular_numerals())
        .role(Role::Meter)
        .aria_label(format!("{} {}, {}", row.label, row.percent, row.reset))
        .delayed_tooltip(text_tooltip(row.reset.clone()))
        .child(
            kit::fluid_meter(
                ink,
                row.label,
                row.fraction,
                row.percent.clone(),
                MeterTone::of(row.level),
            )
            .flex_1()
            .min_w_0(),
        )
        .child(
            div()
                .flex_none()
                .w(px(RESET_WIDTH))
                .text_right()
                .whitespace_nowrap()
                .text_size(px(kit::SIZE_XS))
                .line_height(px(kit::LINE_XS))
                .text_color(ink.tertiary)
                .children(row.resets.clone()),
        )
        .into_any_element()
}

fn limit_row(index: usize, block: &AccountBlock, ui: ColorPalette) -> AnyElement {
    let ink = Ink::of(ui);
    let heading = block.heading();
    let body = match &block.body {
        BlockBody::Windows(rows) => div()
            .flex()
            .flex_col()
            .gap(px(METER_STACK_GAP))
            .pt(px(BODY_TOP))
            .children(
                rows.iter()
                    .enumerate()
                    .map(|(window, row)| limit_meter(index * 4 + window, row, ink)),
            ),
        BlockBody::Message(message) => kit::line(ink, message.clone()),
    };
    kit::row(
        ink,
        Some(runtime_logo(block.agent.runtime_slug(), kit::LEAD, ui)),
        Text::new(heading.clone()).line(body),
        None,
    )
    .id(("usage-limit", index))
    .debug_selector(move || format!("usage-limit-{index}"))
    .role(Role::Group)
    .aria_label(heading)
    .into_any_element()
}

fn limits_card(view: &UsageView, ui: ColorPalette) -> AnyElement {
    let ink = Ink::of(ui);
    let mut card = kit::group(ink);
    for (index, block) in view.blocks.iter().enumerate() {
        if index > 0 {
            card = card.child(kit::rule(ink));
        }
        card = card.child(limit_row(index, block, ui));
    }
    card.into_any_element()
}

impl PaneFlowApp {
    pub(crate) fn usage_page_view(&self) -> Option<UsageView> {
        let active_space = self
            .active_space
            .as_ref()
            .and_then(|id| self.cached_config.space(id))
            .map(|space| space.name.as_str());
        usage_view(&UsageInputs {
            defaults: &self.default_account_keys(),
            inventory: &self.usage.inventory,
            plans: &self.usage.plans,
            agents: None,
            active_space,
            home: self.usage.home.as_deref(),
            now_ms: super::now_ms(),
            utc_offset_secs: self.usage.utc_offset_secs,
        })
    }

    pub(crate) fn render_usage_heading(
        &self,
        title: impl IntoElement,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ui = crate::theme::active_palette();
        let ink = Ink::of(ui);
        let updated = self.usage_page_view().and_then(|view| view.updated);
        let focused = self.usage.refresh_focus.is_focused(window);
        let refresh = kit::icon_button("usage-refresh", "Refresh", "icons/refresh.svg", ink)
            .relative()
            .track_focus(&self.usage.refresh_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.handle_usage_button_key(UsageButton::Refresh, event, window, cx);
            }))
            .on_activate(cx.listener(|this, _: &ClickEvent, _window, cx| {
                this.refresh_usage_page(cx);
            }))
            .when(focused, |button| {
                button.child(focus_ring(
                    crate::ui_primitives::icon_button_radius(px(crate::settings::kit::ICON_BUTTON)),
                    ui,
                ))
            });
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .px(px(kit::TEXT_INSET))
            .pb(px(kit::SECTION_GAP))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .child(title)
                    .child(div().flex_1())
                    .when_some(updated, |row, updated| {
                        row.child(
                            div()
                                .text_size(px(kit::SIZE_SM))
                                .font_features(tabular_numerals())
                                .text_color(ink.tertiary)
                                .child(updated),
                        )
                    })
                    .child(refresh),
            )
            .child(kit::page_description(ink, INTRO))
            .into_any_element()
    }

    pub(crate) fn render_usage_content(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ui = crate::theme::active_palette();
        let ink = Ink::of(ui);
        let limits = match self.usage_page_view() {
            Some(view) => limits_card(&view, ui),
            None => self.render_no_account_card(ui, window, cx),
        };
        let limits_copy = &search::USAGE_PLAN_LIMITS;
        let sidebar_choices = self.usage_sidebar_agent_choices();
        let sidebar = (!sidebar_choices.is_empty()).then(|| {
            let (matched, rows) = self
                .render_sidebar_agents_card(&sidebar_choices, window, cx)
                .into_rows();
            Block::new("Sidebar")
                .found(matched)
                .child(eyebrow_row("Sidebar", ink, false))
                .child(kit::search_group(ink, rows))
                .finish()
        });
        div()
            .flex()
            .flex_col()
            .child(
                Block::new("Plan limits")
                    .child(eyebrow_row("Plan limits", ink, true))
                    .region(
                        "usage-plan-limits",
                        &[limits_copy.title, limits_copy.description],
                        limits,
                    )
                    .finish(),
            )
            .children(sidebar)
            .into_any_element()
    }

    fn usage_sidebar_agent_choices(&self) -> Vec<(UsageAgent, FocusHandle)> {
        let listed = self.sidebar_usage_agents();
        sidebar_agent_choices(
            |agent| {
                self.usage
                    .inventory
                    .iter()
                    .any(|entry| entry.account.agent == agent)
            },
            |agent| agent_shown(listed, agent),
        )
        .into_iter()
        .filter_map(|(index, agent)| {
            Some((agent, self.usage.sidebar_agent_focus.get(index)?.clone()))
        })
        .collect()
    }

    fn render_sidebar_agents_card(
        &self,
        choices: &[(UsageAgent, FocusHandle)],
        window: &Window,
        cx: &mut Context<Self>,
    ) -> SearchCard {
        let ui = crate::theme::active_palette();
        let ink = Ink::of(ui);
        let shown = self.sidebar_usage_agents();
        let mut card = SearchCard::new();
        for (index, (agent, handle)) in choices.iter().enumerate() {
            let agent = *agent;
            let Some(copy) = sidebar_agent_copy(agent) else {
                continue;
            };
            let switch = kit::switch(
                ("usage-sidebar-agent", index),
                copy.title,
                agent_shown(shown, agent),
                ink,
            )
            .relative()
            .track_focus(handle)
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                this.handle_usage_button_key(UsageButton::SidebarAgent(agent), event, window, cx);
            }))
            .on_activate(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                this.toggle_sidebar_usage_agent(agent, cx);
            }))
            .when(handle.is_focused(window), |switch| {
                switch.child(
                    div()
                        .absolute()
                        .top(px(-SWITCH_FOCUS_OUTSET))
                        .bottom(px(-SWITCH_FOCUS_OUTSET))
                        .left(px(-SWITCH_FOCUS_OUTSET))
                        .right(px(-SWITCH_FOCUS_OUTSET))
                        .rounded_full()
                        .border(px(1.5))
                        .border_color(with_alpha(ui.text_color, SWITCH_FOCUS_ALPHA)),
                )
            });
            let lead = crate::settings::tabs::space_accounts::ACCOUNT_AGENTS
                .iter()
                .find(|(usage, _)| *usage == agent)
                .map(|(_, terminal)| kit::agent_mark(*terminal, kit::LEAD, ink));
            card = card.row(
                copy,
                kit::row(
                    ink,
                    lead,
                    Text::new(copy.title).line(kit::line(ink, copy.description)),
                    Some(switch.into_any_element()),
                ),
            );
        }
        card
    }

    fn render_no_account_card(
        &self,
        ui: ColorPalette,
        _window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ink = Ink::of(ui);
        kit::group(ink)
            .child(kit::row(
                ink,
                Some(kit::disc(ink, "icons/settings/ai-magic.svg")),
                Text::new("No agent account yet").line(kit::line(ink, NO_ACCOUNT)),
                None,
            ))
            .child(kit::rule(ink))
            .child(
                kit::link_row(
                    "usage-open-agents",
                    ink,
                    None,
                    Text::new(OPEN_AGENTS_LABEL),
                    kit::Place::Last,
                )
                .track_focus(&self.usage.open_agents_focus)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    this.handle_usage_button_key(UsageButton::OpenAgents, event, window, cx);
                }))
                .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.select_settings_section(SettingsSection::Agents, window, cx);
                })),
            )
            .into_any_element()
    }

    fn handle_usage_button_key(
        &mut self,
        button: UsageButton,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "tab" => self.step_usage_focus(!event.keystroke.modifiers.shift, window, cx),
            "enter" | "space" if !event.keystroke.modifiers.modified() => match button {
                UsageButton::Refresh => self.refresh_usage_page(cx),
                UsageButton::OpenAgents => {
                    self.select_settings_section(SettingsSection::Agents, window, cx);
                }
                UsageButton::SidebarAgent(agent) => self.toggle_sidebar_usage_agent(agent, cx),
            },
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(crate) fn step_usage_focus(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut stops = vec![self.usage.refresh_focus.clone()];
        if self.usage_page_view().is_none() {
            stops.push(self.usage.open_agents_focus.clone());
        }
        stops.extend(
            self.usage_sidebar_agent_choices()
                .into_iter()
                .map(|(_, handle)| handle),
        );
        let current = stops.iter().position(|handle| handle.is_focused(window));
        let next = match (current, forward) {
            (None, true) => Some(0),
            (None, false) => stops.len().checked_sub(1),
            (Some(at), true) => (at + 1 < stops.len()).then_some(at + 1),
            (Some(at), false) => at.checked_sub(1),
        };
        match next.and_then(|at| stops.get(at)) {
            Some(handle) => {
                window.focus(handle, cx);
            }
            None => window.focus(&self.settings_focus, cx),
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use gpui::size;
    use paneflow_agent_config::usage::model::UsageLevel;

    use super::*;

    #[test]
    fn the_sidebar_choice_needs_accounts_of_two_agents() {
        assert_eq!(
            sidebar_agent_choices(|_| true, |_| true),
            [(0, UsageAgent::ClaudeCode), (1, UsageAgent::Codex)]
        );
        let only_codex = |agent| agent == UsageAgent::Codex;
        assert_eq!(sidebar_agent_choices(only_codex, |_| true), []);
        assert_eq!(
            sidebar_agent_choices(only_codex, |_| false),
            [(1, UsageAgent::Codex)],
            "a hidden agent that is the only one left can still be turned back on"
        );
        assert_eq!(sidebar_agent_choices(|_| false, |_| false), []);
        for agent in UsageAgent::ALL {
            assert_eq!(
                sidebar_agent_copy(agent)
                    .is_some_and(|copy| copy.title.starts_with(agent.display_name())),
                agent.reports_usage(),
                "{agent:?}"
            );
        }
    }

    struct LimitsHarness;

    impl gpui::Render for LimitsHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let block = |agent, body| AccountBlock {
                agent,
                key: String::new(),
                label: "arthur@example.com".to_string(),
                sibling_name: None,
                body,
            };
            let week = WindowRow {
                label: "Week",
                fraction: 0.73,
                level: UsageLevel::Normal,
                percent: "73%".to_string(),
                reset: "Resets Sun 11:00".to_string(),
                resets: Some("Sun 11:00".to_string()),
            };
            let view = UsageView {
                capsule: super::super::model::CapsuleView::NoData,
                blocks: vec![
                    block(UsageAgent::ClaudeCode, BlockBody::Windows(vec![week])),
                    block(
                        UsageAgent::Codex,
                        BlockBody::Message("No snapshot yet.".to_string()),
                    ),
                ],
                updated: None,
            };
            div()
                .w(px(644.))
                .child(limits_card(&view, crate::theme::active_palette()))
        }
    }

    #[gpui::test]
    fn agents_stack_in_one_card_as_wide_as_the_page(cx: &mut gpui::TestAppContext) {
        let (_view, cx) = cx.add_window_view(|_, _| LimitsHarness);
        cx.simulate_resize(size(px(800.), px(600.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let [claude, codex] = ["usage-limit-0", "usage-limit-1"]
            .map(|selector| cx.debug_bounds(selector).expect("row painted"));
        assert_eq!(claude.size.width, px(644. - 2. * kit::CARD_BORDER));
        assert_eq!(codex.size.width, claude.size.width);
        assert_eq!(codex.left(), claude.left());
        assert!(
            codex.top() >= claude.bottom(),
            "Codex sits under Claude Code"
        );
    }
}
