use schemars::generate::SchemaSettings;
use schemars::{JsonSchema, Schema};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Owner {
    Window,
    Worker,
    Host,
}

impl Owner {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Window => "window",
            Self::Worker => "worker",
            Self::Host => "host",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Audience {
    Anyone,
    NotPane,
    PaneOnly,
    PaneflowOnly,
    WindowOnly,
}

impl Audience {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Anyone => "anyone",
            Self::NotPane => "not_pane",
            Self::PaneOnly => "pane_only",
            Self::PaneflowOnly => "paneflow_only",
            Self::WindowOnly => "window_only",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeRule {
    Unscoped,
    WorkspaceUnlessAll,
}

impl ScopeRule {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Unscoped => "none",
            Self::WorkspaceUnlessAll => "workspace_unless_all",
        }
    }

    pub const fn note(self) -> Option<&'static str> {
        match self {
            Self::Unscoped => None,
            Self::WorkspaceUnlessAll => Some(
                "For a caller in a pane, the listing or the name lookup starts in its own workspace; scope \"all\" covers every workspace.",
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    Inline,
    Ready,
    Deferred,
    Async,
    Stream,
}

impl Reply {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Inline => "inline",
            Self::Ready => "ready",
            Self::Deferred => "deferred",
            Self::Async => "async",
            Self::Stream => "stream",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spec {
    pub name: &'static str,
    pub summary: &'static str,
    pub owner: Owner,
    pub fallback: Option<Owner>,
    pub audience: Audience,
    pub scope: ScopeRule,
    pub reply: Reply,
    pub capabilities: bool,
    pub ordered: bool,
    pub local: bool,
    pub notes: &'static [&'static str],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Example {
    pub params: Value,
    pub result: Value,
}

pub trait Method: 'static {
    type Params: DeserializeOwned + JsonSchema;
    type Result: Serialize + DeserializeOwned + JsonSchema;
    const SPEC: Spec;
    fn examples() -> Vec<Example>;
}

#[derive(Clone, Copy)]
pub struct Descriptor {
    pub spec: Spec,
    params: fn() -> Schema,
    result: fn() -> Schema,
    examples: fn() -> Vec<Example>,
}

impl std::fmt::Debug for Descriptor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Descriptor")
            .field("spec", &self.spec)
            .finish_non_exhaustive()
    }
}

pub(crate) fn params_schema<T: JsonSchema>() -> Schema {
    SchemaSettings::draft2020_12()
        .for_deserialize()
        .into_generator()
        .into_root_schema_for::<T>()
}

pub(crate) fn result_schema<T: JsonSchema>() -> Schema {
    SchemaSettings::draft2020_12()
        .for_serialize()
        .into_generator()
        .into_root_schema_for::<T>()
}

impl Descriptor {
    pub fn of<M: Method>() -> Self {
        Self {
            spec: M::SPEC,
            params: params_schema::<M::Params>,
            result: result_schema::<M::Result>,
            examples: M::examples,
        }
    }

    pub const fn name(&self) -> &'static str {
        self.spec.name
    }

    pub const fn is_ordered(&self) -> bool {
        self.spec.ordered
    }

    pub const fn is_stream(&self) -> bool {
        matches!(self.spec.reply, Reply::Stream)
    }

    pub fn params_schema(&self) -> Value {
        (self.params)().to_value()
    }

    pub fn result_schema(&self) -> Value {
        (self.result)().to_value()
    }

    pub fn examples(&self) -> Vec<Example> {
        (self.examples)()
    }

    pub fn describe_from(&self, callable: bool) -> Value {
        let mut description = self.describe();
        if let Some(fields) = description.as_object_mut() {
            fields.insert("callable".to_string(), Value::Bool(callable));
        }
        description
    }

    pub fn is_published(&self) -> bool {
        !self.name().starts_with(crate::methods::DEBUG_ONLY_PREFIX)
    }

    pub fn describe(&self) -> Value {
        let spec = &self.spec;
        json!({
            "name": spec.name,
            "summary": spec.summary,
            "owner": spec.owner.label(),
            "fallback": spec.fallback.map(Owner::label),
            "audience": spec.audience.label(),
            "scope": spec.scope.label(),
            "scope_note": spec.scope.note(),
            "reply": spec.reply.label(),
            "stream": self.is_stream(),
            "in_capabilities": spec.capabilities,
            "ordered": spec.ordered,
            "params": self.params_schema(),
            "result": self.result_schema(),
            "examples": self
                .examples()
                .into_iter()
                .map(|example| json!({"params": example.params, "result": example.result}))
                .collect::<Vec<_>>(),
        })
    }
}
