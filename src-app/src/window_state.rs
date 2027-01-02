use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use gpui::{App, Bounds, Decorations, Pixels, Size, Window, px, size};
use serde::{Deserialize, Serialize};

const DEFAULT_WINDOW_WIDTH: f32 = 1200.;
const DEFAULT_WINDOW_HEIGHT: f32 = 800.;
const MIN_WINDOW_WIDTH: f32 = 800.;
const MIN_WINDOW_HEIGHT: f32 = 500.;
const FALLBACK_MAX_WINDOW_WIDTH: f32 = 3840.;
const FALLBACK_MAX_WINDOW_HEIGHT: f32 = 2160.;
const MAX_WINDOW_STATE_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct PersistedWindowSize {
    width: f32,
    height: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct AgentsSectionState {
    pub(crate) height: Option<f32>,
    pub(crate) collapsed: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PersistedDock {
    pub(crate) tab: u64,
    pub(crate) dock: paneflow_config::schema::DockSession,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct WindowLayoutState {
    pub(crate) docks: Vec<PersistedDock>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistedWindowState {
    #[serde(flatten)]
    size: PersistedWindowSize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agents_section_height: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agents_section_collapsed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sidebar_width: Option<f32>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_flag"
    )]
    sidebar_collapsed: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_width"
    )]
    files_tree_width: Option<f32>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "lenient_entries"
    )]
    docks: Vec<PersistedDock>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "lenient_entries"
    )]
    host_order: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "lenient_entries"
    )]
    disconnected_hosts: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "lenient_entries"
    )]
    collapsed_hosts: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_last_host"
    )]
    last_host: Option<LastHost>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct LastHost {
    pub(crate) host: String,
    pub(crate) workspace: u64,
}

fn lenient_last_host<'de, D>(deserializer: D) -> Result<Option<LastHost>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

fn lenient_entries<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| serde_json::from_value(entry.clone()).ok())
                .collect()
        })
        .unwrap_or_default())
}

fn lenient_flag<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value.as_bool())
}

fn lenient_width<'de, D>(deserializer: D) -> Result<Option<f32>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value.as_f64().map(|width| width as f32))
}

impl PersistedWindowState {
    fn new(
        size: PersistedWindowSize,
        agents: AgentsSectionState,
        sidebar_width: Option<f32>,
    ) -> Self {
        Self {
            size,
            agents_section_height: agents
                .height
                .filter(|height| is_valid_section_height(*height)),
            agents_section_collapsed: agents.collapsed.then_some(true),
            sidebar_width: sidebar_width.filter(|width| is_valid_section_height(*width)),
            sidebar_collapsed: None,
            files_tree_width: None,
            docks: Vec::new(),
            host_order: Vec::new(),
            disconnected_hosts: Vec::new(),
            collapsed_hosts: Vec::new(),
            last_host: None,
        }
    }

    fn with_layout(mut self, layout: WindowLayoutState) -> Self {
        self.docks = layout.docks;
        self
    }

    fn with_sidebar_collapsed(mut self, collapsed: bool) -> Self {
        self.sidebar_collapsed = collapsed.then_some(true);
        self
    }

    fn with_files_tree_width(mut self, width: Option<f32>) -> Self {
        self.files_tree_width =
            width.filter(|width| crate::app::files_sidebar::valid_files_tree_width(*width));
        self
    }

    fn with_host_order(mut self, order: Vec<String>) -> Self {
        self.host_order = order;
        self
    }

    fn with_disconnected_hosts(mut self, hosts: Vec<String>) -> Self {
        self.disconnected_hosts = hosts;
        self
    }

    fn with_collapsed_hosts(mut self, hosts: Vec<String>) -> Self {
        self.collapsed_hosts = hosts;
        self
    }

    fn with_last_host(mut self, last: Option<LastHost>) -> Self {
        self.last_host = last;
        self
    }

    fn sidebar_width(&self) -> Option<f32> {
        self.sidebar_width
            .filter(|width| is_valid_section_height(*width))
    }

    fn files_tree_width(&self) -> Option<f32> {
        self.files_tree_width
            .filter(|width| crate::app::files_sidebar::valid_files_tree_width(*width))
    }

    fn agents_section(&self) -> AgentsSectionState {
        AgentsSectionState {
            height: self
                .agents_section_height
                .filter(|height| is_valid_section_height(*height)),
            collapsed: self.agents_section_collapsed.unwrap_or(false),
        }
    }
}

static LAST_WINDOWED_SIZE: Mutex<Option<PersistedWindowSize>> = Mutex::new(None);
static AGENTS_SECTION: Mutex<AgentsSectionState> = Mutex::new(AgentsSectionState {
    height: None,
    collapsed: false,
});
static SIDEBAR_WIDTH: Mutex<Option<f32>> = Mutex::new(None);
static SIDEBAR_COLLAPSED: Mutex<bool> = Mutex::new(false);
static FILES_TREE_WIDTH: Mutex<Option<f32>> = Mutex::new(None);
static HOST_ORDER: Mutex<Vec<String>> = Mutex::new(Vec::new());
static DISCONNECTED_HOSTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static COLLAPSED_HOSTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static LAST_HOST: Mutex<Option<LastHost>> = Mutex::new(None);
static HOST_TO_REOPEN: Mutex<Option<LastHost>> = Mutex::new(None);
static LAYOUT_STATE: Mutex<Option<WindowLayoutState>> = Mutex::new(None);
static LOADED_LAYOUT: Mutex<Option<WindowLayoutState>> = Mutex::new(None);

pub(crate) fn initial_bounds(cx: &App) -> Bounds<Pixels> {
    let loaded = load();
    let persisted = loaded.as_ref().map_or(
        PersistedWindowSize {
            width: DEFAULT_WINDOW_WIDTH,
            height: DEFAULT_WINDOW_HEIGHT,
        },
        |state| state.size,
    );
    *last_windowed_size_guard() = Some(persisted);
    *agents_section_guard() = loaded
        .as_ref()
        .map(PersistedWindowState::agents_section)
        .unwrap_or_default();
    *sidebar_width_guard() = loaded
        .as_ref()
        .and_then(PersistedWindowState::sidebar_width);
    *sidebar_collapsed_guard() = loaded
        .as_ref()
        .is_some_and(|state| state.sidebar_collapsed == Some(true));
    *files_tree_width_guard() = loaded.as_ref().and_then(|state| state.files_tree_width());
    *host_order_guard() = loaded
        .as_ref()
        .map(|state| state.host_order.clone())
        .unwrap_or_default();
    *disconnected_hosts_guard() = loaded
        .as_ref()
        .map(|state| state.disconnected_hosts.clone())
        .unwrap_or_default();
    *collapsed_hosts_guard() = loaded
        .as_ref()
        .map(|state| state.collapsed_hosts.clone())
        .unwrap_or_default();
    *host_to_reopen_guard() = loaded.as_ref().and_then(|state| state.last_host.clone());
    *loaded_layout_guard() = loaded.as_ref().map(|state| WindowLayoutState {
        docks: state.docks.clone(),
    });
    let visible_bounds = cx.primary_display().map(|display| display.visible_bounds());
    let display_size = visible_bounds.map(|bounds| bounds.size).unwrap_or_else(|| {
        size(
            px(FALLBACK_MAX_WINDOW_WIDTH),
            px(FALLBACK_MAX_WINDOW_HEIGHT),
        )
    });
    let max_width = f32::from(display_size.width).max(MIN_WINDOW_WIDTH);
    let max_height = f32::from(display_size.height).max(MIN_WINDOW_HEIGHT);
    let restored_size = size(
        px(persisted.width.clamp(MIN_WINDOW_WIDTH, max_width)),
        px(persisted.height.clamp(MIN_WINDOW_HEIGHT, max_height)),
    );

    visible_bounds
        .map(|bounds| Bounds::centered_at(bounds.center(), restored_size))
        .unwrap_or_else(|| Bounds::centered(None, restored_size, cx))
}

pub(crate) fn minimum_size() -> Size<Pixels> {
    size(px(MIN_WINDOW_WIDTH), px(MIN_WINDOW_HEIGHT))
}

pub(crate) fn windowed_bounds(window: &Window) -> Option<Bounds<Pixels>> {
    if window.is_maximized() || window.is_fullscreen() {
        return None;
    }
    let inner = window.inner_window_bounds().get_bounds().size;
    let size = restorable_size(inner, crate::window_chrome::csd::decorations(window))?;
    Some(Bounds::new(
        window.window_bounds().get_bounds().origin,
        size,
    ))
}

fn restorable_size(inner: Size<Pixels>, decorations: Decorations) -> Option<Size<Pixels>> {
    if let Decorations::Client { tiling } = decorations
        && tiling.is_tiled()
    {
        return None;
    }
    let frame = crate::window_chrome::csd::client_frame_inset(decorations) * 2.0;
    Some(size(inner.width + frame, inner.height + frame))
}

pub(crate) fn record_windowed_size(window: &Window) {
    let Some(Bounds { size, .. }) = windowed_bounds(window) else {
        return;
    };
    let state = PersistedWindowSize {
        width: size.width.into(),
        height: size.height.into(),
    };
    if !is_valid_size(state) {
        log::warn!(
            "window state: refusing to record invalid size {}x{}",
            state.width,
            state.height
        );
        return;
    }
    *last_windowed_size_guard() = Some(state);
}

pub(crate) fn agents_section() -> AgentsSectionState {
    *agents_section_guard()
}

pub(crate) fn record_agents_section(state: AgentsSectionState) {
    *agents_section_guard() = state;
}

pub(crate) fn sidebar_width() -> Option<f32> {
    *sidebar_width_guard()
}

pub(crate) fn sidebar_collapsed() -> bool {
    *sidebar_collapsed_guard()
}

pub(crate) fn record_sidebar(width: Option<f32>, collapsed: bool) {
    *sidebar_width_guard() = width;
    *sidebar_collapsed_guard() = collapsed;
}

pub(crate) fn files_tree_width() -> Option<f32> {
    *files_tree_width_guard()
}

pub(crate) fn record_files_tree_width(width: Option<f32>) {
    *files_tree_width_guard() = width;
}

pub(crate) fn host_order() -> Vec<String> {
    host_order_guard().clone()
}

pub(crate) fn record_host_order(order: Vec<String>) {
    *host_order_guard() = order;
}

pub(crate) fn disconnected_hosts() -> Vec<String> {
    disconnected_hosts_guard().clone()
}

pub(crate) fn record_disconnected_host(id: &str, disconnected: bool) {
    mark(&mut disconnected_hosts_guard(), id, disconnected);
}

pub(crate) fn host_is_collapsed(id: &str) -> bool {
    collapsed_hosts_guard().iter().any(|kept| kept == id)
}

pub(crate) fn record_collapsed_host(id: &str, collapsed: bool) -> bool {
    mark(&mut collapsed_hosts_guard(), id, collapsed)
}

fn folded_session(host: &str, workspace: u64) -> String {
    format!("session:{workspace}@{host}")
}

pub(crate) fn session_is_folded(host: &str, workspace: u64) -> bool {
    host_is_collapsed(&folded_session(host, workspace))
}

pub(crate) fn record_folded_session(host: &str, workspace: u64, folded: bool) -> bool {
    record_collapsed_host(&folded_session(host, workspace), folded)
}

pub(crate) fn keep_folded_sessions(host: &str, is_open: impl Fn(u64) -> bool) {
    collapsed_hosts_guard().retain(|kept| {
        let Some((workspace, of)) = kept
            .strip_prefix("session:")
            .and_then(|kept| kept.split_once('@'))
        else {
            return true;
        };
        of != host || workspace.parse().is_ok_and(&is_open)
    });
}

fn mark(hosts: &mut Vec<String>, id: &str, marked: bool) -> bool {
    if hosts.iter().any(|kept| kept == id) == marked {
        return false;
    }
    if marked {
        hosts.push(id.to_owned());
    } else {
        hosts.retain(|kept| kept != id);
    }
    true
}

pub(crate) fn record_last_host(last: Option<LastHost>) -> bool {
    let mut held = last_host_guard();
    let changed = *held != last;
    *held = last;
    changed
}

pub(crate) fn take_the_host_to_reopen() -> Option<LastHost> {
    host_to_reopen_guard().take()
}

#[cfg(test)]
pub(crate) fn last_host() -> Option<LastHost> {
    last_host_guard().clone()
}

#[cfg(test)]
pub(crate) fn start_again_from_what_was_kept() {
    *host_to_reopen_guard() = last_host_guard().take();
}

pub(crate) fn loaded_dock(tab: u64) -> Option<paneflow_config::schema::DockSession> {
    loaded_layout_guard()
        .as_ref()?
        .docks
        .iter()
        .find(|entry| entry.tab == tab)
        .map(|entry| entry.dock.clone())
}

#[cfg(test)]
pub(crate) fn seed_loaded_layout(layout: Option<WindowLayoutState>) {
    *loaded_layout_guard() = layout;
}

#[cfg(test)]
pub(crate) fn recorded_layout() -> Option<WindowLayoutState> {
    layout_state_guard().clone()
}

fn layout_to_save(
    recorded: Option<WindowLayoutState>,
    loaded: Option<WindowLayoutState>,
) -> WindowLayoutState {
    recorded.or(loaded).unwrap_or_default()
}

pub(crate) fn record_layout(layout: WindowLayoutState) -> bool {
    let mut held = layout_state_guard();
    if held.as_ref() == Some(&layout) {
        return false;
    }
    *held = Some(layout);
    true
}

pub(crate) fn save() {
    if let Some(path) = state_path() {
        save_to(&path);
    }
}

fn save_to(path: &std::path::Path) {
    let Some(size) = *last_windowed_size_guard() else {
        return;
    };
    let state = PersistedWindowState::new(size, *agents_section_guard(), *sidebar_width_guard())
        .with_sidebar_collapsed(*sidebar_collapsed_guard())
        .with_files_tree_width(*files_tree_width_guard())
        .with_host_order(host_order())
        .with_disconnected_hosts(disconnected_hosts())
        .with_collapsed_hosts(collapsed_hosts_guard().clone())
        .with_last_host(last_host_to_save())
        .with_layout(layout_to_save(
            layout_state_guard().clone(),
            loaded_layout_guard().clone(),
        ));
    if let Err(error) = write_state(path, &state) {
        log::warn!("window state: failed to persist: {error}");
    }
}

fn last_host_to_save() -> Option<LastHost> {
    let shown = last_host_guard().clone();
    shown.or_else(|| host_to_reopen_guard().clone())
}

fn write_state(path: &std::path::Path, state: &PersistedWindowState) -> std::io::Result<()> {
    let mut json = serde_json::to_vec_pretty(state)?;
    json.push(b'\n');
    paneflow_home::write_atomically(path, &json)
}

fn load() -> Option<PersistedWindowState> {
    load_from(&state_path()?)
}

fn load_from(path: &std::path::Path) -> Option<PersistedWindowState> {
    let contents = match paneflow_home::read_regular_string_capped(path, MAX_WINDOW_STATE_BYTES) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            log::warn!("window state: rejected {}: {error}", path.display());
            return None;
        }
    };
    match serde_json::from_str::<PersistedWindowState>(&contents) {
        Ok(state) if state.size.width.is_finite() && state.size.height.is_finite() => Some(state),
        Ok(_) => {
            log::warn!(
                "window state: rejected non-finite size at {}",
                path.display()
            );
            None
        }
        Err(error) => {
            log::warn!("window state: invalid JSON at {}: {error}", path.display());
            None
        }
    }
}

fn state_path() -> Option<PathBuf> {
    paneflow_home::window_state_path()
}

fn is_valid_size(state: PersistedWindowSize) -> bool {
    state.width.is_finite()
        && state.height.is_finite()
        && state.width >= MIN_WINDOW_WIDTH
        && state.height >= MIN_WINDOW_HEIGHT
}

fn is_valid_section_height(height: f32) -> bool {
    height.is_finite() && height > 0.
}

fn last_windowed_size_guard() -> MutexGuard<'static, Option<PersistedWindowSize>> {
    LAST_WINDOWED_SIZE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn agents_section_guard() -> MutexGuard<'static, AgentsSectionState> {
    AGENTS_SECTION
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn sidebar_width_guard() -> MutexGuard<'static, Option<f32>> {
    SIDEBAR_WIDTH.lock().unwrap_or_else(PoisonError::into_inner)
}

fn sidebar_collapsed_guard() -> MutexGuard<'static, bool> {
    SIDEBAR_COLLAPSED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn layout_state_guard() -> MutexGuard<'static, Option<WindowLayoutState>> {
    LAYOUT_STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn loaded_layout_guard() -> MutexGuard<'static, Option<WindowLayoutState>> {
    LOADED_LAYOUT.lock().unwrap_or_else(PoisonError::into_inner)
}

fn host_order_guard() -> MutexGuard<'static, Vec<String>> {
    HOST_ORDER.lock().unwrap_or_else(PoisonError::into_inner)
}

fn disconnected_hosts_guard() -> MutexGuard<'static, Vec<String>> {
    DISCONNECTED_HOSTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn collapsed_hosts_guard() -> MutexGuard<'static, Vec<String>> {
    COLLAPSED_HOSTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn last_host_guard() -> MutexGuard<'static, Option<LastHost>> {
    LAST_HOST.lock().unwrap_or_else(PoisonError::into_inner)
}

fn host_to_reopen_guard() -> MutexGuard<'static, Option<LastHost>> {
    HOST_TO_REOPEN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn files_tree_width_guard() -> MutexGuard<'static, Option<f32>> {
    FILES_TREE_WIDTH
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn mkfifo(path: &std::path::Path) {
        let made = std::process::Command::new("mkfifo")
            .arg(path)
            .status()
            .is_ok_and(|status| status.success());
        assert!(made, "mkfifo {}", path.display());
    }

    #[test]
    fn the_restorable_size_adds_the_client_frame_whatever_inset_the_window_reports() {
        let floating = Decorations::Client {
            tiling: gpui::Tiling::default(),
        };
        let inset = f32::from(crate::window_chrome::csd::client_frame_inset(floating));
        assert!(inset > 0.0);
        let frame = gpui::size(px(1180.0), px(780.0));
        assert_eq!(
            restorable_size(frame, floating),
            Some(gpui::size(
                px(1180.0 + 2.0 * inset),
                px(780.0 + 2.0 * inset)
            ))
        );
        assert_eq!(restorable_size(frame, Decorations::Server), Some(frame));
    }

    #[test]
    fn a_tiled_window_records_no_restorable_size() {
        let tiled = Decorations::Client {
            tiling: gpui::Tiling {
                left: true,
                top: true,
                bottom: true,
                right: false,
            },
        };
        assert_eq!(
            restorable_size(gpui::size(px(720.0), px(900.0)), tiled),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_window_state_is_refused_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("window-state.json");
        mkfifo(&path);
        assert!(load_from(&path).is_none());
    }

    fn link_to(target: &std::path::Path, link: &std::path::Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).expect("symlink");
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(target, link).expect("symlink");
    }

    fn is_link(path: &std::path::Path) -> bool {
        std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
    }

    #[test]
    fn the_window_state_is_written_through_a_symlink() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("real.json");
        std::fs::write(&target, "{}").expect("seed");
        let link = dir.path().join("window-state.json");
        link_to(&target, &link);

        write_state(
            &link,
            &PersistedWindowState::new(size(), AgentsSectionState::default(), None),
        )
        .expect("write");

        assert!(is_link(&link));
        let written: PersistedWindowSize =
            serde_json::from_str(&std::fs::read_to_string(&target).expect("read")).expect("json");
        assert_eq!((written.width, written.height), (1300., 900.));
    }

    fn size() -> PersistedWindowSize {
        PersistedWindowSize {
            width: 1300.,
            height: 900.,
        }
    }

    fn read_json(path: &std::path::Path) -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(path).expect("read")).expect("json")
    }

    #[test]
    fn the_agents_section_height_and_fold_round_trip_through_the_window_state() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("window-state.json");
        let chosen = AgentsSectionState {
            height: Some(240.),
            collapsed: true,
        };

        write_state(&path, &PersistedWindowState::new(size(), chosen, None)).expect("write");

        let raw = read_json(&path);
        assert_eq!(raw["agents_section_height"], 240.);
        assert_eq!(raw["agents_section_collapsed"], true);
        let loaded = load_from(&path).expect("loaded");
        assert_eq!(loaded.agents_section(), chosen);
        assert_eq!((loaded.size.width, loaded.size.height), (1300., 900.));
    }

    #[test]
    fn the_default_agents_section_writes_neither_optional_field() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("window-state.json");

        write_state(
            &path,
            &PersistedWindowState::new(size(), AgentsSectionState::default(), None),
        )
        .expect("write");

        let raw = read_json(&path);
        assert_eq!(raw.as_object().map(|object| object.len()), Some(2), "{raw}");
    }

    #[test]
    fn an_older_window_state_loads_with_the_agents_section_defaults() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("window-state.json");
        std::fs::write(&path, r#"{"width": 1400.0, "height": 950.0}"#).expect("seed");

        let loaded = load_from(&path).expect("loaded");

        assert_eq!((loaded.size.width, loaded.size.height), (1400., 950.));
        assert_eq!(loaded.agents_section(), AgentsSectionState::default());
    }

    #[test]
    fn an_unusable_section_height_falls_back_to_the_content_height() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("window-state.json");
        std::fs::write(
            &path,
            r#"{"width": 1400.0, "height": 950.0, "agents_section_height": -3.0}"#,
        )
        .expect("seed");

        assert_eq!(
            load_from(&path).expect("loaded").agents_section(),
            AgentsSectionState::default()
        );
    }

    #[test]
    fn an_older_or_unusable_sidebar_width_loads_as_unset() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("window-state.json");
        std::fs::write(&path, r#"{"width": 1400.0, "height": 950.0}"#).expect("seed");
        assert_eq!(load_from(&path).expect("loaded").sidebar_width(), None);

        std::fs::write(
            &path,
            r#"{"width": 1400.0, "height": 950.0, "sidebar_width": -3.0}"#,
        )
        .expect("seed");
        assert_eq!(load_from(&path).expect("loaded").sidebar_width(), None);
    }

    #[test]
    fn a_collapsed_sidebar_round_trips_and_an_unusable_flag_keeps_the_rest() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("window-state.json");

        write_state(
            &path,
            &PersistedWindowState::new(size(), AgentsSectionState::default(), Some(300.))
                .with_sidebar_collapsed(true),
        )
        .expect("write");
        assert_eq!(read_json(&path)["sidebar_collapsed"], true);
        let loaded = load_from(&path).expect("loaded");
        assert_eq!(loaded.sidebar_collapsed, Some(true));
        assert_eq!(loaded.sidebar_width(), Some(300.));

        write_state(
            &path,
            &PersistedWindowState::new(size(), AgentsSectionState::default(), None)
                .with_sidebar_collapsed(false),
        )
        .expect("write");
        assert!(read_json(&path).get("sidebar_collapsed").is_none());

        std::fs::write(
            &path,
            r#"{"width": 1400.0, "height": 950.0, "sidebar_width": 300.0, "sidebar_collapsed": "yes"}"#,
        )
        .expect("seed");
        let loaded = load_from(&path).expect("the file stays readable");
        assert_eq!(loaded.sidebar_collapsed, None);
        assert_eq!(loaded.sidebar_width(), Some(300.));
    }

    #[test]
    fn a_corrupt_or_oversized_window_state_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let corrupt = dir.path().join("corrupt.json");
        std::fs::write(&corrupt, r#"{"width": 1400.0, "agents_section_height": "#).expect("seed");
        assert!(load_from(&corrupt).is_none());

        let oversized = dir.path().join("oversized.json");
        let padding = " ".repeat(MAX_WINDOW_STATE_BYTES as usize);
        std::fs::write(
            &oversized,
            format!(
                r#"{{"width": 1400.0, "height": 950.0, "agents_section_height": 200.0{padding}}}"#
            ),
        )
        .expect("seed");
        assert!(load_from(&oversized).is_none());
    }

    #[test]
    fn the_files_tree_width_round_trips_through_the_window_state() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("window-state.json");

        write_state(
            &path,
            &PersistedWindowState::new(size(), AgentsSectionState::default(), Some(372.))
                .with_files_tree_width(Some(320.)),
        )
        .expect("write");

        assert_eq!(read_json(&path)["files_tree_width"], 320.);
        let loaded = load_from(&path).expect("loaded");
        assert_eq!(loaded.files_tree_width(), Some(320.));
        assert_eq!(loaded.sidebar_width(), Some(372.));
    }

    #[test]
    fn an_out_of_range_or_non_numeric_files_tree_width_falls_back_and_keeps_the_rest() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("window-state.json");
        for raw in ["9000", "12", "-3", "\"wide\"", "null", "[1]"] {
            std::fs::write(
                &path,
                format!(
                    r#"{{"width": 1400.0, "height": 950.0, "sidebar_width": 300.0, "files_tree_width": {raw}}}"#
                ),
            )
            .expect("seed");
            let loaded = load_from(&path).expect("the file stays readable");
            assert_eq!(loaded.files_tree_width(), None, "{raw}");
            assert_eq!(loaded.sidebar_width(), Some(300.), "{raw}");
            assert_eq!((loaded.size.width, loaded.size.height), (1400., 950.));
        }
    }

    #[test]
    fn what_the_window_knows_of_the_hosts_round_trips_and_a_bad_entry_keeps_the_rest() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("window-state.json");
        let order = vec!["host:studio".to_owned(), "host:lab".to_owned()];
        let last = LastHost {
            host: "host:lab".to_owned(),
            workspace: 4,
        };
        write_state(
            &path,
            &PersistedWindowState::new(size(), AgentsSectionState::default(), None)
                .with_host_order(order.clone())
                .with_disconnected_hosts(order[1..].to_vec())
                .with_collapsed_hosts(order[..1].to_vec())
                .with_last_host(Some(last.clone())),
        )
        .expect("write");
        let loaded = load_from(&path).expect("loaded");
        assert_eq!(loaded.host_order, order);
        assert_eq!(loaded.disconnected_hosts, order[1..]);
        assert_eq!(loaded.collapsed_hosts, order[..1]);
        assert_eq!(loaded.last_host, Some(last));

        std::fs::write(
            &path,
            r#"{"width": 1400.0, "height": 950.0, "last_host": 7, "host_order": ["host:studio", 7, "host:lab"]}"#,
        )
        .expect("seed");
        let loaded = load_from(&path).expect("loaded");
        assert_eq!(loaded.host_order, order);
        assert_eq!(loaded.last_host, None);
    }

    #[test]
    fn docks_round_trip_keyed_by_layout_id() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("window-state.json");
        let layout = WindowLayoutState {
            docks: vec![PersistedDock {
                tab: 7,
                dock: paneflow_config::schema::DockSession {
                    open: true,
                    tabs: vec![paneflow_config::schema::DockTabSession::Changes],
                    active: 0,
                    tree: true,
                },
            }],
        };

        write_state(
            &path,
            &PersistedWindowState::new(size(), AgentsSectionState::default(), None)
                .with_layout(layout.clone()),
        )
        .expect("write");

        let raw = read_json(&path);
        assert_eq!(raw["docks"][0]["tab"], 7);
        let loaded = load_from(&path).expect("loaded");
        assert_eq!(loaded.docks, layout.docks);
    }

    #[test]
    fn keys_from_an_older_window_state_are_dropped_on_the_next_save() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("window-state.json");
        std::fs::write(
            &path,
            r#"{"width": 1400.0, "height": 950.0,
                "docks": [{"tab": "x"}, {"tab": 3, "dock": {"open": true}}],
                "retired_key": [{"pane": 4}]}"#,
        )
        .expect("seed");

        let loaded = load_from(&path).expect("the file stays readable");

        assert_eq!(loaded.docks.len(), 1);
        assert_eq!(loaded.docks[0].tab, 3);
        write_state(&path, &loaded).expect("new window state");
        assert!(read_json(&path).get("retired_key").is_none());
        assert_eq!((loaded.size.width, loaded.size.height), (1400., 950.));
    }

    #[test]
    fn a_save_before_the_window_records_its_layout_keeps_the_loaded_docks() {
        let layout = |tab| WindowLayoutState {
            docks: vec![PersistedDock {
                tab,
                dock: paneflow_config::schema::DockSession::default(),
            }],
        };
        let loaded = layout(4);
        let recorded = layout(9);

        assert_eq!(layout_to_save(None, Some(loaded.clone())), loaded);
        assert_eq!(
            layout_to_save(Some(recorded.clone()), Some(loaded)),
            recorded
        );
        assert_eq!(layout_to_save(None, None), WindowLayoutState::default());
    }

    struct BoundsProbe;

    impl gpui::Render for BoundsProbe {
        fn render(
            &mut self,
            _: &mut Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            gpui::Empty
        }
    }

    #[gpui::test]
    fn a_fullscreen_round_trip_saves_the_windowed_size(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("window-state.json");
        let (_, mut cx) = cx.add_window_view(|window, cx| {
            cx.observe_window_bounds(window, |_, window, _| record_windowed_size(window))
                .detach();
            BoundsProbe
        });
        let cx = &mut cx;
        let windowed = gpui::size(px(1000.), px(700.));
        let screen = gpui::size(px(1920.), px(1080.));

        cx.simulate_resize(windowed);
        cx.run_until_parked_with_frame();
        cx.update(|window, _| window.toggle_fullscreen());
        cx.run_until_parked_with_frame();
        cx.simulate_resize(screen);
        cx.run_until_parked_with_frame();
        cx.update(|window, _| {
            assert!(window.is_fullscreen());
            assert_eq!(windowed_bounds(window), None);
        });
        assert!(!path.exists(), "the bounds observer wrote the state file");
        let fullscreen_path = dir.path().join("fullscreen-window-state.json");
        save_to(&fullscreen_path);
        let saved = load_from(&fullscreen_path).expect("saved while fullscreen");
        assert_eq!((saved.size.width, saved.size.height), (1000., 700.));

        cx.update(|window, _| window.toggle_fullscreen());
        cx.run_until_parked_with_frame();
        cx.simulate_resize(windowed);
        cx.run_until_parked_with_frame();
        cx.update(|window, _| {
            assert_eq!(
                windowed_bounds(window).map(|bounds| bounds.size),
                Some(windowed)
            );
        });
        assert!(!path.exists(), "the bounds observer wrote the state file");

        save_to(&path);
        let saved = load_from(&path).expect("saved");
        assert_eq!((saved.size.width, saved.size.height), (1000., 700.));
    }
}
