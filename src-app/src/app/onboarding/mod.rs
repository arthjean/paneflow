use std::path::Path;
use std::time::{Duration, Instant};

use gpui::{AnyElement, Context, KeyDownEvent, ScrollHandle, Window};
use serde::{Deserialize, Serialize};

use crate::PaneFlowApp;
use crate::agent_launcher::TerminalAgent;

mod artwork;
mod computers;
mod demo;
mod finale;
mod integrations;
mod migration;
mod pages;
pub(in crate::app) mod parts;
mod preview;
mod route;

use migration::{Migration, Source};
use parts::Centers;

const TURN: Duration = Duration::from_millis(250);
const COPIED_HOLD: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Step {
    #[default]
    Welcome,
    Styling,
    Integrations,
    Migrate,
    Devices,
    Finish,
}

impl Step {
    const ALL: [Self; 6] = [
        Self::Welcome,
        Self::Styling,
        Self::Integrations,
        Self::Migrate,
        Self::Devices,
        Self::Finish,
    ];

    fn beside(self, offset: isize, migrates: bool) -> Option<Self> {
        let at = self as isize + offset;
        let step = *Self::ALL.get(usize::try_from(at).ok()?)?;
        if step == Self::Migrate && !migrates {
            return step.beside(offset, migrates);
        }
        Some(step)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(crate) enum Record {
    Pending {
        #[serde(default)]
        step: Step,
    },
    Done,
    NotNeeded,
}

impl Record {
    fn first(is_a_new_install: bool) -> Self {
        if is_a_new_install {
            Self::Pending {
                step: Step::Welcome,
            }
        } else {
            Self::NotNeeded
        }
    }
}

pub(crate) fn greeting() -> gpui::SharedString {
    let user = ["USERNAME", "USER"]
        .into_iter()
        .find_map(|name| std::env::var(name).ok())
        .unwrap_or_default();
    greeting_for(user.trim()).into()
}

fn greeting_for(user: &str) -> String {
    let mut letters = user.chars();
    match letters.next() {
        Some(first) => format!("Welcome, {}{}", first.to_uppercase(), letters.as_str()),
        None => "Welcome".into(),
    }
}

fn read_from_disk(path: &Path) -> Option<Record> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw)
        .inspect_err(|error| {
            log::warn!("onboarding: {} is not valid ({error})", path.display());
        })
        .ok()
        .or(Some(Record::NotNeeded))
}

fn write_to_disk(path: &Path, record: Record) {
    let written = serde_json::to_vec_pretty(&record)
        .map_err(|error| error.to_string())
        .and_then(|json| {
            paneflow_home::write_atomically(path, &json).map_err(|error| error.to_string())
        });
    if let Err(error) = written {
        log::warn!("onboarding: could not write {}: {error}", path.display());
    }
}

pub(crate) struct OnboardingView {
    record: Option<Record>,
    walkthrough: Option<Walkthrough>,
}

impl OnboardingView {
    pub(crate) fn load() -> Self {
        Self {
            record: paneflow_home::onboarding_path().and_then(|path| read_from_disk(&path)),
            walkthrough: None,
        }
    }

    pub(crate) fn theme_mode(
        &self,
        config: &paneflow_config::schema::PaneFlowConfig,
        knows_a_workspace: bool,
    ) -> crate::ThemeMode {
        let unset = config.theme_mode.is_none() && config.theme.is_none();
        let first_run = match self.record {
            None => !knows_a_workspace,
            Some(record) => matches!(record, Record::Pending { .. }),
        };
        if unset && first_run {
            return crate::ThemeMode::Light;
        }
        crate::ThemeMode::from_config(config.theme_mode.as_deref(), config.theme.as_deref())
    }

    pub(crate) fn release_workspace(&mut self) {
        let resumes = matches!(self.record, Some(Record::Pending { .. }));
        match &mut self.walkthrough {
            Some(walkthrough) if resumes || walkthrough.migration.is_some() => {
                walkthrough.covers = None;
            }
            _ => self.walkthrough = None,
        }
    }
}

struct Turn {
    from: Step,
    started: Instant,
}

pub(super) struct Walkthrough {
    step: Step,
    turn: Option<Turn>,
    covers: Option<u64>,
    centers: std::rc::Rc<Centers>,
    panel: std::rc::Rc<std::cell::Cell<Option<gpui::Size<gpui::Pixels>>>>,
    preview: Option<gpui::Entity<preview::Preview>>,
    demo: Option<gpui::Entity<demo::Demo>>,
    route: Option<gpui::Entity<route::Route>>,
    computers: Option<gpui::Entity<computers::Computers>>,
    finale: Option<gpui::Entity<finale::Finale>>,
    scroll: ScrollHandle,
    search: Option<gpui::Task<()>>,
    agents: Vec<TerminalAgent>,
    sources: Vec<Source>,
    chosen: usize,
    copied: Option<Instant>,
    installing: bool,
    install_error: Option<String>,
    migration: Option<Migration>,
}

impl Walkthrough {
    fn at(step: Step, covers: Option<u64>) -> Self {
        Self {
            step,
            turn: None,
            covers,
            centers: Default::default(),
            panel: Default::default(),
            preview: None,
            demo: None,
            route: None,
            computers: None,
            finale: None,
            search: None,
            scroll: ScrollHandle::new(),
            agents: Vec::new(),
            sources: Vec::new(),
            chosen: 0,
            copied: None,
            installing: false,
            install_error: None,
            migration: None,
        }
    }

    fn migrates(&self) -> bool {
        !self.sources.is_empty()
    }

    fn offers_agents(&self) -> bool {
        self.migration.is_none() && self.agents.len() > 1
    }

    fn chosen_agent(&self) -> Option<TerminalAgent> {
        self.agents.get(self.chosen).copied()
    }

    fn migrates_still(&self) -> bool {
        self.migration
            .as_ref()
            .is_some_and(|migration| migration.stage != migration::Stage::Migrated)
    }

    fn cycle_choice(&mut self, offset: isize) {
        let choices = self.agents.len().max(1) as isize;
        self.chosen = (self.chosen as isize + offset).rem_euclid(choices) as usize;
    }

    fn turn_to(&mut self, step: Step) {
        if step == self.step {
            return;
        }
        self.centers.depart();
        self.turn = (!crate::ui_primitives::reduce_motion()).then(|| Turn {
            from: self.step,
            started: Instant::now(),
        });
        self.step = step;
        self.scroll.set_offset(gpui::Point::default());
    }

    fn turn_progress(&mut self, now: Instant) -> Option<(Step, f32)> {
        let turn = self.turn.as_ref()?;
        let elapsed = now.duration_since(turn.started).as_secs_f32() / TURN.as_secs_f32();
        if elapsed >= 1. {
            self.turn = None;
            return None;
        }
        Some((turn.from, elapsed * elapsed * (3. - 2. * elapsed)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Placement {
    WholePanel,
    BesideThePanes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyMove {
    Continue,
    Previous,
    NextChoice,
    PreviousChoice,
    SkipMigration,
}

fn key_move(event: &gpui::Keystroke) -> Option<KeyMove> {
    let modifiers = event.modifiers;
    if modifiers.control || modifiers.alt || modifiers.platform || modifiers.function {
        return None;
    }
    match (event.key.as_str(), modifiers.shift) {
        ("space", true) | ("left" | "escape", false) => Some(KeyMove::Previous),
        ("enter" | "space" | "right", false) => Some(KeyMove::Continue),
        ("tab", false) => Some(KeyMove::NextChoice),
        ("tab", true) => Some(KeyMove::PreviousChoice),
        ("s", false) => Some(KeyMove::SkipMigration),
        _ => None,
    }
}

impl PaneFlowApp {
    pub(crate) fn decide_onboarding(&mut self, cx: &mut Context<Self>) {
        if self.onboarding.walkthrough.is_some() {
            return;
        }
        let record = match self.onboarding.record {
            Some(record) => record,
            None => {
                let first =
                    Record::first(self.workspaces.is_empty() && self.recent_workspaces.is_empty());
                self.record_onboarding(first, cx);
                first
            }
        };
        if let Record::Pending { step } = record {
            self.start_walkthrough(Walkthrough::at(step, None), cx);
        }
    }

    pub(crate) fn shows_the_walkthrough(&self) -> bool {
        self.onboarding.walkthrough.is_some()
    }

    pub(crate) fn open_onboarding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.remote_hosts.local();
        self.dismiss_transient_surfaces();
        if self.settings_section.is_some() {
            self.close_settings(cx);
        }
        let covers = self.active_workspace().map(|workspace| workspace.id);
        match &mut self.onboarding.walkthrough {
            Some(walkthrough) => walkthrough.covers = covers,
            None => self.start_walkthrough(Walkthrough::at(Step::Welcome, covers), cx),
        }
        window.focus(&self.welcome_focus, cx);
        cx.notify();
    }

    fn start_walkthrough(&mut self, mut walkthrough: Walkthrough, cx: &mut Context<Self>) {
        walkthrough.search = Some(cx.spawn(async move |this, cx| {
            let (agents, sources) = smol::unblock(|| {
                crate::agent_launcher::refresh_installed_binaries();
                let agents = migration::agents()
                    .filter(|agent| agent.is_installed())
                    .collect::<Vec<_>>();
                (agents, migration::found_sources())
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                let Some(walkthrough) = &mut this.onboarding.walkthrough else {
                    return;
                };
                walkthrough.agents = agents;
                walkthrough.sources = sources;
                if walkthrough.step == Step::Migrate && !walkthrough.migrates() {
                    walkthrough.turn_to(Step::Devices);
                }
                cx.notify();
            });
        }));
        self.onboarding.walkthrough = Some(walkthrough);
        self.refresh_integration_status(cx);
        cx.notify();
    }

    fn record_onboarding(&mut self, record: Record, cx: &mut Context<Self>) {
        if self.onboarding.record == Some(record) {
            return;
        }
        self.onboarding.record = Some(record);
        let Some(path) = paneflow_home::onboarding_path() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(Some(latest)) = this.read_with(cx, |this, _| this.onboarding.record) else {
                    return;
                };
                let path = path.clone();
                smol::unblock(move || write_to_disk(&path, latest)).await;
                match this.read_with(cx, |this, _| this.onboarding.record) {
                    Ok(Some(record)) if record != latest => {}
                    _ => return,
                }
            }
        })
        .detach();
    }

    pub(crate) fn onboarding_placement(&self, cx: &gpui::App) -> Option<Placement> {
        let walkthrough = self.onboarding.walkthrough.as_ref()?;
        if self.settings_section.is_some() || self.remote_hosts.active() {
            return None;
        }
        let Some(shown) = self.active_workspace().map(|workspace| workspace.id) else {
            return Some(Placement::WholePanel);
        };
        if self.migration_workspace(cx) == Some(shown) {
            return Some(Placement::BesideThePanes);
        }
        (walkthrough.covers == Some(shown)).then_some(Placement::WholePanel)
    }

    fn go_to_step(&mut self, step: Step, cx: &mut Context<Self>) {
        let Some(walkthrough) = &mut self.onboarding.walkthrough else {
            return;
        };
        walkthrough.turn_to(step);
        if matches!(self.onboarding.record, Some(Record::Pending { .. })) {
            self.record_onboarding(Record::Pending { step }, cx);
        }
        cx.notify();
    }

    fn continue_onboarding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(walkthrough) = &self.onboarding.walkthrough else {
            return;
        };
        let step = walkthrough.step;
        if step == Step::Migrate
            && walkthrough.migration.is_none()
            && let Some(agent) = walkthrough.chosen_agent()
        {
            self.start_migration(agent, cx);
            return;
        }
        match step.beside(1, walkthrough.migrates()) {
            Some(next) => self.go_to_step(next, cx),
            None => self.finish_onboarding(window, cx),
        }
    }

    fn skip_migration(&mut self, cx: &mut Context<Self>) {
        let next = self
            .onboarding
            .walkthrough
            .as_ref()
            .filter(|walkthrough| {
                walkthrough.step == Step::Migrate && walkthrough.migration.is_none()
            })
            .and_then(|walkthrough| walkthrough.step.beside(1, walkthrough.migrates()));
        if let Some(next) = next {
            self.go_to_step(next, cx);
        }
    }

    fn go_back_in_onboarding(&mut self, cx: &mut Context<Self>) {
        let Some(walkthrough) = &self.onboarding.walkthrough else {
            return;
        };
        match walkthrough.step.beside(-1, walkthrough.migrates()) {
            Some(previous) => self.go_to_step(previous, cx),
            None => self.close_onboarding(cx),
        }
    }

    pub(crate) fn close_onboarding(&mut self, cx: &mut Context<Self>) {
        self.onboarding.walkthrough = None;
        self.record_onboarding(Record::Done, cx);
        cx.notify();
    }

    fn finish_onboarding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_onboarding(cx);
        match self.active_workspace() {
            Some(workspace) => workspace.focus_first(window, cx),
            None => self.start_session(window, cx),
        }
    }

    fn handle_onboarding_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.welcome_focus.is_focused(window) {
            return;
        }
        let (Some(walkthrough), Some(key)) =
            (&mut self.onboarding.walkthrough, key_move(&event.keystroke))
        else {
            return;
        };
        cx.stop_propagation();
        match key {
            KeyMove::Continue => {
                if walkthrough.step != Step::Finish || event.keystroke.key != "right" {
                    self.continue_onboarding(window, cx);
                }
            }
            KeyMove::Previous => self.go_back_in_onboarding(cx),
            KeyMove::SkipMigration => self.skip_migration(cx),
            KeyMove::NextChoice | KeyMove::PreviousChoice => {
                if walkthrough.step == Step::Migrate && walkthrough.migration.is_none() {
                    walkthrough.cycle_choice(if key == KeyMove::NextChoice { 1 } else { -1 });
                    cx.notify();
                }
            }
        }
    }

    fn copy_migration_prompt(&mut self, cx: &mut Context<Self>) {
        let Some(walkthrough) = &self.onboarding.walkthrough else {
            return;
        };
        let sources = walkthrough.sources.clone();
        cx.spawn(async move |this, cx| {
            let prompt = smol::unblock(move || migration::prompt_for(&sources)).await;
            let copied = this.update(cx, |this, cx| {
                let Some(prompt) = prompt else {
                    this.show_toast("Could not find the Paneflow home folder", cx);
                    return false;
                };
                crate::user_clipboard::copy(cx, gpui::ClipboardItem::new_string(prompt));
                if let Some(walkthrough) = &mut this.onboarding.walkthrough {
                    walkthrough.copied = Some(Instant::now());
                }
                cx.notify();
                true
            });
            if !copied.unwrap_or(false) {
                return;
            }
            cx.background_executor().timer(COPIED_HOLD).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(walkthrough) = &mut this.onboarding.walkthrough
                    && walkthrough
                        .copied
                        .is_some_and(|at| at.elapsed() >= COPIED_HOLD)
                {
                    walkthrough.copied = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn render_onboarding(
        &mut self,
        fallback_width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.follow_migration(cx);
        pages::render(self, fallback_width, window, cx)
    }
}

#[cfg(test)]
impl PaneFlowApp {
    pub(in crate::app) fn computers_play_for_test(&self, cx: &gpui::App) -> Option<bool> {
        let walkthrough = self.onboarding.walkthrough.as_ref()?;
        Some(walkthrough.computers.as_ref()?.read(cx).is_playing())
    }

    pub(in crate::app) fn finale_plays_for_test(&self, cx: &gpui::App) -> Option<bool> {
        let walkthrough = self.onboarding.walkthrough.as_ref()?;
        Some(walkthrough.finale.as_ref()?.read(cx).is_playing())
    }

    pub(in crate::app) fn end_computers_playback_for_test(&self, cx: &mut gpui::App) {
        if let Some(walkthrough) = &self.onboarding.walkthrough
            && let Some(computers) = &walkthrough.computers
        {
            computers.update(cx, |computers, _| computers.end_playback());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn walked(migrates: bool) -> Vec<Step> {
        std::iter::successors(Some(Step::Welcome), |step| step.beside(1, migrates)).collect()
    }

    #[test]
    fn the_migrate_step_is_only_walked_through_with_a_config_to_migrate() {
        assert_eq!(walked(true), Step::ALL);
        assert_eq!(
            walked(false),
            [
                Step::Welcome,
                Step::Styling,
                Step::Integrations,
                Step::Devices,
                Step::Finish
            ]
        );
        assert_eq!(Step::Devices.beside(-1, false), Some(Step::Integrations));
        assert_eq!(Step::Devices.beside(-1, true), Some(Step::Migrate));
        assert_eq!(Step::Welcome.beside(-1, true), None);
    }

    #[test]
    fn a_record_survives_the_disk_and_an_unreadable_one_never_reopens_the_walkthrough() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("onboarding.json");
        assert_eq!(read_from_disk(&path), None);
        for record in [
            Record::Pending {
                step: Step::Integrations,
            },
            Record::Done,
            Record::NotNeeded,
        ] {
            write_to_disk(&path, record);
            assert_eq!(read_from_disk(&path), Some(record));
        }
        std::fs::write(&path, "{").unwrap();
        assert_eq!(read_from_disk(&path), Some(Record::NotNeeded));
    }

    #[test]
    fn the_greeting_names_the_user_when_the_system_does() {
        assert_eq!(greeting_for("alex"), "Welcome, Alex");
        assert_eq!(greeting_for("Éva Martin"), "Welcome, Éva Martin");
        assert_eq!(greeting_for(""), "Welcome");
    }

    #[test]
    fn a_first_run_is_light_until_a_theme_is_chosen() {
        let view = |record| OnboardingView {
            record,
            walkthrough: None,
        };
        let pending = Some(Record::Pending {
            step: Step::Styling,
        });
        let unset = paneflow_config::schema::PaneFlowConfig::default();
        let mut dark = unset.clone();
        dark.theme_mode = Some("dark".into());
        for (record, config, knows_a_workspace, light) in [
            (None, &unset, false, true),
            (pending, &unset, true, true),
            (None, &unset, true, false),
            (Some(Record::NotNeeded), &unset, false, false),
            (Some(Record::Done), &unset, false, false),
            (None, &dark, false, false),
            (pending, &dark, false, false),
        ] {
            let mode = view(record).theme_mode(config, knows_a_workspace);
            assert!(
                mode == if light {
                    crate::ThemeMode::Light
                } else {
                    crate::ThemeMode::Dark
                },
                "{record:?} {:?} {knows_a_workspace}",
                config.theme_mode
            );
        }
    }

    #[test]
    fn the_keys_move_as_the_buttons_do() {
        let pressed = |keys: &'static str| key_move(&gpui::Keystroke::parse(keys).unwrap());
        for keys in ["enter", "space", "right"] {
            assert_eq!(pressed(keys), Some(KeyMove::Continue), "{keys}");
        }
        for keys in ["shift-space", "left", "escape"] {
            assert_eq!(pressed(keys), Some(KeyMove::Previous), "{keys}");
        }
        assert_eq!(pressed("tab"), Some(KeyMove::NextChoice));
        assert_eq!(pressed("shift-tab"), Some(KeyMove::PreviousChoice));
        assert_eq!(pressed("ctrl-right"), None);
    }
}
