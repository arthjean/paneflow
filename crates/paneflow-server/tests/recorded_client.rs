#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use paneflow_api::history::{EventMessage, History, Layouts, Revision};
use paneflow_api::methods::events::client_events;
use paneflow_wire::client::{Control, Opened};
use paneflow_wire::link::{Link, LinkHello};
use serde_json::{Map, Value, json};

use crate::network_plugins::{fixture, open_from, packaged_server};
use crate::one_server::{control, serve};
use crate::public_api::{Server, call_filling_a_message, start_server_with};

const PATIENCE: Duration = Duration::from_secs(30);
const LONGEST_WITHOUT_READING: Duration = Duration::from_secs(5);
const RECORDING: &str = include_str!("fixtures/client_revision_2.json");
const INIT_LUA: &str = "\
paneflow.action{ name = 'dev_layout', title = 'Dev layout', args = { file = 'string' }, run = function(ctx, args) return { file = args and args.file } end }
paneflow.action{ name = 'slow', title = 'Slow', run = function() paneflow.sleep(1.5) return 'done' end }
paneflow.action{ name = 'broken', title = 'Broken', run = function() error('it broke') end }
paneflow.bind('ctrl-alt-b', 'broken')
paneflow.bind('ctrl-alt-x', 'no_such_action')
";
fn type_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(number) if number.is_f64() => "number",
        Value::Number(_) => "integer",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn differs(at: &str, expected: &dyn std::fmt::Display, value: &Value) -> Result<(), String> {
    Err(format!("{at}: recorded {expected}, now {value}"))
}

const METHODS_WITHOUT_A_SUCCESS: &[(&str, &str)] = &[
    (
        "client.dispatch_action",
        "only a window answers it, through client.perform, and only for the client that started the run",
    ),
    (
        "client.list_actions",
        "only a window answers it, through client.perform, whose recording holds its result",
    ),
    (
        "layout.adopt",
        "the server refuses it: it holds the layout, so no client hands one over",
    ),
    (
        "layout.lease_ids",
        "the server refuses it: it assigns every id itself",
    ),
    (
        "system.counters",
        "only a window answers it, through client.perform, whose recording holds its result",
    ),
    (
        "worker.shutdown",
        "a worker inside the server refuses it; server.shutdown stops both",
    ),
];
const EVENTS_NEVER_HEARD: &[(&str, &str)] = &[
    (
        "agent.follow/end",
        "ends the stream of a client that fell too far behind or of a worker that stops, when the connection closes too",
    ),
    (
        "event_dropped",
        "replaces an event above the message limit, which no recorded action reaches",
    ),
    (
        "events.follow/end",
        "ends the stream of a client that fell too far behind or of a worker that stops, when the connection closes too",
    ),
    (
        "prompt.follow/end",
        "ends the stream of a client that fell too far behind or of a worker that stops, when the connection closes too",
    ),
];

type Seen = BTreeSet<String>;

#[derive(Default)]
struct Fields {
    records: Map<String, Value>,
    varies: Seen,
    seen: Seen,
}

fn same_shape(
    shape: &Value,
    value: &Value,
    at: &str,
    fields_met: &mut Fields,
) -> Result<(), String> {
    match shape {
        Value::String(expected) if expected.starts_with('&') => {
            let name = &expected[1..];
            let record = fields_met.records[name].clone();
            same_shape(&record, value, name, fields_met).map_err(|change| format!("{at}: {change}"))
        }
        Value::String(expected) => match expected.strip_prefix('=') {
            Some(constant) if value == constant => Ok(()),
            Some(_) => differs(at, expected, value),
            None => {
                let found = type_of(value);
                let matches = expected.split('|').any(|name| {
                    name == "any" || name == found || (name == "number" && found == "integer")
                });
                if matches {
                    Ok(())
                } else {
                    differs(at, expected, value)
                }
            }
        },
        Value::Array(item) => match value {
            Value::Array(values) => values
                .iter()
                .try_for_each(|value| same_shape(&item[0], value, &format!("{at}/*"), fields_met)),
            Value::Null if item.len() > 1 => Ok(()),
            _ => differs(at, &"an array", value),
        },
        Value::Object(shape) => {
            if value.is_null() && shape.contains_key("?null") {
                return Ok(());
            }
            let Value::Object(fields) = value else {
                return differs(at, &"an object", value);
            };
            same_fields(shape, fields, at, fields_met)
        }
        _ => panic!("an unknown shape at {at}: {shape}"),
    }
}

fn same_fields(
    shape: &Map<String, Value>,
    fields: &Map<String, Value>,
    at: &str,
    fields_met: &mut Fields,
) -> Result<(), String> {
    for tag in ["type", "kind"] {
        if let Some(variants) = shape.get(&format!("@{tag}")) {
            let name = fields.get(tag).and_then(Value::as_str).unwrap_or_default();
            let variant = variants
                .get(name)
                .ok_or_else(|| format!("{at}/{tag}: {name:?} was never recorded"))?;
            return same_shape(
                variant,
                &json!(fields),
                &format!("{at}<{name}>"),
                fields_met,
            );
        }
    }
    if let Some(entry) = shape.get("*") {
        return fields
            .iter()
            .try_for_each(|(_, value)| same_shape(entry, value, &format!("{at}/*"), fields_met));
    }
    for (name, value) in fields {
        let known = shape
            .get(name)
            .or_else(|| shape.get(&format!("{name}?")))
            .ok_or_else(|| format!("{at}/{name}: a field the client never received, {value}"))?;
        let at = format!("{at}/{name}");
        same_shape(known, value, &at, fields_met)?;
        fields_met.seen.insert(at);
    }
    shape
        .keys()
        .filter(|name| !name.ends_with('?') && *name != "?null" && !fields.contains_key(*name))
        .find(|name| !fields_met.varies.contains(&format!("{at}/{name}")))
        .map_or(Ok(()), |name| {
            Err(format!("{at}/{name}: the field is gone"))
        })
}

fn optional_fields(shape: &Value, at: &str, found: &mut Seen) {
    match shape {
        Value::Array(item) => optional_fields(&item[0], &format!("{at}/*"), found),
        Value::Object(shape) => {
            for (name, shape) in shape {
                if name == "@type" || name == "@kind" {
                    for (variant, shape) in shape.as_object().unwrap() {
                        optional_fields(shape, &format!("{at}<{variant}>"), found);
                    }
                    continue;
                }
                let at = format!("{at}/{}", name.trim_end_matches('?'));
                if name.ends_with('?') && shape != "any" {
                    found.insert(at.clone());
                }
                optional_fields(shape, &at, found);
            }
        }
        _ => {}
    }
}

fn event_name(payload: &Value) -> String {
    let kind = payload["type"].as_str().unwrap_or_default();
    payload["payload"]["type"]
        .as_str()
        .map_or_else(|| kind.to_owned(), |inner| format!("{kind}/{inner}"))
}

const IDENTIFIERS: [&str; 4] = ["workspace_id", "tab_id", "pane_id", "surface_id"];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Place {
    workspace: u64,
    tab: u64,
    pane: u64,
    surface: u64,
    focused: bool,
}

struct LayoutWitness {
    control: Box<Control>,
    places: BTreeSet<Place>,
    looks: Vec<Look>,
    logged: HashMap<u64, Value>,
}

#[derive(Default)]
struct Look {
    held: BTreeSet<u64>,
    focused: BTreeSet<(u64, u64)>,
}

struct Named {
    event: Value,
    answered_between: Option<(usize, usize)>,
}

impl LayoutWitness {
    fn open(server: &Server) -> Self {
        let newest = paneflow_api::history::API_REVISION;
        let hello = paneflow_wire::client::hello(newest, newest, None);
        let opened = Control::open(&server.endpoint(), &hello, PATIENCE).unwrap();
        let Opened::Welcome(mut control) = opened else {
            panic!("the server refused its own revision");
        };
        let follow = json!({"method": "events.follow", "params": {}});
        let following = control.call("client.follow", follow).unwrap();
        assert!(following["error"].is_null(), "{following}");
        Self {
            control,
            places: BTreeSet::new(),
            looks: Vec::new(),
            logged: HashMap::new(),
        }
    }

    fn read_the_log(&mut self) {
        self.control.call("system.ping", json!({})).unwrap();
        self.control.set_timeout(Duration::from_millis(1));
        while let Ok(mut event) = self.control.event() {
            let logged = event["payload"]["payload"].take();
            if let Some(seq) = logged["seq"].as_u64() {
                self.logged.insert(seq, logged);
            }
        }
    }

    fn tells_the_log(&self, event: &Value) -> bool {
        let Some(seq) = event["seq"].as_u64() else {
            return true;
        };
        self.logged.get(&seq).is_some_and(|logged| {
            event["pane_id"] == logged["slot_id"]
                && ["workspace_id", "tab_id", "surface_id"]
                    .iter()
                    .all(|field| event.get(field) == logged.get(field))
        })
    }

    fn look(&mut self) {
        let answer = self.control.call("layout.view", json!({})).unwrap();
        let mut look = Look::default();
        let id = |value: &Value| value.as_u64().unwrap();
        for workspace in answer["payload"]["view"]["state"]["workspaces"]
            .as_array()
            .unwrap()
        {
            for tab in workspace["tabs"].as_array().unwrap() {
                let mut panes = Vec::new();
                panes_under(&tab["root"], &mut panes);
                for layer in tab["floating"].as_array().into_iter().flatten() {
                    panes_under(&layer["root"], &mut panes);
                }
                if let Some(slot) = tab["focused"].as_u64() {
                    look.focused.insert((id(&tab["id"]), slot));
                }
                for pane in panes {
                    let place = Place {
                        workspace: id(&workspace["id"]),
                        tab: id(&tab["id"]),
                        pane: id(&pane["slot"]),
                        surface: id(&pane["surface"]["id"]),
                        focused: tab["focused"] == pane["slot"],
                    };
                    look.held.extend([place.pane, place.surface]);
                    self.places.insert(place);
                }
            }
        }
        self.looks.push(look);
    }

    fn knows(&self, event: &Value, answered_between: Option<(usize, usize)>) -> bool {
        let named = |field: &str| event[field].as_u64();
        let kind = event["type"].as_str().unwrap();
        let subject = if kind.starts_with("pane.") {
            "pane_id"
        } else {
            "surface_id"
        };
        let Some(subject) = named(subject) else {
            return false;
        };
        let around =
            answered_between.map(|(asked, answered)| (&self.looks[asked], &self.looks[answered]));
        let lived = around.is_none_or(|(before, after)| match kind.rsplit('.').next().unwrap() {
            "created" => !before.held.contains(&subject) && after.held.contains(&subject),
            "closed" => before.held.contains(&subject) && !after.held.contains(&subject),
            "focused" => after
                .focused
                .contains(&(named("tab_id").unwrap_or_default(), subject)),
            _ => true,
        });
        lived
            && self.tells_the_log(event)
            && self.places.iter().any(|place| {
                let ids = [place.workspace, place.tab, place.pane, place.surface];
                IDENTIFIERS
                    .iter()
                    .zip(ids)
                    .all(|(field, id)| event.get(field).is_none_or(|named| *named == id))
                    && (kind != "pane.focused" || place.focused)
            })
    }
}

fn panes_under<'a>(node: &'a Value, found: &mut Vec<&'a Value>) {
    if node["kind"] == "pane" {
        found.push(node);
    }
    found.extend(node["panes"].as_array().into_iter().flatten());
    for child in node["children"].as_array().into_iter().flatten() {
        panes_under(&child["node"], found);
    }
}

fn names_a_pane(event: &Value) -> bool {
    event["type"]
        .as_str()
        .is_some_and(|kind| kind.starts_with("pane.") || kind.starts_with("surface."))
}

struct Recorded {
    control: Box<Control>,
    unheard: Vec<(String, Value)>,
}

struct Replay<'a> {
    server: &'a Server,
    project: &'a Path,
    recording: Value,
    clients: BTreeMap<String, Recorded>,
    methods: HashMap<u64, String>,
    asked_at: HashMap<u64, usize>,
    names: HashMap<String, Value>,
    device: Option<paneflow_host::pairing::Pending>,
    changes: BTreeSet<String>,
    fields: Fields,
    speaks: Option<u32>,
    heard: Vec<Value>,
    witness: LayoutWitness,
    named: Vec<Named>,
    read_at: Instant,
}

impl Replay<'_> {
    fn new<'a>(server: &'a Server, project: &'a Path) -> Replay<'a> {
        let recording: Value = serde_json::from_str(RECORDING).unwrap();
        let varies = recording["varies"].as_object().unwrap().keys();
        let fields = Fields {
            records: recording["records"].as_object().unwrap().clone(),
            varies: varies.cloned().collect(),
            seen: Seen::new(),
        };
        Replay {
            server,
            project,
            recording,
            fields,
            clients: BTreeMap::new(),
            methods: HashMap::new(),
            asked_at: HashMap::new(),
            names: HashMap::new(),
            device: None,
            changes: BTreeSet::new(),
            speaks: None,
            heard: Vec::new(),
            witness: LayoutWitness::open(server),
            named: Vec::new(),
            read_at: Instant::now(),
        }
    }

    fn remember(&mut self, event: &Value, answered_between: Option<(usize, usize)>) {
        if names_a_pane(event) {
            self.named.push(Named {
                event: event.clone(),
                answered_between,
            });
        }
    }

    fn compare(&mut self, subject: &str, client: &str, shape: &Value, value: &Value) {
        if let Err(change) = same_shape(shape, value, subject, &mut self.fields) {
            self.changes.insert(format!("{client}: {change}"));
        }
    }

    fn learn(&mut self, step: &Value, value: &Value) {
        for (at, name) in step["names"].as_object().into_iter().flatten() {
            let named = value
                .pointer(at)
                .unwrap_or_else(|| panic!("nothing at {at} in {value} for {step}"));
            self.names
                .insert(name.as_str().unwrap().to_owned(), named.clone());
        }
    }

    fn live(&self, value: &Value) -> Value {
        match value {
            Value::Object(fields) => fields
                .iter()
                .map(|(name, value)| (name.clone(), self.live(value)))
                .collect::<Map<_, _>>()
                .into(),
            Value::Array(items) => items.iter().map(|item| self.live(item)).collect(),
            Value::String(text) if text == "@project" => json!(self.project),
            Value::String(text) if text == "@pid" => json!(std::process::id()),
            Value::String(text) if text == "@later" => json!(u32::MAX),
            Value::String(text) if text == "@declare" => json!(DECLARE),
            Value::String(text) if text.starts_with('@') => self.names[text].clone(),
            other => other.clone(),
        }
    }

    fn open(&mut self, client: &str, recorded: &Value) {
        let recorded_revision = recorded["api_revision"].as_u64().unwrap();
        let mut hello = paneflow_wire::client::hello(
            self.speaks
                .unwrap_or_else(|| u32::try_from(recorded_revision).unwrap()),
            u32::try_from(recorded["api_min_revision"].as_u64().unwrap()).unwrap(),
            None,
        );
        hello["client"]["kind"] = recorded["kind"].clone();
        hello["client"]["actions"] = recorded["actions"].clone();
        let opened = Control::open(&self.server.endpoint(), &hello, PATIENCE).unwrap();
        let Opened::Welcome(control) = opened else {
            panic!("the server refused the recorded {client}");
        };
        let client = client.to_owned();
        let unheard = Vec::new();
        self.clients.insert(client, Recorded { control, unheard });
    }

    fn receive(&mut self, client: &str) -> std::io::Result<()> {
        let recorded = self.clients.get_mut(client).unwrap();
        let mut event = recorded.control.event()?;
        let payload = event["payload"].take();
        self.heard.push(payload.clone());
        let name = event_name(&payload);
        recorded
            .unheard
            .push((name.clone(), payload["payload"].clone()));
        self.remember(&payload["payload"], None);
        match self.recording["events"].get(&name).cloned() {
            Some(shape) => self.compare(&name, client, &shape, &payload["payload"]),
            None => {
                self.changes
                    .insert(format!("{name}: an event the client never received"));
            }
        }
        Ok(())
    }

    fn hear(&mut self, client: &str, step: &Value) {
        let name = step["event"].as_str().unwrap();
        let expected = self.live(&step["with"]);
        let is_awaited = |heard: &str, payload: &Value| {
            let mut with = expected.as_object().into_iter().flatten();
            heard == name && with.all(|(at, value)| payload.pointer(at) == Some(value))
        };
        let deadline = Instant::now() + PATIENCE;
        loop {
            let unheard = &mut self.clients.get_mut(client).unwrap().unheard;
            if let Some(at) = unheard
                .iter()
                .position(|(heard, payload)| is_awaited(heard, payload))
            {
                let (_, payload) = unheard.remove(at);
                return self.learn(step, &payload);
            }
            if Instant::now() > deadline || self.receive(client).is_err() {
                panic!(
                    "{client} no longer hears {step}; changes so far: {:#?}",
                    self.changes
                );
            }
        }
    }

    fn keep_every_client_reading(&mut self) {
        for client in self.clients.keys().cloned().collect::<Vec<_>>() {
            let timeout = Duration::from_millis(1);
            self.clients
                .get_mut(&client)
                .unwrap()
                .control
                .set_timeout(timeout);
            while self.receive(&client).is_ok() {}
            self.clients
                .get_mut(&client)
                .unwrap()
                .control
                .set_timeout(PATIENCE);
        }
        self.read_at = Instant::now();
    }

    fn step(&mut self, step: &Value) {
        if self.read_at.elapsed() > LONGEST_WITHOUT_READING {
            self.keep_every_client_reading();
        }
        let client = step["client"].as_str().unwrap();
        if step["event"].is_null() {
            self.witness.look();
        }
        if step["hello"].is_object() {
            return self.open(client, &step["hello"]);
        }
        if step["event"].is_string() {
            return self.hear(client, step);
        }
        if step["device"].is_string() {
            let link = self.live(&step["device"]);
            let device = paneflow_host::pairing::Device::generate().unwrap();
            self.device = Some(device.begin(link.as_str().unwrap(), "Laptop").unwrap());
            return;
        }
        if let Some(paired) = step["paired"].as_bool() {
            let home = tempfile::tempdir().unwrap();
            let decided = self.device.take().unwrap().wait(home.path());
            assert_eq!(decided.is_ok(), paired);
            return;
        }
        if let Some(id) = step["send"].as_u64() {
            let method = step["method"].as_str().unwrap();
            self.methods.insert(id, method.to_owned());
            self.asked_at.insert(id, self.witness.looks.len() - 1);
            let params = self.live(&step["params"]);
            let control = &mut self.clients.get_mut(client).unwrap().control;
            return control
                .send_request_with_id(&id.to_string(), method, params)
                .unwrap();
        }
        let control = &mut self.clients.get_mut(client).unwrap().control;
        if step["welcome"].is_object() {
            let welcome = control.welcome.clone();
            self.compare("welcome", client, &step["welcome"], &welcome);
            return self.learn(step, &welcome);
        }
        let id = step["answer"].as_u64().unwrap();
        let method = self.methods[&id].clone();
        let answer = control
            .response(&id.to_string())
            .unwrap_or_else(|error| panic!("{method} {id} has no answer: {error}"));
        let caller = format!("{client} {id}");
        if step["error"].is_null() && answer["error"].is_null() {
            self.compare(&method, &caller, &step["shape"], &answer["payload"]);
            let known = match self.speaks {
                Some(_) => History::shipped().down_result(
                    &Layouts::default(),
                    2,
                    &method,
                    answer["payload"].clone(),
                ),
                None => answer["payload"].clone(),
            };
            self.learn(step, &known);
            let between = (self.asked_at[&id], self.witness.looks.len());
            for event in answer["payload"]["events"].as_array().into_iter().flatten() {
                self.remember(event, Some(between));
            }
        } else if step["error"] == answer["error"]["code"] {
            self.compare(&method, &caller, &step["shape"], &answer["error"]);
        } else {
            self.changes.insert(format!(
                "{caller}: {method} recorded error {}, now {answer}",
                step["error"]
            ));
        }
    }

    fn check_the_identifiers(&mut self) {
        let mut shifted_in: BTreeSet<(&str, &str)> = BTreeSet::new();
        for Named {
            event,
            answered_between,
        } in &self.named
        {
            let kind = event["type"].as_str().unwrap();
            if !event["pane_id"].is_u64() || !self.witness.knows(event, *answered_between) {
                self.changes
                    .insert(format!("{kind}: it names no such object, {event}"));
            }
            for field in IDENTIFIERS {
                let Some(id) = event[field].as_u64() else {
                    continue;
                };
                let mut shifted = event.clone();
                shifted[field] = json!(id + 1);
                assert!(
                    !self.witness.knows(&shifted, *answered_between),
                    "{field} shifted by one goes unnoticed: {event}"
                );
                shifted_in.insert((kind, field));
            }
        }
        for kind in [
            "pane.created",
            "pane.closed",
            "pane.focused",
            "surface.created",
            "surface.closed",
            "surface.renamed",
        ] {
            assert!(
                shifted_in.contains(&(kind, "pane_id")),
                "the replay never checked the pane of {kind}"
            );
        }
    }

    fn drain(&mut self) {
        for client in self.clients.keys().cloned().collect::<Vec<_>>() {
            let control = &mut self.clients.get_mut(&client).unwrap().control;
            control.call("system.ping", json!({})).unwrap();
            control.set_timeout(Duration::from_millis(1));
            while self.receive(&client).is_ok() {}
        }
    }

    fn finish(mut self) -> BTreeSet<String> {
        self.drain();
        self.witness.look();
        self.witness.read_the_log();
        self.check_the_identifiers();
        let mut recorded = self.fields.varies.clone();
        let events = self.recording["events"].as_object().unwrap();
        for (name, shape) in events.iter().chain(&self.fields.records) {
            optional_fields(shape, name, &mut recorded);
        }
        for step in self.recording["steps"].as_array().unwrap() {
            if let Some(id) = step["answer"].as_u64() {
                optional_fields(&step["shape"], &self.methods[&id], &mut recorded);
            }
        }
        for field in self.recording["fleeting"].as_object().unwrap().keys() {
            assert!(recorded.remove(field), "{field} is not an optional field");
        }
        for field in recorded.difference(&self.fields.seen) {
            self.changes
                .insert(format!("{field}: the optional field never came"));
        }
        self.changes
    }
}

#[cfg(windows)]
const DECLARE: &str = r".\declare.cmd";
#[cfg(unix)]
const DECLARE: &str = ". ./declare.sh";

#[cfg(windows)]
fn write_declare_script(project: &Path) {
    let script = "@echo off\r\n\
        echo \x1b]0;recorded title\x07\r\n\
        echo \x07\x1b]7;file:///C:/\x07\x1b]7501;state=working\x1b\\\r\n\
        set /p wait=\r\n\
        echo \x1b]7501;state=done\x1b\\\r\n\
        set /p wait=\r\n\
        exit 3\r\n";
    std::fs::write(project.join("declare.cmd"), script).unwrap();
}

#[cfg(unix)]
fn write_declare_script(project: &Path) {
    let script = "printf '\\033]0;recorded title\\007\\007\\033]7;file://localhost/\\007'\n\
        printf '\\033]7501;state=working\\007'\n\
        read -r wait\n\
        printf '\\033]7501;state=done\\007'\n\
        read -r wait\n\
        exit 3\n";
    std::fs::write(project.join("declare.sh"), script).unwrap();
}

#[cfg(windows)]
fn shell_that_names_its_terminal(_: &Path) -> PathBuf {
    "cmd.exe".into()
}

#[cfg(unix)]
fn shell_that_names_its_terminal(tools: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let shell = tools.join("sh");
    let script = "#!/bin/sh\nprintf '\\033]0;/bin/sh\\007'\nexec /bin/sh \"$@\"\n";
    std::fs::write(&shell, script).unwrap();
    std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
    shell
}

fn wait_for_the_configuration(server: &Server) {
    let hello = paneflow_wire::client::hello(2, 1, None);
    let Opened::Welcome(mut control) = Control::open(&server.endpoint(), &hello, PATIENCE).unwrap()
    else {
        panic!("the server refused a revision 2 client");
    };
    let deadline = Instant::now() + PATIENCE;
    while !control.call("config.status", json!({})).unwrap()["payload"]["loaded_at_ms"].is_u64() {
        assert!(Instant::now() < deadline, "init.lua never finished loading");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn write_codex_limits(codex: &Path) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let day = codex.join("sessions/2026/12/23");
    std::fs::create_dir_all(&day).unwrap();
    let used = json!({
        "type": "event_msg",
        "payload": {"type": "token_count", "info": null, "rate_limits": {
            "limit_id": "codex",
            "primary": {
                "used_percent": 12.5,
                "window_minutes": 10_080,
                "resets_at": now.as_secs() + 86_400,
            },
            "secondary": null,
            "plan_type": "free",
        }},
    });
    let rollout = day.join("rollout-2026-12-23T10-00-00-a.jsonl");
    std::fs::write(rollout, format!("{used}\n")).unwrap();
}

struct Stage {
    server: Server,
    project: tempfile::TempDir,
    _agents: tempfile::TempDir,
    _tools: tempfile::TempDir,
    _home: tempfile::TempDir,
}

fn recorded_stage() -> Stage {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    let shell = shell_that_names_its_terminal(tools.path());
    let config = json!({
        "default_shell": shell,
        "shell_integration": false,
        "terminal": {"program_resume": {"accept_elevated": true}},
        "server": {"pairing": {"listen": ["127.0.0.1:0"]}},
    });
    std::fs::write(home.path().join("paneflow.json"), config.to_string()).unwrap();
    std::fs::write(home.path().join("init.lua"), INIT_LUA).unwrap();
    write_declare_script(project.path());
    let agents = tempfile::tempdir().unwrap();
    let (codex, claude) = (agents.path().join("codex"), agents.path().join("claude"));
    write_codex_limits(&codex);
    let server = start_server_with(
        home.path(),
        &[
            ("CODEX_HOME", &codex),
            ("CLAUDE_CONFIG_DIR", &claude),
            (
                "PANEFLOW_TEST_LAUNCH_RESPONSE_BUDGET_MS",
                Path::new("25000"),
            ),
        ],
    );
    wait_for_the_configuration(&server);
    Stage {
        server,
        project,
        _agents: agents,
        _tools: tools,
        _home: home,
    }
}

#[test]
fn the_recorded_revision_2_client_gets_every_answer_and_event_in_the_shape_it_knows() {
    let stage = recorded_stage();
    let mut replay = Replay::new(&stage.server, stage.project.path());
    let steps = replay.recording["steps"].as_array().unwrap().clone();
    for step in &steps {
        replay.step(step);
    }
    let changes = replay.finish();
    assert!(
        changes.is_empty(),
        "the revision 2 client no longer understands the server; translate these changes in \
         crates/paneflow-api/src/history: {changes:#?}"
    );
}

const EVENTS_OF_A_LOST_STREAM: &[&str] =
    &["agent.follow/end", "events.follow/end", "prompt.follow/end"];

const EVENTS_THAT_NEED_ANOTHER_CLIENT_OR_A_SCRIPT: &[&str] = &[
    "client_call_requested",
    "client_connection_changed",
    "client_disconnected",
    "client_script_events_dropped",
    "client_script_stopped",
];

const EVENTS_THAT_ANSWER_A_MOUSE_GESTURE: &[&str] = &[
    "surface_event/terminal.selection_copied",
    "surface_event/terminal.url_clicked",
];

const EVENTS_OF_A_TYPE_THE_SERVER_DOES_NOT_SHIP: &[&str] = &[
    "events.follow/surface.emitted",
    "surface.emitted/surface.emitted",
];

fn event_until(control: &mut Control, heard: &mut Vec<Value>, wanted: &str) -> Value {
    let deadline = Instant::now() + PATIENCE;
    loop {
        assert!(Instant::now() < deadline, "no {wanted} event arrived");
        let Ok(mut event) = control.event() else {
            continue;
        };
        let payload = event["payload"].take();
        heard.push(payload.clone());
        if payload["type"] == wanted {
            return payload["payload"].clone();
        }
    }
}

fn report_a_resume_reorder_workspaces_and_overflow_an_event(
    server: &Server,
    project: &Path,
) -> Vec<Value> {
    let hello = paneflow_wire::client::hello(paneflow_api::history::API_REVISION, 1, None);
    let Opened::Welcome(mut control) = Control::open(&server.endpoint(), &hello, PATIENCE).unwrap()
    else {
        panic!("the server refused a client of the newest revision");
    };
    let call = |control: &mut Control, method: &str, params: Value| {
        let answer = control.call(method, params).unwrap();
        assert!(answer["error"].is_null(), "{method}: {answer}");
        answer["payload"].clone()
    };
    let everything = json!({"event_scope": "all"});
    call(&mut control, "workspace.attach_all", everything);
    let log = json!({"method": "events.follow", "params": {}});
    call(&mut control, "client.follow", log);
    let mut heard = Vec::new();
    let Opened::Welcome(leaving) = Control::open(&server.endpoint(), &hello, PATIENCE).unwrap()
    else {
        panic!("the server refused another client of the newest revision");
    };
    leaving.close();
    event_until(&mut control, &mut heard, "client_left");
    let [_, last] = ["first", "last"].map(|name| {
        let new = json!({"name": name, "cwd": project});
        call(&mut control, "workspace.create", new);
        let created = event_until(&mut control, &mut heard, "workspace.created");
        assert_eq!(created["data"]["title"], name, "{created}");
        created["workspace_id"].as_u64().unwrap()
    });
    let fixture = env!("CARGO_BIN_EXE_paneflow-session-fixture");
    let reporting =
        json!({"cwd": project, "command": format!("{fixture} resume-report report:nvim")});
    let layout = json!({"type": "pane", "surfaces": [reporting]});
    let new = json!({"name": "resumable", "cwd": project, "layout": layout});
    call(&mut control, "workspace.create", new);
    let resumable = loop {
        let logged = event_until(&mut control, &mut heard, "events.follow");
        if logged["type"] == "terminal.program_resume_changed" {
            break logged;
        }
    };
    assert_eq!(resumable["data"]["reason"], "report", "{resumable}");
    let applied = call(
        &mut control,
        "layout.apply",
        json!({"op": {"op": "reorder_workspace", "workspace": last, "to": 0}}),
    );
    let listed = applied["events"].as_array().unwrap();
    assert!(
        listed
            .iter()
            .any(|event| event["type"] == "workspace.moved"),
        "{applied}"
    );
    let moved = event_until(&mut control, &mut heard, "workspace.moved");
    assert_eq!(moved["workspace_id"], last);
    let listening = format!(
        "{} listen 127.0.0.1:0",
        env!("CARGO_BIN_EXE_paneflow-session-fixture")
    );
    call(
        &mut control,
        "workspace.create",
        json!({"name": "listening", "cwd": project, "layout": {
            "type": "pane", "surfaces": [{"cwd": project, "command": listening}],
        }}),
    );
    for stream in ["surface_event", "events.follow"] {
        let told = |event: &Value| {
            event["type"] == stream && event["payload"]["type"] == "terminal.ports_changed"
        };
        while !heard.iter().any(told) {
            event_until(&mut control, &mut heard, stream);
        }
    }
    let announcing = format!("{fixture} emit \"52;c;Y29weQ==\" \"9;built\" \"9;4;1;40\"");
    call(
        &mut control,
        "workspace.create",
        json!({"name": "announcing", "cwd": project, "layout": {
            "type": "pane", "surfaces": [{"cwd": project, "command": announcing}],
        }}),
    );
    for kind in [
        "terminal.clipboard_written",
        "terminal.desktop_notification",
        "terminal.progress_report",
    ] {
        for stream in ["surface_event", "events.follow"] {
            let told = |event: &Value| event["type"] == stream && event["payload"]["type"] == kind;
            while !heard.iter().any(told) {
                event_until(&mut control, &mut heard, stream);
            }
        }
    }
    let added = call_filling_a_message(&mut control, "layout.apply", |drawn_by| {
        let page = json!({"surface_type": "document", "path": "a", "ui": [drawn_by]});
        json!({"ops": [{"op": "create_detached", "workspace": last,
            "surface": {"id": 1_u64 << 52, "definition": page}}]})
    });
    assert_eq!(added["error"]["code"], "too_large", "{}", added["error"]);
    let dropped_types = [(); 2].map(|()| {
        let dropped = event_until(&mut control, &mut heard, "event_dropped");
        assert_eq!(dropped["payload_type"], "surface.created", "{dropped}");
        assert_eq!(dropped["workspace_id"], last, "{dropped}");
        assert!(dropped["size"].as_u64() > Some(1024 * 1024), "{dropped}");
        dropped["event_type"].as_str().unwrap().to_owned()
    });
    assert_eq!(
        BTreeSet::from(dropped_types),
        BTreeSet::from(["events.follow", "surface.created"].map(str::to_owned))
    );
    heard
}

fn declare_plugins_and_enable_the_tailnet_node() -> Vec<Value> {
    let home = tempfile::tempdir().unwrap();
    let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
    let config = json!({"default_shell": shell, "shell_integration": false});
    std::fs::write(home.path().join("paneflow.json"), config.to_string()).unwrap();
    let (_package, executable) = packaged_server(true);
    fixture(home.path());
    let _server = serve(home.path(), &executable, &[]);
    drop(control(home.path()));
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let hello = paneflow_wire::client::hello(paneflow_api::history::API_REVISION, 1, None);
    let Opened::Welcome(mut control) = Control::open(&endpoint, &hello, PATIENCE).unwrap() else {
        panic!("the server refused a client of the newest revision");
    };
    let call = |control: &mut Control, method: &str, params: Value| {
        let answer = control.call(method, params).unwrap();
        assert!(answer["error"].is_null(), "{method}: {answer}");
    };
    let new = json!({"name": "listening", "cwd": home.path()});
    call(&mut control, "workspace.create", new);
    let everything = json!({"event_scope": "all"});
    call(&mut control, "workspace.attach_all", everything);
    let log = json!({"method": "events.follow", "params": {}});
    call(&mut control, "client.follow", log);
    std::fs::write(
        home.path().join("init.lua"),
        "paneflow.surface_type{ name = 'blank', draw = function() end }\n",
    )
    .unwrap();
    call(&mut control, "config.reload", json!({}));
    let mut heard = Vec::new();
    event_until(&mut control, &mut heard, "surface_types_changed");
    call(&mut control, "surface.create", json!({"variant": "blank"}));
    std::fs::write(home.path().join("init.lua"), "").unwrap();
    call(&mut control, "config.reload", json!({}));
    assert!(open_from(home.path(), "fixture://sign-in").is_err());
    call(&mut control, "server.tailscale.enable", json!({}));
    for kind in [
        "surface.availability_changed",
        "plugins_changed",
        "surface_types_changed",
        "network_plugins_changed",
        "tailscale_status_changed",
    ] {
        for stream in [kind, "events.follow"] {
            let told = |event: &Value| event["type"] == stream && event["payload"]["type"] == kind;
            while !heard.iter().any(told) {
                event_until(&mut control, &mut heard, stream);
            }
        }
    }
    heard
}

#[test]
fn every_event_a_client_receives_is_in_api_help_and_matches_its_schema() {
    let stage = recorded_stage();
    let help = paneflow_wire::client::get(&stage.server.endpoint(), "/api/help", PATIENCE).unwrap();
    let help = help.json().unwrap();
    let schemas: BTreeMap<String, Value> = help["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| {
            let name = event["name"].as_str().unwrap().to_owned();
            (name, paneflow_api::schema::closed(&event["payload"]))
        })
        .collect();
    let mut replay = Replay::new(&stage.server, stage.project.path());
    replay.speaks = Some(paneflow_api::history::API_REVISION);
    let steps = replay.recording["steps"].as_array().unwrap().clone();
    for step in &steps {
        replay.step(step);
    }
    replay.drain();
    let mut received = std::mem::take(&mut replay.heard);
    received.extend(report_a_resume_reorder_workspaces_and_overflow_an_event(
        &stage.server,
        stage.project.path(),
    ));
    received.extend(declare_plugins_and_enable_the_tailnet_node());
    let mut wrong = BTreeSet::new();
    for event in &received {
        let kind = event["type"].as_str().unwrap();
        match schemas.get(kind) {
            None => {
                wrong.insert(format!("{kind}: absent from /api/help"));
            }
            Some(schema) => {
                if let Err(violation) = paneflow_api::schema::validate(schema, &event["payload"]) {
                    let name = event_name(event);
                    wrong.insert(format!("{name}: {} in {event}", violation.message));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    let heard: BTreeSet<String> = received.iter().map(event_name).collect();
    let declared: BTreeSet<String> = client_events()
        .map(|(kind, inner)| {
            let inner = inner.map_or(json!({}), |inner| json!({"type": inner}));
            event_name(&json!({"type": kind, "payload": inner}))
        })
        .collect();
    let silent: BTreeSet<&str> = declared.difference(&heard).map(String::as_str).collect();
    let expected = [
        EVENTS_OF_A_LOST_STREAM,
        EVENTS_THAT_ANSWER_A_MOUSE_GESTURE,
        EVENTS_OF_A_TYPE_THE_SERVER_DOES_NOT_SHIP,
        EVENTS_THAT_NEED_ANOTHER_CLIENT_OR_A_SCRIPT,
    ];
    assert_eq!(silent, expected.concat().into_iter().collect());
}

fn revision_2_methods() -> BTreeSet<String> {
    let history = History::shipped();
    let catalog = paneflow_api::catalog().unwrap();
    catalog
        .iter()
        .filter(|descriptor| descriptor.is_published())
        .map(|descriptor| descriptor.spec.name)
        .filter(|name| history.method_since(name) <= 2)
        .map(str::to_owned)
        .collect()
}

fn revision_2_events() -> BTreeSet<String> {
    let history = History::shipped();
    let layouts = Layouts::default();
    client_events()
        .filter_map(|(kind, inner)| {
            let kind = kind.to_owned();
            let payload = inner.map_or(json!({}), |inner| json!({"type": inner}));
            history.down_event(&layouts, 2, EventMessage { kind, payload })
        })
        .map(|event| event_name(&json!({"type": event.kind, "payload": event.payload})))
        .collect()
}

fn assert_recorded_or_explained(
    published: &BTreeSet<String>,
    recorded: &BTreeSet<String>,
    never_recorded: &[(&str, &str)],
) {
    let explained: BTreeSet<_> = never_recorded
        .iter()
        .map(|(name, _)| (*name).to_owned())
        .collect();
    let missing: BTreeSet<_> = published.difference(recorded).cloned().collect();
    assert_eq!(missing, explained);
}

#[test]
fn the_recording_holds_a_success_of_every_method_and_every_event_of_revision_2() {
    let recording: Value = serde_json::from_str(RECORDING).unwrap();
    let steps = recording["steps"].as_array().unwrap();
    let mut asked = HashMap::new();
    let mut answered = BTreeSet::new();
    let mut heard = BTreeSet::new();
    for step in steps {
        if let Some(id) = step["send"].as_u64() {
            let followed = (step["method"] == "client.follow").then(|| &step["params"]["method"]);
            let methods = [Some(&step["method"]), followed];
            asked.insert(id, methods.map(|name| name.and_then(Value::as_str)));
        } else if let Some(id) = step["answer"].as_u64()
            && step["error"].is_null()
        {
            answered.extend(asked[&id].into_iter().flatten().map(str::to_owned));
        } else if let Some(event) = step["event"].as_str() {
            heard.insert(event.to_owned());
        }
    }
    let frozen: BTreeSet<String> = serde_json::from_value(recording["methods"].clone()).unwrap();
    assert_eq!(revision_2_methods(), frozen);
    assert_recorded_or_explained(&revision_2_methods(), &answered, METHODS_WITHOUT_A_SUCCESS);
    assert_recorded_or_explained(&revision_2_events(), &heard, EVENTS_NEVER_HEARD);
}

#[test]
fn a_client_newer_than_the_server_speaks_the_common_revision() {
    let home = tempfile::tempdir().unwrap();
    let server = start_server_with(home.path(), &[]);
    let open = |newest| {
        let hello = paneflow_wire::client::hello(newest, 1, None);
        match Control::open(&server.endpoint(), &hello, PATIENCE).unwrap() {
            Opened::Welcome(control) => control,
            _ => panic!("the server refused a client that speaks 1 to {newest}"),
        }
    };
    let served = paneflow_api::history::API_REVISION;
    let mut newer = open(served + 5);
    assert_eq!(newer.welcome["api_revision"], served);
    let answer = newer.call("client.keymap", json!({})).unwrap();
    assert!(answer["payload"].is_object(), "{answer}");

    let mut hello = LinkHello::new("app", "newer-client", "9");
    hello.history = History::new(
        1,
        served,
        vec![Revision {
            added_methods: &["future.method"],
            ..Revision::new(served + 1)
        }],
    )
    .unwrap();
    let link = Link::open(&server.endpoint(), hello, |_, _| {}).unwrap();
    let refused = link.call("future.method", json!({}), PATIENCE).unwrap_err();
    assert_eq!(refused.code, "revision_too_low");
    link.close();

    let mut older = open(1);
    let refused = older.call("client.keys", json!({})).unwrap();
    assert_eq!(refused["error"]["code"], "revision_too_low");
}
