use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use gpui::{App, AsyncWindowContext, Context, Entity, Keystroke, WeakEntity, Window};
use paneflow_api::methods::browser::TabOwner;
use paneflow_browser_proto::{ProfileName, TabId};
use serde::Serialize;

use crate::PaneFlowApp;
use crate::app::diff_dock::DiffDockTab;
use crate::browser::BrowserView;
use crate::layout::SplitDirection;
use crate::pane::PaneSurface;

const SELF_TYPE_ENV: &str = "PANEFLOW_LATENCY_SELF_TYPE";
const ARM_ENV: &str = "PANEFLOW_LATENCY_ARM";
const URL_ENV: &str = "PANEFLOW_LATENCY_URL";
const OUT_ENV: &str = "PANEFLOW_LATENCY_OUT";
const CONTAINER_ENV: &str = "PANEFLOW_LATENCY_CONTAINER";

const SETTLE: Duration = Duration::from_secs(4);
const LOAD_DEADLINE: Duration = Duration::from_secs(30);
const PLAYBACK_WARMUP: Duration = Duration::from_secs(5);
const KEY_INTERVAL: Duration = Duration::from_millis(45);
const WARMUP_KEY_INTERVAL: Duration = Duration::from_millis(300);
const ROUND_PAUSE: Duration = Duration::from_millis(500);
const ROUNDS: usize = 10;
const LETTERS_PER_ROUND: usize = 104;
const WARMUP_KEYS: usize = 5;
const VIDEO_FRAMES_PER_SECOND: u32 = 30;
const LETTERS: [&str; 26] = [
    "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r", "s",
    "t", "u", "v", "w", "x", "y", "z",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Arm {
    None,
    Control,
    Cpu,
    Gpu,
    Redraw,
}

impl Arm {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "none" => Some(Self::None),
            "control" => Some(Self::Control),
            "cpu" => Some(Self::Cpu),
            "gpu" => Some(Self::Gpu),
            "redraw" => Some(Self::Redraw),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Container {
    Dock,
    Pane,
}

impl Container {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "dock" => Some(Self::Dock),
            "pane" => Some(Self::Pane),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Dock => "dock",
            Self::Pane => "pane",
        }
    }
}

struct Plan {
    arm: Arm,
    container: Container,
    url: Option<String>,
    out: PathBuf,
}

#[derive(Serialize)]
struct Report {
    arm: Arm,
    container: Container,
    samples_ms: Vec<f64>,
    keystrokes: usize,
    handled: usize,
    focused: bool,
    root_renders: u64,
    recording_seconds: f64,
    root_renders_per_second: f64,
    page_frames_to_window: u64,
    tab_title: Option<String>,
    frames_copied: Option<u64>,
    presentation: Option<String>,
    composition: Option<String>,
    composition_reason: Option<String>,
    window_width: f32,
    window_height: f32,
    scale_factor: f32,
    error: Option<String>,
}

static RECORDING: AtomicBool = AtomicBool::new(false);
static SAMPLES: Mutex<Vec<f64>> = Mutex::new(Vec::new());
static STARTED: AtomicBool = AtomicBool::new(false);

fn plan() -> Option<&'static Plan> {
    static PLAN: OnceLock<Option<Plan>> = OnceLock::new();
    PLAN.get_or_init(|| {
        if std::env::var(SELF_TYPE_ENV).as_deref() != Ok("1") {
            return None;
        }
        let arm = std::env::var(ARM_ENV)
            .ok()
            .and_then(|value| Arm::parse(&value))
            .unwrap_or(Arm::None);
        let out = std::env::var_os(OUT_ENV).map(PathBuf::from)?;
        let url = std::env::var(URL_ENV).ok().filter(|url| !url.is_empty());
        let container = std::env::var(CONTAINER_ENV)
            .ok()
            .and_then(|value| Container::parse(&value))
            .unwrap_or(Container::Dock);
        Some(Plan {
            arm,
            container,
            url,
            out,
        })
    })
    .as_ref()
}

pub(crate) fn active() -> bool {
    plan().is_some()
}

pub(crate) fn record(total_ms: f64) {
    if RECORDING.load(Ordering::Acquire) {
        SAMPLES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(total_ms);
    }
}

pub(crate) fn start(window: &mut Window, cx: &mut Context<PaneFlowApp>) {
    let Some(plan) = plan() else {
        return;
    };
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    cx.spawn_in(window, async move |app, cx| {
        let outcome = run(plan, app.clone(), cx).await;
        let report = cx
            .update(|window, cx| report(plan, outcome, window, cx))
            .unwrap_or_else(|_| {
                Report::failed(plan.arm, plan.container, "the window closed".into())
            });
        write(&plan.out, &report);
    })
    .detach();
}

struct Outcome {
    tab: Option<TabId>,
    keystrokes: usize,
    handled: usize,
    focused: bool,
    root_renders: u64,
    page_frames_to_window: u64,
    recording_seconds: f64,
    error: Option<String>,
}

async fn run(
    plan: &'static Plan,
    app: WeakEntity<PaneFlowApp>,
    cx: &mut AsyncWindowContext,
) -> Outcome {
    let mut outcome = Outcome {
        tab: None,
        keystrokes: 0,
        handled: 0,
        focused: false,
        root_renders: 0,
        page_frames_to_window: 0,
        recording_seconds: 0.,
        error: None,
    };
    pause(cx, SETTLE).await;
    let created = app.update_in(cx, |app, window, cx| {
        if app.active_workspace().is_some() {
            return false;
        }
        let Ok(cwd) = std::env::current_dir() else {
            return false;
        };
        app.open_workspace_folders(&[cwd], cx);
        let Some(ws_idx) = app.shown_workspace_idx() else {
            return false;
        };
        app.open_tab_with_surface(
            ws_idx,
            "Shell".to_string(),
            paneflow_config::schema::TerminalSurfaceProfile::Normal,
            crate::app::workspace_ops::SurfaceLaunch {
                command: None,
                env: None,
                cwd: None,
            },
            window,
            cx,
        )
    });
    if created.unwrap_or(false) {
        pause(cx, SETTLE).await;
    }
    let opened = app.update_in(cx, |app, window, cx| open_arm(plan, app, window, cx));
    match opened {
        Ok(Ok(tab)) => outcome.tab = tab,
        Ok(Err(error)) => {
            outcome.error = Some(error);
            return outcome;
        }
        Err(_) => {
            outcome.error = Some("the app closed".into());
            return outcome;
        }
    }
    if matches!(plan.arm, Arm::Cpu | Arm::Gpu) {
        outcome.tab = wait_for_shown_tab(plan.container, &app, cx).await;
        if outcome.tab.is_none() {
            outcome.error = Some(format!(
                "the {} browser tab never got a host tab",
                plan.container.name()
            ));
            return outcome;
        }
    }
    if let Some(tab) = outcome.tab
        && !wait_loaded(tab, cx).await
    {
        outcome.error = Some("the video page never finished loading".into());
        return outcome;
    }
    if outcome.tab.is_some() {
        pause(cx, PLAYBACK_WARMUP).await;
    }
    if plan.arm == Arm::Redraw {
        redraw_like_a_video(cx);
    }
    let _ = app.update_in(cx, |app, window, cx| app.focus_active_pane(window, cx));
    pause(cx, Duration::from_secs(1)).await;
    outcome.focused = cx
        .update(|window, cx| window.focused(cx).is_some())
        .unwrap_or(false);
    for _ in 0..WARMUP_KEYS {
        press(cx, "z");
        pause(cx, WARMUP_KEY_INTERVAL).await;
        press(cx, "backspace");
        pause(cx, WARMUP_KEY_INTERVAL).await;
    }
    let renders_before = crate::work_counters::ROOT_RENDERS.get();
    let page_frames_before = crate::work_counters::PAGE_FRAMES_TO_WINDOW.get();
    let recording_started = std::time::Instant::now();
    RECORDING.store(true, Ordering::Release);
    for _ in 0..ROUNDS {
        for letter in LETTERS.iter().cycle().take(LETTERS_PER_ROUND) {
            if press(cx, letter) {
                outcome.handled += 1;
            }
            outcome.keystrokes += 1;
            pause(cx, KEY_INTERVAL).await;
        }
        press(cx, "ctrl-u");
        outcome.keystrokes += 1;
        pause(cx, ROUND_PAUSE).await;
    }
    RECORDING.store(false, Ordering::Release);
    outcome.root_renders = crate::work_counters::ROOT_RENDERS.get() - renders_before;
    outcome.page_frames_to_window =
        crate::work_counters::PAGE_FRAMES_TO_WINDOW.get() - page_frames_before;
    outcome.recording_seconds = recording_started.elapsed().as_secs_f64();
    outcome
}

fn open_arm(
    plan: &Plan,
    app: &mut PaneFlowApp,
    window: &mut Window,
    cx: &mut Context<PaneFlowApp>,
) -> Result<Option<TabId>, String> {
    let workspace = app.active_workspace().ok_or("no active workspace")?;
    let workspace_id = workspace.id;
    let cwd = workspace.cwd.clone();
    let beside = match (plan.container, plan.arm) {
        (Container::Pane, Arm::Control | Arm::Cpu | Arm::Gpu | Arm::Redraw) => {
            Some(split_browser_pane(app, window, cx)?)
        }
        _ => None,
    };
    match plan.arm {
        Arm::None | Arm::Redraw => Ok(None),
        Arm::Cpu | Arm::Gpu => {
            let url = plan.url.clone().ok_or("a displayed arm needs a URL")?;
            match beside {
                Some(view) => view.update(cx, |view, cx| view.open(url, cx)),
                None => app.open_diff_browser_url(url, cx),
            }
            Ok(None)
        }
        Arm::Control => {
            let url = plan.url.as_deref().ok_or("the control arm needs a URL")?;
            let profile = crate::workspace::durable_workspace_id(workspace_id)
                .and_then(|durable| ProfileName::new(durable.to_string()).ok())
                .ok_or("the workspace has no browser profile")?;
            let control = crate::browser_control::control()?;
            let tab = control
                .open_surface(profile, TabOwner::Unclaimed, url)
                .map_err(|error| error.to_string())?;
            if plan.container == Container::Dock {
                app.open_diff_dock_panel(cwd, cx);
            }
            Ok(Some(tab))
        }
    }
}

fn redraw_like_a_video(cx: &mut AsyncWindowContext) {
    let frame = Duration::from_secs(1) / VIDEO_FRAMES_PER_SECOND;
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(frame).await;
            if cx.update(|window, _| window.refresh()).is_err() {
                return;
            }
        }
    })
    .detach();
}

fn split_browser_pane(
    app: &mut PaneFlowApp,
    window: &mut Window,
    cx: &mut Context<PaneFlowApp>,
) -> Result<Entity<BrowserView>, String> {
    let ws_idx = app.shown_workspace_idx().ok_or("no shown workspace")?;
    let terminal = app.workspaces[ws_idx]
        .active_tab()
        .root
        .as_ref()
        .and_then(|root| root.collect_leaves().into_iter().next())
        .ok_or("the workspace has no pane to split")?;
    app.open_tab_with_browser(
        ws_idx,
        Some((terminal, SplitDirection::Vertical)),
        window,
        cx,
    )?;
    pane_browser(app, cx).ok_or_else(|| "the split holds no browser pane".to_string())
}

fn pane_browser(app: &PaneFlowApp, cx: &App) -> Option<Entity<BrowserView>> {
    app.active_workspace()?
        .active_tab()
        .root
        .as_ref()?
        .collect_leaves()
        .into_iter()
        .find_map(|pane| {
            pane.read(cx)
                .surfaces()
                .iter()
                .find_map(|surface| match surface {
                    PaneSurface::Browser(view) => Some(view.clone()),
                    _ => None,
                })
        })
}

async fn wait_for_shown_tab(
    container: Container,
    app: &WeakEntity<PaneFlowApp>,
    cx: &mut AsyncWindowContext,
) -> Option<TabId> {
    let deadline = std::time::Instant::now() + LOAD_DEADLINE;
    while std::time::Instant::now() < deadline {
        let tab = app
            .update(cx, |app, cx| match container {
                Container::Dock => app.diff_dock.diff_tabs.iter().find_map(|tab| match tab {
                    DiffDockTab::Browser(view) => view.read(cx).tab,
                    _ => None,
                }),
                Container::Pane => pane_browser(app, cx).and_then(|view| view.read(cx).tab),
            })
            .ok()
            .flatten();
        if tab.is_some() {
            return tab;
        }
        pause(cx, Duration::from_millis(100)).await;
    }
    None
}

async fn wait_loaded(tab: TabId, cx: &mut AsyncWindowContext) -> bool {
    let deadline = std::time::Instant::now() + LOAD_DEADLINE;
    while std::time::Instant::now() < deadline {
        let loaded = crate::browser_control::control()
            .ok()
            .and_then(|control| control.view(tab))
            .is_some_and(|view| !view.loading && view.title.is_some());
        if loaded {
            return true;
        }
        pause(cx, Duration::from_millis(100)).await;
    }
    false
}

fn press(cx: &mut AsyncWindowContext, key: &'static str) -> bool {
    let Ok(keystroke) = Keystroke::parse(key) else {
        return false;
    };
    cx.update(|window, cx| window.dispatch_keystroke(keystroke, cx))
        .unwrap_or(false)
}

async fn pause(cx: &mut AsyncWindowContext, duration: Duration) {
    cx.background_executor().timer(duration).await;
}

fn report(plan: &Plan, outcome: Outcome, window: &mut Window, _cx: &mut App) -> Report {
    let samples_ms = std::mem::take(&mut *SAMPLES.lock().unwrap_or_else(PoisonError::into_inner));
    let runtime = outcome
        .tab
        .and_then(|tab| crate::browser_control::runtime().ok().map(|rt| (tab, rt)));
    let tab_title = runtime
        .and_then(|(tab, runtime)| runtime.control.view(tab))
        .and_then(|view| view.title);
    let frames_copied = runtime.map(|(tab, runtime)| runtime.client.frame_stats(tab).copied);
    let composition = runtime
        .and_then(|(tab, runtime)| runtime.control.composition(tab))
        .map(|state| match state {
            paneflow_browser_control::CompositionState::Subsurface => {
                ("subsurface".to_string(), None)
            }
            paneflow_browser_control::CompositionState::Above { reason } => {
                ("subsurface".to_string(), Some(reason))
            }
            paneflow_browser_control::CompositionState::Window { reason } => {
                ("window".to_string(), Some(reason))
            }
        });
    let presentation = runtime
        .and_then(|(tab, runtime)| runtime.control.presentation(tab))
        .map(|path| match path {
            paneflow_browser_control::PresentationPath::Gpu => "gpu".to_string(),
            paneflow_browser_control::PresentationPath::CpuBySetting => "cpu".to_string(),
            paneflow_browser_control::PresentationPath::CpuByFallback { reason } => {
                format!("cpu by fallback: {reason}")
            }
        });
    if let Some((_, runtime)) = runtime {
        drop(runtime.client.shutdown());
    }
    let bounds = window.bounds();
    Report {
        arm: plan.arm,
        container: plan.container,
        samples_ms,
        keystrokes: outcome.keystrokes,
        handled: outcome.handled,
        focused: outcome.focused,
        root_renders: outcome.root_renders,
        recording_seconds: outcome.recording_seconds,
        root_renders_per_second: per_second(outcome.root_renders, outcome.recording_seconds),
        page_frames_to_window: outcome.page_frames_to_window,
        tab_title,
        frames_copied,
        presentation,
        composition_reason: composition.as_ref().and_then(|(_, reason)| reason.clone()),
        composition: composition.map(|(composed, _)| composed),
        window_width: bounds.size.width.as_f32(),
        window_height: bounds.size.height.as_f32(),
        scale_factor: window.scale_factor(),
        error: outcome.error,
    }
}

impl Report {
    fn failed(arm: Arm, container: Container, error: String) -> Self {
        Self {
            arm,
            container,
            samples_ms: Vec::new(),
            keystrokes: 0,
            handled: 0,
            focused: false,
            root_renders: 0,
            recording_seconds: 0.,
            root_renders_per_second: 0.,
            page_frames_to_window: 0,
            tab_title: None,
            frames_copied: None,
            presentation: None,
            composition: None,
            composition_reason: None,
            window_width: 0.,
            window_height: 0.,
            scale_factor: 0.,
            error: Some(error),
        }
    }
}

fn per_second(count: u64, seconds: f64) -> f64 {
    if seconds > 0. {
        count as f64 / seconds
    } else {
        0.
    }
}

fn write(out: &std::path::Path, report: &Report) {
    let partial = out.with_extension("partial");
    let written = serde_json::to_vec_pretty(report)
        .map_err(std::io::Error::other)
        .and_then(|bytes| std::fs::write(&partial, bytes))
        .and_then(|()| std::fs::rename(&partial, out));
    if let Err(error) = written {
        log::error!("latency harness: cannot write {}: {error}", out.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_arm_name_parses_and_an_unknown_one_does_not() {
        assert_eq!(Arm::parse("none"), Some(Arm::None));
        assert_eq!(Arm::parse("control"), Some(Arm::Control));
        assert_eq!(Arm::parse("cpu"), Some(Arm::Cpu));
        assert_eq!(Arm::parse("gpu"), Some(Arm::Gpu));
        assert_eq!(Arm::parse("redraw"), Some(Arm::Redraw));
        assert_eq!(Arm::parse("both"), None);
    }

    #[test]
    fn root_renders_are_reported_per_second_of_recording() {
        assert_eq!(per_second(450, 10.), 45.);
        assert_eq!(per_second(12, 0.), 0.);
    }

    #[test]
    fn a_sample_is_kept_only_while_recording() {
        SAMPLES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        record(1.0);
        RECORDING.store(true, Ordering::Release);
        record(2.5);
        RECORDING.store(false, Ordering::Release);
        record(3.0);
        assert_eq!(
            *SAMPLES.lock().unwrap_or_else(PoisonError::into_inner),
            vec![2.5]
        );
    }
}
