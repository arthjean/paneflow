use std::sync::{LazyLock, OnceLock};

use gpui::Context;
use paneflow_api::methods::host::PERFORM_ACTIONS;
use paneflow_api::{Descriptor, Gate, Gates, Method, Reply, Spec};
use serde_json::Value;

use super::{IpcReply, JsonRpcError};
use crate::PaneFlowApp;

pub(crate) struct Call<'a, P> {
    pub(crate) params: P,
    pub(crate) raw: &'a Value,
}

type AppHandler =
    Box<dyn Fn(&mut PaneFlowApp, &Value, &mut Context<PaneFlowApp>) -> IpcReply + Send + Sync>;

type InlineHandler = Box<dyn Fn(&Value) -> Value + Send + Sync>;

enum Serve {
    Inline(InlineHandler),
    App(AppHandler),
}

pub(crate) struct Entry {
    descriptor: Descriptor,
    schema: OnceLock<Value>,
    serve: Serve,
}

impl Entry {
    pub(crate) fn spec(&self) -> &Spec {
        &self.descriptor.spec
    }

    pub(crate) fn validate(&self, params: &Value) -> Result<(), JsonRpcError> {
        let schema = self.schema.get_or_init(|| self.descriptor.params_schema());
        paneflow_api::schema::validate(schema, params)
            .map_err(|violation| JsonRpcError::invalid_params(violation.message))
    }
}

fn decode<P: serde::de::DeserializeOwned>(raw: &Value) -> Result<P, JsonRpcError> {
    P::deserialize(raw)
        .map_err(|error| JsonRpcError::invalid_params(format!("invalid params: {error}")))
}

pub(crate) fn gate_refusal(gate: Gate, gates: Gates) -> Option<JsonRpcError> {
    gate.closed_refusal(&gates)
        .map(JsonRpcError::method_not_enabled)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RegistryError {
    Undeclared(&'static str),
    Duplicate(&'static str),
    WrongReply {
        method: &'static str,
        declared: Reply,
        registered: Reply,
    },
    Unserved(&'static str),
    NotPerformed(&'static str),
    GatedOffTheAppThread(&'static str),
}

fn queued_methods() -> impl Iterator<Item = &'static str> {
    PERFORM_ACTIONS
        .iter()
        .map(|(_, method)| *method)
        .filter(|method| *method != crate::control_link::COUNTERS_METHOD)
}

pub(crate) struct Registry {
    entries: Vec<Entry>,
}

#[derive(Default)]
pub(crate) struct RegistryBuilder {
    entries: Vec<(Entry, Reply)>,
}

impl RegistryBuilder {
    fn push<M: Method>(mut self, registered: Reply, serve: Serve) -> Self {
        self.entries.push((
            Entry {
                descriptor: Descriptor::of::<M>(),
                schema: OnceLock::new(),
                serve,
            },
            registered,
        ));
        self
    }

    pub(crate) fn inline<M: Method>(self, answer: fn(Call<'_, M::Params>) -> Value) -> Self {
        self.push::<M>(
            Reply::Inline,
            Serve::Inline(Box::new(move |raw| match decode::<M::Params>(raw) {
                Ok(params) => answer(Call { params, raw }),
                Err(error) => error.into_value(),
            })),
        )
    }

    fn app<M: Method>(
        self,
        registered: Reply,
        handler: fn(&mut PaneFlowApp, Call<'_, M::Params>, &mut Context<PaneFlowApp>) -> IpcReply,
    ) -> Self {
        self.push::<M>(
            registered,
            Serve::App(Box::new(move |app, raw, cx| {
                match decode::<M::Params>(raw) {
                    Ok(params) => handler(app, Call { params, raw }, cx),
                    Err(error) => IpcReply::Ready(error.into_value()),
                }
            })),
        )
    }

    pub(crate) fn deferred<M: Method>(
        self,
        handler: fn(&mut PaneFlowApp, Call<'_, M::Params>, &mut Context<PaneFlowApp>) -> IpcReply,
    ) -> Self {
        self.app::<M>(Reply::Deferred, handler)
    }

    pub(crate) fn asynchronous<M: Method>(
        self,
        handler: fn(&mut PaneFlowApp, Call<'_, M::Params>, &mut Context<PaneFlowApp>) -> IpcReply,
    ) -> Self {
        self.app::<M>(Reply::Async, handler)
    }

    pub(crate) fn build(self) -> Result<Registry, RegistryError> {
        let catalog =
            paneflow_api::catalog().map_err(|duplicate| RegistryError::Duplicate(duplicate.0))?;
        let mut entries: Vec<Entry> = Vec::with_capacity(self.entries.len());
        for (entry, registered) in self.entries {
            let name = entry.spec().name;
            if catalog.get(name).is_none() {
                return Err(RegistryError::Undeclared(name));
            }
            if entries.iter().any(|held| held.spec().name == name) {
                return Err(RegistryError::Duplicate(name));
            }
            if !queued_methods().any(|queued| queued == name) {
                return Err(RegistryError::NotPerformed(name));
            }
            let gate_is_checked = matches!(entry.serve, Serve::App(_));
            if !gate_is_checked && entry.spec().gate != Gate::Open {
                return Err(RegistryError::GatedOffTheAppThread(name));
            }
            if entry.spec().reply != registered {
                return Err(RegistryError::WrongReply {
                    method: name,
                    declared: entry.spec().reply,
                    registered,
                });
            }
            entries.push(entry);
        }
        let order = catalog.names();
        for name in queued_methods() {
            if !entries.iter().any(|entry| entry.spec().name == name) {
                return Err(RegistryError::Unserved(name));
            }
        }
        entries.sort_by_key(|entry| order.iter().position(|name| *name == entry.spec().name));
        Ok(Registry { entries })
    }
}

impl Registry {
    pub(crate) fn builder() -> RegistryBuilder {
        RegistryBuilder::default()
    }

    pub(crate) fn get(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.spec().name == name)
    }

    #[cfg(test)]
    pub(crate) fn method_names(&self) -> Vec<&'static str> {
        self.entries.iter().map(|entry| entry.spec().name).collect()
    }

    pub(crate) fn serve(
        &self,
        app: &mut PaneFlowApp,
        method: &str,
        params: &Value,
        gates: Gates,
        cx: &mut Context<PaneFlowApp>,
    ) -> IpcReply {
        let Some(entry) = self.get(method) else {
            return IpcReply::Ready(
                JsonRpcError::method_not_found(format!("Method not found: {method}")).into_value(),
            );
        };
        if let Err(error) = entry.validate(params) {
            return IpcReply::Ready(error.into_value());
        }
        if let Some(refusal) = gate_refusal(entry.spec().gate, gates) {
            return IpcReply::Ready(refusal.into_value());
        }
        match &entry.serve {
            Serve::App(handler) => {
                let outer = std::mem::replace(&mut app.ipc_gates, gates);
                let reply = handler(app, params, cx);
                app.ipc_gates = outer;
                reply
            }
            Serve::Inline(answer) => IpcReply::Ready(answer(params)),
        }
    }
}

static REGISTRY: LazyLock<Registry> = LazyLock::new(|| {
    super::register_methods(Registry::builder())
        .build()
        .expect("every app handler matches its paneflow-api declaration")
});

pub(crate) fn registry() -> &'static Registry {
    &REGISTRY
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(debug_assertions)]
    use paneflow_api::methods::debug;
    use paneflow_api::methods::{config, surface, system};

    #[test]
    fn the_window_serves_exactly_the_methods_its_perform_actions_queue() {
        let built = super::super::register_methods(Registry::builder()).build();
        let registry = built.expect("every registration matches its declaration");
        let mut served = registry.method_names();
        served.sort_unstable();
        let mut queued: Vec<&str> = queued_methods().collect();
        queued.sort_unstable();
        assert_eq!(served, queued);
        assert!(
            !served.contains(&crate::control_link::COUNTERS_METHOD),
            "counters are answered off the window thread"
        );
        assert_eq!(
            served.contains(&"debug.scroll_replay"),
            cfg!(debug_assertions)
        );
    }

    #[test]
    fn a_handler_for_a_method_no_client_performs_is_refused() {
        for (built, method) in [
            (
                Registry::builder()
                    .inline::<system::Ping>(|_| serde_json::json!({"pong": true}))
                    .build(),
                "system.ping",
            ),
            (
                Registry::builder()
                    .inline::<system::Counters>(|_| crate::work_counters::counters())
                    .build(),
                crate::control_link::COUNTERS_METHOD,
            ),
        ] {
            let error = built.err().expect("the window never queues it");
            assert_eq!(error, RegistryError::NotPerformed(method));
        }
    }

    #[test]
    fn a_handler_registered_with_another_reply_kind_is_refused() {
        let error = Registry::builder()
            .inline::<config::DispatchAction>(|_| Value::Null)
            .build()
            .err()
            .expect("client.dispatch_action is declared async");
        assert_eq!(
            error,
            RegistryError::WrongReply {
                method: "client.dispatch_action",
                declared: Reply::Async,
                registered: Reply::Inline,
            }
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn a_gated_method_served_where_no_gate_is_read_is_refused() {
        let error = Registry::builder()
            .inline::<debug::ScrollReplay>(|_| Value::Null)
            .build()
            .err()
            .expect("an inline answer is given without reading the scripting gate");
        assert_eq!(
            error,
            RegistryError::GatedOffTheAppThread("debug.scroll_replay")
        );
    }

    #[test]
    fn every_method_a_release_window_serves_is_open() {
        let released = registry()
            .method_names()
            .into_iter()
            .filter(|method| !method.starts_with(paneflow_api::methods::DEBUG_ONLY_PREFIX));
        for method in released {
            let entry = registry().get(method).expect("a served method");
            assert_eq!(entry.spec().gate, Gate::Open, "{method}");
        }
    }

    #[test]
    fn a_method_registered_twice_is_refused() {
        let error = Registry::builder()
            .inline::<config::ListBuiltinActions>(|_| Value::Null)
            .inline::<config::ListBuiltinActions>(|_| Value::Null)
            .build()
            .err()
            .expect("twice");
        assert_eq!(error, RegistryError::Duplicate("client.list_actions"));
    }

    #[test]
    fn a_performed_method_with_no_handler_is_refused() {
        let error = Registry::builder()
            .inline::<config::ListBuiltinActions>(|_| Value::Null)
            .build()
            .err()
            .expect("the other performed methods have no handler");
        assert!(matches!(error, RegistryError::Unserved(_)), "{error:?}");
    }

    #[test]
    fn a_mistyped_parameter_is_refused_naming_it_and_an_extra_one_is_accepted() {
        let entry = registry().get("surface.read").expect("surface.read");
        let error = entry
            .validate(&serde_json::json!({"lines": "50"}))
            .expect_err("a string is not a line count");
        assert_eq!(error.code, JsonRpcError::INVALID_PARAMS);
        assert!(error.message.contains("'lines'"), "{}", error.message);
        assert!(
            entry
                .validate(&serde_json::json!({"lines": 50, "from_a_newer_client": true}))
                .is_ok()
        );
    }

    #[test]
    fn the_scripting_gate_refusal_comes_from_the_declaration() {
        let spec = surface::SendText::SPEC;
        let Gate::Scripting { refusal } = spec.gate else {
            panic!("surface.send_text is scripting gated");
        };
        let error = gate_refusal(spec.gate, Gates::CLOSED).expect("closed gate");
        assert_eq!(error.code, -32601);
        assert_eq!(error.message, refusal);
        assert!(
            gate_refusal(spec.gate, Gates::OPEN).is_none(),
            "an open gate"
        );
    }
}
