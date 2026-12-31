use std::time::Instant;

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, IntoElement, ParentElement, Styled, Window,
    div, prelude::*, px, svg,
};
use paneflow_config::schema::{BackgroundStyle, InterfaceStyle};

use crate::PaneFlowApp;
use crate::settings::kit;
use crate::theme::{ColorPalette, PaletteAppearance};
use crate::ui_primitives::{AccessibleControlExt as _, TooltipDelayExt as _};
use crate::{SettingsSection, ThemeMode};

use super::computers::{self, Computers};
use super::demo::{self, Demo};
use super::finale::{self, Finale};
use super::integrations::{self, SkillState};
use super::migration::Stage;
use super::parts::{
    ARROW_LEFT, ARROW_RIGHT, Anchor, Button, Face, Kind, Side, Track, caps_of, divider, dots,
    group, group_label, keycap, link, segment, segments, space,
};
use super::preview::{self, Look, Preview};
use super::route::{self, Activity, Origin, Route};
use super::{Step, Walkthrough, artwork};

const PAGE_NAME: &str = "Get Started with Paneflow";
const PANE_ICON: f32 = 16.;
const COLUMN_MIN: f32 = 260.;
const COLUMN_MAX: f32 = 560.;
const COLUMN_MARGIN: f32 = 40.;
const PAGE_PADDING: f32 = 16.;
const STYLING_PADDING: f32 = 20.;
const STYLING_GAP: f32 = 17.;
const STYLING_WITHOUT_PREVIEW: f32 = 664.;
const SKILL_PADDING: f32 = 10.;
const SKILL_RADIUS: f32 = 24.;
const SKILL_WITHOUT_DEMO: f32 = 296.;
const SKILL_BAR_STACKED: f32 = 54.;
const SKILL_SUBTITLE: f32 = 300.;
const SKILL_TILES: usize = 4;
const INSTALL_WIDTH: f32 = 112.;
const CONTROL_WIDTH: f32 = 330.;
const STACKED_BELOW: f32 = 480.;
const COPY_WIDTH: f32 = 128.;
const PAGE_WITHOUT_SCENE: f32 = 282.;
const FINISH_WITHOUT_SCENE: f32 = 296.;
const RETURN_ROW: f32 = 42.;
const CHOICE_ROW: f32 = 58.;

struct Page<'a> {
    app: &'a PaneFlowApp,
    walkthrough: &'a Walkthrough,
    ui: ColorPalette,
    column: f32,
    preview: gpui::Size<f32>,
    demo: gpui::Size<f32>,
    route: gpui::Size<f32>,
    computers: gpui::Size<f32>,
    finale: gpui::Size<f32>,
    track: Track,
    appearance: gpui::WindowAppearance,
}

fn column_width(available: f32) -> f32 {
    (available - COLUMN_MARGIN).clamp(COLUMN_MIN, COLUMN_MAX)
}

fn preview_size(column: f32, panel_height: Option<f32>) -> gpui::Size<f32> {
    let width = column - 2. * STYLING_PADDING;
    let room = panel_height.map_or(preview::HEIGHT, |height| {
        preview::height_for(height, STYLING_WITHOUT_PREVIEW)
    });
    gpui::size(
        width,
        room.min(width * preview::HEIGHT / preview::WIDTH).round(),
    )
}

fn scene_size(
    column: f32,
    panel_height: Option<f32>,
    rest_of_the_page: f32,
    least: f32,
    full: f32,
) -> gpui::Size<f32> {
    let stacked = if column < STACKED_BELOW {
        SKILL_BAR_STACKED
    } else {
        0.
    };
    demo::size_in(
        column - 2. * SKILL_PADDING,
        panel_height.map(|height| height - rest_of_the_page - stacked),
        least,
        full,
    )
}

fn is_light(ui: &ColorPalette) -> bool {
    ui.appearance == PaletteAppearance::Light
}

pub(super) fn render(
    app: &mut PaneFlowApp,
    fallback_width: f32,
    window: &mut Window,
    cx: &mut Context<PaneFlowApp>,
) -> AnyElement {
    let ui = crate::theme::active_palette();
    let appearance = window.appearance();
    let turn = app
        .onboarding
        .walkthrough
        .as_mut()
        .and_then(|walkthrough| walkthrough.turn_progress(Instant::now()));
    let Some(walkthrough) = app.onboarding.walkthrough.as_ref() else {
        return div().into_any_element();
    };
    if turn.is_some() {
        window.request_animation_frame();
    }
    let panel = walkthrough.panel.get();
    let available = panel.map_or(fallback_width, |panel| f32::from(panel.width));
    let preview_size = preview_size(
        column_width(available),
        panel.map(|panel| f32::from(panel.height)),
    );
    let walkthrough_step = walkthrough.step;
    let offers_agents = walkthrough.offers_agents();
    let migrates_still = walkthrough.migrates_still();
    if matches!(walkthrough_step, Step::Welcome | Step::Styling) {
        app.follow_styling_choices(preview_size, window.scale_factor(), cx);
    }
    let scene_size = |rest_of_the_page: f32, least: f32, full: f32| {
        scene_size(
            column_width(available),
            panel.map(|panel| f32::from(panel.height)),
            rest_of_the_page,
            least,
            full,
        )
    };
    let demo_size = scene_size(SKILL_WITHOUT_DEMO, demo::HEIGHT_MIN, demo::HEIGHT);
    if matches!(walkthrough_step, Step::Styling | Step::Integrations) {
        app.follow_skill_state(demo_size, window.scale_factor(), cx);
    }
    let choice = if offers_agents { CHOICE_ROW } else { 0. };
    let route_size = scene_size(
        PAGE_WITHOUT_SCENE + choice,
        route::HEIGHT_MIN,
        route::HEIGHT,
    );
    if matches!(walkthrough_step, Step::Integrations | Step::Migrate) {
        app.follow_migration_route(route_size, window.scale_factor(), cx);
    }
    let computers_size = scene_size(PAGE_WITHOUT_SCENE, computers::HEIGHT_MIN, computers::HEIGHT);
    if matches!(
        walkthrough_step,
        Step::Integrations | Step::Migrate | Step::Devices | Step::Finish
    ) {
        app.follow_computers(computers_size, window.scale_factor(), cx);
    }
    let return_row = if migrates_still { RETURN_ROW } else { 0. };
    let finale_size = scene_size(
        FINISH_WITHOUT_SCENE + return_row,
        finale::HEIGHT_MIN,
        finale::HEIGHT,
    );
    if matches!(walkthrough_step, Step::Devices | Step::Finish) {
        app.follow_finale(finale_size, window.scale_factor(), cx);
    }
    let Some(walkthrough) = app.onboarding.walkthrough.as_ref() else {
        return div().into_any_element();
    };
    let page = |step: Step, side: Side, progress: f32, cx: &mut Context<PaneFlowApp>| {
        Page {
            app,
            walkthrough,
            ui,
            column: column_width(available),
            preview: preview_size,
            demo: demo_size,
            route: route_size,
            computers: computers_size,
            finale: finale_size,
            track: Track {
                centers: walkthrough.centers.clone(),
                side,
                progress,
            },
            appearance,
        }
        .render(step, cx)
    };
    let (step, scroll) = (walkthrough.step, walkthrough.scroll.clone());
    let arrived = turn.map_or(1., |(_, progress)| progress);
    let arriving = page(step, Side::Arriving, arrived, cx).opacity(arrived);
    let leaving = turn.map(|(from, progress)| {
        div()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .child(page(from, Side::Leaving, progress, cx).opacity(1. - progress))
    });
    let measured = walkthrough.panel.clone();
    let closes = app.onboarding_placement(cx) == Some(super::Placement::WholePanel);
    div()
        .id("onboarding")
        .debug_selector(|| "onboarding".into())
        .track_focus(&app.welcome_focus)
        .on_key_down(cx.listener(PaneFlowApp::handle_onboarding_key_down))
        .size_full()
        .flex()
        .flex_col()
        .child(pane_header(&ui, closes, cx))
        .child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(
                    gpui::canvas(
                        move |bounds, window, _| {
                            let panel = Some(bounds.size);
                            if measured.replace(panel) != panel {
                                window.request_animation_frame();
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
                .child(
                    div()
                        .id("onboarding-scroll")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&scroll)
                        .child(arriving),
                )
                .children(leaving),
        )
        .into_any_element()
}

fn pane_header(ui: &ColorPalette, closes: bool, cx: &mut Context<PaneFlowApp>) -> Div {
    let light = is_light(ui);
    let mark = if light {
        gpui::rgb(0x121214).into()
    } else {
        gpui::white()
    };
    let title = crate::pane_group::unified_tab_chip(
        "onboarding-pane-title".into(),
        "onboarding-pane-title-group".into(),
        true,
        crate::pane_group::pane_tab_fills_active(),
        None,
    )
    .px(px(8.))
    .child(
        svg()
            .flex_none()
            .size(px(PANE_ICON))
            .path("icons/onboarding/paneflow.svg")
            .text_color(mark),
    )
    .child(
        crate::pane_group::unified_tab_label(crate::pane_group::active_pane_tab_text(
            ui.text_color,
            light,
        ))
        .child(PAGE_NAME),
    );
    let ink = ui.text_color;
    let close = closes.then(|| {
        let group = "onboarding-close-group";
        div()
            .id("onboarding-close")
            .debug_selector(|| "onboarding-close".into())
            .group(group)
            .relative()
            .flex_none()
            .w(px(crate::app::constants::HEADER_BUTTON_WIDTH))
            .h(px(crate::app::constants::HEADER_BUTTON_HEIGHT))
            .flex()
            .items_center()
            .justify_center()
            .role(gpui::Role::Button)
            .aria_label("Close onboarding")
            .delayed_tooltip(crate::ui_primitives::text_tooltip("Close onboarding"))
            .on_activate(cx.listener(|this, _: &ClickEvent, _, cx| this.close_onboarding(cx)))
            .child(crate::ui_primitives::button_hover())
            .child(
                svg()
                    .flex_none()
                    .size(px(crate::app::constants::PANE_ACTION_ICON_SIZE))
                    .path("icons/close.svg")
                    .text_color(ui.text_muted_color)
                    .group_hover(group, move |icon| icon.text_color(ink)),
            )
    });
    div()
        .debug_selector(|| "onboarding-header".into())
        .flex_none()
        .w_full()
        .h(px(crate::app::constants::pane_header_height()))
        .pl(px(crate::pane_group::unified_tab_bar_inset()))
        .pr(px(6.))
        .flex()
        .items_center()
        .justify_between()
        .child(title)
        .children(close)
}

fn heading(step: Step) -> (&'static str, &'static str) {
    match step {
        Step::Welcome => (
            PAGE_NAME,
            "Take a moment to customize Paneflow's appearance, set up your agents, and optionally migrate your own configuration.",
        ),
        Step::Styling => (
            "Customize the look and feel of Paneflow",
            "Choose a color scheme, an interface style, and a theme.",
        ),
        Step::Integrations => (
            "Let your agents drive Paneflow",
            "With the Paneflow skill, they open panes, start other agents, and read the results.",
        ),
        Step::Migrate => (
            "Migrate your config to Paneflow",
            "Choose the agent that brings your key bindings over.",
        ),
        Step::Devices => (
            "Use Paneflow on your other computers",
            "Your sessions stay in sync, so you pick up right where you left off.",
        ),
        Step::Finish => (
            "You're all set",
            "Your agents and terminals are ready when you are.",
        ),
    }
}

impl Page<'_> {
    fn render(&self, step: Step, cx: &mut Context<PaneFlowApp>) -> gpui::Stateful<Div> {
        let welcome = step == Step::Welcome;
        let (title, subtitle) = heading(step);
        let subtitle = match step {
            Step::Migrate => self.migrate_subtitle(),
            _ => subtitle.into(),
        };
        let hero = artwork::hero(step);
        let column = div()
            .flex_none()
            .w(px(self.column))
            .flex()
            .flex_col()
            .items_center()
            .when_some(hero, |column, hero| {
                column
                    .child(self.track.slide(Anchor::Hero, hero))
                    .child(space(if welcome { 20. } else { 12. }))
            })
            .when(step == Step::Finish, |column| {
                column.child(self.finish_card()).child(space(22.))
            })
            .child(
                self.track.slide(
                    Anchor::Title,
                    div()
                        .text_center()
                        .text_size(px(if welcome { 34. } else { 26. }))
                        .line_height(gpui::relative(1.2))
                        .font_weight(FontWeight::BOLD)
                        .text_color(self.ui.text_color)
                        .child(title),
                ),
            )
            .child(space(12.))
            .child(
                self.track.slide(
                    Anchor::Subtitle,
                    div()
                        .when(step == Step::Integrations, |subtitle| {
                            subtitle.max_w(px(SKILL_SUBTITLE))
                        })
                        .text_center()
                        .text_size(px(15.))
                        .text_color(self.ui.text_muted_color)
                        .child(subtitle),
                ),
            )
            .child(space(20.));
        let column = match step {
            Step::Welcome => self.welcome(column, cx),
            Step::Styling => self.footer(step, column.child(self.styling(cx)), cx),
            Step::Integrations => self.footer(step, column.child(self.integrations(cx)), cx),
            Step::Migrate => self.footer(step, column.child(self.migrate(cx)), cx),
            Step::Devices => self.footer(step, column.child(self.devices(cx)), cx),
            Step::Finish => self.finish(column, cx),
        };
        div()
            .id(("onboarding-page", step as usize))
            .w_full()
            .min_h_full()
            .py(px(PAGE_PADDING))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child(column)
    }

    fn continue_button(
        &self,
        button: Button,
        cx: &mut Context<PaneFlowApp>,
    ) -> impl IntoElement + use<> {
        self.track.slide(
            Anchor::Continue,
            button.hint("Space").render(&self.ui).on_activate(
                cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.continue_onboarding(window, cx)
                }),
            ),
        )
    }

    fn welcome(&self, column: Div, cx: &mut Context<PaneFlowApp>) -> Div {
        let start = Button::new("onboarding-continue", "Continue", Kind::Primary)
            .large()
            .trailing(ARROW_RIGHT);
        column
            .child(self.continue_button(start, cx))
            .child(space(22.))
            .child(
                link("onboarding-skip", "Skip for now", &self.ui).on_activate(
                    cx.listener(|this, _: &ClickEvent, _, cx| this.close_onboarding(cx)),
                ),
            )
    }

    fn footer(&self, step: Step, column: Div, cx: &mut Context<PaneFlowApp>) -> Div {
        let offers_the_skill = step == Step::Integrations
            && matches!(self.app.onboarding_skill_state(), SkillState::Missing(_));
        let kind = if offers_the_skill {
            Kind::Secondary
        } else {
            Kind::Primary
        };
        let migrates_with = self
            .walkthrough
            .chosen_agent()
            .filter(|_| step == Step::Migrate && self.walkthrough.migration.is_none());
        let label = migrates_with.map_or("Continue".into(), |agent| {
            format!("Migrate with {}", agent.display_name())
        });
        let next = Button::new("onboarding-continue", label, kind).trailing(ARROW_RIGHT);
        let skip = migrates_with.map(|_| {
            Button::new("onboarding-skip-migration", "Skip", Kind::Secondary)
                .hint("S")
                .render(&self.ui)
                .on_activate(cx.listener(|this, _: &ClickEvent, _, cx| this.skip_migration(cx)))
        });
        let previous = Button::new("onboarding-previous", "Previous", Kind::Secondary)
            .only_icon(ARROW_LEFT)
            .hint("Shift+Space");
        column.child(space(24.)).child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .child(self.track.slide(
                    Anchor::Previous,
                    previous.render(&self.ui).on_activate(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.go_back_in_onboarding(cx)),
                    ),
                ))
                .children(skip)
                .child(self.continue_button(next, cx)),
        )
    }

    fn styling(&self, cx: &mut Context<PaneFlowApp>) -> Div {
        let ui = &self.ui;
        let schemes = [
            (ThemeMode::System, "System", "icons/onboarding/system.svg"),
            (ThemeMode::Light, "Light", "icons/onboarding/light.svg"),
            (ThemeMode::Dark, "Dark", "icons/onboarding/dark.svg"),
        ]
        .map(|(mode, label, icon)| {
            let chosen = self.app.theme_mode == mode;
            let face = Face::glyph(label, icon);
            let button = segment(format!("onboarding-scheme-{label}"), face, chosen, ui)
                .on_activate(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.apply_theme_mode(mode, window.appearance(), cx);
                }));
            (face, chosen, button.into_any_element())
        });
        let current = self.app.cached_config.resolved_interface_style();
        let styles = [
            (InterfaceStyle::Rounded, "icons/onboarding/rounded.svg"),
            (InterfaceStyle::Classic, "icons/onboarding/classic.svg"),
        ]
        .map(|(style, icon)| {
            let label = style.label();
            let face = Face::glyph(label, icon);
            let button = segment(
                format!("onboarding-style-{label}"),
                face,
                current == style,
                ui,
            )
            .on_activate(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if let Ok(value) = serde_json::to_value(style) {
                    this.persist_setting_or_revert(false, "interface_style", value, cx);
                }
            }));
            (face, current == style, button.into_any_element())
        });
        let current = self.app.cached_config.resolved_background_style();
        let backgrounds = [
            (BackgroundStyle::Themed, "icons/onboarding/themed.svg"),
            (BackgroundStyle::Blended, "icons/onboarding/blended.svg"),
        ]
        .map(|(style, icon)| {
            let label = style.label();
            let face = Face::glyph(label, icon);
            let button = segment(
                format!("onboarding-background-{label}"),
                face,
                current == style,
                ui,
            )
            .on_activate(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.apply_background_style(style, cx);
            }));
            (face, current == style, button.into_any_element())
        });
        let glass = self.app.cached_config.glass_panes_enabled();
        let glass_switch = kit::switch("onboarding-glass", "Glass", glass, kit::Ink::of(*ui))
            .debug_selector(|| "onboarding-glass".into())
            .on_activate(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.persist_setting_or_revert(false, "glass_panes", (!glass).into(), cx);
            }));
        let shown = self.app.active_appearance(self.appearance);
        let theme_label = match shown {
            PaletteAppearance::Light => "Theme (light mode)",
            PaletteAppearance::Dark => "Theme (dark mode)",
        };
        group(ui)
            .px(px(STYLING_PADDING))
            .pt(px(18.))
            .pb(px(STYLING_PADDING))
            .gap(px(STYLING_GAP))
            .rounded(px(STYLING_PADDING))
            .bg(ui.text_color.alpha(0.04))
            .child(
                div()
                    .debug_selector(|| "onboarding-preview".into())
                    .flex_none()
                    .w(px(self.preview.width))
                    .h(px(self.preview.height))
                    .children(self.walkthrough.preview.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        self.setting_row(
                            "Color scheme",
                            segments("onboarding-schemes", ui, schemes),
                        ),
                    )
                    .child(
                        self.setting_row(
                            "Interface style",
                            segments("onboarding-styles", ui, styles),
                        ),
                    )
                    .child(self.setting_row(
                        "Background",
                        segments("onboarding-backgrounds", ui, backgrounds),
                    ))
                    .child(
                        div()
                            .min_h(px(40.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_wrap()
                                    .items_baseline()
                                    .gap_x(px(10.))
                                    .child(self.setting_label("Glass"))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .text_color(ui.text_muted_color)
                                            .child("Light the edges of panes, tabs, and toasts."),
                                    ),
                            )
                            .child(glass_switch),
                    ),
            )
            .child(divider(ui))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(group_label(theme_label, ui))
                    .child(self.app.render_theme_tiles(shown, cx)),
            )
    }

    fn setting_label(&self, label: &'static str) -> Div {
        div()
            .flex_none()
            .text_size(px(14.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(self.ui.text_color)
            .child(label)
    }

    fn setting_row(&self, label: &'static str, control: impl IntoElement) -> Div {
        let row = div().flex().child(self.setting_label(label));
        if self.column < STACKED_BELOW {
            row.flex_col()
                .gap(px(6.))
                .child(div().w_full().child(control))
        } else {
            row.items_center()
                .justify_between()
                .child(div().flex_none().w(px(CONTROL_WIDTH)).child(control))
        }
    }

    fn integrations(&self, cx: &mut Context<PaneFlowApp>) -> Div {
        self.scene_card("onboarding-demo", self.demo, self.walkthrough.demo.clone())
            .child(self.skill_bar(cx))
    }

    fn skill_bar(&self, cx: &mut Context<PaneFlowApp>) -> Div {
        let ui = &self.ui;
        let state = self.app.onboarding_skill_state();
        let agents = self.app.onboarding_skill_agents();
        let error = self.walkthrough.install_error.clone();
        let failed = error.is_some();
        let detail = error.unwrap_or_else(|| {
            integrations::detail(&state, agents.len(), self.walkthrough.installing)
        });
        let title = if state == SkillState::NoAgent {
            "No supported agent found"
        } else {
            "Paneflow skill"
        };
        let summary = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(14.))
            .child(self.agent_tiles(&agents))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .line_height(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ui.text_color)
                            .child(title),
                    )
                    .child(
                        div()
                            .debug_selector(|| "onboarding-skill-detail".into())
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .text_color(if failed {
                                ui.danger_color
                            } else {
                                ui.text_muted_color
                            })
                            .child(detail),
                    ),
            );
        let narrow = self.column < STACKED_BELOW;
        div()
            .pl(px(10.))
            .pr(px(8.))
            .pb(px(8.))
            .min_h(px(48.))
            .flex()
            .gap(px(14.))
            .map(|bar| {
                if narrow {
                    bar.flex_col().items_start()
                } else {
                    bar.items_center()
                }
            })
            .child(if narrow { summary.w_full() } else { summary })
            .children(self.skill_control(state, failed, cx))
    }

    fn agent_tiles(&self, agents: &[crate::agent_launcher::TerminalAgent]) -> Div {
        let light = is_light(&self.ui);
        let size = gpui::size(px(36.), px(28.));
        let shown = if agents.len() > SKILL_TILES {
            SKILL_TILES - 1
        } else {
            agents.len()
        };
        let more = agents.len() - shown;
        div()
            .flex_none()
            .flex()
            .items_center()
            .when(agents.is_empty(), |tiles| {
                tiles.child(crate::pane_group::paneflow_badge(light, size))
            })
            .children(agents[..shown].iter().enumerate().map(|(index, agent)| {
                div()
                    .when(index > 0, |tile| tile.ml(px(-4.)))
                    .child(crate::pane_group::sized_badge(Some(*agent), light, size))
            }))
            .when(more > 0, |tiles| {
                tiles.child(
                    div()
                        .ml(px(6.))
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(self.ui.text_muted_color)
                        .child(format!("+{more}")),
                )
            })
    }

    fn skill_control(
        &self,
        state: SkillState,
        failed: bool,
        cx: &mut Context<PaneFlowApp>,
    ) -> Option<AnyElement> {
        let ui = &self.ui;
        if self.walkthrough.installing {
            let tones = Kind::Primary.tones(ui);
            let pill = div()
                .debug_selector(|| "onboarding-installing".into())
                .flex_none()
                .min_w(px(INSTALL_WIDTH))
                .h(px(40.))
                .rounded_full()
                .bg(tones.rest)
                .flex()
                .items_center()
                .justify_center()
                .child(dots(tones.text));
            return Some(pill.into_any_element());
        }
        match state {
            SkillState::NoAgent => None,
            SkillState::Checking => Some(dots(ui.text_color)),
            SkillState::Installed => Some(
                div()
                    .debug_selector(|| "onboarding-installed".into())
                    .flex_none()
                    .h(px(40.))
                    .pr(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(artwork::installed_mark(is_light(ui)))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ui.text_color)
                            .child("Installed"),
                    )
                    .into_any_element(),
            ),
            SkillState::Missing(_) => {
                let label = if failed { "Try Again" } else { "Install" };
                Some(
                    Button::new("onboarding-install", label, Kind::Primary)
                        .large()
                        .at_least(INSTALL_WIDTH)
                        .render(ui)
                        .on_activate(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.install_onboarding_skill(cx);
                        }))
                        .into_any_element(),
                )
            }
        }
    }

    fn migrate(&self, cx: &mut Context<PaneFlowApp>) -> Div {
        self.scene_card(
            "onboarding-route",
            self.route,
            self.walkthrough.route.clone(),
        )
        .when(self.walkthrough.offers_agents(), |card| {
            card.child(div().px(px(2.)).child(self.agent_choice(cx)))
        })
        .child(self.migration_bar(cx))
    }

    fn migrate_subtitle(&self) -> gpui::SharedString {
        let sources = &self.walkthrough.sources;
        if self.walkthrough.agents.is_empty() {
            return "Paste the prompt into any agent to bring your key bindings over.".into();
        }
        if sources.len() < 2 {
            return heading(Step::Migrate).1.into();
        }
        let names: Vec<_> = sources.iter().map(|source| source.name).collect();
        format!(
            "Choose the agent that brings your key bindings over from {}.",
            super::migration::listed(&names)
        )
        .into()
    }

    fn agent_choice(&self, cx: &mut Context<PaneFlowApp>) -> impl IntoElement + use<> {
        let light = is_light(&self.ui);
        let is_named = self.column >= STACKED_BELOW;
        let agents =
            self.walkthrough
                .agents
                .iter()
                .enumerate()
                .map(|(index, agent)| {
                    let chosen = self.walkthrough.chosen == index;
                    let face = Face::agent(*agent, light, is_named);
                    let id = format!("onboarding-agent-{}", agent.binary());
                    let button = segment(id, face, chosen, &self.ui).on_activate(cx.listener(
                        move |this, _: &ClickEvent, _, cx| this.choose_migration(index, cx),
                    ));
                    (face, chosen, button.into_any_element())
                })
                .collect::<Vec<_>>();
        segments("onboarding-agents", &self.ui, agents).tall()
    }

    fn migration_bar(&self, cx: &mut Context<PaneFlowApp>) -> Div {
        let ui = &self.ui;
        let detail = |text: String| {
            self.detail(text)
                .debug_selector(|| "onboarding-migration-detail".into())
        };
        let (summary, control) = match &self.walkthrough.migration {
            Some(migration) => {
                let name = migration.agent.display_name();
                let stage = migration.stage;
                let summary = self.headed(stage.headline(name), detail(stage.detail(name)));
                let cancel = (stage != Stage::Migrated).then(|| {
                    Button::new(
                        "onboarding-cancel-migration",
                        "Cancel Migration",
                        Kind::Tertiary,
                    )
                    .render(ui)
                    .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.cancel_migration(window, cx)
                    }))
                    .into_any_element()
                });
                (summary, cancel)
            }
            None => {
                let text = if self.walkthrough.agents.is_empty() {
                    "The agent works in a Paneflow pane or any other terminal, whenever you like."
                } else {
                    "It works in a pane beside this page, then tells you what it could not migrate."
                };
                let copy = if self.walkthrough.copied.is_some() {
                    Button::new("onboarding-copy-prompt", "Copied", Kind::Tertiary)
                        .leading("icons/settings/tick-02.svg")
                } else {
                    Button::new("onboarding-copy-prompt", "Copy Prompt", Kind::Tertiary)
                        .leading("icons/palette/copy-01.svg")
                };
                let copy = copy.at_least(COPY_WIDTH).render(ui).on_activate(
                    cx.listener(|this, _: &ClickEvent, _, cx| this.copy_migration_prompt(cx)),
                );
                (detail(text.into()), Some(copy.into_any_element()))
            }
        };
        self.bar(summary, control)
    }

    fn devices(&self, cx: &mut Context<PaneFlowApp>) -> Div {
        let set_up = Button::new("onboarding-devices", "Set Up Now…", Kind::Tertiary)
            .render(&self.ui)
            .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.open_settings_at(SettingsSection::Devices, window, cx);
            }));
        self.scene_card(
            "onboarding-computers",
            self.computers,
            self.walkthrough.computers.clone(),
        )
        .child(self.bar(
            self.headed(
                "One session, every computer",
                self.detail("Pair them once with a link and a code"),
            ),
            Some(set_up.into_any_element()),
        ))
    }

    fn scene_card(
        &self,
        name: &'static str,
        size: gpui::Size<f32>,
        scene: Option<impl IntoElement>,
    ) -> Div {
        group(&self.ui)
            .p(px(SKILL_PADDING))
            .gap(px(14.))
            .rounded(px(SKILL_RADIUS))
            .bg(self.ui.text_color.alpha(0.04))
            .child(
                div()
                    .debug_selector(move || name.into())
                    .flex_none()
                    .w(px(size.width))
                    .h(px(size.height))
                    .children(scene),
            )
    }

    fn detail(&self, text: impl Into<gpui::SharedString>) -> Div {
        div()
            .text_size(px(13.))
            .line_height(px(18.))
            .text_color(self.ui.text_muted_color)
            .child(text.into())
    }

    fn headed(&self, title: impl Into<gpui::SharedString>, detail: Div) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(1.))
            .child(
                div()
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(self.ui.text_color)
                    .child(title.into()),
            )
            .child(detail)
    }

    fn bar(&self, summary: Div, control: Option<AnyElement>) -> Div {
        let narrow = self.column < STACKED_BELOW;
        let summary = if narrow {
            summary.w_full()
        } else {
            summary.flex_1().min_w_0()
        };
        div()
            .pl(px(10.))
            .pr(px(6.))
            .pb(px(6.))
            .min_h(px(42.))
            .flex()
            .gap(px(14.))
            .map(|bar| {
                if narrow {
                    bar.flex_col().items_start()
                } else {
                    bar.items_center()
                }
            })
            .child(summary)
            .children(control)
    }

    fn finish_card(&self) -> Div {
        let ui = &self.ui;
        let keys: Vec<_> = [
            ("Command palette", "open_command_palette"),
            ("Next workspace", "next_workspace"),
            ("Split pane", "split_vertically"),
        ]
        .into_iter()
        .filter_map(|(label, action)| {
            let caps = caps_of(self.app.shortcut_for_action(action)?);
            (!caps.is_empty()).then_some((label, action, caps))
        })
        .collect();
        let scene = self.scene_card(
            "onboarding-finale",
            self.finale,
            self.walkthrough.finale.clone(),
        );
        if keys.is_empty() {
            return scene;
        }
        let narrow = self.column < STACKED_BELOW;
        let line = ui.text_color.alpha(0.1);
        let keys = keys
            .into_iter()
            .enumerate()
            .map(|(index, (label, action, caps))| {
                let caps = div()
                    .debug_selector(move || format!("onboarding-key-{action}"))
                    .flex()
                    .flex_wrap()
                    .justify_center()
                    .gap(px(4.))
                    .children(caps.into_iter().map(|cap| keycap(cap, ui)));
                let label = div()
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ui.text_color)
                    .child(label);
                let later = index > 0;
                if narrow {
                    div()
                        .h(px(38.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .when(later, |key| key.border_t_1().border_color(line))
                        .child(label)
                        .child(caps)
                } else {
                    div()
                        .flex_1()
                        .min_w_0()
                        .px(px(6.))
                        .pt(px(6.))
                        .pb(px(10.))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(10.))
                        .when(later, |key| key.border_l_1().border_color(line))
                        .child(caps)
                        .child(label)
                }
            });
        scene.child(
            div()
                .flex()
                .when(narrow, |list| list.flex_col().px(px(6.)))
                .children(keys),
        )
    }

    fn finish(&self, column: Div, cx: &mut Context<PaneFlowApp>) -> Div {
        let ui = &self.ui;
        let start = Button::new("onboarding-start", "Start Using Paneflow", Kind::Primary).large();
        column
            .child(space(6.))
            .child(self.continue_button(start, cx))
            .when(self.walkthrough.migrates_still(), |column| {
                column.child(space(22.)).child(
                    link("onboarding-return-to-migration", "Return to Migration", ui).on_activate(
                        cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.return_to_migration(window, cx);
                        }),
                    ),
                )
            })
    }
}

impl PaneFlowApp {
    fn follow_styling_choices(
        &mut self,
        size: gpui::Size<f32>,
        scale_factor: f32,
        cx: &mut Context<Self>,
    ) {
        let device = |logical: f32| (logical * scale_factor).round().max(1.) as u32;
        let look = Look {
            light: self.chosen_theme(PaletteAppearance::Light),
            dark: self.chosen_theme(PaletteAppearance::Dark),
            shape: self.cached_config.resolved_interface_style(),
            blended: self.cached_config.resolved_background_style() == BackgroundStyle::Blended,
            glass: self.cached_config.glass_panes_enabled(),
            height: (size.height * preview::WIDTH / size.width).round() as u32,
            device: (device(size.width), device(size.height)),
        };
        let mode = self.theme_mode;
        let Some(walkthrough) = &mut self.onboarding.walkthrough else {
            return;
        };
        match &walkthrough.preview {
            Some(preview) => preview.update(cx, |preview, cx| preview.follow(look, mode, cx)),
            None => walkthrough.preview = Some(cx.new(|cx| Preview::new(look, mode, cx))),
        }
    }

    fn follow_skill_state(
        &mut self,
        size: gpui::Size<f32>,
        scale_factor: f32,
        cx: &mut Context<Self>,
    ) {
        let look = self.scene_look(size, scale_factor);
        let state = self.onboarding_skill_state();
        let Some(walkthrough) = &mut self.onboarding.walkthrough else {
            return;
        };
        let installed = (walkthrough.step == Step::Integrations && state != SkillState::Checking)
            .then_some(state == SkillState::Installed);
        walkthrough
            .demo
            .get_or_insert_with(|| cx.new(|cx| Demo::new(look, cx)))
            .update(cx, |demo, cx| demo.follow(look, installed, cx));
    }

    fn follow_migration_route(
        &mut self,
        size: gpui::Size<f32>,
        scale_factor: f32,
        cx: &mut Context<Self>,
    ) {
        let look = self.scene_look(size, scale_factor);
        let Some(walkthrough) = &mut self.onboarding.walkthrough else {
            return;
        };
        let origin = walkthrough
            .sources
            .first()
            .map(|source| Origin::of(source.name, source.file(), walkthrough.sources.len() - 1))
            .unwrap_or_default();
        let (agent, activity) = match &walkthrough.migration {
            Some(migration) => (Some(migration.agent), migration.stage.activity()),
            None if walkthrough.step == Step::Migrate => {
                (walkthrough.chosen_agent(), Activity::Choosing)
            }
            None => (walkthrough.chosen_agent(), Activity::Halted),
        };
        walkthrough
            .route
            .get_or_insert_with(|| cx.new(|cx| Route::new(look, origin.clone(), agent, cx)))
            .update(cx, |route, cx| {
                route.follow(look, origin, agent, activity, cx)
            });
    }

    fn follow_computers(
        &mut self,
        size: gpui::Size<f32>,
        scale_factor: f32,
        cx: &mut Context<Self>,
    ) {
        let look = self.scene_look(size, scale_factor);
        let Some(walkthrough) = &mut self.onboarding.walkthrough else {
            return;
        };
        let is_on_screen = walkthrough.step == Step::Devices;
        walkthrough
            .computers
            .get_or_insert_with(|| cx.new(|cx| Computers::new(look, cx)))
            .update(cx, |computers, cx| computers.follow(look, is_on_screen, cx));
    }

    fn follow_finale(&mut self, size: gpui::Size<f32>, scale_factor: f32, cx: &mut Context<Self>) {
        let look = self.scene_look(size, scale_factor);
        let Some(walkthrough) = &mut self.onboarding.walkthrough else {
            return;
        };
        let is_on_screen = walkthrough.step == Step::Finish;
        walkthrough
            .finale
            .get_or_insert_with(|| cx.new(|cx| Finale::new(look, cx)))
            .update(cx, |finale, cx| finale.follow(look, is_on_screen, cx));
    }

    fn scene_look(&self, size: gpui::Size<f32>, scale_factor: f32) -> demo::Look {
        let device = |logical: f32| (logical * scale_factor).round().max(1.) as u32;
        demo::Look {
            light: is_light(&crate::theme::active_palette()),
            shape: self.cached_config.resolved_interface_style(),
            device: (device(size.width), device(size.height)),
        }
    }

    fn choose_migration(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(walkthrough) = &mut self.onboarding.walkthrough {
            walkthrough.chosen = index;
            cx.notify();
        }
    }
}
