pub(crate) mod availability;
mod bounded;
pub(crate) mod callers;
mod document;
pub(crate) mod file_open;
pub mod files;
mod live;
pub(crate) mod methods;
mod restores;
mod saving;
mod streams;
mod terminal;
pub(crate) mod tunnel;
pub(crate) mod viewer;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use paneflow_api::methods::availability::Availability;
use paneflow_api::methods::events::{ChangedTypes, EventData, EventIds};
use paneflow_api::methods::surface::SurfaceEvent;
use paneflow_api::methods::surface_type::{
    AvailableAction, SurfaceType, SurfaceTypeList, SurfaceVariant,
};
use paneflow_config::schema::{
    ProfileSandbox, SANDBOX_FOLDER_ENV, SANDBOX_REQUEST_ENV, SessionId, SurfaceDefinition,
    TERMINAL_SURFACE,
};
use paneflow_host::drawn::Screen;
use paneflow_host::far::{FarBlock, FarVariant};
use paneflow_host::host::InheritedSandbox;
use paneflow_wire::bytes::EndCode;
use serde_json::{Map, Value};

use crate::authority::Authority;
use crate::registry::ServeError;
use crate::server::Worker;
use crate::structural::inherit_sandbox;
pub use availability::Outage;
use bounded::{Present, Slots};
use callers::Callers;
use live::Instance;
pub(crate) use live::Running;
pub use live::SurfaceHandle;
pub use paneflow_host::worker_lane::SurfaceStream;
pub use restores::Restored;
use restores::UnfinishedRestore;
use saving::{SavedSession, UnreadSession};

const ANNOUNCE_INTERVAL: Duration = Duration::from_secs(1);
const DEADLINE: Duration = Duration::from_secs(30);

#[derive(Clone, Debug)]
pub struct SurfaceCaller {
    pub client_id: Option<String>,
    pub principal: paneflow_api::Principal,
    pub(crate) connection: crate::layout_authority::ConnectionId,
    pub(crate) ticket_issuer: Option<paneflow_host::worker_lane::SurfaceTicketIssuer>,
}

pub(crate) struct SurfaceOrigin {
    pub workspace: Option<u64>,
    pub caller: Option<SurfaceCaller>,
}

pub struct Starting {
    pub surface: u64,
    pub workspace: Option<u64>,
    pub caller: Option<SurfaceCaller>,
    pub definition: SurfaceDefinition,
    pub saved: Option<paneflow_home::held::Folder>,
    pub handle: SurfaceHandle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeftOut {
    Nothing,
    ReadableAgain,
    UnreadableForNow,
    UnreadableForLong,
}

pub trait RunningSurface: Send + Sync {
    fn call(&self, method: &str, _args: Map<String, Value>) -> Result<Value, ServeError> {
        Err(ServeError::internal(format!(
            "the surface declares {method} and does not answer it"
        )))
    }

    fn call_with_caller(
        &self,
        method: &str,
        args: Map<String, Value>,
        _caller: Option<SurfaceCaller>,
    ) -> Result<Value, ServeError> {
        self.call(method, args)
    }

    fn event(&self, _event: &SurfaceEvent) -> Result<bool, ServeError> {
        Ok(false)
    }

    fn actions(&self, declared: Vec<AvailableAction>) -> Vec<AvailableAction> {
        declared
    }

    fn stream(&self, stream: SurfaceStream) {
        stream.bytes.end(EndCode::RefNotFound);
    }

    fn draw(&self, _screen: Screen) -> Result<(), String> {
        Err("this surface draws nothing".into())
    }

    fn save(
        &self,
        _folder: &paneflow_home::held::Folder,
    ) -> Result<bool, crate::surface_states::NotSaved> {
        Ok(false)
    }

    fn committed(&self) {}

    fn left_out(&self) -> LeftOut {
        LeftOut::Nothing
    }

    fn stop(&self) {}

    fn removed(&self) {
        self.stop();
    }
}

struct Inert;

impl RunningSurface for Inert {}

pub trait SurfaceDriver: Send + Sync {
    fn describe(&self) -> SurfaceType;

    fn define(
        &self,
        variant: &SurfaceVariant,
        options: Map<String, Value>,
    ) -> Result<SurfaceDefinition, ServeError> {
        let type_name = variant
            .variant
            .strip_suffix(&format!(".{}", variant.name))
            .unwrap_or(&variant.variant);
        Ok(SurfaceDefinition {
            surface_type: Some(type_name.to_string()),
            variant: Some(variant.name.clone()),
            options: (!options.is_empty()).then_some(options),
            ui: variant.ui.clone(),
            ..SurfaceDefinition::default()
        })
    }

    fn confine(
        &self,
        _sandbox: &InheritedSandbox,
        _definition: SurfaceDefinition,
    ) -> Option<SurfaceDefinition> {
        None
    }

    fn check_call(&self, _method: &str, _args: &Map<String, Value>) -> Result<(), ServeError> {
        Ok(())
    }

    fn api_method(&self, _method: &str) -> Option<&'static str> {
        None
    }

    fn key_action(&self, _method: &str) -> Option<&'static str> {
        None
    }

    fn deadline(&self) -> Duration {
        DEADLINE
    }

    fn answers_a_sandboxed_pane(&self) -> bool {
        true
    }

    fn keep_only(&self, _held: &dyn Fn() -> HashSet<u64>) {}

    fn start(&self, _starting: Starting) -> Result<Arc<dyn RunningSurface>, ServeError> {
        Ok(Arc::new(Inert))
    }
}

#[derive(Clone)]
pub(crate) struct Registered {
    pub(crate) described: Arc<SurfaceType>,
    pub(crate) driver: Arc<dyn SurfaceDriver>,
    pub(crate) outage: Option<Availability>,
    slots: Arc<Slots>,
}

fn sandbox_of(definition: &SurfaceDefinition) -> Result<Option<InheritedSandbox>, ServeError> {
    let Some(env) = &definition.env else {
        return Ok(None);
    };
    let Some(asked) = env.get(SANDBOX_REQUEST_ENV) else {
        return Ok(None);
    };
    let profile = ProfileSandbox::from_request(asked).ok_or_else(|| {
        ServeError::invalid_params(format!("the surface asks for an unknown sandbox {asked:?}"))
    })?;
    Ok(Some(InheritedSandbox {
        profile,
        folder: env
            .get(SANDBOX_FOLDER_ENV)
            .filter(|folder| !folder.is_empty())
            .map(Into::into),
    }))
}

impl Registered {
    fn confine(
        &self,
        sandbox: &InheritedSandbox,
        definition: SurfaceDefinition,
    ) -> Option<SurfaceDefinition> {
        if !self.described.sandbox {
            return None;
        }
        let confined = self.driver.confine(sandbox, definition)?;
        Some(SurfaceDefinition {
            env: inherit_sandbox(Some(sandbox), confined.env.clone()),
            ..confined
        })
    }

    fn startable(&self, definition: SurfaceDefinition) -> Result<SurfaceDefinition, ServeError> {
        let Some(sandbox) = sandbox_of(&definition)? else {
            return Ok(definition);
        };
        self.confine(&sandbox, definition).ok_or_else(|| {
            ServeError::invalid_params(format!(
                "a surface of type {} cannot stay in the sandbox it was created in",
                self.described.name
            ))
        })
    }
}

#[derive(Default)]
struct Types {
    generation: u64,
    registered: Vec<Arc<Registered>>,
    changed: BTreeSet<String>,
    announced: Option<Instant>,
    announcing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Facts {
    pub(crate) type_name: String,
    pub(crate) variant: String,
    pub(crate) label: String,
    pub(crate) ui: Vec<String>,
    pub(crate) drag: Vec<String>,
    pub(crate) drop: Vec<String>,
}

#[derive(Default)]
pub struct Surfaces {
    types: Mutex<Types>,
    live: Mutex<HashMap<u64, Instance>>,
    moved: Condvar,
    panels: Mutex<Vec<(Arc<()>, paneflow_host::drawn::ScreenHandle)>>,
    worker: OnceLock<Weak<Worker>>,
    settling: Mutex<()>,
    present: Arc<Present>,
    pub(crate) callers: Callers,
    streaming: Arc<AtomicUsize>,
    unfinished_restores: Mutex<HashMap<u64, UnfinishedRestore>>,
    remote_outages: Mutex<HashMap<u64, Availability>>,
    remote_blocks: Mutex<HashMap<u64, RemoteBlock>>,
    remote_streams: Mutex<HashMap<u64, streams::OpenStreams>>,
    restored: OnceLock<Restored>,
    saved_sessions: Mutex<HashMap<u64, SavedSession>>,
    unread_sessions: Mutex<HashMap<u64, UnreadSession>>,
    saving_sessions: AtomicBool,
    session_saves: Mutex<()>,
    background_saves: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

struct RemoteBlock {
    block: Option<Arc<FarBlock>>,
    variant: FarVariant,
    host: String,
    session: Option<SessionId>,
    placed: bool,
}

fn check(described: &SurfaceType) -> Result<(), String> {
    let name = &described.name;
    if name.trim().is_empty() || name.contains('.') {
        return Err(format!("{name:?} cannot name a surface type"));
    }
    if described.process != (name == TERMINAL_SURFACE) {
        return Err(format!(
            "the surface type {name} cannot be registered: a surface of type {TERMINAL_SURFACE} is a process, and the server runs no process for another type"
        ));
    }
    if described.variants.is_empty() {
        return Err(format!("the surface type {name} has no variant"));
    }
    for variant in &described.variants {
        if variant.variant != format!("{name}.{}", variant.name) {
            return Err(format!(
                "the variant {} of the surface type {name} must be called {name}.{}",
                variant.variant, variant.name
            ));
        }
    }
    let schemas = described
        .variants
        .iter()
        .filter_map(|variant| variant.options_schema.as_ref())
        .chain(described.api.events.values())
        .chain(
            described
                .api
                .methods
                .values()
                .flat_map(|method| [&method.input_schema, &method.output_schema]),
        );
    for schema in schemas {
        let unknown = paneflow_api::schema::unsupported_keywords(schema);
        if !unknown.is_empty() {
            return Err(format!(
                "a schema of the surface type {name} uses {}, which the server does not check",
                unknown.join(", ")
            ));
        }
    }
    Ok(())
}

impl Surfaces {
    fn remote_blocks(&self) -> MutexGuard<'_, HashMap<u64, RemoteBlock>> {
        self.remote_blocks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn keep_remote_block(
        &self,
        surface: u64,
        block: Option<FarBlock>,
        variant: FarVariant,
        host: String,
        session: Option<SessionId>,
    ) {
        self.remote_blocks().insert(
            surface,
            RemoteBlock {
                block: block.map(Arc::new),
                variant,
                host,
                session,
                placed: false,
            },
        );
    }

    fn remote_block(&self, surface: u64) -> Option<Arc<FarBlock>> {
        self.remote_blocks()
            .get(&surface)
            .and_then(|held| held.block.clone())
    }

    pub(crate) fn offers_remote(&self, surface: &paneflow_layout::Surface) -> bool {
        let definition = &surface.definition;
        self.remote_blocks()
            .get(&surface.id.get())
            .is_some_and(|held| {
                definition.host.as_deref() == Some(held.host.as_str())
                    && definition.session == held.session
                    && held
                        .variant
                        .variant
                        .split_once('.')
                        .is_some_and(|(kind, name)| {
                            definition.type_name() == kind
                                && definition.variant.as_deref() == Some(name)
                        })
            })
    }

    pub fn with(extra: Vec<Arc<dyn SurfaceDriver>>) -> Self {
        let surfaces = Self::default();
        let built_in: [Arc<dyn SurfaceDriver>; 3] = [
            Arc::new(terminal::Terminal),
            Arc::new(document::Document),
            Arc::new(viewer::Viewer::default()),
        ];
        for driver in built_in.into_iter().chain(extra) {
            if let Err(problem) = surfaces.register(driver) {
                log::error!("paneflow-serve: {problem}");
            }
        }
        surfaces.types().changed.clear();
        surfaces
    }

    fn types(&self) -> MutexGuard<'_, Types> {
        self.types.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn register(&self, driver: Arc<dyn SurfaceDriver>) -> Result<String, String> {
        let described = Arc::new(driver.describe());
        check(&described)?;
        let name = described.name.clone();
        let mut types = self.types();
        types.generation += 1;
        types.changed.insert(described.name.clone());
        let entry = Arc::new(Registered {
            described,
            driver,
            outage: None,
            slots: Arc::default(),
        });
        match types
            .registered
            .iter_mut()
            .find(|known| known.described.name == entry.described.name)
        {
            Some(known) => *known = entry,
            None => types.registered.push(entry),
        }
        Ok(name)
    }

    pub(crate) fn serve_for(&self, worker: &Arc<Worker>) {
        let _ = self.worker.set(Arc::downgrade(worker));
    }

    pub fn list(&self) -> SurfaceTypeList {
        let types = self.types();
        SurfaceTypeList {
            generation: types.generation,
            types: types
                .registered
                .iter()
                .map(|known| SurfaceType {
                    availability: known.outage.clone(),
                    ..SurfaceType::clone(&known.described)
                })
                .collect(),
            host_id: paneflow_host::machine::host_id().map(str::to_owned),
        }
    }

    pub(crate) fn get(&self, name: &str) -> Option<Arc<Registered>> {
        self.types()
            .registered
            .iter()
            .find(|known| known.described.name == name)
            .cloned()
    }

    fn keep_only(&self, held: &dyn Fn() -> HashSet<u64>) {
        let drivers: Vec<_> = self
            .types()
            .registered
            .iter()
            .map(|known| Arc::clone(&known.driver))
            .collect();
        for driver in drivers {
            driver.keep_only(held);
        }
    }

    pub(crate) fn is_process(&self, name: &str) -> bool {
        self.get(name).is_some_and(|known| known.described.process)
    }

    pub(crate) fn stays_in(
        &self,
        sandbox: &InheritedSandbox,
        definition: &SurfaceDefinition,
    ) -> bool {
        self.get(definition.type_name())
            .and_then(|known| known.confine(sandbox, definition.clone()))
            .is_some_and(|confined| {
                matches!(
                    (sandbox_of(definition), sandbox_of(&confined)),
                    (Ok(Some(kept)), Ok(Some(wanted))) if kept == wanted
                )
            })
    }

    pub(crate) fn facts(&self, definition: &SurfaceDefinition) -> Facts {
        let name = definition.type_name();
        let known = self.get(name);
        let variant = known.as_ref().and_then(|known| {
            let variants = &known.described.variants;
            match definition.variant.as_deref() {
                Some(asked) => variants.iter().find(|variant| variant.name == asked),
                None => variants.first(),
            }
        });
        let short = definition
            .variant
            .as_deref()
            .or(variant.map(|variant| variant.name.as_str()));
        let given = [&definition.custom_name, &definition.name]
            .into_iter()
            .flatten()
            .find(|given| !given.trim().is_empty());
        Facts {
            type_name: name.to_string(),
            variant: short.map_or_else(|| name.to_string(), |short| format!("{name}.{short}")),
            label: given
                .map(String::as_str)
                .or(short)
                .unwrap_or(name)
                .to_string(),
            ui: match variant {
                Some(variant) if definition.ui.is_empty() => variant.ui.clone(),
                _ => definition.ui.clone(),
            },
            drag: variant.map_or_else(Vec::new, |variant| variant.drag.clone()),
            drop: variant.map_or_else(Vec::new, |variant| variant.drop.clone()),
        }
    }

    pub(crate) fn facts_of(&self, surface: u64, definition: &SurfaceDefinition) -> Facts {
        let mut facts = self.facts(definition);
        if let Some(remote) = self.remote_blocks().get(&surface) {
            facts.drag.clone_from(&remote.variant.drag);
            facts.drop.clone_from(&remote.variant.drop);
        }
        facts
    }

    fn changes_to_announce(&self) -> Announce {
        let mut types = self.types();
        if types.changed.is_empty() || types.announcing {
            return Announce::Nothing;
        }
        let wait = types
            .announced
            .map(|last| ANNOUNCE_INTERVAL.saturating_sub(last.elapsed()))
            .filter(|wait| !wait.is_zero());
        if let Some(wait) = wait {
            types.announcing = true;
            return Announce::After(wait);
        }
        types.announced = Some(Instant::now());
        Announce::Now(ChangedTypes {
            generation: types.generation,
            types: std::mem::take(&mut types.changed).into_iter().collect(),
        })
    }
}

enum Announce {
    Nothing,
    Now(ChangedTypes),
    After(Duration),
}

impl Worker {
    pub(crate) fn confined(
        &self,
        authority: &Authority,
        definition: SurfaceDefinition,
    ) -> Result<SurfaceDefinition, ServeError> {
        let Some(sandbox) = &authority.sandbox else {
            return Ok(definition);
        };
        let type_name = definition.type_name().to_string();
        let confined = self
            .surfaces
            .get(&type_name)
            .and_then(|known| known.confine(sandbox, definition.clone()));
        match confined {
            Some(confined) => Ok(confined),
            None => authority
                .refuse_in_sandbox(&format!("a surface of type {type_name}"))
                .map(|()| definition),
        }
    }

    pub fn register_surface_type(
        self: &Arc<Self>,
        driver: Arc<dyn SurfaceDriver>,
    ) -> Result<(), String> {
        let name = self.surfaces.register(driver)?;
        self.surfaces.try_the_failed_ones_again(&name);
        self.announce_surface_types();
        if !self.settle_surfaces() {
            self.show_availability();
        }
        Ok(())
    }

    pub(crate) fn replace_plugin_surface_types(
        self: &Arc<Self>,
        plugin: &str,
        drivers: Vec<Arc<dyn SurfaceDriver>>,
        before_they_run: impl FnOnce(Vec<String>) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut entries = Vec::new();
        let mut names = BTreeSet::new();
        for driver in drivers {
            let described = Arc::new(driver.describe());
            check(&described)?;
            if !names.insert(described.name.clone()) {
                return Err(format!(
                    "the plugin declares {} more than once",
                    described.name
                ));
            }
            entries.push(Arc::new(Registered {
                described,
                driver,
                outage: None,
                slots: Arc::default(),
            }));
        }
        let old = {
            let types = self.surfaces.types();
            let mut old = Vec::new();
            for entry in &types.registered {
                if entry.described.plugin.as_deref() == Some(plugin) {
                    old.push(entry.described.name.clone());
                } else if names.contains(&entry.described.name) {
                    return Err(format!(
                        "there is already a surface type {}",
                        entry.described.name
                    ));
                }
            }
            old
        };
        for name in &old {
            self.withdraw_surface_type(
                name,
                Outage {
                    reason: "plugin_starting".into(),
                    message: format!("The plugin {plugin} is changing processes."),
                    retry_at: None,
                },
            )?;
        }
        before_they_run(names.iter().cloned().collect())?;
        {
            let mut types = self.surfaces.types();
            types.generation += (old.len() + names.len()) as u64;
            types.changed.extend(names.iter().cloned());
            types.changed.extend(old);
            types
                .registered
                .retain(|entry| entry.described.plugin.as_deref() != Some(plugin));
            types.registered.extend(entries);
        }
        for name in &names {
            self.surfaces.try_the_failed_ones_again(name);
        }
        self.announce_surface_types();
        if !self.settle_surfaces() {
            self.show_availability();
        }
        Ok(())
    }

    fn announce_surface_types(self: &Arc<Self>) {
        match self.surfaces.changes_to_announce() {
            Announce::Nothing => {}
            Announce::Now(changed) => {
                self.events.append(
                    EventIds::default(),
                    &EventData::SurfaceTypesChanged(changed),
                );
            }
            Announce::After(wait) => {
                let worker = Arc::downgrade(self);
                let spawned = std::thread::Builder::new()
                    .name("paneflow-serve-types".into())
                    .spawn(move || {
                        std::thread::sleep(wait);
                        if let Some(worker) = worker.upgrade() {
                            worker.surfaces.types().announcing = false;
                            worker.announce_surface_types();
                        }
                    });
                if let Err(error) = spawned {
                    self.surfaces.types().announcing = false;
                    log::warn!("paneflow-serve: cannot announce the surface types: {error}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_changes_during_an_announcement_wait_are_reported_together() {
        let surfaces = Surfaces::default();
        {
            let mut types = surfaces.types();
            types.generation = 1;
            types.changed.insert("ledger".into());
        }
        assert!(matches!(surfaces.changes_to_announce(), Announce::Now(_)));
        {
            let mut types = surfaces.types();
            types.generation += 1;
            types.changed.insert("notes".into());
        }
        assert!(matches!(surfaces.changes_to_announce(), Announce::After(_)));
        {
            let mut types = surfaces.types();
            types.generation += 2;
            types.changed.insert("notes".into());
            types.changed.insert("worklog".into());
            assert!(types.announcing);
        }
        assert!(matches!(surfaces.changes_to_announce(), Announce::Nothing));
        {
            let mut types = surfaces.types();
            types.announcing = false;
            types.announced = None;
        }
        let Announce::Now(changes) = surfaces.changes_to_announce() else {
            panic!("the pending changes are announced");
        };
        assert_eq!(changes.generation, 4);
        assert_eq!(changes.types, ["notes", "worklog"]);
    }

    struct Ledger;

    impl SurfaceDriver for Ledger {
        fn describe(&self) -> SurfaceType {
            SurfaceType {
                name: "plugin_ledger".into(),
                title: "Ledger".into(),
                description: "Keeps a ledger.".into(),
                plugin: Some("ledger".into()),
                variants: vec![SurfaceVariant {
                    name: "plain".into(),
                    variant: "plugin_ledger.plain".into(),
                    title: "Ledger".into(),
                    description: "An empty ledger.".into(),
                    ..SurfaceVariant::default()
                }],
                ..SurfaceType::default()
            }
        }
    }

    #[test]
    fn a_plugin_is_said_to_run_before_its_surfaces_do() {
        let home = tempfile::tempdir().expect("a temporary home");
        let host = crate::test_host::host(home.path());
        let running = crate::worker::open_with_build_id(
            &host,
            "test-build".to_string(),
            crate::worker::Launching::default(),
        )
        .expect("the worker opens");
        let worker = running.worker();
        let shown = || {
            let types = worker.surfaces.list().types;
            let ledger = types.into_iter().find(|kind| kind.name == "plugin_ledger");
            ledger.map(|kind| kind.availability.map(|now| now.reason))
        };
        let starting = Some(Some("plugin_starting".to_string()));

        for before in [None, starting.clone()] {
            let mut said = false;
            worker
                .replace_plugin_surface_types("ledger", vec![Arc::new(Ledger)], |names| {
                    assert_eq!(names, ["plugin_ledger"]);
                    assert_eq!(shown(), before);
                    said = true;
                    Ok(())
                })
                .expect("the types of the plugin");
            assert!(said);
            assert_eq!(shown(), Some(None));
        }

        let refused = worker.replace_plugin_surface_types("ledger", vec![Arc::new(Ledger)], |_| {
            Err("the server stopped".into())
        });
        assert_eq!(refused, Err("the server stopped".to_string()));
        assert_eq!(shown(), starting);
    }
}
