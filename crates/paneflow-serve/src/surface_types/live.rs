use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use paneflow_api::methods::availability::{Availability, STILL_ENDING, TYPE_BUSY};
use paneflow_api::methods::events::{EmittedEvent, EventData, EventIds};
use paneflow_api::methods::surface::SurfaceEvent;
use paneflow_api::methods::surface_type::{AvailableAction, SurfaceType};
use paneflow_api::methods::terminal::PROGRAM_REPLACED;
use paneflow_config::schema::SurfaceDefinition;
use paneflow_home::held::Folder;
use paneflow_host::drawn::{DrawnProgram, Screen, ScreenHandle};
use paneflow_host::protocol::{ERR_BUSY, ERR_CONFLICT, ERR_DEADLINE};
use paneflow_layout::{Op, Surface, SurfaceId};
use paneflow_wire::bytes::EndCode;
use serde_json::{Map, Value};

use super::availability::{FailedStart, not_running, unavailable};
use super::bounded::{Presence, RUNS_AT_ONCE, Slot, Slots, Waited};
use super::streams::OpenStreams;
use super::{
    LeftOut, Registered, RunningSurface, Starting, SurfaceCaller, SurfaceOrigin, Surfaces,
};
use crate::layout_authority::{ConnectionId, WantedSurface};
use crate::registry::ServeError;
use crate::server::Worker;
use crate::surface_states::{NotSaved, StatePart};

pub(super) enum Stage {
    Starting,
    Running(Running),
    Unavailable(Availability),
    Ended,
}

#[derive(Clone)]
pub(crate) struct Running {
    registered: Arc<Registered>,
    run: Arc<str>,
    pub(super) surface: Arc<dyn RunningSurface>,
    pub(super) streams: OpenStreams,
    calls: Arc<Slots>,
    events: Arc<Slots>,
    saves: Arc<Slots>,
    looks: Arc<Slots>,
    presence: Arc<Presence>,
    canvas: Arc<Canvas>,
}

#[derive(Default)]
struct Canvas {
    in_use: Mutex<()>,
    screen: Mutex<Option<ScreenHandle>>,
}

impl Canvas {
    fn take(&self) -> MutexGuard<'_, ()> {
        self.in_use.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn screen(&self) -> MutexGuard<'_, Option<ScreenHandle>> {
        self.screen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn interrupt(&self) {
        if let Some(screen) = &*self.screen() {
            screen.interrupt();
        }
    }
}

impl Running {
    fn ask<T: Send + 'static>(
        &self,
        slots: &Arc<Slots>,
        what: &str,
        ask: impl FnOnce(&dyn RunningSurface) -> Result<T, ServeError> + Send + 'static,
    ) -> Result<T, ServeError> {
        let surface = Arc::clone(&self.surface);
        paneflow_wire::step_aside();
        self.registered
            .run_in(slots.take(), what, move || ask(&*surface), drop)
    }

    pub(crate) fn call(
        &self,
        method: String,
        args: Map<String, Value>,
        caller: Option<SurfaceCaller>,
    ) -> Result<Value, ServeError> {
        let what = format!("the method {method}");
        self.ask(&self.calls, &what, move |surface| {
            surface.call_with_caller(&method, args, caller)
        })
    }

    pub(crate) fn event(
        &self,
        event: SurfaceEvent,
        until: Instant,
        still_runs: &dyn Fn(&Self) -> bool,
    ) -> Result<bool, ServeError> {
        let slot = match self.events.wait_for_one(&|| still_runs(self), Some(until)) {
            Waited::Got(slot) => slot,
            Waited::TooLong => return Err(event_too_late()),
            Waited::Unwanted => return Err(not_running(self.presence.surface())),
        };
        let settled = Arc::new(AtomicBool::new(false));
        let (reached, surface) = (Arc::clone(&settled), Arc::clone(&self.surface));
        let answer = self.registered.run_in(
            Some(slot),
            "an event",
            move || {
                if reached.swap(true, Ordering::AcqRel) {
                    return Err(event_too_late());
                }
                surface.event(&event)
            },
            drop,
        );
        settled.store(true, Ordering::Release);
        answer
    }

    pub(crate) fn check_run(&self, meant: Option<&str>) -> Result<(), ServeError> {
        if meant.is_none_or(|meant| *meant == *self.run) {
            return Ok(());
        }
        Err(ServeError {
            code: ERR_CONFLICT,
            message: format!(
                "the program of surface {} that this input was meant for has ended, so nothing was sent",
                self.surface()
            ),
            data: Some(serde_json::json!({"reason": PROGRAM_REPLACED})),
        })
    }

    pub(super) fn surface(&self) -> u64 {
        self.presence.surface()
    }

    pub(super) fn save(&self, folder: Arc<Folder>) -> Result<bool, NotSaved> {
        self.ask(&self.saves, "a save", move |surface| {
            Ok(surface.save(&folder))
        })?
    }

    pub(super) fn left_out(&self) -> LeftOut {
        self.ask(&self.looks, "a look at what a save left out", |surface| {
            Ok(surface.left_out())
        })
        .unwrap_or(LeftOut::UnreadableForNow)
    }

    fn is(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.presence, &other.presence)
    }

    pub(crate) fn actions(
        &self,
        declared: Vec<AvailableAction>,
    ) -> Result<Vec<AvailableAction>, ServeError> {
        self.ask(&self.calls, "its actions", move |surface| {
            Ok(surface.actions(declared))
        })
    }

    pub(super) fn go_away(&self) {
        self.streams.close(EndCode::ReconnectRequired);
        stop_running(self);
    }
}

pub(super) fn event_too_late() -> ServeError {
    ServeError {
        code: ERR_DEADLINE,
        message: "the surface did not take the events sent before this one in time; this one was not sent".into(),
        data: Some(serde_json::json!({"reason": "timeout"})),
    }
}

struct Leaving {
    type_name: String,
    surface: Arc<dyn RunningSurface>,
    presence: Arc<Presence>,
    canvas: Arc<Canvas>,
    removed: bool,
}

impl Leaving {
    fn of(running: Running) -> Self {
        Self {
            type_name: running.registered.described.name.clone(),
            surface: running.surface,
            presence: running.presence,
            canvas: running.canvas,
            removed: false,
        }
    }

    fn stop(self) {
        stop_all(vec![self], "paneflow-serve-surface-closing", false);
    }
}

fn stop_running(running: &Running) {
    running.streams.close(EndCode::SurfaceClosed);
    Leaving::of(running.clone()).stop();
}

fn stop_all(surfaces: Vec<Leaving>, name: &str, wait: bool) {
    if surfaces.is_empty() {
        return;
    }
    let watched = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let (done, ended) = channel();
            let mut stopping = HashMap::new();
            for (index, leaving) in surfaces.into_iter().enumerate() {
                let type_name = leaving.type_name.clone();
                let done = done.clone();
                let stopped = std::thread::Builder::new()
                    .name("paneflow-serve-surface-stop".into())
                    .spawn(move || {
                        leaving.canvas.interrupt();
                        if leaving.removed {
                            leaving.surface.removed();
                        } else {
                            leaving.surface.stop();
                        }
                        drop(leaving.canvas.take());
                        leaving.presence.end();
                        drop(leaving);
                        let _ = done.send(index);
                    });
                match stopped {
                    Ok(_) => {
                        stopping.insert(index, type_name);
                    }
                    Err(error) => {
                        log::warn!("paneflow-serve: a surface of type {type_name} was dropped without a stop: {error}");
                    }
                }
            }
            drop(done);
            let deadline = Instant::now() + STOP_DEADLINE;
            while !stopping.is_empty() {
                let left = deadline.saturating_duration_since(Instant::now());
                let Ok(index) = ended.recv_timeout(left) else {
                    break;
                };
                stopping.remove(&index);
            }
            for type_name in stopping.values() {
                log::warn!(
                    "paneflow-serve: a surface of type {type_name} did not stop within {STOP_DEADLINE:?}; its thread stays until it does"
                );
            }
        });
    match watched {
        Ok(watch) if wait => {
            let _ = watch.join();
        }
        Ok(_) => {}
        Err(error) => log::warn!("paneflow-serve: surfaces were dropped without a stop: {error}"),
    }
}

const STOP_DEADLINE: Duration = Duration::from_secs(2);

fn still_ending() -> Availability {
    Availability::unavailable(
        STILL_ENDING,
        "The previous run of this surface has not ended. The surface starts again as soon as it does.",
    )
}

fn type_busy(registered: &Registered) -> Availability {
    Availability::unavailable(
        TYPE_BUSY,
        format!(
            "{RUNS_AT_ONCE} other surfaces of type {} are still starting. This one starts as soon as one of them is done.",
            registered.described.name
        ),
    )
}

struct WaitingPlace {
    worker: Weak<Worker>,
    surface: u64,
    attempt: Arc<()>,
    patience: Duration,
    until: Instant,
}

impl WaitingPlace {
    fn turn(&self, stage: Stage) -> Option<Arc<Worker>> {
        let worker = self.worker.upgrade()?;
        {
            let mut live = worker.surfaces.live();
            live.get_mut(&self.surface)
                .filter(|instance| Arc::ptr_eq(&instance.attempt, &self.attempt))?
                .stage = stage;
        }
        worker.surfaces.tell_change();
        Some(worker)
    }

    fn wait<T>(
        &mut self,
        blocked: &Availability,
        wait: impl Fn(&dyn Fn() -> bool, Option<Instant>) -> Waited<T>,
    ) -> Option<T> {
        let wanted = || {
            self.worker.upgrade().is_some_and(|worker| {
                worker
                    .surfaces
                    .live()
                    .get(&self.surface)
                    .is_some_and(|instance| Arc::ptr_eq(&instance.attempt, &self.attempt))
            })
        };
        match wait(&wanted, Some(self.until)) {
            Waited::Got(place) => return Some(place),
            Waited::Unwanted => return None,
            Waited::TooLong => {}
        }
        self.turn(Stage::Unavailable(blocked.clone()))?
            .show_availability();
        let Waited::Got(place) = wait(&wanted, None) else {
            return None;
        };
        self.turn(Stage::Starting)?
            .show_slow_starts(vec![self.surface]);
        self.until = Instant::now() + self.patience;
        Some(place)
    }
}

enum Panel {
    Draws(Running),
    Waits,
    Says(String),
    Asks(String, Arc<()>),
    Ends,
}

struct Hearing<'a> {
    surfaces: &'a Surfaces,
    mark: Arc<()>,
}

impl Drop for Hearing<'_> {
    fn drop(&mut self) {
        self.surfaces
            .panels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(mark, _)| !Arc::ptr_eq(mark, &self.mark));
    }
}

type Differences = (Vec<Running>, Vec<u64>, Vec<Missing>);

struct Missing {
    registered: Arc<Registered>,
    wanted: WantedSurface,
    attempt: Arc<()>,
}

pub(super) struct Instance {
    pub(super) stage: Stage,
    pub(super) attempt: Arc<()>,
    pub(super) type_name: String,
    pub(super) placed: bool,
    pub(super) try_now: bool,
    pub(super) save_at: Option<Instant>,
    pub(super) look_again_at: Option<Instant>,
    pub(super) plugin_slow: Option<Availability>,
    failures: u32,
    failure: Option<String>,
    waiting: Vec<EventData>,
}

impl Instance {
    fn starting(registered: &Registered, placed: bool, failures: u32) -> Self {
        Self {
            stage: Stage::Starting,
            attempt: Arc::default(),
            type_name: registered.described.name.clone(),
            placed,
            try_now: false,
            save_at: None,
            look_again_at: None,
            plugin_slow: None,
            failures,
            failure: None,
            waiting: Vec::new(),
        }
    }
}

#[derive(Clone)]
pub struct SurfaceHandle {
    worker: Weak<Worker>,
    surface: u64,
    attempt: Arc<()>,
    described: Arc<SurfaceType>,
}

impl SurfaceHandle {
    #[cfg(test)]
    pub(super) fn of_no_worker() -> Self {
        Self {
            worker: Weak::new(),
            surface: 1,
            attempt: Arc::default(),
            described: Arc::default(),
        }
    }

    pub(crate) fn id(&self) -> u64 {
        self.surface
    }

    pub(crate) fn surface_type(&self) -> &SurfaceType {
        &self.described
    }

    pub(crate) fn same_instance(&self, other: &Self) -> bool {
        self.surface == other.surface && Arc::ptr_eq(&self.attempt, &other.attempt)
    }

    pub(crate) fn watch_renames(&self) -> Option<Arc<crate::event_log::SurfaceRenames>> {
        self.worker
            .upgrade()?
            .events
            .watch_surface_renames(self.surface)
    }

    pub(crate) fn event_worker_for(
        &self,
        caller: &SurfaceCaller,
    ) -> Result<Arc<Worker>, ServeError> {
        let worker = self.worker_for(caller)?;
        if worker
            .layout
            .snapshot()
            .state
            .surface(SurfaceId(self.surface))
            .is_none()
        {
            return Err(not_running(self.surface));
        }
        Ok(worker)
    }

    pub(crate) fn describe_for(&self, caller: &SurfaceCaller) -> Result<Value, ServeError> {
        let worker = self.worker_for(caller)?;
        crate::registry::registry()?.reply(
            &worker,
            "surface.describe",
            &serde_json::json!({"surface_id": self.surface}),
            caller.connection,
            (None, None),
        )
    }

    pub(crate) fn worker_for(&self, caller: &SurfaceCaller) -> Result<Arc<Worker>, ServeError> {
        let worker = self.current_worker()?;
        let connection = caller
            .client_id
            .as_deref()
            .and_then(|client| worker.connection_of_client(client));
        if connection != Some(caller.connection)
            || worker.principal_of(caller.connection) != caller.principal
        {
            return Err(ServeError::invalid_params(
                "the plugin caller is no longer connected",
            ));
        }
        Ok(worker)
    }

    fn current_worker(&self) -> Result<Arc<Worker>, ServeError> {
        self.worker_for_instance(|_| true)
    }

    pub(crate) fn running_worker(&self) -> Result<Arc<Worker>, ServeError> {
        self.worker_for_instance(|instance| matches!(instance.stage, Stage::Running(_)))
    }

    fn worker_for_instance(
        &self,
        accepts: impl FnOnce(&Instance) -> bool,
    ) -> Result<Arc<Worker>, ServeError> {
        let worker = self
            .worker
            .upgrade()
            .ok_or_else(|| not_running(self.surface))?;
        if !worker
            .surfaces
            .live()
            .get(&self.surface)
            .is_some_and(|instance| {
                Arc::ptr_eq(&instance.attempt, &self.attempt) && accepts(instance)
            })
        {
            return Err(not_running(self.surface));
        }
        Ok(worker)
    }

    pub(crate) fn is_placed(&self) -> bool {
        self.worker.upgrade().is_none_or(|worker| {
            worker
                .surfaces
                .live()
                .get(&self.surface)
                .is_some_and(|instance| {
                    instance.placed && Arc::ptr_eq(&instance.attempt, &self.attempt)
                })
        })
    }

    pub(crate) fn client_is_connected(&self, client: &str) -> bool {
        self.worker
            .upgrade()
            .is_some_and(|worker| worker.connection_of_client(client).is_some())
    }

    pub(crate) fn close(&self) -> Result<Value, ServeError> {
        let worker = self.current_worker()?;
        worker.apply_layout_op(
            ConnectionId::INTERNAL,
            serde_json::json!(Op::CloseSurface {
                surface: SurfaceId(self.surface),
                keep_last: false,
                undoable_for_secs: 0,
            }),
            None,
        )?;
        Ok(serde_json::json!({}))
    }

    pub(crate) fn durable_workspace(
        &self,
        workspace: u64,
    ) -> Option<paneflow_config::schema::WorkspaceId> {
        let worker = self.worker.upgrade()?;
        let snapshot = worker.layout.snapshot();
        let workspace = paneflow_layout::WorkspaceId(workspace);
        snapshot
            .state
            .workspace(workspace)?
            .extras
            .durable_id
            .clone()
    }

    pub(crate) fn open_file(&self, path: &std::path::Path) -> Result<Value, ServeError> {
        let worker = self.current_worker()?;
        super::file_open::from_surface(&worker, self.surface, path)
    }

    pub fn emit(&self, name: &str, payload: Value) -> Result<(), ServeError> {
        let type_name = &self.described.name;
        let schema = self.described.api.events.get(name).ok_or_else(|| {
            ServeError::invalid_params(format!("the type {type_name} declares no event {name}"))
        })?;
        paneflow_api::schema::validate(schema, &payload).map_err(|violation| {
            ServeError::invalid_params(format!(
                "the event {name} of the type {type_name} does not match its schema: {violation}"
            ))
        })?;
        if let Some(worker) = self.worker.upgrade() {
            worker.emit_from_surface(
                self,
                EventData::SurfaceEmitted(EmittedEvent {
                    type_name: type_name.clone(),
                    name: name.to_string(),
                    payload,
                }),
            );
        }
        Ok(())
    }

    pub fn changed(&self) {
        if let Some(worker) = self.worker.upgrade()
            && let Some(instance) = worker
                .surfaces
                .live()
                .get_mut(&self.surface)
                .filter(|instance| Arc::ptr_eq(&instance.attempt, &self.attempt))
        {
            instance.save_at.get_or_insert_with(Instant::now);
        }
    }

    pub fn end(&self) {
        if let Some(worker) = self.worker.upgrade()
            && worker
                .surfaces
                .mark_ended(self.surface, |now| Arc::ptr_eq(&now.attempt, &self.attempt))
        {
            worker.close_ended_surface(self.surface);
        }
    }
}

impl Surfaces {
    pub(super) fn live(&self) -> MutexGuard<'_, HashMap<u64, Instance>> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn run_of(&self, surface: u64) -> Option<String> {
        match &self.live().get(&surface)?.stage {
            Stage::Running(running) => Some(running.run.to_string()),
            _ => None,
        }
    }

    pub(crate) fn has_ended(&self, surface: u64) -> bool {
        self.live()
            .get(&surface)
            .is_some_and(|instance| matches!(instance.stage, Stage::Ended))
    }

    pub(crate) fn runs(&self, surface: u64, type_name: &str) -> bool {
        if self.remote_block(surface).is_some() {
            return true;
        }
        match self.live().get(&surface) {
            Some(instance) => matches!(instance.stage, Stage::Starting | Stage::Running(_)),
            None => self.outage_of(type_name).is_none(),
        }
    }

    pub(crate) fn running(&self, surface: u64) -> Option<Running> {
        match &self.live().get(&surface)?.stage {
            Stage::Running(running) => Some(running.clone()),
            Stage::Starting | Stage::Unavailable(_) | Stage::Ended => None,
        }
    }

    pub(crate) fn still_runs(&self, surface: u64, running: &Running) -> bool {
        self.running(surface).is_some_and(|now| now.is(running))
    }

    pub(crate) fn drawing(self: &Arc<Self>, surface: &Surface) -> Option<DrawnProgram> {
        if !surface.has_session() || surface.is_terminal() {
            return None;
        }
        let (surfaces, id) = (Arc::downgrade(self), surface.id.get());
        let type_name = surface.type_name().to_string();
        let (explained, explained_type) = (surfaces.clone(), type_name.clone());
        let program = DrawnProgram::new(surface.type_name(), move |screen| {
            match surfaces.upgrade() {
                Some(surfaces) => surfaces.draw(id, &type_name, &screen),
                None => Ok(()),
            }
        });
        Some(program.explained_by(
            move || match explained.upgrade()?.panel(id, &explained_type) {
                Panel::Says(text) | Panel::Asks(text, _) => Some(text),
                Panel::Draws(_) | Panel::Waits | Panel::Ends => None,
            },
        ))
    }

    fn draw(&self, surface: u64, type_name: &str, shown: &Screen) -> Result<(), String> {
        let _hearing = self.hear_changes(shown.handle());
        loop {
            let screen = shown.next_drawing();
            let Some(running) = self.ready_to_draw(surface, type_name, &screen) else {
                return Ok(());
            };
            let in_use = running.canvas.take();
            let line = screen.handle();
            *running.canvas.screen() = Some(line.clone());
            if !self.still_runs(surface, &running) {
                continue;
            }
            let drawn = running.surface.draw(screen);
            drop(in_use);
            let closed = line.is_closed();
            let ended = drawn.is_ok()
                && !closed
                && self.mark_ended(
                    surface,
                    |now| matches!(&now.stage, Stage::Running(now) if now.is(&running)),
                );
            let withdrawn = !self.still_runs(surface, &running) && !self.has_ended(surface);
            if (closed || withdrawn) && !shown.next_drawing().is_closed() {
                continue;
            }
            drawn?;
            if let Some(worker) = self.worker.get().and_then(Weak::upgrade) {
                if closed {
                    worker.settle_surfaces();
                } else if ended {
                    worker.close_ended_surface(surface);
                }
            }
            return Ok(());
        }
    }

    fn panel(&self, surface: u64, type_name: &str) -> Panel {
        let live = self.live();
        let Some(instance) = live.get(&surface) else {
            drop(live);
            return match self.outage_of(type_name) {
                Some(outage) => Panel::Says(outage.explanation().to_string()),
                None => Panel::Waits,
            };
        };
        match &instance.stage {
            Stage::Starting => Panel::Waits,
            Stage::Running(running) => Panel::Draws(running.clone()),
            Stage::Ended => Panel::Ends,
            Stage::Unavailable(availability) => match &instance.failure {
                None => Panel::Says(availability.explanation().to_string()),
                Some(reason) if availability.retry_at.is_some() => Panel::Says(format!(
                    "Error: {reason}\n{} It is tried again in a moment.",
                    availability.explanation()
                )),
                Some(reason) => Panel::Asks(
                    format!("Error: {reason}\nPress a key to start again."),
                    Arc::clone(&instance.attempt),
                ),
            },
        }
    }

    fn ready_to_draw(&self, surface: u64, type_name: &str, screen: &Screen) -> Option<Running> {
        let mut told = None;
        while !screen.is_closed() {
            let known = screen.news();
            let (text, attempt) = match self.panel(surface, type_name) {
                Panel::Draws(running) => {
                    screen.stop_telling();
                    return Some(running);
                }
                Panel::Ends => return None,
                Panel::Waits => (None, None),
                Panel::Says(text) => (Some(text), None),
                Panel::Asks(text, attempt) => (Some(text), Some(attempt)),
            };
            if told != text {
                match &text {
                    Some(text) => screen.tell(text).ok()?,
                    None => screen.stop_telling(),
                }
                told = text;
            }
            if screen.wait_for_news(known)
                && let Some(attempt) = attempt
                && self.try_again(surface, &attempt)
                && let Some(worker) = self.worker.get().and_then(Weak::upgrade)
            {
                worker.settle_surfaces();
            }
        }
        None
    }

    pub(super) fn tell_change(&self) {
        self.moved.notify_all();
        for (_, screen) in &*self.panels.lock().unwrap_or_else(PoisonError::into_inner) {
            screen.tell_news();
        }
    }

    fn hear_changes(&self, screen: ScreenHandle) -> Hearing<'_> {
        let mark = Arc::new(());
        self.panels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((Arc::clone(&mark), screen));
        Hearing {
            surfaces: self,
            mark,
        }
    }

    fn mark_ended(&self, surface: u64, same: impl Fn(&Instance) -> bool) -> bool {
        let mut live = self.live();
        let Some(instance) = live.get_mut(&surface).filter(|instance| same(instance)) else {
            return false;
        };
        let first = !matches!(instance.stage, Stage::Ended);
        if let Stage::Running(running) = std::mem::replace(&mut instance.stage, Stage::Ended) {
            running.streams.close(EndCode::SurfaceClosed);
        }
        self.tell_change();
        first && instance.placed
    }

    pub(crate) fn forget(&self, surface: u64) {
        self.set_remote_outage(surface, None);
        if let Some(streams) = self.remote_streams().remove(&surface) {
            streams.close(paneflow_wire::bytes::EndCode::SurfaceClosed);
        }
        let remote = self.remote_blocks().remove(&surface);
        if let Some(remote) = remote.filter(|held| held.session.is_none())
            && let Some(worker) = self.worker.get().and_then(std::sync::Weak::upgrade)
        {
            worker.retire_remote_surface(surface, &remote.host);
        }
        let removed = self.live().remove(&surface);
        if let Some(Stage::Running(running)) = removed.map(|instance| instance.stage) {
            stop_running(&running);
        }
        self.tell_change();
    }
}

impl Worker {
    pub(crate) fn start_before_placing(
        self: &Arc<Self>,
        registered: &Arc<Registered>,
        surface: u64,
        origin: SurfaceOrigin,
        definition: SurfaceDefinition,
    ) -> Result<(), ServeError> {
        let attempt = {
            let mut live = self.surfaces.live();
            self.surfaces
                .get(&registered.described.name)
                .map_or(Ok(()), |known| known.check_available())?;
            let instance = Instance::starting(registered, false, 0);
            let attempt = Arc::clone(&instance.attempt);
            live.insert(surface, instance);
            attempt
        };
        self.start_surface(registered, surface, origin, definition, &attempt, || {
            let presence = self
                .surfaces
                .present
                .enter(surface)
                .ok_or_else(|| ServeError {
                    code: ERR_BUSY,
                    message: format!("the previous run of surface {surface} has not ended"),
                    data: None,
                })?;
            Ok((presence, registered.slots.take()))
        })?;
        if self.surfaces.live().contains_key(&surface) {
            return Ok(());
        }
        let type_name = &registered.described.name;
        Err(match self.surfaces.outage_of(type_name) {
            Some(outage) => unavailable(&format!("the surface type {type_name}"), &outage),
            None => ServeError::internal(format!("the surface type {type_name} was replaced")),
        })
    }

    fn start_surface(
        self: &Arc<Self>,
        registered: &Arc<Registered>,
        surface: u64,
        origin: SurfaceOrigin,
        definition: SurfaceDefinition,
        attempt: &Arc<()>,
        take: impl FnOnce() -> Result<(Presence, Option<Slot>), ServeError>,
    ) -> Result<(), ServeError> {
        let handle = SurfaceHandle {
            worker: Arc::downgrade(self),
            surface,
            attempt: Arc::clone(attempt),
            described: Arc::clone(&registered.described),
        };
        let driver = Arc::clone(&registered.driver);
        let type_name = registered.described.name.clone();
        let started = self
            .layout
            .saved_state(surface, StatePart::Contents)
            .map_err(|error| {
                ServeError::invalid_params(format!("cannot open saved surface state: {error}"))
            })
            .and_then(|saved| {
                let (presence, slot) = take()?;
                registered.run_in(
                    slot,
                    "the start of a surface",
                    move || {
                        let surface = driver.start(Starting {
                            surface,
                            workspace: origin.workspace,
                            caller: origin.caller,
                            definition,
                            saved,
                            handle,
                        })?;
                        Ok(Leaving {
                            type_name,
                            surface,
                            presence: Arc::new(presence),
                            canvas: Arc::default(),
                            removed: false,
                        })
                    },
                    Leaving::stop,
                )
            })
            .map(|started| Running {
                registered: Arc::clone(registered),
                run: uuid::Uuid::new_v4().to_string().into(),
                surface: started.surface,
                streams: OpenStreams::default(),
                calls: Arc::default(),
                events: Arc::new(Slots::of(1)),
                saves: Arc::new(Slots::of(1)),
                looks: Arc::new(Slots::of(1)),
                presence: started.presence,
                canvas: started.canvas,
            });
        let mut live = self.surfaces.live();
        let Some(instance) = live
            .get_mut(&surface)
            .filter(|instance| Arc::ptr_eq(&instance.attempt, attempt))
        else {
            drop(live);
            return started.map(|running| stop_running(&running));
        };
        self.surfaces.tell_change();
        match started {
            Ok(running) => {
                if matches!(instance.stage, Stage::Starting) {
                    instance.stage = Stage::Running(running);
                } else {
                    stop_running(&running);
                }
                Ok(())
            }
            Err(error) if !instance.placed => {
                instance.stage = Stage::Ended;
                Err(error)
            }
            Err(error) => {
                if let Some(availability) = error
                    .data
                    .clone()
                    .and_then(|data| serde_json::from_value::<Availability>(data).ok())
                    .filter(|availability| availability.reason == "plugin_block_failed")
                {
                    instance.stage = Stage::Unavailable(availability);
                    return Err(error);
                }
                instance.failures += 1;
                instance.failure = Some(error.message.clone());
                let failed = FailedStart::after(instance.failures);
                instance.stage = Stage::Unavailable(failed.availability);
                if let Some(at) = failed.next_try {
                    self.try_later(surface, Arc::clone(attempt), at);
                }
                Err(error)
            }
        }
    }

    fn emit_from_surface(&self, handle: &SurfaceHandle, data: EventData) {
        let surface = handle.surface;
        let ids = self.layout.surface_ids(SurfaceId(surface));
        let mut live = self.surfaces.live();
        let heard = live
            .get_mut(&surface)
            .filter(|instance| Arc::ptr_eq(&instance.attempt, &handle.attempt));
        match heard {
            Some(instance) if !instance.placed => instance.waiting.push(data),
            Some(_) => {
                self.events.append(
                    ids.unwrap_or(EventIds {
                        surface_id: Some(surface),
                        ..EventIds::default()
                    }),
                    &data,
                );
            }
            None => {}
        }
    }

    pub(crate) fn plugin_surface_slow(&self, surface: u64, slow: bool) {
        if let Some(instance) = self.surfaces.live().get_mut(&surface) {
            instance.plugin_slow = slow.then(|| {
                Availability::unavailable(
                    "plugin_unresponsive",
                    "The plugin has stopped answering this surface.",
                )
            });
        }
        self.surfaces.tell_change();
        self.show_availability();
    }

    pub(crate) fn plugin_surface_fault(self: &Arc<Self>, surface: u64, message: String) {
        let running = {
            let mut live = self.surfaces.live();
            let Some(instance) = live.get_mut(&surface) else {
                return;
            };
            let availability = Availability::unavailable("plugin_block_failed", message);
            match std::mem::replace(&mut instance.stage, Stage::Unavailable(availability)) {
                Stage::Running(running) => Some(running),
                _ => None,
            }
        };
        if let Some(running) = running {
            running.go_away();
        }
        self.surfaces.tell_change();
        self.show_availability();
    }

    pub(crate) fn settle_surfaces(self: &Arc<Self>) -> bool {
        let (stopped, ended, missing) = self.compare_with_layout();
        for running in stopped {
            running.streams.close(EndCode::SurfaceClosed);
            Leaving {
                removed: true,
                ..Leaving::of(running)
            }
            .stop();
        }
        let started: Vec<u64> = missing
            .iter()
            .map(|missing| missing.wanted.surface)
            .collect();
        for missing in missing {
            self.start_when_free(missing);
        }
        for surface in ended {
            self.close_ended_surface(surface);
        }
        if started.is_empty() {
            return false;
        }
        self.show_slow_starts(started);
        true
    }

    fn start_when_free(self: &Arc<Self>, missing: Missing) {
        let Missing {
            registered,
            wanted,
            attempt,
        } = missing;
        let surface = wanted.surface;
        let mut place = WaitingPlace {
            worker: Arc::downgrade(self),
            surface,
            attempt: Arc::clone(&attempt),
            patience: registered.driver.deadline(),
            until: Instant::now() + registered.driver.deadline(),
        };
        let present = Arc::clone(&self.surfaces.present);
        let spawned = std::thread::Builder::new()
            .name("paneflow-serve-surface-start".into())
            .spawn(move || {
                let entered = place.wait(&still_ending(), |wanted, until| {
                    present.wait_to_enter(surface, wanted, until)
                });
                let Some(presence) = entered else {
                    return;
                };
                let free = place.wait(&type_busy(&registered), |wanted, until| {
                    registered.slots.wait_for_one(wanted, until)
                });
                let (Some(slot), Some(worker)) = (free, place.worker.upgrade()) else {
                    return;
                };
                let started = worker.start_surface(
                    &registered,
                    surface,
                    SurfaceOrigin {
                        workspace: wanted.ids.workspace_id,
                        caller: None,
                    },
                    wanted.definition,
                    &attempt,
                    || Ok((presence, Some(slot))),
                );
                if let Err(error) = started {
                    log::warn!(
                        "paneflow-serve: surface {surface} did not start: {}",
                        error.message
                    );
                }
                worker.show_availability();
            });
        if let Err(error) = spawned {
            log::warn!("paneflow-serve: surface {surface} cannot start: {error}");
            self.surfaces.forget(surface);
        }
    }

    fn compare_with_layout(&self) -> Differences {
        let _one_at_a_time = self
            .surfaces
            .settling
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let wanted: HashMap<u64, WantedSurface> = {
            let mut remote_streams = self.surfaces.remote_streams();
            let wanted: HashMap<_, _> = self
                .layout
                .surfaces_without_a_process()
                .into_iter()
                .map(|wanted| (wanted.surface, wanted))
                .collect();
            remote_streams.retain(|surface, streams| {
                let keep = wanted.contains_key(surface);
                if !keep {
                    streams.close(paneflow_wire::bytes::EndCode::SurfaceClosed);
                }
                keep
            });
            wanted
        };
        let mut retired = Vec::new();
        self.surfaces.remote_blocks().retain(|surface, held| {
            let present = wanted.contains_key(surface);
            let keep = present || !held.placed;
            held.placed |= present;
            if !keep && held.session.is_none() {
                retired.push((*surface, held.host.clone()));
            }
            keep
        });
        for (surface, host) in retired {
            self.retire_remote_surface(surface, &host);
            self.surfaces.set_remote_outage(surface, None);
        }
        let (mut stopped, mut ended, mut missing) = (Vec::new(), Vec::new(), Vec::new());
        let mut live = self.surfaces.live();
        let before = live.len();
        live.retain(|surface, instance| {
            let keep = !instance.placed || wanted.contains_key(surface);
            if !keep && let Stage::Running(running) = &instance.stage {
                stopped.push(running.clone());
            }
            keep
        });
        if live.len() < before {
            self.surfaces.tell_change();
        }
        for (surface, wanted) in wanted {
            let failures = match live.get(&surface) {
                Some(instance) if instance.try_now => Some(instance.failures),
                Some(_) => None,
                None => Some(0),
            };
            if let Some(failures) = failures {
                if wanted.definition.host.is_some() {
                    continue;
                }
                let registered = self
                    .surfaces
                    .get(wanted.definition.type_name())
                    .filter(|known| known.outage.is_none() && !wanted.held);
                if let Some(registered) = registered {
                    let instance = Instance::starting(&registered, true, failures);
                    let attempt = Arc::clone(&instance.attempt);
                    live.insert(surface, instance);
                    missing.push(Missing {
                        registered,
                        wanted,
                        attempt,
                    });
                }
                continue;
            }
            let Some(instance) = live.get_mut(&surface) else {
                continue;
            };
            if instance.placed {
                continue;
            }
            instance.placed = true;
            for data in instance.waiting.drain(..) {
                self.events.append(wanted.ids.clone(), &data);
            }
            if matches!(instance.stage, Stage::Ended) && wanted.ids.tab_id.is_some() {
                ended.push(surface);
            }
        }
        if !missing.is_empty() {
            self.surfaces.tell_change();
        }
        (stopped, ended, missing)
    }

    fn close_ended_surface(self: &Arc<Self>, surface: u64) {
        if self.layout.surface_ids(SurfaceId(surface)).is_some() && self.layout.is_detached(surface)
        {
            return;
        }
        self.close_surface_from_here(surface);
    }

    pub(crate) fn close_lost_surface(self: &Arc<Self>, surface: u64) -> bool {
        let is_shown = self.layout.surface_ids(SurfaceId(surface)).is_some();
        if is_shown {
            self.close_surface_from_here(surface);
        }
        is_shown
    }

    fn close_surface_from_here(self: &Arc<Self>, surface: u64) {
        let worker = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("paneflow-serve-surface-end".into())
            .spawn(move || {
                let close = serde_json::json!(Op::CloseSurface {
                    surface: SurfaceId(surface),
                    keep_last: false,
                    undoable_for_secs: 0,
                });
                if worker.layout.surface_ids(SurfaceId(surface)).is_none() {
                    worker.surfaces.forget(surface);
                    return;
                }
                if let Err(error) = worker.apply_layout_op(ConnectionId::INTERNAL, close, None) {
                    log::warn!(
                        "paneflow-serve: surface {surface} ended and stays open: {}",
                        error.message
                    );
                    worker
                        .layout
                        .refresh_views(&|events| worker.log_layout_events(events));
                }
            });
        if let Err(error) = spawned {
            log::warn!("paneflow-serve: cannot close the ended surface {surface}: {error}");
        }
    }

    pub(crate) fn stop_surfaces(&self) {
        let running: Vec<_> = self
            .surfaces
            .live()
            .drain()
            .filter_map(|(_, instance)| match instance.stage {
                Stage::Running(running) => Some(running),
                Stage::Starting | Stage::Unavailable(_) | Stage::Ended => None,
            })
            .map(|running| {
                running.streams.close(EndCode::Aborted);
                Leaving::of(running)
            })
            .collect();
        self.surfaces.tell_change();
        stop_all(running, "paneflow-serve-surfaces-closing", true);
    }
}
