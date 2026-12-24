use std::collections::HashMap;
use std::sync::{Arc, MutexGuard, PoisonError, Weak};

use paneflow_api::methods::events::{EmittedEvent, EventData, EventIds};
use paneflow_api::methods::surface::SurfaceEvent;
use paneflow_api::methods::surface_type::{AvailableAction, SurfaceType};
use paneflow_config::schema::SurfaceDefinition;
use paneflow_layout::{Op, SurfaceId};
use paneflow_wire::bytes::EndCode;
use serde_json::{Map, Value};

use super::streams::OpenStreams;
use super::{Registered, RunningSurface, Starting, Surfaces};
use crate::layout_authority::{ConnectionId, WantedSurface};
use crate::registry::ServeError;
use crate::server::Worker;

pub(super) enum Stage {
    Starting,
    Running(Running),
    Ended,
}

#[derive(Clone)]
pub(crate) struct Running {
    registered: Arc<Registered>,
    pub(super) surface: Arc<dyn RunningSurface>,
    pub(super) streams: OpenStreams,
}

impl Running {
    fn ask<T: Send + 'static>(
        &self,
        what: &str,
        ask: impl FnOnce(&dyn RunningSurface) -> Result<T, ServeError> + Send + 'static,
    ) -> Result<T, ServeError> {
        let surface = Arc::clone(&self.surface);
        self.registered.run(what, move || ask(&*surface), drop)
    }

    pub(crate) fn call(
        &self,
        method: String,
        args: Map<String, Value>,
    ) -> Result<Value, ServeError> {
        let what = format!("the method {method}");
        self.ask(&what, move |surface| surface.call(&method, args))
    }

    pub(crate) fn event(&self, event: SurfaceEvent) -> Result<bool, ServeError> {
        self.ask("an event", move |surface| surface.event(&event))
    }

    pub(crate) fn actions(
        &self,
        declared: Vec<AvailableAction>,
    ) -> Result<Vec<AvailableAction>, ServeError> {
        self.ask("its actions", move |surface| Ok(surface.actions(declared)))
    }

    fn stop(&self) {
        self.stop_with(EndCode::SurfaceClosed);
    }

    fn stop_with(&self, end_of_streams: EndCode) {
        self.streams.close(end_of_streams);
        self.surface.stop();
    }
}

type Differences = (
    Vec<Running>,
    Vec<u64>,
    Vec<(Arc<Registered>, WantedSurface)>,
);

pub(super) struct Instance {
    pub(super) stage: Stage,
    placed: bool,
    waiting: Vec<EventData>,
}

impl Instance {
    fn starting(placed: bool) -> Self {
        Self {
            stage: Stage::Starting,
            placed,
            waiting: Vec::new(),
        }
    }
}

#[derive(Clone)]
pub struct SurfaceHandle {
    worker: Weak<Worker>,
    surface: u64,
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
                self.surface,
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
            && worker.surfaces.mark_ended(self.surface)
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
            Some(instance) => !matches!(instance.stage, Stage::Ended),
            None => self.get(type_name).is_some(),
        }
    }

    pub(crate) fn running(&self, surface: u64) -> Option<Running> {
        match &self.live().get(&surface)?.stage {
            Stage::Running(running) => Some(running.clone()),
            Stage::Starting | Stage::Ended => None,
        }
    }

    fn mark_ended(&self, surface: u64) -> bool {
        let mut live = self.live();
        let Some(instance) = live.get_mut(&surface) else {
            return false;
        };
        let first = !matches!(instance.stage, Stage::Ended);
        if let Stage::Running(running) = std::mem::replace(&mut instance.stage, Stage::Ended) {
            running.streams.close(EndCode::SurfaceClosed);
        }
        first && instance.placed
    }

    pub(crate) fn forget(&self, surface: u64) {
        let removed = self.live().remove(&surface);
        if let Some(Stage::Running(running)) = removed.map(|instance| instance.stage) {
            running.stop();
        }
    }
}

impl Worker {
    pub(crate) fn start_before_placing(
        self: &Arc<Self>,
        registered: &Arc<Registered>,
        surface: u64,
        definition: SurfaceDefinition,
    ) -> Result<(), ServeError> {
        self.surfaces
            .live()
            .insert(surface, Instance::starting(false));
        self.start_surface(registered, surface, definition)
    }

    fn start_surface(
        self: &Arc<Self>,
        registered: &Arc<Registered>,
        surface: u64,
        definition: SurfaceDefinition,
    ) -> Result<(), ServeError> {
        let handle = SurfaceHandle {
            worker: Arc::downgrade(self),
            surface,
            described: Arc::clone(&registered.described),
        };
        let driver = Arc::clone(&registered.driver);
        let started = registered
            .startable(definition)
            .and_then(|definition| {
                registered.run(
                    "the start of a surface",
                    move || {
                        driver.start(Starting {
                            surface,
                            definition,
                            handle,
                        })
                    },
                    |running| running.stop(),
                )
            })
            .map(|surface| Running {
                registered: Arc::clone(registered),
                surface,
                streams: OpenStreams::default(),
            });
        let mut live = self.surfaces.live();
        let Some(instance) = live.get_mut(&surface) else {
            drop(live);
            return started.map(|running| running.stop());
        };
        match started {
            Ok(running) => {
                if matches!(instance.stage, Stage::Starting) {
                    instance.stage = Stage::Running(running);
                }
                Ok(())
            }
            Err(error) => {
                instance.stage = Stage::Ended;
                Err(error)
            }
        }
    }

    fn emit_from_surface(&self, surface: u64, data: EventData) {
        let ids = self.layout.surface_ids(SurfaceId(surface));
        let mut live = self.surfaces.live();
        match live.get_mut(&surface) {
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

    pub(crate) fn settle_surfaces(self: &Arc<Self>) {
        let (stopped, ended, missing) = self.compare_with_layout();
        for running in stopped {
            running.stop();
        }
        let mut failed = false;
        for (registered, wanted) in missing {
            if let Err(error) = self.start_surface(&registered, wanted.surface, wanted.definition) {
                failed = true;
                log::warn!(
                    "paneflow-serve: surface {} did not start: {}",
                    wanted.surface,
                    error.message
                );
            }
        }
        if failed {
            self.layout
                .refresh_views(&|events| self.log_layout_events(events));
        }
        for surface in ended {
            self.close_ended_surface(surface);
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
        live.retain(|surface, instance| {
            let keep = !instance.placed || wanted.contains_key(surface);
            if !keep && let Stage::Running(running) = &instance.stage {
                stopped.push(running.clone());
            }
            keep
        });
        for (surface, wanted) in wanted {
            let Some(instance) = live.get_mut(&surface) else {
                if let Some(registered) = self.surfaces.get(wanted.definition.type_name()) {
                    live.insert(surface, Instance::starting(true));
                    missing.push((registered, wanted));
                }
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
                Stage::Starting | Stage::Ended => None,
            })
            .collect();
        for surface in running {
            surface.stop_with(EndCode::Aborted);
        }
    }
}
