use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use paneflow_api::methods::hosts::{Host, HostList};
use paneflow_api::methods::workspace::WorkspaceRow;
use paneflow_config::schema::HostInstanceToken;
use paneflow_host::ssh::{Asker, Questions, REFUSED, Stop};
use paneflow_wire::link::Link;

use super::{DRAIN_MAX_PER_TICK, Incoming, LayoutLink, LayoutSync, Phase, refusal_message};
use crate::app::opened_pages::AskedPage;
use crate::app::wake::AppWake;
use crate::keybindings::ShortcutTable;
use crate::remote_file::Wanted;
use crate::window_state::LastHost;

pub(crate) const THIS_COMPUTER: &str = "";
const FIRST_RETRY: Duration = Duration::from_secs(1);
const SLOWEST_RETRY: Duration = Duration::from_secs(30);
const REOPENS_WITHIN: Duration = Duration::from_secs(90);

#[derive(Default)]
pub(crate) struct RemoteHosts {
    hosts: Vec<RemoteHost>,
    local_at: usize,
    current: Option<view::Route>,
    refusals: Vec<String>,
    unsaid: Vec<(String, view::Dropped)>,
    action_timer: Option<Instant>,
    close_asked: Option<RemoteWorkspace>,
    reopening: Option<Reopening>,
    forward_news: Vec<ForwardNews>,
    asked_pages: Vec<(String, AskedPage)>,
    pub(crate) arriving: Vec<crate::app::remote_files::RemoteFile>,
}

struct Reopening {
    last: LastHost,
    until: Instant,
}

mod detached;
mod forwards;
mod tabs;
mod view;

pub(crate) use detached::RemoteWorkspace;
pub(crate) use forwards::{ForwardNews, ForwardRow, SignIn};
pub(crate) use tabs::{RemoteChange, RemoteTabKey};
pub(in crate::app::layout_bridge) use view::{PageDrawing, RemotePage, Route};

type Dial = dyn Fn(
        Host,
        &Questions,
        &mut dyn FnMut(paneflow_wire::Endpoint) -> Result<Link, String>,
    ) -> Result<Link, String>
    + Send
    + Sync;

type BodyHeight = std::rc::Rc<std::cell::Cell<f32>>;

type NewQuestions = dyn Fn() -> Questions + Send + Sync;

pub(crate) struct RemoteHost {
    dial: Option<Arc<Dial>>,
    new_questions: Option<Arc<NewQuestions>>,
    questions: Option<Questions>,
    declined: Arc<AtomicBool>,
    was_live: bool,
    installing: bool,
    opening: Option<u64>,
    body_height: BodyHeight,
    session_heights: std::cell::RefCell<BTreeMap<u64, BodyHeight>>,
    missing_at: Arc<Mutex<Option<String>>>,
    delay: Duration,
    pub(crate) host: Host,
    sync: LayoutSync,
    page: view::Page,
    programs: detached::Programs,
    layouts: tabs::Layouts,
    connection: Arc<Mutex<()>>,
    generation: u64,
    server: Option<HostInstanceToken>,
    machine: Option<String>,
    control: Option<Link>,
    shortcuts: ShortcutTable,
    forwards: forwards::Forwards,
    pub(crate) error: Option<String>,
    unsaid: Vec<(String, view::Dropped)>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

enum Received {
    Quiet,
    Changed,
    Refused(u64, String),
    CloseAsked(u64),
    PageAsked(AskedPage),
    NotOpened(String),
}

fn spread_out(delay: Duration) -> Duration {
    use std::hash::{BuildHasher, Hasher};
    let random = std::hash::RandomState::new().build_hasher().finish();
    delay.mul_f64(0.8 + 0.2 * (random as f64 / u64::MAX as f64))
}

impl Received {
    fn or_quiet(changed: bool) -> Self {
        if changed { Self::Changed } else { Self::Quiet }
    }
}

impl RemoteHost {
    fn new(host: Host) -> Self {
        Self {
            host,
            sync: LayoutSync::default(),
            page: Default::default(),
            programs: Default::default(),
            layouts: Default::default(),
            connection: Arc::default(),
            generation: 0,
            server: None,
            machine: None,
            control: None,
            shortcuts: ShortcutTable::default(),
            forwards: Default::default(),
            dial: None,
            new_questions: None,
            questions: None,
            declined: Arc::default(),
            was_live: false,
            installing: false,
            opening: None,
            body_height: Default::default(),
            session_heights: Default::default(),
            missing_at: Arc::default(),
            delay: Duration::ZERO,
            error: None,
            unsaid: Vec::new(),
        }
    }

    pub(crate) fn machine(&self) -> Option<&str> {
        self.machine.as_deref().or(self.host.host_id.as_deref())
    }

    pub(crate) fn is_dialed(&self) -> bool {
        self.dial.is_some()
    }

    fn take(&mut self, host: Host) {
        if self.host.endpoints != host.endpoints {
            self.reset();
        }
        self.host = host;
    }

    fn session_of(&self, surface: u64) -> Option<String> {
        self.sync
            .views
            .values()
            .flat_map(|view| &view.tabs)
            .flat_map(|tab| &tab.panes)
            .find(|pane| pane.surface.surface_id == surface)
            .and_then(|pane| pane.surface.session.clone())
    }

    pub(crate) fn wanted_file(&self, surface: u64, path: &str) -> Option<Wanted> {
        Some(Wanted {
            link: self.control.clone()?,
            session: self.session_of(surface)?,
            surface,
            host: self.host.id.clone(),
            label: self.host.label.clone(),
            cwd: String::new(),
            path: path.to_owned(),
        })
    }

    pub(crate) fn body_height(&self) -> BodyHeight {
        self.body_height.clone()
    }

    pub(crate) fn session_height(&self, workspace: u64) -> BodyHeight {
        let mut heights = self.session_heights.borrow_mut();
        heights.entry(workspace).or_default().clone()
    }

    pub(crate) fn is_live(&self) -> bool {
        self.sync.phase == Phase::Live
    }

    pub(crate) fn reconnecting(&self) -> bool {
        self.sync.phase == Phase::Away
    }

    fn access_was_removed(&self) -> bool {
        self.error.as_deref() == Some(crate::terminal::host_link::ACCESS_REMOVED)
    }

    fn start(&mut self, wake: AppWake) {
        let Some(dial) = self.dial.clone() else {
            return;
        };
        let host = self.host.clone();
        let questions = self
            .new_questions
            .as_ref()
            .map_or_else(Questions::unattended, |new| new());
        self.questions = Some(questions.clone());
        let declined = self.declined.clone();
        let missing_at = self.missing_at.clone();
        self.generation += 1;
        self.shortcuts = ShortcutTable::default();
        match LayoutLink::remote(
            self.connection.clone(),
            self.generation,
            spread_out(self.delay),
            self.page.workspace_shown(),
            wake,
            move |open| {
                let dialed = dial(host, &questions, open);
                let refused = dialed.is_err() && questions.stopped() == Some(Stop::Refused);
                declined.store(refused, Ordering::Release);
                *lock(&missing_at) = dialed
                    .is_err()
                    .then(|| questions.paneflow_is_missing_at())
                    .flatten();
                dialed
            },
        ) {
            Ok(link) => self.sync.link = Some(link),
            Err(error) => {
                self.reset();
                self.error = Some(error);
            }
        }
    }

    pub(crate) fn is_trying(&self) -> bool {
        matches!(self.sync.phase, Phase::Connecting | Phase::Away)
    }

    pub(crate) fn is_left_disconnected(&self) -> bool {
        !self.is_dialed() && self.error.is_none()
    }

    pub(crate) fn failure(&self) -> Option<String> {
        let reason = self.error.as_ref().filter(|_| !self.is_live())?;
        let reason = reason.trim_end_matches('.');
        Some(format!(
            "Could not connect to {} (reason: {reason})",
            self.host.label
        ))
    }

    pub(crate) fn install_address(&self) -> Option<String> {
        self.error
            .as_ref()
            .filter(|_| !self.installing)
            .and(lock(&self.missing_at).clone())
    }

    pub(crate) fn rows(&self) -> &[WorkspaceRow] {
        &self.sync.rows
    }

    pub(crate) fn ports_line(&self, workspace: u64) -> Option<String> {
        let ports = self.sync.ports_in(workspace);
        let titles: Vec<String> = ports.iter().map(|entry| entry.title(None)).collect();
        (!titles.is_empty()).then(|| titles.join(", "))
    }

    fn stop_asking(&mut self) {
        if let Some(questions) = self.questions.take() {
            questions.cancel();
        }
        self.declined = Arc::default();
        self.missing_at = Arc::default();
    }

    fn reset(&mut self) {
        self.end_the_forwards();
        self.stop_asking();
        self.drop_the_actions_due(view::Dropped::ConnectionLost);
        self.dial = None;
        self.new_questions = None;
        self.was_live = false;
        self.installing = false;
        self.opening = None;
        self.server = None;
        self.control = None;
        self.delay = Duration::ZERO;
        self.error = None;
        self.sync = LayoutSync::default();
        self.shortcuts = ShortcutTable::default();
        self.page = Default::default();
        self.programs = Default::default();
        self.layouts = Default::default();
    }

    fn drop_the_actions_due(&mut self, why: view::Dropped) {
        self.page.drop_the_actions_due(why);
        self.unsaid.append(&mut self.page.unsaid);
    }

    fn lost(&mut self, message: String) {
        self.drop_the_actions_due(view::Dropped::ConnectionLost);
        self.questions = None;
        self.opening = None;
        self.forwards.route.lead_to(None);
        if self.declined.load(Ordering::Acquire) {
            self.stop_dialing(REFUSED);
            return;
        }
        let was_cut = self.sync.phase == Phase::Live;
        let explains = !self.was_live || lock(&self.missing_at).is_some();
        self.sync = LayoutSync {
            phase: Phase::Away,
            rows: std::mem::take(&mut self.sync.rows),
            views: std::mem::take(&mut self.sync.views),
            ..LayoutSync::default()
        };
        self.shortcuts = ShortcutTable::default();
        self.error = explains.then_some(message);
        self.delay = if was_cut {
            Duration::ZERO
        } else {
            (self.delay * 2).clamp(FIRST_RETRY, SLOWEST_RETRY)
        };
    }

    fn stop_dialing(&mut self, reason: &str) {
        self.end_the_forwards();
        self.drop_the_actions_due(view::Dropped::ConnectionLost);
        self.stop_asking();
        self.dial = None;
        self.new_questions = None;
        self.opening = None;
        self.delay = Duration::ZERO;
        self.sync = LayoutSync {
            rows: std::mem::take(&mut self.sync.rows),
            views: std::mem::take(&mut self.sync.views),
            ..LayoutSync::default()
        };
        self.shortcuts = ShortcutTable::default();
        self.error = Some(reason.into());
    }

    fn follow_the_new_link(&mut self, server: Option<HostInstanceToken>) {
        let same_server = server.is_some() && server == self.server;
        self.page.come_back(same_server);
        if let Some(link) = self.sync.link.as_ref().and_then(LayoutLink::control) {
            if same_server && let Some(cut) = &self.control {
                cut.hand_over_to(&link);
            }
            self.control = Some(link);
        }
        self.lead_the_forwards();
        self.server = server;
    }

    fn receive(&mut self, incoming: Incoming) -> Received {
        if let Incoming::Connected(connected) = &incoming {
            self.follow_the_new_link(connected.server.clone());
            self.machine.clone_from(&connected.machine);
        }
        let sync = &mut self.sync;
        match incoming {
            Incoming::Connected(connected) => {
                self.delay = Duration::ZERO;
                self.was_live = true;
                self.installing = false;
                self.error = None;
                self.programs.connected();
                self.layouts = Default::default();
                sync.phase = Phase::Live;
                sync.views = connected
                    .views
                    .into_iter()
                    .map(|view| (view.workspace_id, view))
                    .collect();
                sync.absorb_list(connected.rows);
                sync.list_wanted = true;
                sync.ask_for_the_ports();
            }
            Incoming::Keymap { generation, keymap } if generation == self.generation => {
                self.shortcuts = keymap.map(ShortcutTable::new).unwrap_or_default();
            }
            Incoming::RemoteError(error) => self.lost(error),
            Incoming::AccessRemoved => {
                self.stop_dialing(crate::terminal::host_link::ACCESS_REMOVED)
            }
            Incoming::Disconnected => self.lost("Connection lost.".into()),
            Incoming::ListChanged => sync.list_wanted = true,
            Incoming::ViewChanged {
                workspace,
                revision,
            } => sync.note_changed(workspace, revision),
            Incoming::Listed(rows) => {
                sync.list_reading = false;
                sync.absorb_list(rows);
                crate::window_state::keep_folded_sessions(&self.host.id, |folded| {
                    sync.rows.iter().any(|row| row.workspace_id == folded)
                });
            }
            Incoming::Viewed(view) => {
                let workspace = view.workspace_id;
                if sync.absorb_view(*view) {
                    self.read_the_layout_again(workspace);
                    self.note_viewed(workspace);
                }
            }
            Incoming::Programs(rows) => self.programs.read(rows),
            Incoming::ViewGone { workspace } => {
                sync.forget_view(workspace);
                sync.list_wanted = true;
            }
            Incoming::Applied { token, .. } => {
                if let Some(request) = sync.settle(token)
                    && let Some(id) = request.workspace
                {
                    sync.expect_the_view_of_a_focus(&request);
                    sync.wanted.insert(id);
                }
            }
            Incoming::Refused {
                token,
                not_found,
                reason,
                limit,
                message,
            } => {
                if let Some(request) = sync.settle(token) {
                    if request.changes_floating()
                        && let Some(id) = request.workspace
                    {
                        sync.wanted.insert(id);
                        return Received::Refused(
                            id,
                            refusal_message(request.kind, &reason, limit).unwrap_or(message),
                        );
                    }
                    if not_found && let Some(id) = request.workspace {
                        sync.wanted.insert(id);
                    } else {
                        return Received::NotOpened(message);
                    }
                }
            }
            Incoming::SessionOpened(workspace) => {
                self.opening = Some(workspace);
                sync.list_wanted = true;
            }
            Incoming::SessionNotOpened(message) => return Received::NotOpened(message),
            Incoming::PageAsked(page) => return Received::PageAsked(page),
            Incoming::Ports { session, ports } => {
                sync.absorb_the_ports_read(&session, &ports);
            }
            Incoming::Surface(event) => {
                self.forwards.note_event(&event);
                if sync.absorb_port_event(&event).is_none() {
                    self.note_lifecycle(&event);
                    self.page.note_launch(&event);
                }
            }
            Incoming::Agent(event) => return Received::or_quiet(self.note_agent(&event)),
            Incoming::RemoteAction { action, .. } if sync.phase != Phase::Live => {
                self.unsaid.push((action, view::Dropped::ConnectionLost));
            }
            Incoming::RemoteAction { target, action } => {
                if let Some(workspace) = self.page.action(target, &action, sync) {
                    return Received::CloseAsked(workspace);
                }
            }
            _ => {}
        }
        self.read_the_layouts();
        Received::Changed
    }
}

fn ask_in_the_window() -> crate::app::prompts::ssh::InTheWindow {
    crate::app::prompts::ssh::InTheWindow::new()
}

impl RemoteHosts {
    pub(super) fn take_refusals(&mut self) -> Vec<String> {
        for item in &mut self.hosts {
            self.unsaid.append(&mut item.unsaid);
            self.unsaid.append(&mut item.page.unsaid);
        }
        self.refusals
            .extend(view::dropped_message(&std::mem::take(&mut self.unsaid)));
        std::mem::take(&mut self.refusals)
    }

    pub(crate) fn take_asked_pages(&mut self) -> Vec<(String, AskedPage)> {
        std::mem::take(&mut self.asked_pages)
    }

    pub(super) fn action_timer_ended(&mut self) {
        self.action_timer = None;
    }

    pub(super) fn action_to_watch(&mut self) -> Option<Instant> {
        let until = self.next_action_deadline();
        if self.action_timer == until {
            return None;
        }
        self.action_timer = until;
        until
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &RemoteHost> {
        self.hosts.iter()
    }

    pub(crate) fn around_this_computer(&self) -> (&[RemoteHost], &[RemoteHost]) {
        self.hosts.split_at(self.local_at.min(self.hosts.len()))
    }

    pub(super) fn replace(&mut self, list: HostList) {
        let mut previous: std::collections::HashMap<_, _> = self
            .hosts
            .drain(..)
            .map(|item| (item.host.id.clone(), item))
            .collect();
        self.hosts = list
            .hosts
            .into_iter()
            .map(|host| {
                if let Some(mut item) = previous.remove(&host.id) {
                    item.take(host);
                    return item;
                }
                RemoteHost::new(host)
            })
            .collect();
        for mut item in previous.into_values() {
            crate::window_state::record_disconnected_host(&item.host.id, false);
            crate::window_state::record_collapsed_host(&item.host.id, false);
            crate::window_state::keep_folded_sessions(&item.host.id, |_| false);
            item.end_the_forwards();
            item.drop_the_actions_due(view::Dropped::ConnectionLost);
            self.unsaid.append(&mut item.unsaid);
        }
        self.arrange();
    }

    fn arrange(&mut self) {
        let order = crate::window_state::host_order();
        let place = |id: &str| order.iter().position(|placed| placed == id);
        self.hosts
            .sort_by_key(|item| place(&item.host.id).unwrap_or(usize::MAX));
        self.local_at = place(THIS_COMPUTER).map_or(0, |local| {
            self.hosts
                .iter()
                .filter(|item| place(&item.host.id).is_some_and(|at| at < local))
                .count()
        });
    }

    pub(crate) fn host(&self, id: &str) -> Option<&RemoteHost> {
        self.hosts.iter().find(|item| item.host.id == id)
    }

    pub(crate) fn adopt(&mut self, host: Host) {
        match self.hosts.iter_mut().find(|item| item.host.id == host.id) {
            Some(item) => item.take(host),
            None => self.hosts.push(RemoteHost::new(host)),
        }
        self.arrange();
    }

    pub(crate) fn at_the_ends(&self, id: &str) -> (bool, bool) {
        let order = self.order();
        let is = |placed: Option<&String>| placed.is_some_and(|placed| placed == id);
        (is(order.first()), is(order.last()))
    }

    fn order(&self) -> Vec<String> {
        let (before, after) = self.around_this_computer();
        let id = |item: &RemoteHost| item.host.id.clone();
        before
            .iter()
            .map(id)
            .chain(std::iter::once(THIS_COMPUTER.to_owned()))
            .chain(after.iter().map(id))
            .collect()
    }

    pub(crate) fn move_host(&mut self, id: &str, up: bool) -> bool {
        let mut order = self.order();
        let from = order.iter().position(|placed| placed == id);
        let to = from.and_then(|at| if up { at.checked_sub(1) } else { Some(at + 1) });
        let (Some(from), Some(to)) = (from, to.filter(|at| *at < order.len())) else {
            return false;
        };
        order.swap(from, to);
        crate::window_state::record_host_order(order);
        self.arrange();
        true
    }

    pub(crate) fn take_the_place_of(&mut self, id: &str, replaced: &str) {
        let mut order = crate::window_state::host_order();
        if !order.iter().any(|placed| placed == replaced) {
            order = self.order();
        }
        if let Some(place) = order.iter_mut().find(|placed| *placed == replaced) {
            *place = id.to_owned();
        }
        crate::window_state::record_host_order(order);
        let disconnected = crate::window_state::disconnected_hosts();
        let keeps_away = disconnected.iter().any(|kept| kept == replaced);
        crate::window_state::record_disconnected_host(id, keeps_away);
        crate::window_state::record_disconnected_host(replaced, false);
    }

    pub(crate) fn connect_the_saved(&mut self, wake: &AppWake) {
        let disconnected = crate::window_state::disconnected_hosts();
        let waiting: Vec<String> = self
            .hosts
            .iter()
            .filter(|item| item.dial.is_none() && item.error.is_none())
            .map(|item| item.host.id.clone())
            .filter(|id| !disconnected.contains(id))
            .collect();
        for id in waiting {
            self.connect(&id, wake.clone());
        }
        if let Some(last) = crate::window_state::take_the_host_to_reopen() {
            self.reopening = Some(Reopening {
                last,
                until: Instant::now() + REOPENS_WITHIN,
            });
        }
    }

    fn reopen_the_last_host(&mut self) {
        let Some(Reopening { last, until }) = &self.reopening else {
            return;
        };
        let disconnected = crate::window_state::disconnected_hosts();
        if self.current.is_some() || Instant::now() > *until || disconnected.contains(&last.host) {
            self.reopening = None;
            return;
        }
        let shown = self.host(&last.host).and_then(|item| {
            let rows = item.rows().iter().map(|row| row.workspace_id);
            let kept = rows.clone().find(|workspace| *workspace == last.workspace);
            kept.or_else(|| rows.clone().next())
                .filter(|_| item.is_live())
                .map(|workspace| (item.host.id.clone(), workspace))
        });
        if let Some((host, workspace)) = shown {
            self.reopening = None;
            self.select(&host, workspace);
        }
    }

    fn remember(&self, last: Option<LastHost>) {
        use crate::window_state::{record_collapsed_host, record_last_host, save};
        let machine = last.as_ref().map_or(THIS_COMPUTER, |last| &last.host);
        let unfolded = record_collapsed_host(machine, false);
        if record_last_host(last) || unfolded {
            smol::unblock(save).detach();
        }
    }

    pub(crate) fn connect(&mut self, id: &str, wake: AppWake) {
        crate::window_state::record_disconnected_host(id, false);
        if self.host(id).is_some_and(|item| !item.is_dialed()) {
            self.toggle(id, wake);
        }
    }

    pub(crate) fn retry(&mut self, id: &str, wake: AppWake) {
        let Some(item) = self.hosts.iter_mut().find(|item| item.host.id == id) else {
            return;
        };
        if !item.is_dialed() {
            self.toggle(id, wake);
        } else if item.reconnecting() {
            item.stop_asking();
            item.delay = Duration::ZERO;
            item.start(wake);
        }
    }

    pub(crate) fn new_session(&mut self, id: &str) {
        let Some(item) = self.hosts.iter_mut().find(|item| item.host.id == id) else {
            return;
        };
        let name = (1..)
            .map(|n| format!("Session {n}"))
            .find(|name| !item.rows().iter().any(|row| row.title == *name))
            .unwrap_or_default();
        if !item.is_live() || !item.sync.push(super::Request::NewSession { name }) {
            let message = format!("{} is not connected.", item.host.label);
            self.refusals.push(message);
        }
    }

    fn show_the_opened_sessions(&mut self) {
        let opened = self.hosts.iter().find_map(|item| {
            let workspace = item.opening?;
            let listed = |row: &WorkspaceRow| row.workspace_id == workspace;
            (item.is_live() && item.rows().iter().any(listed))
                .then(|| (item.host.id.clone(), workspace))
        });
        if let Some((id, workspace)) = opened {
            if let Some(item) = self.hosts.iter_mut().find(|item| item.host.id == id) {
                item.opening = None;
            }
            self.select(&id, workspace);
        }
    }

    pub(crate) fn install_started(&mut self, address: &str) {
        for host in &mut self.hosts {
            host.installing |= lock(&host.missing_at).as_deref() == Some(address);
        }
    }

    pub(crate) fn toggle(&mut self, id: &str, wake: AppWake) {
        self.toggle_asking(id, wake, ask_in_the_window, |host, questions, open| {
            let home = paneflow_home::paneflow_home().ok_or("Missing Paneflow home")?;
            paneflow_host::remote::connect(&host, &home, questions, open).map(|(link, _, _)| link)
        });
    }

    #[cfg(test)]
    fn toggle_with(
        &mut self,
        id: &str,
        wake: AppWake,
        connect: impl Fn(
            Host,
            &mut dyn FnMut(paneflow_wire::Endpoint) -> Result<paneflow_wire::link::Link, String>,
        ) -> Result<paneflow_wire::link::Link, String>
        + Send
        + Sync
        + 'static,
    ) {
        self.toggle_asking(id, wake, ask_in_the_window, move |host, _, open| {
            connect(host, open)
        });
    }

    fn toggle_asking<A: Asker + 'static>(
        &mut self,
        id: &str,
        wake: AppWake,
        asker: impl Fn() -> A + Send + Sync + 'static,
        connect: impl Fn(
            Host,
            &Questions,
            &mut dyn FnMut(paneflow_wire::Endpoint) -> Result<paneflow_wire::link::Link, String>,
        ) -> Result<paneflow_wire::link::Link, String>
        + Send
        + Sync
        + 'static,
    ) {
        let Some(item) = self.hosts.iter_mut().find(|item| item.host.id == id) else {
            return;
        };
        let disconnects = item.dial.is_some();
        crate::window_state::record_disconnected_host(id, disconnects);
        if disconnects {
            item.reset();
            return;
        }
        item.error = None;
        item.new_questions = Some(Arc::new(move || Questions::to(asker())));
        item.dial = Some(Arc::new(connect));
        item.sync.phase = Phase::Connecting;
        item.start(wake);
    }

    pub(crate) fn relabel_shortcuts(&mut self, cx: &gpui::App) {
        for item in &mut self.hosts {
            item.shortcuts.relabel(cx);
        }
    }

    pub(super) fn label_new_shortcuts(&mut self, cx: &gpui::App) {
        for item in &mut self.hosts {
            if !item.shortcuts.labels_follow_the_keyboard() {
                item.shortcuts.relabel(cx);
            }
        }
    }

    pub(super) fn process(&mut self, wake: &AppWake) -> bool {
        let mut changed = false;
        for item in &mut self.hosts {
            for i in 0..DRAIN_MAX_PER_TICK {
                let Some(incoming) = item.sync.link.as_ref().and_then(LayoutLink::try_recv) else {
                    break;
                };
                if matches!(incoming, Incoming::Connected(_))
                    && let Some(route) = &mut self.current
                {
                    route.refresh(&item.host.id);
                }
                match item.receive(incoming) {
                    Received::Quiet => {}
                    Received::Changed => changed = true,
                    Received::Refused(workspace, message) => {
                        changed = true;
                        let shown = self
                            .current
                            .as_ref()
                            .is_some_and(|route| route.matches(&item.host.id, workspace));
                        if shown {
                            self.refusals.push(message);
                        }
                    }
                    Received::NotOpened(message) => {
                        changed = true;
                        self.refusals.push(message);
                    }
                    Received::PageAsked(page) => {
                        changed = true;
                        self.asked_pages.push((item.host.id.clone(), page));
                    }
                    Received::CloseAsked(workspace) => {
                        changed = true;
                        self.close_asked = Some(RemoteWorkspace {
                            host: item.host.id.clone(),
                            workspace,
                        });
                    }
                }
                if item.sync.link.is_none() && item.reconnecting() {
                    item.start(wake.clone());
                }
                if i + 1 == DRAIN_MAX_PER_TICK {
                    wake.notify();
                }
            }
            if item.sync.phase == Phase::Live
                && let Some(workspace) = item.page.run_the_actions_due(&mut item.sync)
            {
                changed = true;
                self.close_asked = Some(RemoteWorkspace {
                    host: item.host.id.clone(),
                    workspace,
                });
            }
            item.ask_for_the_programs();
            item.sync.converge();
        }
        self.show_the_opened_sessions();
        self.reopen_the_last_host();
        self.read_the_forwards() | changed
    }
}

#[cfg(test)]
pub(crate) struct DialedHost {
    hosts: RemoteHosts,
    wake: AppWake,
}

#[cfg(test)]
impl DialedHost {
    pub(crate) fn connect(
        host: Host,
        dial: impl Fn(
            Host,
            &mut dyn FnMut(paneflow_wire::Endpoint) -> Result<Link, String>,
        ) -> Result<Link, String>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        let id = host.id.clone();
        let mut hosts = RemoteHosts::default();
        hosts.replace(HostList {
            hosts: vec![host],
            ..HostList::default()
        });
        let (wake, _) = AppWake::channel();
        hosts.toggle_with(&id, wake.clone(), dial);
        Self { hosts, wake }
    }

    pub(crate) fn live_link(&mut self) -> Option<Link> {
        self.hosts.process(&self.wake);
        let host = &self.hosts.hosts[0];
        host.control
            .clone()
            .filter(|_| host.sync.phase == Phase::Live)
    }
}

#[cfg(test)]
impl RemoteHosts {
    pub(crate) fn connect_for_test(
        &mut self,
        servers: Vec<(&str, std::path::PathBuf, Arc<std::sync::atomic::AtomicBool>)>,
        wake: &AppWake,
    ) {
        self.replace(HostList {
            hosts: servers
                .iter()
                .map(|(label, ..)| Host {
                    id: (*label).into(),
                    label: (*label).into(),
                    endpoints: vec![format!("ssh://{label}")],
                    ..Default::default()
                })
                .collect(),
            hash: String::new(),
            ..Default::default()
        });
        for (label, endpoint, online) in servers {
            self.toggle_with(label, wake.clone(), move |_, open| {
                if online.load(std::sync::atomic::Ordering::Acquire) {
                    open((&endpoint).into())
                } else {
                    Err("unavailable".into())
                }
            });
        }
    }

    pub(crate) fn without_paneflow_for_test(&mut self, address: &str) {
        self.replace(HostList {
            hosts: vec![Host {
                id: "lab".into(),
                label: "Lab".into(),
                endpoints: vec![address.into()],
                ..Default::default()
            }],
            ..Default::default()
        });
        self.hosts[0].error = Some("missing".into());
        *lock(&self.hosts[0].missing_at) = Some(address.into());
    }

    pub(crate) fn label_for_test(&self, id: &str, action: &str) -> Option<String> {
        self.hosts
            .iter()
            .find(|item| item.host.id == id)?
            .shortcuts
            .label(action)
            .map(str::to_owned)
    }

    pub(crate) fn sleep_before_the_next_try(&mut self, id: &str, wake: AppWake) {
        let item = self
            .hosts
            .iter_mut()
            .find(|item| item.host.id == id)
            .unwrap();
        item.delay = Duration::from_secs(3600);
        item.start(wake);
    }

    pub(crate) fn drop_link_for_test(&self, id: &str) {
        if let Some(link) = self
            .hosts
            .iter()
            .find(|item| item.host.id == id)
            .and_then(|item| item.sync.link.as_ref())
            .and_then(LayoutLink::control)
        {
            link.drop_connection_for_test();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_server::{TestServer, call};
    use serde_json::json;
    use std::time::{Duration, Instant};

    const PATIENCE: Duration = Duration::from_secs(30);

    pub(super) fn wait_for(
        hosts: &mut RemoteHosts,
        wake: &AppWake,
        ready: impl Fn(&[RemoteHost]) -> bool,
    ) {
        let until = Instant::now() + PATIENCE;
        loop {
            hosts.process(wake);
            if ready(&hosts.hosts) {
                return;
            }
            assert!(
                Instant::now() < until,
                "remote states: {:?}",
                hosts
                    .iter()
                    .map(|item| (item.is_trying(), &item.error, item.rows()))
                    .collect::<Vec<_>>()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn reconnect_keeps_the_view_and_discards_old_input_and_clicks() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let homes = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let servers = homes.each_ref().map(|dir| {
            let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
            let config = json!({"default_shell":shell, "shell_integration":false});
            std::fs::write(dir.path().join("paneflow.json"), config.to_string()).unwrap();
            TestServer::start(dir.path())
        });
        let mut hosts = RemoteHosts::default();
        hosts.replace(HostList {
            hosts: vec![Host {
                id: "lab".into(),
                label: "Lab".into(),
                endpoints: vec!["ssh://lab".into()],
                ..Default::default()
            }],
            hash: String::new(),
            ..Default::default()
        });
        let (wake, _rx) = AppWake::channel();
        let create = |i: usize, title| {
            call(
                &servers[i].endpoint,
                "workspace.create",
                json!({"name":title,"cwd":homes[i].path()}),
                PATIENCE,
            );
        };
        create(0, "Original");
        let endpoint = servers[0].endpoint.clone();
        let offline = Arc::new(AtomicBool::new(false));
        let blocked = offline.clone();
        let failed = Arc::new(AtomicBool::new(false));
        let retried = failed.clone();
        hosts.toggle_with("lab", wake.clone(), move |_, open| {
            if blocked.load(Ordering::Acquire) {
                retried.store(true, Ordering::Release);
                return Err("unavailable".into());
            }
            open((&endpoint).into())
        });
        wait_for(&mut hosts, &wake, |items| items[0].sync.is_settled());
        let id = hosts.hosts[0].rows()[0].workspace_id;
        hosts.select("lab", id);
        wait_for(&mut hosts, &wake, |items| items[0].sync.is_settled());
        wait_for(&mut hosts, &wake, |items| {
            items[0].sync.views[&id].tabs[0].panes[0]
                .surface
                .session
                .is_some()
        });
        let old = hosts.current.clone().unwrap();
        let sync = &hosts.hosts[0].sync;
        let pane = &sync.views[&id].tabs[0].panes[0];
        let surface = pane.surface.surface_id;
        let target = paneflow_layout::SlotId(pane.slot_id);
        let split = || view::split(target, paneflow_layout::Direction::Vertical);
        let link = sync.link.as_ref().unwrap().control().unwrap();
        offline.store(true, Ordering::Release);
        link.drop_connection_for_test();
        wait_for(&mut hosts, &wake, |items| {
            items[0].reconnecting() && failed.load(Ordering::Acquire)
        });
        assert_eq!(hosts.title().unwrap(), "Lab / Original - Paneflow");
        assert_eq!(hosts.hosts[0].sync.views[&id].title, "Original");
        old.apply(&mut hosts, &split());
        assert!(hosts.hosts[0].sync.is_drained());
        create(1, "Local");
        wait_for(&mut hosts, &wake, |_| {
            let local = call(
                &servers[1].endpoint,
                "workspace.view",
                json!({"workspace_id":id}),
                PATIENCE,
            );
            assert_eq!(local["title"], "Local");
            local["tabs"][0]["panes"][0]["surface"]["session"].is_string()
        });
        create(0, "Added");
        let stale = std::thread::spawn(move || {
            for (method, payload) in [
                (
                    "client.key",
                    json!({"key":{"key":"key_x","mods":"","text":"x","action":"press"}}),
                ),
                (
                    "surface.event",
                    json!({"event":{"type":"paste","payload":{"text":"stale"}}}),
                ),
            ] {
                let mut params = payload;
                params["workspace_id"] = json!(id);
                params["surface_id"] = json!(surface);
                assert!(
                    link.call(method, params, PATIENCE)
                        .unwrap_err()
                        .is_transport()
                );
            }
        });
        offline.store(false, Ordering::Release);
        wait_for(&mut hosts, &wake, |items| items[0].sync.is_settled());
        stale.join().unwrap();
        let label = |hosts: &RemoteHosts| {
            hosts.hosts[0]
                .shortcuts
                .label("close_pane")
                .map(str::to_owned)
        };
        let current = label(&hosts);
        assert!(current.is_some(), "the reconnected link supplies its table");
        let generation = hosts.hosts[0].generation;
        for keymap in [
            Some(paneflow_api::methods::config::ClientKeymap::default()),
            None,
        ] {
            hosts.hosts[0].receive(Incoming::Keymap {
                generation: generation - 1,
                keymap,
            });
            assert_eq!(
                label(&hosts),
                current,
                "a reply of the dropped link replaced the table"
            );
        }
        assert_eq!(hosts.hosts[0].sync.views.len(), 2);
        assert!(hosts.hosts[0].rows().iter().any(|row| row.title == "Added"));
        old.apply(&mut hosts, &split());
        assert!(hosts.hosts[0].sync.is_drained());
        hosts.current.clone().unwrap().apply(&mut hosts, &split());
        wait_for(&mut hosts, &wake, |items| {
            let sync = &items[0].sync;
            sync.is_settled()
                && sync.views[&id].tabs[0].panes.len() == 2
                && sync.views.values().all(|view| {
                    view.tabs[0]
                        .panes
                        .iter()
                        .all(|pane| pane.surface.session.is_some())
                })
        });
        let link = hosts.hosts[0]
            .sync
            .link
            .as_ref()
            .unwrap()
            .control()
            .unwrap();
        link.drop_connection_for_test();
        wait_for(&mut hosts, &wake, |items| items[0].reconnecting());
        hosts.toggle("lab", wake.clone());
        assert!(hosts.hosts[0].sync.link.is_none());
        assert!(hosts.hosts[0].is_left_disconnected());
        assert!(hosts.hosts[0].rows().is_empty());
    }

    #[test]
    fn a_host_that_needs_an_answer_asks_and_a_refusal_stops_the_dialing() {
        use paneflow_host::ssh::{Answer, Question};
        use std::sync::atomic::AtomicUsize;

        #[derive(Clone, Default)]
        struct Asked {
            times: Arc<AtomicUsize>,
            refuse: Arc<AtomicBool>,
        }
        impl Asker for Asked {
            fn ask(&self, _: &Question, canceled: &dyn Fn() -> bool) -> Answer {
                self.times.fetch_add(1, Ordering::AcqRel);
                while !canceled() && !self.refuse.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Answer::Refused
            }
        }

        let home = tempfile::tempdir().unwrap();
        let server = TestServer::start(home.path());
        let mut hosts = RemoteHosts::default();
        hosts.replace(HostList {
            hosts: vec![Host {
                id: "lab".into(),
                label: "Lab".into(),
                endpoints: vec!["ssh://lab".into()],
                ..Default::default()
            }],
            hash: String::new(),
            ..Default::default()
        });
        let (wake, _rx) = AppWake::channel();
        let dials = Arc::new(AtomicUsize::new(0));
        let online = Arc::new(AtomicBool::new(true));
        let asked = Asked::default();
        let click = |hosts: &mut RemoteHosts| {
            let (dials, online, endpoint) =
                (dials.clone(), online.clone(), server.endpoint.clone());
            let asker = asked.clone();
            hosts.toggle_asking(
                "lab",
                wake.clone(),
                move || asker.clone(),
                move |_, questions, open| {
                    dials.fetch_add(1, Ordering::AcqRel);
                    if online.load(Ordering::Acquire) {
                        questions.settle();
                        return open((&endpoint).into());
                    }
                    let question = Question {
                        kind: paneflow_host::ssh::QuestionKind::Secret,
                        destination: "lab".into(),
                        text: "Password:".into(),
                        after_a_cut: false,
                    };
                    match questions.put(&question, &|| false) {
                        Answer::Unavailable(reason) => Err(reason),
                        _ => Err("refused".into()),
                    }
                },
            );
        };
        click(&mut hosts);
        wait_for(&mut hosts, &wake, |items| items[0].sync.is_settled());
        online.store(false, Ordering::Release);
        hosts.drop_link_for_test("lab");
        wait_for(&mut hosts, &wake, |_| {
            asked.times.load(Ordering::Acquire) == 1
        });
        asked.refuse.store(true, Ordering::Release);
        wait_for(&mut hosts, &wake, |items| {
            items[0].error.as_deref() == Some(REFUSED)
        });
        assert_eq!(
            hosts.hosts[0].failure(),
            Some(format!(
                "Could not connect to Lab (reason: {})",
                REFUSED.trim_end_matches('.')
            ))
        );
        hosts.connect_the_saved(&wake);
        assert!(!hosts.hosts[0].is_dialed(), "a refusal waits for a click");
        assert_eq!(dials.load(Ordering::Acquire), 2);

        asked.refuse.store(false, Ordering::Release);
        click(&mut hosts);
        wait_for(&mut hosts, &wake, |_| dials.load(Ordering::Acquire) == 3);
        assert!(hosts.hosts[0].is_trying());
        click(&mut hosts);
        assert!(hosts.hosts[0].is_left_disconnected());
        online.store(true, Ordering::Release);
        click(&mut hosts);
        wait_for(&mut hosts, &wake, |items| items[0].sync.is_settled());
        assert!(hosts.hosts[0].is_live() || hosts.hosts[0].reconnecting());
    }

    #[test]
    fn a_host_without_paneflow_offers_the_install_until_it_answers() {
        let home = tempfile::tempdir().unwrap();
        let server = TestServer::start(home.path());
        let mut hosts = RemoteHosts::default();
        hosts.replace(HostList {
            hosts: vec![Host {
                id: "lab".into(),
                label: "Lab".into(),
                endpoints: vec!["ssh://lab".into()],
                ..Default::default()
            }],
            ..Default::default()
        });
        let (wake, _rx) = AppWake::channel();
        let installed = Arc::new(AtomicBool::new(false));
        let click = |hosts: &mut RemoteHosts| {
            let (installed, endpoint) = (installed.clone(), server.endpoint.clone());
            hosts.toggle_asking(
                "lab",
                wake.clone(),
                ask_in_the_window,
                move |host, questions, open| {
                    if installed.load(Ordering::Acquire) {
                        return open((&endpoint).into());
                    }
                    questions.note_missing(&host.endpoints[0]);
                    Err("missing".into())
                },
            );
        };
        assert_eq!(hosts.hosts[0].install_address(), None);
        click(&mut hosts);
        wait_for(&mut hosts, &wake, |items| items[0].error.is_some());
        let offered = Some("ssh://lab".to_owned());
        assert_eq!(hosts.hosts[0].install_address(), offered);
        hosts.install_started("ssh://lab");
        assert_eq!(hosts.hosts[0].install_address(), None);
        installed.store(true, Ordering::Release);
        wait_for(&mut hosts, &wake, |items| items[0].sync.is_settled());
        installed.store(false, Ordering::Release);
        hosts.drop_link_for_test("lab");
        wait_for(&mut hosts, &wake, |items| items[0].error.is_some());
        assert_eq!(hosts.hosts[0].install_address(), offered);
        assert!(hosts.hosts[0].is_dialed());
    }

    #[test]
    fn sidebar_hosts_cancel_during_bootstrap_closes_before_reconnect() {
        use paneflow_wire::{
            Duplex, Endpoint, Peer,
            transport::{RecvHalf, RemoteStream, SendHalf},
        };
        use std::io;
        use std::sync::{Mutex, mpsc};

        struct Paused {
            peer: Peer,
            reader: Mutex<RecvHalf>,
            writer: Mutex<SendHalf>,
            events: mpsc::Sender<&'static str>,
            release: smol::channel::Receiver<()>,
        }

        impl RemoteStream for Paused {
            fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
                let n = self
                    .reader
                    .lock()
                    .unwrap()
                    .recv(buffer, Instant::now() + timeout)?;
                if buffer[..n].windows(10).any(|s| s == b"workspaces") {
                    let _ = self.events.send("reading");
                    let _ = self.release.recv_blocking();
                }
                Ok(n)
            }

            fn send_all(&self, payload: &[u8], timeout: Duration) -> io::Result<()> {
                self.writer.lock().unwrap().send_all(payload, timeout)
            }

            fn break_off(&self) {
                self.peer.break_off();
                let _ = self.events.send("closed");
            }
        }

        let home = tempfile::tempdir().unwrap();
        let server = TestServer::start(home.path());
        call(
            &server.endpoint,
            "workspace.create",
            json!({"name":"Original","cwd":home.path()}),
            PATIENCE,
        );
        let mut hosts = RemoteHosts::default();
        hosts.replace(HostList {
            hosts: vec![Host {
                id: "lab".into(),
                label: "Lab".into(),
                endpoints: vec!["ssh://lab".into()],
                ..Default::default()
            }],
            hash: String::new(),
            ..Default::default()
        });
        let (wake, _rx) = AppWake::channel();
        let (events, seen) = mpsc::channel();
        let (release, gate) = smol::channel::bounded(1);
        let path = server.endpoint.clone();
        let notices = events.clone();
        let paused = Endpoint::remote("lab", move |timeout| {
            let duplex = Duplex::connect(&path, timeout)?;
            let peer = duplex.peer();
            let (reader, writer) = duplex.split();
            Ok(Paused {
                peer,
                reader: Mutex::new(reader),
                writer: Mutex::new(writer),
                events: notices.clone(),
                release: gate.clone(),
            })
        })
        .unwrap();
        hosts.toggle_with("lab", wake.clone(), move |_, open| open(paused.clone()));
        assert_eq!(seen.recv_timeout(PATIENCE).unwrap(), "reading");
        assert!(hosts.hosts[0].is_trying());
        hosts.toggle("lab", wake.clone());
        assert!(hosts.hosts[0].is_left_disconnected());
        let path = server.endpoint.clone();
        hosts.toggle_with("lab", wake.clone(), move |_, open| {
            events.send("reopening").unwrap();
            open((&path).into())
        });
        let first = seen.recv_timeout(PATIENCE).unwrap();
        drop(release);
        assert_eq!(
            first, "closed",
            "the cancelled host still owns a control link when Connect dials again"
        );
        wait_for(&mut hosts, &wake, |items| {
            items[0].is_live() || items[0].reconnecting()
        });
        assert_eq!(hosts.hosts[0].rows()[0].title, "Original");
    }

    #[test]
    fn sidebar_hosts_keep_equal_workspace_numbers_separate() {
        let homes = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let servers = homes.each_ref().map(|dir| TestServer::start(dir.path()));
        let mut hosts = RemoteHosts::default();
        let (wake, _rx) = AppWake::channel();
        let mut saved = HostList {
            hosts: ["East", "West", "Offline"]
                .map(|label| Host {
                    id: label.into(),
                    label: label.into(),
                    endpoints: vec![format!("ssh://{label}")],
                    ..Default::default()
                })
                .to_vec(),
            hash: String::new(),
            ..Default::default()
        };
        hosts.replace(saved.clone());
        for (index, server) in servers.iter().enumerate() {
            let id = hosts.hosts[index].host.id.clone();
            call(
                &server.endpoint,
                "workspace.create",
                json!({"name":format!("Project {index}"),"cwd":homes[index].path()}),
                PATIENCE,
            );
            let endpoint = server.endpoint.clone();
            hosts.toggle_with(&id, wake.clone(), move |_, open| open((&endpoint).into()));
        }
        hosts.hosts[2].host.endpoints = vec!["invalid".into()];
        hosts.toggle("Offline", wake.clone());
        wait_for(&mut hosts, &wake, |items| {
            items[..2]
                .iter()
                .all(|item| item.rows().len() == 1 && item.sync.views.len() == 1)
                && items[2].error.is_some()
        });
        assert!(
            hosts.hosts[2]
                .error
                .as_ref()
                .unwrap()
                .contains("invalid remote server address")
        );
        let id = hosts.hosts[0].rows()[0].workspace_id;
        for (index, item) in hosts.iter().take(2).enumerate() {
            assert_eq!(item.rows()[0].workspace_id, id);
            assert_eq!(item.sync.views[&id].title, format!("Project {index}"));
            assert!(item.is_live() || item.reconnecting());
        }
        let pane = hosts.hosts[0].sync.views[&id].tabs[0].panes[0].slot_id;
        assert_eq!(
            pane,
            hosts.hosts[1].sync.views[&id].tabs[0].panes[0].slot_id
        );
        let split = || {
            view::split(
                paneflow_layout::SlotId(pane),
                paneflow_layout::Direction::Vertical,
            )
        };
        hosts.select("East", id);
        let east = hosts.current.clone().unwrap();
        hosts.select("West", id);
        let west = hosts.current.clone().unwrap();
        east.apply(&mut hosts, &split());
        west.apply(&mut hosts, &split());
        wait_for(&mut hosts, &wake, |items| {
            items[..2].iter().all(|item| item.sync.is_settled())
                && items[1].sync.views[&id].tabs[0].panes.len() == 2
        });
        assert_eq!(hosts.hosts[0].sync.views[&id].tabs[0].panes.len(), 1);
        let before = hosts.hosts[1].sync.requests_sent();
        west.apply(
            &mut hosts,
            &paneflow_layout::Op::FocusPane {
                pane: paneflow_layout::SlotId(123456),
            },
        );
        wait_for(&mut hosts, &wake, |items| items[1].sync.is_settled());
        assert_eq!(
            hosts.hosts[1].sync.requests_sent() - before,
            2,
            "one refused action, one workspace read"
        );
        saved.hosts[1].label = "Renamed".into();
        saved.hosts.swap(0, 1);
        hosts.replace(saved);
        hosts.toggle("East", wake.clone());
        assert_eq!(hosts.hosts[0].host.label, "Renamed");
        assert_eq!(hosts.hosts[0].rows()[0].title, "Project 1");
        assert!(hosts.hosts[1].rows().is_empty());
        assert!(hosts.hosts[1].sync.link.is_none());
        call(
            &servers[1].endpoint,
            "workspace.create",
            json!({"name":"Second","cwd":homes[1].path()}),
            PATIENCE,
        );
        wait_for(&mut hosts, &wake, |items| {
            items[0].rows().len() == 2 && items[0].sync.views.len() == 2
        });
        hosts.replace(HostList::default());
        assert!(hosts.iter().next().is_none());
    }

    #[test]
    fn a_server_that_removed_this_device_is_not_dialed_again_until_it_is_paired_and_retried() {
        use crate::test_server::{Network, pair_through, pairing_address};
        use std::sync::atomic::{AtomicBool, Ordering};
        const REMOVED: &str = "This server removed your access. Pair with it again in Settings > Devices, then select the warning icon in the sidebar.";
        let (owner, laptop) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let address = pairing_address();
        let config = json!({"server":{"pairing":{"listen":[address.to_string()]}}});
        std::fs::write(owner.path().join("paneflow.json"), config.to_string()).unwrap();
        let server = TestServer::start(owner.path());
        call(
            &server.endpoint,
            "workspace.create",
            json!({"name":"Original","cwd":owner.path()}),
            PATIENCE,
        );
        let network = Network::to(address);
        let (entry, device) = pair_through(&network, &server, laptop.path());
        let entry = Arc::new(Mutex::new(entry));
        let mut hosts = RemoteHosts::default();
        hosts.replace(HostList {
            hosts: vec![Host {
                id: "lab".into(),
                label: "Lab".into(),
                endpoints: vec!["wss://lab".into()],
                ..Default::default()
            }],
            hash: String::new(),
            ..Default::default()
        });
        let (wake, _rx) = AppWake::channel();
        let failed = Arc::new(AtomicBool::new(false));
        let connect = |hosts: &mut RemoteHosts| {
            let (entry, failed) = (entry.clone(), failed.clone());
            hosts.toggle_with("lab", wake.clone(), move |_, open| {
                open(entry.lock().unwrap().endpoint().unwrap())
                    .inspect_err(|_| failed.store(true, Ordering::Release))
            });
        };
        connect(&mut hosts);
        wait_for(&mut hosts, &wake, |items| items[0].sync.is_settled());
        let workspace = hosts.hosts[0].rows()[0].workspace_id;
        hosts.select("lab", workspace);

        network.cut();
        wait_for(&mut hosts, &wake, |items| {
            items[0].reconnecting() && failed.load(Ordering::Acquire)
        });
        assert_eq!(hosts.hosts[0].error, None);
        network.restore();
        wait_for(&mut hosts, &wake, |items| items[0].sync.is_settled());

        call(&server.endpoint, "server.pairing.remove", device, PATIENCE);
        wait_for(&mut hosts, &wake, |items| {
            items[0].error.as_deref() == Some(REMOVED)
        });
        let dialed = network.dials();
        std::thread::sleep(Duration::from_secs(2));
        hosts.process(&wake);
        assert_eq!(network.dials(), dialed, "a removed device stops dialing");
        assert!(!hosts.hosts[0].is_trying());
        assert!(hosts.hosts[0].failure().is_some());
        assert_eq!(
            hosts.title().as_deref(),
            Some("Lab / Original - Paneflow"),
            "the page that explains the removal stays open"
        );
        hosts.select("lab", workspace);
        assert!(
            hosts.selected("lab", workspace),
            "a click on its row closes the page that explains the removal"
        );

        *entry.lock().unwrap() = pair_through(&network, &server, laptop.path()).0;
        connect(&mut hosts);
        wait_for(&mut hosts, &wake, |items| items[0].sync.is_settled());
        assert_eq!(hosts.hosts[0].error, None);
    }
}
