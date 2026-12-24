use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use paneflow_api::methods::availability::{Availability, STILL_ENDING, TYPE_BUSY};
use paneflow_api::methods::events::{EmittedEvent, EventData, EventIds};
use paneflow_api::methods::surface::SurfaceEvent;
use paneflow_api::methods::surface_type::{AvailableAction, SurfaceType};
use paneflow_config::schema::SurfaceDefinition;
use paneflow_host::protocol::{ERR_BUSY, ERR_DEADLINE};
use paneflow_layout::{Op, SurfaceId};
use paneflow_wire::bytes::EndCode;
use serde_json::{Map, Value};

use super::availability::{FailedStart, not_running, unavailable};
use super::bounded::{Presence, RUNS_AT_ONCE, Slot, Slots, Waited};
use super::streams::OpenStreams;
use super::{Registered, RunningSurface, Starting, Surfaces};
use crate::layout_authority::{ConnectionId, WantedSurface};
use crate::registry::ServeError;
use crate::server::Worker;

pub(super) enum Stage {
    Starting,
    Running(Running),
    Unavailable(Availability),
    Ended,
}

#[derive(Clone)]
pub(crate) struct Running {
    registered: Arc<Registered>,
    pub(super) surface: Arc<dyn RunningSurface>,
    pub(super) streams: OpenStreams,
    calls: Arc<Slots>,
    events: Arc<Slots>,
    presence: Arc<Presence>,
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
    ) -> Result<Value, ServeError> {
        let what = format!("the method {method}");
        self.ask(&self.calls, &what, move |surface| {
            surface.call(&method, args)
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
}

impl Leaving {
    fn of(running: Running) -> Self {
        Self {
            type_name: running.registered.described.name.clone(),
            surface: running.surface,
            presence: running.presence,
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
                        leaving.surface.stop();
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
        worker.surfaces.moved.notify_all();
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
    failures: u32,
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
            failures,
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

    pub fn end(&self) {
        if let Some(worker) = self.worker.upgrade()
            && worker.surfaces.mark_ended(self)
        {
            worker.close_ended_surface(self.surface);
        }
    }
}

impl Surfaces {
    pub(super) fn live(&self) -> MutexGuard<'_, HashMap<u64, Instance>> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn has_ended(&self, surface: u64) -> bool {
        self.live()
            .get(&surface)
            .is_some_and(|instance| matches!(instance.stage, Stage::Ended))
    }

    pub(crate) fn runs(&self, surface: u64, type_name: &str) -> bool {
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

    fn mark_ended(&self, handle: &SurfaceHandle) -> bool {
        let mut live = self.live();
        let Some(instance) = live
            .get_mut(&handle.surface)
            .filter(|instance| Arc::ptr_eq(&instance.attempt, &handle.attempt))
        else {
            return false;
        };
        let first = !matches!(instance.stage, Stage::Ended);
        if let Stage::Running(running) = std::mem::replace(&mut instance.stage, Stage::Ended) {
            running.streams.close(EndCode::SurfaceClosed);
        }
        self.moved.notify_all();
        first && instance.placed
    }

    pub(crate) fn forget(&self, surface: u64) {
        let removed = self.live().remove(&surface);
        if let Some(Stage::Running(running)) = removed.map(|instance| instance.stage) {
            stop_running(&running);
        }
        self.moved.notify_all();
    }
}

impl Worker {
    pub(crate) fn start_before_placing(
        self: &Arc<Self>,
        registered: &Arc<Registered>,
        surface: u64,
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
        self.start_surface(registered, surface, definition, &attempt, || {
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
        let started = registered
            .startable(definition)
            .and_then(|definition| {
                let (presence, slot) = take()?;
                registered.run_in(
                    slot,
                    "the start of a surface",
                    move || {
                        let surface = driver.start(Starting {
                            surface,
                            definition,
                            handle,
                        })?;
                        Ok(Leaving {
                            type_name,
                            surface,
                            presence: Arc::new(presence),
                        })
                    },
                    Leaving::stop,
                )
            })
            .map(|started| Running {
                registered: Arc::clone(registered),
                surface: started.surface,
                streams: OpenStreams::default(),
                calls: Arc::default(),
                events: Arc::new(Slots::of(1)),
                presence: started.presence,
            });
        let mut live = self.surfaces.live();
        let Some(instance) = live
            .get_mut(&surface)
            .filter(|instance| Arc::ptr_eq(&instance.attempt, attempt))
        else {
            drop(live);
            return started.map(|running| stop_running(&running));
        };
        self.surfaces.moved.notify_all();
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
                instance.failures += 1;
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

    pub(crate) fn settle_surfaces(self: &Arc<Self>) -> bool {
        let (stopped, ended, missing) = self.compare_with_layout();
        for running in stopped {
            stop_running(&running);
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
                let started =
                    worker.start_surface(&registered, surface, wanted.definition, &attempt, || {
                        Ok((presence, Some(slot)))
                    });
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
        let wanted: HashMap<u64, WantedSurface> = self
            .layout
            .surfaces_without_a_process()
            .into_iter()
            .map(|wanted| (wanted.surface, wanted))
            .collect();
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
            self.surfaces.moved.notify_all();
        }
        for (surface, wanted) in wanted {
            let failures = match live.get(&surface) {
                Some(instance) if instance.try_now => Some(instance.failures),
                Some(_) => None,
                None => Some(0),
            };
            if let Some(failures) = failures {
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
        (stopped, ended, missing)
    }

    fn close_ended_surface(self: &Arc<Self>, surface: u64) {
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
                if worker.layout.is_detached(surface) {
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
        self.surfaces.moved.notify_all();
        stop_all(running, "paneflow-serve-surfaces-closing", true);
    }
}
