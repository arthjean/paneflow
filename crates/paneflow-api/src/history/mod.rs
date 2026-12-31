mod aimed_input;
mod announcements;
mod answered_pings;
mod apple_diagnostics;
mod arrangement;
mod availability;
mod client_scripts;
mod client_server_names;
mod data_streams;
mod detached_surfaces;
mod dropped_flags;
mod embedded_tailscale;
mod empty_workspace;
mod event_schemas;
mod file_browser;
mod file_open;
mod file_viewer;
mod files;
mod grouped_input;
mod groups;
mod held_notifications;
mod host_edits;
mod key_actions;
mod key_modes;
mod layout_guards;
mod layout_limits;
mod layouts;
mod listed_detached;
mod machines;
mod moved_surfaces;
mod navigation;
mod network_details;
mod network_plugins;
mod open_pages;
mod pairing;
mod pairing_relay;
mod pending_launches;
mod plugin_lifecycle;
mod pointer_input;
mod ports;
mod program_records;
mod prompt_responder;
mod remote_surfaces;
mod remote_terminal_retry;
mod repeated_takes;
mod retry_keys;
mod saved_layout;
mod server_selection;
pub mod server_surfaces;
mod sleeping_terminals;
mod surface_drag;
mod surface_plugins;
mod surface_types;
mod targets;
mod terminal_files;
mod terminal_launch;
mod terminal_launch_options;
mod terminal_reads;
mod tunnels;
mod undo_closes;
mod viewer_open;

use serde_json::Value;

pub use layouts::{Layout, Layouts, Place, SharedLayouts};

pub const API_REVISION: u32 = open_pages::REVISION;
pub const CLOSE_EMPTY_WORKSPACE_REVISION: u32 = empty_workspace::REVISION;
pub const TUNNEL_REVISION: u32 = tunnels::REVISION;
pub const TERMINAL_LAUNCH_OPTIONS_REVISION: u32 = terminal_launch_options::REVISION;
pub const KEY_ACTIONS_REVISION: u32 = key_actions::REVISION;
pub const PAIRING_REVISION: u32 = pairing::REVISION;
pub const REMOTE_SURFACES_REVISION: u32 = remote_surfaces::REVISION;
pub const DETACHED_SURFACES_REVISION: u32 = detached_surfaces::REVISION;
pub const SURFACE_TYPES_REVISION: u32 = surface_types::REVISION;
pub const SERVER_SELECTION_REVISION: u32 = server_selection::REVISION;
pub const PROGRAM_RECORDS_REVISION: u32 = program_records::REVISION;
pub const DATA_STREAMS_REVISION: u32 = data_streams::REVISION;
pub const MACHINES_REVISION: u32 = machines::REVISION;
pub const TERMINAL_FILES_REVISION: u32 = terminal_files::REVISION;
pub const RETRY_KEYS_REVISION: u32 = retry_keys::REVISION;
pub const PENDING_LAUNCHES_REVISION: u32 = pending_launches::REVISION;
pub const ANSWERED_PINGS_REVISION: u32 = answered_pings::REVISION;
pub const API_MIN_REVISION: u32 = 1;
const FLOATING_PANES_REVISION: u32 = 2;
const PRIVATE_PROMPTS_REVISION: u32 = 5;
const FLOATING_OPS: &[&str] = &[
    "float_pane",
    "open_floating",
    "dock_pane",
    "place_layer",
    "raise_layer",
    "minimize_layer",
    "show_layer",
    "close_layer",
];

#[derive(Debug, Clone, PartialEq)]
pub struct EventMessage {
    pub kind: String,
    pub payload: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ErrorMessage {
    pub code: String,
    pub message: String,
    pub status: u16,
    pub data: Option<Value>,
}

pub type SuccessRefusal = fn(&str, &Value) -> Option<ErrorMessage>;
pub type ErrorRewrite = fn(&str, ErrorMessage) -> ErrorMessage;
pub type Rewrite = fn(&Layouts, &str, Value) -> Value;
pub type EventRewrite = fn(&Layouts, EventMessage) -> Option<EventMessage>;
pub type Requires = fn(&str, &Value) -> bool;

#[derive(Clone, Copy)]
pub struct Revision {
    pub number: u32,
    pub added_methods: &'static [&'static str],
    pub added_events: &'static [&'static str],
    pub renamed_events: &'static [&'static str],
    pub requires: Requires,
    pub up: Rewrite,
    pub down_success: SuccessRefusal,
    pub down_result: Rewrite,
    pub down_error_data: Rewrite,
    pub down_error: ErrorRewrite,
    pub down_event: EventRewrite,
}

impl Revision {
    pub const fn new(number: u32) -> Self {
        Self {
            number,
            added_methods: &[],
            added_events: &[],
            renamed_events: &[],
            requires: |_, _| false,
            up: unchanged,
            down_success: |_, _| None,
            down_result: unchanged,
            down_error_data: unchanged,
            down_error: |_, error| error,
            down_event: |_, event| Some(event),
        }
    }

    fn older_answer(
        &self,
        layouts: &Layouts,
        method: &str,
        answer: Result<Value, Box<ErrorMessage>>,
    ) -> Result<Value, Box<ErrorMessage>> {
        match answer {
            Ok(result) => match (self.down_success)(method, &result) {
                Some(refusal) => Err(Box::new(refusal)),
                None => Ok((self.down_result)(layouts, method, result)),
            },
            Err(error) => Err(Box::new(self.older_error(layouts, method, *error))),
        }
    }

    fn older_error(
        &self,
        layouts: &Layouts,
        method: &str,
        mut error: ErrorMessage,
    ) -> ErrorMessage {
        error.data = error
            .data
            .map(|data| (self.down_error_data)(layouts, method, data));
        (self.down_error)(method, error)
    }

    fn adds_event(&self, event: &EventMessage) -> bool {
        let followed = event.payload.get("type").and_then(Value::as_str);
        std::iter::once(event.kind.as_str())
            .chain(followed)
            .any(|name| self.added_events.contains(&name))
    }
}

impl std::fmt::Debug for Revision {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Revision")
            .field("number", &self.number)
            .field("added_methods", &self.added_methods)
            .field("added_events", &self.added_events)
            .finish_non_exhaustive()
    }
}

fn unchanged(_: &Layouts, _: &str, value: Value) -> Value {
    value
}

fn items_mut<'a>(value: &'a mut Value, field: &str) -> impl Iterator<Item = &'a mut Value> {
    value
        .get_mut(field)
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
}

fn applies_an_op_of(ops: &[&str], method: &str, payload: &Value) -> bool {
    let is_one = |value: &Value| value["op"].as_str().is_some_and(|op| ops.contains(&op));
    method == "layout.apply"
        && (is_one(&payload["op"])
            || payload["ops"]
                .as_array()
                .is_some_and(|ops| ops.iter().any(is_one)))
}

fn uses_floating_panes(method: &str, payload: &Value) -> bool {
    applies_an_op_of(FLOATING_OPS, method, payload)
}

fn uses_private_prompts(method: &str, payload: &Value) -> bool {
    let follows_secrets = |params: &Value| {
        params["kinds"]
            .as_array()
            .is_some_and(|kinds| kinds.iter().any(|kind| kind == "secret"))
    };
    match method {
        "prompt.request" => payload["kind"] == "secret" || payload["private"] == true,
        "prompt.follow" => follows_secrets(payload),
        "client.follow" => {
            payload["method"] == "prompt.follow" && follows_secrets(&payload["params"])
        }
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoCommonRevision {
    pub client_min: u32,
    pub client_newest: u32,
    pub server_min: u32,
    pub server_newest: u32,
}

impl std::fmt::Display for NoCommonRevision {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let side = if self.client_newest < self.server_min {
            "update the client"
        } else {
            "update the server"
        };
        write!(
            formatter,
            "no common API revision: the client speaks {} to {}, the server speaks {} to {}; {side}",
            self.client_min, self.client_newest, self.server_min, self.server_newest
        )
    }
}

impl std::error::Error for NoCommonRevision {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidHistory(pub String);

impl std::fmt::Display for InvalidHistory {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for InvalidHistory {}

#[derive(Debug, Clone)]
pub struct History {
    min: u32,
    base: u32,
    revisions: Vec<Revision>,
}

impl History {
    pub fn shipped() -> Self {
        Self {
            min: API_MIN_REVISION,
            base: 1,
            revisions: vec![
                Revision {
                    added_methods: &["client.keys"],
                    requires: uses_floating_panes,
                    ..Revision::new(FLOATING_PANES_REVISION)
                },
                event_schemas::revision(),
                groups::revision(),
                Revision {
                    requires: uses_private_prompts,
                    ..Revision::new(PRIVATE_PROMPTS_REVISION)
                },
                machines::revision(),
                surface_types::revision(),
                key_modes::revision(),
                arrangement::revision(),
                retry_keys::revision(),
                program_records::revision(),
                server_surfaces::revision(),
                data_streams::revision(),
                detached_surfaces::revision(),
                ports::revision(),
                saved_layout::revision(),
                pairing::revision(),
                terminal_reads::revision(),
                client_scripts::revision(),
                availability::revision(),
                layout_limits::revision(),
                undo_closes::revision(),
                pointer_input::revision(),
                remote_surfaces::revision(),
                announcements::revision(),
                grouped_input::revision(),
                navigation::revision(),
                sleeping_terminals::revision(),
                server_selection::revision(),
                repeated_takes::revision(),
                listed_detached::revision(),
                targets::revision(),
                files::revision(),
                moved_surfaces::revision(),
                terminal_files::revision(),
                answered_pings::revision(),
                client_server_names::revision(),
                pairing_relay::revision(),
                surface_plugins::revision(),
                terminal_launch::revision(),
                plugin_lifecycle::revision(),
                file_browser::revision(),
                file_viewer::revision(),
                remote_terminal_retry::revision(),
                network_plugins::revision(),
                file_open::revision(),
                embedded_tailscale::revision(),
                tunnels::revision(),
                terminal_launch_options::revision(),
                empty_workspace::revision(),
                surface_drag::revision(),
                network_details::revision(),
                prompt_responder::revision(),
                layout_guards::revision(),
                key_actions::revision(),
                host_edits::revision(),
                apple_diagnostics::revision(),
                viewer_open::revision(),
                pending_launches::revision(),
                aimed_input::revision(),
                held_notifications::revision(),
                dropped_flags::revision(),
                open_pages::revision(),
            ],
        }
    }

    pub fn new(min: u32, base: u32, revisions: Vec<Revision>) -> Result<Self, InvalidHistory> {
        if min > base {
            return Err(InvalidHistory(format!(
                "the oldest revision {min} is newer than the base revision {base}"
            )));
        }
        for (offset, revision) in revisions.iter().enumerate() {
            let expected = base + 1 + offset as u32;
            if revision.number != expected {
                return Err(InvalidHistory(format!(
                    "revision {} follows revision {} instead of {expected}",
                    revision.number,
                    expected - 1
                )));
            }
        }
        Ok(Self {
            min,
            base,
            revisions,
        })
    }

    pub const fn min(&self) -> u32 {
        self.min
    }

    pub fn newest(&self) -> u32 {
        self.revisions
            .last()
            .map_or(self.base, |revision| revision.number)
    }

    pub fn negotiate(&self, client_min: u32, client_newest: u32) -> Result<u32, NoCommonRevision> {
        let chosen = client_newest.min(self.newest());
        if client_min > client_newest || chosen < client_min.max(self.min) {
            return Err(NoCommonRevision {
                client_min,
                client_newest,
                server_min: self.min,
                server_newest: self.newest(),
            });
        }
        Ok(chosen)
    }

    pub fn event_since(&self, event: &str) -> u32 {
        self.revisions
            .iter()
            .find(|revision| {
                revision.added_events.contains(&event) || revision.renamed_events.contains(&event)
            })
            .map_or(self.min, |revision| revision.number)
    }

    pub fn method_since(&self, method: &str) -> u32 {
        self.revisions
            .iter()
            .find(|revision| revision.added_methods.contains(&method))
            .map_or(self.min, |revision| revision.number)
    }

    pub fn request_since(&self, method: &str, payload: &Value) -> u32 {
        let followed = (method == "client.follow")
            .then(|| payload["method"].as_str())
            .flatten();
        self.revisions
            .iter()
            .filter(|revision| (revision.requires)(method, payload))
            .map(|revision| revision.number)
            .chain(followed.map(|stream| self.method_since(stream)))
            .fold(self.method_since(method), u32::max)
    }

    pub fn translates(&self, revision: u32) -> bool {
        revision < self.newest()
    }

    fn above(&self, revision: u32) -> impl DoubleEndedIterator<Item = &Revision> {
        self.revisions
            .iter()
            .filter(move |candidate| candidate.number > revision)
    }

    pub fn up(&self, layouts: &Layouts, from: u32, method: &str, payload: Value) -> Value {
        self.above(from).fold(payload, |payload, revision| {
            (revision.up)(layouts, method, payload)
        })
    }

    pub fn down_result(&self, layouts: &Layouts, to: u32, method: &str, result: Value) -> Value {
        self.above(to).rev().fold(result, |result, revision| {
            (revision.down_result)(layouts, method, result)
        })
    }

    pub fn down_error(
        &self,
        layouts: &Layouts,
        to: u32,
        method: &str,
        error: ErrorMessage,
    ) -> ErrorMessage {
        self.above(to).rev().fold(error, |error, revision| {
            revision.older_error(layouts, method, error)
        })
    }

    pub fn down_answer(
        &self,
        layouts: &Layouts,
        to: u32,
        method: &str,
        answer: Result<Value, Box<ErrorMessage>>,
    ) -> Result<Value, Box<ErrorMessage>> {
        self.above(to).rev().fold(answer, |answer, revision| {
            revision.older_answer(layouts, method, answer)
        })
    }

    pub fn down_event(
        &self,
        layouts: &Layouts,
        to: u32,
        event: EventMessage,
    ) -> Option<EventMessage> {
        self.above(to).rev().try_fold(event, |event, revision| {
            if revision.adds_event(&event) {
                return None;
            }
            (revision.down_event)(layouts, event)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rename(from: &str, to: &str, mut value: Value) -> Value {
        if let Some(fields) = value.as_object_mut()
            && let Some(moved) = fields.remove(from)
        {
            fields.insert(to.to_string(), moved);
        }
        value
    }

    fn event(kind: &str, payload: Value) -> EventMessage {
        EventMessage {
            kind: kind.to_string(),
            payload,
        }
    }

    fn renames_label_to_title(_: &Layouts, method: &str, payload: Value) -> Value {
        if method == "demo.rename" {
            rename("label", "title", payload)
        } else {
            payload
        }
    }

    fn renames_title_to_label(_: &Layouts, method: &str, value: Value) -> Value {
        if method == "demo.rename" {
            rename("title", "label", value)
        } else {
            value
        }
    }

    fn renames_title_to_name(_: &Layouts, method: &str, payload: Value) -> Value {
        if method == "demo.rename" {
            rename("title", "name", payload)
        } else {
            payload
        }
    }

    fn calls_the_event_by_its_old_name(
        layouts: &Layouts,
        message: EventMessage,
    ) -> Option<EventMessage> {
        if message.kind != "demo.titled" {
            return Some(message);
        }
        Some(event(
            "demo.labeled",
            renames_title_to_label(layouts, "demo.rename", message.payload),
        ))
    }

    fn calls_the_error_by_its_old_code(_: &str, error: ErrorMessage) -> ErrorMessage {
        if error.code != "name_taken" {
            return error;
        }
        ErrorMessage {
            code: "conflict".into(),
            status: 400,
            ..error
        }
    }

    fn two_shape_changes() -> History {
        History::new(
            1,
            1,
            vec![
                Revision {
                    added_methods: &["demo.added"],
                    added_events: &["demo.appeared"],
                    up: renames_label_to_title,
                    down_result: renames_title_to_label,
                    down_error_data: renames_title_to_label,
                    down_error: calls_the_error_by_its_old_code,
                    down_event: calls_the_event_by_its_old_name,
                    ..Revision::new(2)
                },
                Revision {
                    up: renames_title_to_name,
                    ..Revision::new(3)
                },
            ],
        )
        .unwrap()
    }

    #[test]
    fn the_shipped_history_keeps_revision_one_and_negotiates_floating_panes() {
        let history = History::shipped();
        assert_eq!((history.min(), history.newest()), (1, API_REVISION));
        assert_eq!(history.negotiate(1, 1), Ok(1));
        assert_eq!(history.negotiate(1, API_REVISION + 5), Ok(API_REVISION));
        assert_eq!(history.negotiate(1, 2), Ok(2));
        assert_eq!(history.method_since("session.list"), 1);
        assert_eq!(history.method_since("client.keys"), 2);
        assert_eq!(history.event_since("slot.created"), groups::REVISION);
        assert_eq!(
            history.event_since("surface.emitted"),
            surface_types::REVISION
        );
        assert_eq!(history.event_since("pane.created"), 1);
        assert_eq!(
            history.request_since("layout.apply", &json!({"ops": [{"op": "float_pane"}]})),
            2
        );
        for (method, params, since) in [
            ("prompt.request", json!({"kind": "secret"}), 5),
            (
                "prompt.request",
                json!({"kind": "pick", "private": true}),
                5,
            ),
            ("prompt.request", json!({"kind": "input"}), 1),
            ("prompt.follow", json!({"kinds": ["input", "secret"]}), 5),
            ("prompt.follow", json!({"kinds": ["input", "pick"]}), 1),
        ] {
            assert_eq!(history.request_since(method, &params), since, "{params}");
            if method == "prompt.follow" {
                let followed = json!({"method": method, "params": params});
                assert_eq!(history.request_since("client.follow", &followed), since);
            }
        }
        assert_eq!(
            history.request_since("layout.apply", &json!({"op": {"op": "place_layer"}})),
            2
        );
        assert_eq!(
            history.request_since("layout.apply", &json!({"ops": [{"op": "focus_pane"}]})),
            1
        );
    }

    #[test]
    fn negotiation_picks_the_newest_common_revision_or_names_the_side_to_update() {
        let history = two_shape_changes();
        assert_eq!(history.negotiate(1, 2), Ok(2));
        assert_eq!(history.negotiate(2, 9), Ok(3));
        let old_client = history.negotiate(0, 0).unwrap_err();
        assert!(
            old_client.to_string().contains("update the client"),
            "{old_client}"
        );
        assert!(old_client.to_string().contains("0 to 0"), "{old_client}");
        assert!(old_client.to_string().contains("1 to 3"), "{old_client}");
        let new_client = history.negotiate(5, 9).unwrap_err();
        assert!(
            new_client.to_string().contains("update the server"),
            "{new_client}"
        );
    }

    #[test]
    fn rewrites_apply_each_revision_in_order_up_and_in_reverse_down() {
        let history = two_shape_changes();
        let layouts = Layouts::default();
        let up = |from, payload| history.up(&layouts, from, "demo.rename", payload);
        assert_eq!(up(1, json!({"label": "x"})), json!({"name": "x"}));
        assert_eq!(up(2, json!({"title": "x"})), json!({"name": "x"}));
        assert_eq!(up(3, json!({"name": "x"})), json!({"name": "x"}));
        assert_eq!(
            history.down_result(&layouts, 1, "demo.rename", json!({"title": "x"})),
            json!({"label": "x"})
        );
        let refused = |code: &str, status, data| ErrorMessage {
            code: code.into(),
            message: "the name is taken".into(),
            status,
            data: Some(data),
        };
        let taken = refused("name_taken", 409, json!({"title": "x"}));
        assert_eq!(
            history.down_error(&layouts, 1, "demo.rename", taken.clone()),
            refused("conflict", 400, json!({"label": "x"}))
        );
        assert_eq!(
            history.down_error(&layouts, 2, "demo.rename", taken.clone()),
            taken
        );
        let titled = event("demo.titled", json!({"title": "x"}));
        assert_eq!(
            history.down_event(&layouts, 1, titled.clone()),
            Some(event("demo.labeled", json!({"label": "x"})))
        );
        assert_eq!(
            history.down_event(&layouts, 3, titled.clone()),
            Some(titled)
        );
        assert_eq!(history.method_since("demo.added"), 2);
    }

    #[test]
    fn an_event_added_later_stays_hidden_however_it_is_delivered() {
        let history = two_shape_changes();
        let layouts = Layouts::default();
        for message in [
            event("demo.appeared", json!({})),
            event("events.follow", json!({"type": "demo.appeared"})),
            event("surface_event", json!({"type": "demo.appeared"})),
        ] {
            assert_eq!(history.down_event(&layouts, 1, message.clone()), None);
            assert_eq!(
                history.down_event(&layouts, 2, message.clone()),
                Some(message)
            );
        }
    }

    #[test]
    fn following_a_stream_needs_the_revision_that_added_the_stream() {
        let history = two_shape_changes();
        let since =
            |stream: &str| history.request_since("client.follow", &json!({"method": stream}));
        assert_eq!(since("demo.added"), 2);
        assert_eq!(since("events.follow"), 1);
    }

    #[test]
    fn a_history_whose_revisions_skip_a_number_is_refused() {
        assert!(History::new(1, 1, vec![Revision::new(3)]).is_err());
    }
}
