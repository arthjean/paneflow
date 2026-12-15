use serde_json::{Value, json};

use crate::protocol::WorkerIdentity;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bootstrap {
    pub identity: Box<WorkerIdentity>,
    pub core_connected: bool,
    pub sessions: Vec<Value>,
    pub fresh: Vec<Value>,
    pub resumed: bool,
}

impl Bootstrap {
    pub fn to_value(&self) -> Value {
        json!({
            "type": "bootstrap",
            "worker": *self.identity,
            "capabilities": self.identity.capabilities,
            "core_connected": self.core_connected,
            "resumed": self.resumed,
            "sessions": self.sessions,
            "fresh": self.fresh,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventRequest {
    pub types: Vec<String>,
    pub workspace_id: Option<u64>,
    pub since: Option<u64>,
    pub epoch: Option<String>,
}
