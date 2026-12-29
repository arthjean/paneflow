use std::collections::HashMap;
use std::sync::{Arc, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use paneflow_api::methods::availability::{Availability, RESTORE_FAILED, TYPE_MISSING};
use paneflow_host::protocol::{
    ERR_DEADLINE, ERR_LAUNCH_PENDING, ERR_SESSION_NOT_LIVE, ERR_SURFACE_UNAVAILABLE,
};

use super::callers::Asking;
use super::live::{Instance, Running, Stage};
use super::{DEADLINE, Registered, Surfaces};
use crate::registry::ServeError;
use crate::server::Worker;

pub(super) const TRIES: u32 = 2;
const RETRY_AFTER: Duration = Duration::from_secs(2);
const QUICK_START: Duration = Duration::from_millis(100);

#[derive(Debug, Clone)]
pub struct Outage {
    pub reason: String,
    pub message: String,
    pub retry_at: Option<SystemTime>,
}

fn since_epoch(time: SystemTime) -> Duration {
    time.duration_since(UNIX_EPOCH).unwrap_or_default()
}

fn whole_second_after(time: SystemTime) -> SystemTime {
    let since = since_epoch(time);
    let seconds = since.as_secs() + u64::from(since.subsec_nanos() > 0);
    UNIX_EPOCH + Duration::from_secs(seconds)
}

fn written(time: SystemTime) -> String {
    paneflow_api::time::rfc3339(since_epoch(whole_second_after(time)).as_secs())
}

impl From<Outage> for Availability {
    fn from(outage: Outage) -> Self {
        Self {
            retry_at: outage.retry_at.map(written),
            ..Self::unavailable(outage.reason, outage.message)
        }
    }
}

pub(super) fn next_try() -> SystemTime {
    next_try_after(RETRY_AFTER)
}

pub(super) fn next_try_after(delay: Duration) -> SystemTime {
    whole_second_after(SystemTime::now() + delay)
}

pub(super) struct FailedStart {
    pub(super) availability: Availability,
    pub(super) next_try: Option<SystemTime>,
}

impl FailedStart {
    pub(super) fn after(failures: u32) -> Self {
        if failures >= TRIES {
            return Self {
                availability: Availability::unavailable(
                    RESTORE_FAILED,
                    "The surface could not start again. It waits until its type or the server starts again.",
                ),
                next_try: None,
            };
        }
        let next_try = next_try();
        Self {
            availability: Outage {
                reason: RESTORE_FAILED.into(),
                message: "The surface could not start again.".into(),
                retry_at: Some(next_try),
            }
            .into(),
            next_try: Some(next_try),
        }
    }
}

pub(crate) fn unavailable(what: &str, availability: &Availability) -> ServeError {
    let next_try = availability
        .retry_at
        .as_ref()
        .map_or_else(String::new, |at| format!(" Next try at {at}."));
    ServeError {
        code: ERR_SURFACE_UNAVAILABLE,
        message: format!(
            "{what} is unavailable: {}{next_try}",
            availability.explanation()
        ),
        data: Some(availability.to_value()),
    }
}

pub(crate) fn not_back_yet(surface: u64, availability: &Availability) -> ServeError {
    if !availability.is_starting() {
        return unavailable(&format!("surface {surface}"), availability);
    }
    ServeError {
        code: ERR_LAUNCH_PENDING,
        message: format!("surface {surface} is starting again"),
        data: None,
    }
}

pub(crate) fn not_running(surface: u64) -> ServeError {
    ServeError {
        code: ERR_SESSION_NOT_LIVE,
        message: format!("surface {surface} is not running"),
        data: Some(serde_json::json!({"reason": "surface_not_live"})),
    }
}

fn is_starting(live: &HashMap<u64, Instance>, surface: u64) -> bool {
    live.get(&surface)
        .is_some_and(|instance| matches!(instance.stage, Stage::Starting))
}

impl Registered {
    pub(crate) fn check_available(&self) -> Result<(), ServeError> {
        match &self.outage {
            Some(outage) => Err(unavailable(
                &format!("the surface type {}", self.described.name),
                outage,
            )),
            None => Ok(()),
        }
    }
}

impl Surfaces {
    pub(super) fn outage_of(&self, type_name: &str) -> Option<Availability> {
        match self.get(type_name) {
            Some(known) => known.outage.clone(),
            None => Some(Availability::unavailable(
                TYPE_MISSING,
                format!("Nothing on this server offers the surface type {type_name}."),
            )),
        }
    }

    pub(crate) fn availability(&self, surface: u64, type_name: &str) -> Option<Availability> {
        self.availability_with(surface, Some(type_name))
    }

    pub(crate) fn availability_of_definition(
        &self,
        surface: u64,
        definition: &paneflow_config::schema::SurfaceDefinition,
    ) -> Option<Availability> {
        self.availability_with(
            surface,
            definition.host.is_none().then(|| definition.type_name()),
        )
    }

    fn availability_with(&self, surface: u64, type_name: Option<&str>) -> Option<Availability> {
        if let Some(unfinished) = self.unfinished_restore(surface) {
            return Some(unfinished);
        }
        if let Some(outage) = self
            .remote_outages
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&surface)
            .cloned()
        {
            return Some(outage);
        }
        if let Some(instance) = self.live().get(&surface) {
            return match &instance.stage {
                Stage::Starting => instance.placed.then(Availability::starting),
                Stage::Unavailable(availability) => Some(availability.clone()),
                Stage::Running(_) => instance.plugin_slow.clone(),
                Stage::Ended => None,
            };
        }
        type_name.and_then(|type_name| self.outage_of(type_name))
    }

    pub(crate) fn set_remote_outage(&self, surface: u64, outage: Option<Availability>) -> bool {
        let mut outages = self
            .remote_outages
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if outages.get(&surface) == outage.as_ref() {
            return false;
        }
        match outage {
            Some(outage) => {
                outages.insert(surface, outage);
            }
            None => {
                outages.remove(&surface);
            }
        }
        true
    }

    pub(super) fn waits_for_blocks_of(&self, server: &str) -> bool {
        let waiting: Vec<u64> = self
            .remote_outages
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(_, outage)| outage.comes_back())
            .map(|(surface, _)| *surface)
            .collect();
        let blocks = self.remote_blocks();
        waiting.iter().any(|surface| {
            blocks
                .get(surface)
                .is_some_and(|held| held.block.is_none() && held.host == server)
        })
    }

    pub(crate) fn ready(&self, surface: u64, type_name: &str) -> Result<Running, ServeError> {
        let patience = self
            .get(type_name)
            .map_or(Duration::ZERO, |known| known.driver.deadline());
        if is_starting(&self.live(), surface) {
            paneflow_wire::step_aside();
        }
        let waiting = self.callers.join(surface, Asking::Call)?;
        drop(
            self.moved
                .wait_timeout_while(self.live(), patience, |live| is_starting(live, surface))
                .unwrap_or_else(PoisonError::into_inner),
        );
        drop(waiting);
        if let Some(running) = self.running(surface) {
            return Ok(running);
        }
        Err(match self.availability(surface, type_name) {
            Some(availability) if availability.is_starting() => ServeError {
                code: ERR_DEADLINE,
                message: format!(
                    "surface {surface} did not start within {} ms",
                    patience.as_millis()
                ),
                data: Some(serde_json::json!({"reason": "timeout"})),
            },
            Some(availability) => unavailable(&format!("surface {surface}"), &availability),
            None => not_running(surface),
        })
    }

    pub(crate) fn event_patience(&self, type_name: &str) -> Duration {
        self.get(type_name)
            .map_or(DEADLINE, |known| known.driver.deadline())
    }

    fn change_type(
        &self,
        name: &str,
        change: impl FnOnce(&Registered) -> Option<Registered>,
    ) -> Result<(), String> {
        let mut types = self.types();
        let at = types
            .registered
            .iter()
            .position(|known| known.described.name == name)
            .ok_or_else(|| format!("there is no surface type {name}"))?;
        if types.registered[at].described.process {
            return Err(format!(
                "the surface type {name} cannot go away: its surfaces are processes"
            ));
        }
        match change(&types.registered[at]) {
            Some(changed) => types.registered[at] = Arc::new(changed),
            None => drop(types.registered.remove(at)),
        }
        types.generation += 1;
        types.changed.insert(name.to_string());
        Ok(())
    }

    fn take_down(&self, type_name: &str) -> Vec<Running> {
        let mut stopped = Vec::new();
        self.live().retain(|_, instance| {
            let keep = instance.type_name != type_name || matches!(instance.stage, Stage::Ended);
            if !keep && let Stage::Running(running) = &instance.stage {
                stopped.push(running.clone());
            }
            keep
        });
        self.tell_change();
        stopped
    }

    pub(super) fn try_the_failed_ones_again(&self, type_name: &str) {
        self.live().retain(|_, instance| {
            instance.type_name != type_name || !matches!(instance.stage, Stage::Unavailable(_))
        });
    }

    pub(super) fn try_again(&self, surface: u64, attempt: &Arc<()>) -> bool {
        let mut live = self.live();
        let due = live
            .get_mut(&surface)
            .filter(|instance| Arc::ptr_eq(&instance.attempt, attempt));
        due.map(|instance| instance.try_now = true).is_some()
    }
}

impl Worker {
    pub fn withdraw_surface_type(
        self: &Arc<Self>,
        name: &str,
        outage: Outage,
    ) -> Result<(), String> {
        self.surfaces.change_type(name, |known| {
            Some(Registered {
                outage: Some(outage.into()),
                ..known.clone()
            })
        })?;
        self.surfaces_went_down(name);
        Ok(())
    }

    pub fn remove_surface_type(self: &Arc<Self>, name: &str) -> Result<(), String> {
        self.surfaces.change_type(name, |_| None)?;
        self.surfaces_went_down(name);
        Ok(())
    }

    fn surfaces_went_down(self: &Arc<Self>, type_name: &str) {
        let running = self.surfaces.take_down(type_name);
        self.save_contents(&running);
        for running in running {
            running.go_away();
        }
        self.announce_surface_types();
        self.show_availability();
    }

    pub(crate) fn show_availability(&self) {
        self.layout
            .refresh_views(&|events| self.log_layout_events(events));
    }

    pub(super) fn show_slow_starts(self: &Arc<Self>, started: Vec<u64>) {
        let worker = Arc::downgrade(self);
        let spawned = std::thread::Builder::new()
            .name("paneflow-serve-slow-start".into())
            .spawn(move || {
                let Some(worker) = worker.upgrade() else {
                    return;
                };
                let slow = {
                    let (live, _) = worker
                        .surfaces
                        .moved
                        .wait_timeout_while(worker.surfaces.live(), QUICK_START, |live| {
                            started.iter().any(|surface| is_starting(live, *surface))
                        })
                        .unwrap_or_else(PoisonError::into_inner);
                    started.iter().any(|surface| is_starting(&live, *surface))
                };
                if slow {
                    worker.show_availability();
                }
            });
        if let Err(error) = spawned {
            log::warn!("paneflow-serve: a slow start cannot be shown: {error}");
        }
    }

    pub(super) fn try_later(self: &Arc<Self>, surface: u64, attempt: Arc<()>, at: SystemTime) {
        let worker = Arc::downgrade(self);
        let spawned = std::thread::Builder::new()
            .name("paneflow-serve-surface-retry".into())
            .spawn(move || {
                std::thread::sleep(at.duration_since(SystemTime::now()).unwrap_or_default());
                if let Some(worker) = worker.upgrade()
                    && worker.surfaces.try_again(surface, &attempt)
                {
                    worker.settle_surfaces();
                }
            });
        if let Err(error) = spawned {
            log::warn!("paneflow-serve: surface {surface} cannot be tried again: {error}");
        }
    }
}
