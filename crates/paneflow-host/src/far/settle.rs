use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use paneflow_api::history::DETACHED_SURFACES_REVISION;
use paneflow_api::methods::surface_type::{SurfaceDetails, SurfaceDetailsList};
use serde_json::json;

use super::renewal::{Fate, OwnWorkspace};
use super::{
    CLOSE_TIMEOUT, ERR_HOST_UNREACHABLE, Far, FarBlock, FarError, Machine, Machines, Placement,
    RECONNECT_CEILING, RECONNECT_FIRST, Remote, blocks, lock, records,
};
use crate::host::SessionHost;
use crate::worker_lane::LostRemote;

#[derive(Debug, Default)]
struct Heard {
    asked: bool,
    closed: Vec<u64>,
}

#[derive(Debug, Default)]
pub(super) struct Settling {
    heard: Mutex<Heard>,
    changed: Condvar,
}

impl Settling {
    pub(super) fn ask(&self) {
        lock(&self.heard).asked = true;
        self.changed.notify_all();
    }

    pub(super) fn closed_there(&self, surface: u64) {
        lock(&self.heard).closed.push(surface);
        self.changed.notify_all();
    }

    fn next(&self, pause: Option<Duration>) -> Vec<u64> {
        let mut heard = lock(&self.heard);
        let until = pause.map(|pause| Instant::now() + pause);
        while !heard.asked && heard.closed.is_empty() {
            heard = match until.map(|until| until.saturating_duration_since(Instant::now())) {
                Some(Duration::ZERO) => break,
                Some(left) => {
                    self.changed
                        .wait_timeout(heard, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                None => self
                    .changed
                    .wait(heard)
                    .unwrap_or_else(PoisonError::into_inner),
            };
        }
        heard.asked = false;
        std::mem::take(&mut heard.closed)
    }
}

impl Machines {
    pub(crate) fn list_changed(&self) {
        for settling in lock(&self.settling).iter().filter_map(Weak::upgrade) {
            settling.ask();
        }
    }

    pub(super) fn watch(&self, machine: &Arc<Machine>) {
        let mut watched = lock(&self.settling);
        watched.retain(|settling| settling.strong_count() > 0);
        watched.push(Arc::downgrade(&machine.settling));
        drop(watched);
        start(machine);
    }
}

fn start(machine: &Arc<Machine>) {
    let settling = Arc::clone(&machine.settling);
    let watched = Arc::downgrade(machine);
    settling.ask();
    let spawned = std::thread::Builder::new()
        .name("paneflow-far-settle".into())
        .spawn(move || run(&settling, &watched));
    if let Err(error) = spawned {
        log::warn!(
            "paneflow-host: the surfaces on {} are not compared after a cut: {error}",
            machine.label
        );
    }
}

fn run(settling: &Settling, watched: &Weak<Machine>) {
    let mut unsettled: Option<Arc<Machine>> = None;
    let mut pause = None;
    let mut delay = RECONNECT_FIRST;
    loop {
        let closed = settling.next(pause);
        let Some(machine) = watched.upgrade() else {
            return;
        };
        drop(unsettled.take());
        if machine.serving_host().is_none() {
            return;
        }
        for surface in closed {
            machine.closed_there(surface);
        }
        if machine.is_over() {
            return;
        }
        if machine.is_connected() && !machine.lost_its_route() {
            machine.note_whether_it_is_listed();
            pause = match machine.settle() {
                Ok(()) => {
                    delay = RECONNECT_FIRST;
                    None
                }
                Err(error) => {
                    log::debug!(
                        "paneflow-host: the surfaces on {} are compared again later: {}",
                        machine.label,
                        error.message
                    );
                    let wait = delay;
                    delay = delay.saturating_mul(2).min(RECONNECT_CEILING);
                    Some(wait)
                }
            };
        } else {
            if !machine.is_still_listed() {
                machine.leave_the_list();
                return;
            }
            if let Some(record) = machine.record_with_another_address() {
                if machine.moves_to(&record) {
                    return;
                }
                pause = Some(machine.waits_before_the_next_try());
                unsettled = Some(machine);
                continue;
            }
            pause = Some(
                machine
                    .link
                    .next_reconnect()
                    .map_or(RECONNECT_FIRST, |at| {
                        at.saturating_duration_since(Instant::now())
                    })
                    .max(RECONNECT_FIRST),
            );
        }
        unsettled = machine.is_unsettled().then_some(machine);
    }
}

impl Machine {
    pub(super) fn serving_host(&self) -> Option<Arc<SessionHost>> {
        self.host.upgrade().filter(|host| !host.is_shutting_down())
    }

    pub(super) fn is_unsettled(&self) -> bool {
        self.settled_on.load(Ordering::Acquire) != self.link.connections()
    }

    pub(super) fn unsettle(&self) {
        self.settled_on.store(0, Ordering::Release);
        self.settling.ask();
    }

    pub(super) fn is_still_listed(&self) -> bool {
        !self.host.upgrade().is_some_and(|host| {
            matches!(
                host.known_server(&self.record),
                Err(error) if error.code == paneflow_wire::ErrorCode::NotFound
            )
        })
    }

    pub(super) fn has_left_the_list(&self) -> bool {
        self.left_the_list.load(Ordering::Acquire)
    }

    pub(super) fn leave_the_list(&self) {
        self.left_the_list.store(true, Ordering::Release);
        self.stops_moving();
        self.link.close();
        if let Some(host) = self.host.upgrade() {
            host.leave_everything_on(&self.record);
        }
        for terminal in self.shown_terminals() {
            terminal.close_here();
        }
        for block in self.shown_blocks() {
            block.lose();
        }
    }

    pub(super) fn shown_terminals(&self) -> Vec<Arc<Far>> {
        lock(&self.terminals)
            .values()
            .filter_map(Weak::upgrade)
            .collect()
    }

    fn shown_blocks(&self) -> Vec<Arc<FarBlock>> {
        let mut blocks = lock(&self.blocks);
        blocks.retain(|block| block.strong_count() > 0);
        blocks.iter().filter_map(Weak::upgrade).collect()
    }

    fn closed_there(&self, surface: u64) {
        for terminal in self.shown_terminals() {
            if terminal.remote().surface == Some(surface) {
                terminal.was_closed_there();
            }
        }
        for block in self.shown_blocks() {
            if block.surface() == surface {
                block.lose();
            }
        }
    }

    pub(super) fn settle(&self) -> Result<(), FarError> {
        let mut held = lock(&self.workspace);
        if !self.is_unsettled() || self.revision < DETACHED_SURFACES_REVISION {
            self.settled_on
                .store(self.link.connections(), Ordering::Release);
            return Ok(());
        }
        let Some(host) = self.serving_host() else {
            return Ok(());
        };
        if !self.is_connected() {
            return Err(FarError::unreachable(format!(
                "{} is not connected",
                self.label
            )));
        }
        self.settled_on
            .store(self.link.connections(), Ordering::Release);
        let settled = self.compare(&host, &mut held);
        if settled.is_err() {
            self.settled_on.store(0, Ordering::Release);
        }
        settled
    }

    fn compare(&self, host: &SessionHost, held: &mut Option<OwnWorkspace>) -> Result<(), FarError> {
        self.learn_who_answers();
        let saved = Saved::on(host);
        self.adopt_a_workspace(held, &saved)?;
        for block in self.shown_blocks() {
            self.bring_back(&block, held)?;
        }
        for terminal in self.shown_terminals() {
            self.show_again(&terminal, host)?;
        }
        if saved.is_whole {
            self.close_strangers(held.as_ref(), &saved)?;
        }
        if self.holds_nothing() && saved.of(self).next().is_none() {
            self.close_workspace(held);
        }
        Ok(())
    }

    fn adopt_a_workspace(
        &self,
        held: &mut Option<OwnWorkspace>,
        saved: &Saved,
    ) -> Result<(), FarError> {
        if held.is_some() {
            return Ok(());
        }
        for own in saved.of(self).map(|place| &place.workspace) {
            if self.still_has(own)? {
                self.call("workspace.attach", json!({"workspace_id": own.id}))?;
                *held = Some(own.clone());
                break;
            }
        }
        Ok(())
    }

    fn bring_back(
        &self,
        block: &Arc<FarBlock>,
        held: &mut Option<OwnWorkspace>,
    ) -> Result<(), FarError> {
        let Some((surface, workspace)) = block.place() else {
            return Ok(());
        };
        if self.still_runs(surface, &workspace, &block.request.variant)? {
            return Ok(());
        }
        match self.create_again_in(held, &block.request, Some(workspace)) {
            Ok(Placement::Block { surface, workspace }) => {
                block.moves_to(surface, workspace);
                Ok(())
            }
            Err(error) if error.code == ERR_HOST_UNREACHABLE => Err(error),
            refused => {
                let reason = match refused {
                    Ok(Placement::Terminal(remote)) => {
                        self.stop_terminal(&remote, false);
                        self.unexpected("surface.create").message
                    }
                    Err(error) => error.message,
                    Ok(Placement::Block { .. }) => return Ok(()),
                };
                log::warn!(
                    "paneflow-host: a surface that {} lost cannot be created there again, and is closed: {reason}",
                    self.label
                );
                block.lose();
                Ok(())
            }
        }
    }

    fn show_again(&self, terminal: &Far, host: &SessionHost) -> Result<(), FarError> {
        if !terminal.stays_there() {
            return Ok(());
        }
        let known = self.fate_of(&terminal.remote(), terminal.exit_policy());
        match known {
            Err(error) if error.code == ERR_HOST_UNREACHABLE => return Err(error),
            Ok(Some(Fate::Kept)) => {
                terminal.is_found_on(self);
                return Ok(());
            }
            Err(_) => return Ok(()),
            Ok(_) => {}
        }
        if let Some((_, session)) = terminal.shown_by.get()
            && let Some(lane) = host.worker_lane()
        {
            lane.remote_starts_again(session);
        }
        Ok(())
    }

    fn close_strangers(&self, held: Option<&OwnWorkspace>, saved: &Saved) -> Result<(), FarError> {
        let mut places: Vec<OwnWorkspace> = held.cloned().into_iter().collect();
        let mut known: HashSet<u64> = saved.places.iter().map(|place| place.surface).collect();
        known.extend(lock(&self.openings).placing.iter());
        for terminal in self.shown_terminals() {
            let remote = terminal.remote();
            known.extend(remote.surface);
            places.extend(remote.workspace);
        }
        for (surface, workspace) in self.shown_blocks().iter().filter_map(|block| block.place()) {
            known.insert(surface);
            places.push(workspace);
        }
        places.extend(saved.of(self).map(|place| place.workspace.clone()));
        let mut seen: Vec<OwnWorkspace> = Vec::new();
        for own in places {
            if seen.contains(&own) {
                continue;
            }
            if self.still_has(&own)? {
                for stranger in self.surfaces_in(&own)? {
                    if !known.contains(&stranger.surface_id) && !self.ends_a_forward(&stranger)? {
                        self.close_stranger(&own, stranger)?;
                    }
                }
            }
            seen.push(own);
        }
        Ok(())
    }

    fn ends_a_forward(&self, surface: &SurfaceDetails) -> Result<bool, FarError> {
        if surface.type_name != "tunnel" {
            return Ok(false);
        }
        let asked = json!({"surface_id": surface.surface_id, "method": "info", "args": {}});
        match self.call_while_it_starts("surface.call", asked) {
            Ok(info) => Ok(info["provisioned"] == true),
            Err(error) if error.code == ERR_HOST_UNREACHABLE => Err(error),
            Err(error) => {
                log::warn!(
                    "paneflow-host: the tunnel {} on {} stays open: {}",
                    surface.surface_id,
                    self.label,
                    error.message
                );
                Ok(true)
            }
        }
    }

    pub(super) fn carries_a_forward(&self, own: &OwnWorkspace) -> Result<bool, FarError> {
        for surface in self.list_surfaces(own)? {
            if self.ends_a_forward(&surface)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn list_surfaces(&self, own: &OwnWorkspace) -> Result<Vec<SurfaceDetails>, FarError> {
        const METHOD: &str = "workspace.list_surfaces";
        let listed = self.call(METHOD, json!({"workspace_id": own.id}))?;
        serde_json::from_value::<SurfaceDetailsList>(listed)
            .map(|listed| listed.surfaces)
            .map_err(|error| {
                FarError::not_found(format!("{} listed no surface: {error}", self.label))
            })
    }

    fn surfaces_in(&self, own: &OwnWorkspace) -> Result<Vec<SurfaceDetails>, FarError> {
        match self.list_surfaces(own) {
            Ok(listed) => Ok(listed),
            Err(error) if error.code == ERR_HOST_UNREACHABLE => Err(error),
            Err(error) => {
                log::warn!(
                    "paneflow-host: the surfaces on {} are not compared: {}",
                    self.label,
                    error.message
                );
                Ok(Vec::new())
            }
        }
    }

    fn close_stranger(&self, own: &OwnWorkspace, stranger: SurfaceDetails) -> Result<(), FarError> {
        let surface = stranger.surface_id;
        log::info!(
            "paneflow-host: the surface {surface} on {} belongs to no pane here, and is closed",
            self.label
        );
        let closed = match stranger.session {
            Some(session) => self.stop_terminal(
                &Remote {
                    session,
                    surface: Some(surface),
                    workspace: Some(own.clone()),
                },
                false,
            ),
            None => self
                .link
                .call(
                    "surface.close",
                    json!({"surface_id": surface}),
                    CLOSE_TIMEOUT,
                )
                .is_ok(),
        };
        if !closed && !self.is_connected() {
            return Err(FarError::unreachable(format!(
                "{} did not close the surface {surface}",
                self.label
            )));
        }
        Ok(())
    }
}

pub(super) struct SavedPlace {
    pub(super) host: String,
    pub(super) workspace: OwnWorkspace,
    pub(super) surface: u64,
    pub(super) closing: bool,
}

struct Saved {
    places: Vec<SavedPlace>,
    is_whole: bool,
}

impl Saved {
    fn on(host: &SessionHost) -> Self {
        let mut places = Vec::new();
        let read = records::places(host.home(), &mut places)
            .and_then(|()| blocks::places(host.home(), &mut places));
        if let Err(error) = &read {
            log::warn!("paneflow-host: a saved remote surface cannot be read: {error}");
        }
        Self {
            places,
            is_whole: read.is_ok(),
        }
    }

    fn of<'a>(&'a self, machine: &'a Machine) -> impl Iterator<Item = &'a SavedPlace> {
        self.places
            .iter()
            .filter(|place| place.host == machine.record)
    }
}

impl Machine {
    pub(super) fn tell_it_is_lost(&self, shown: LostRemote<'_>) {
        if let Some(host) = self.serving_host()
            && let Some(lane) = host.worker_lane()
        {
            lane.remote_is_lost(shown);
        }
    }

    pub(super) fn has_saved_places(&self) -> bool {
        self.host.upgrade().is_none_or(|host| {
            let saved = Saved::on(&host);
            !saved.is_whole || saved.of(self).any(|place| !place.closing)
        })
    }
}
