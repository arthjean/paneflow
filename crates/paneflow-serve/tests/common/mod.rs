#![allow(dead_code, reason = "each suite uses a different terminal starter")]
use crate::support;
use std::path::Path;
use std::sync::Arc;

use paneflow_config::schema::SessionId;
use paneflow_host::CreateSession;
use paneflow_host::host::CreatedSession;
use paneflow_serve::launcher::{LaunchError, LaunchSupport, SessionLink, SessionStarter};

struct AcceptingStarter;

struct AcceptingLink;

struct RefusingStarter;

struct RefusingLink;

pub const REFUSAL: &str = "the pty pool is exhausted";

impl SessionStarter for RefusingStarter {
    fn connect(&self) -> Result<Box<dyn SessionLink>, LaunchError> {
        Ok(Box::new(RefusingLink))
    }
}

impl SessionLink for RefusingLink {
    fn exists(&mut self, _: &SessionId) -> Result<bool, LaunchError> {
        Ok(false)
    }

    fn create(
        &mut self,
        _: &CreateSession,
        _: Option<paneflow_host::drawn::DrawnProgram>,
    ) -> Result<Option<CreatedSession>, LaunchError> {
        Err(LaunchError::Refused(REFUSAL.to_string()))
    }
}

impl SessionStarter for AcceptingStarter {
    fn connect(&self) -> Result<Box<dyn SessionLink>, LaunchError> {
        Ok(Box::new(AcceptingLink))
    }
}

impl SessionLink for AcceptingLink {
    fn exists(&mut self, _: &SessionId) -> Result<bool, LaunchError> {
        Ok(false)
    }

    fn create(
        &mut self,
        _: &CreateSession,
        _: Option<paneflow_host::drawn::DrawnProgram>,
    ) -> Result<Option<CreatedSession>, LaunchError> {
        Ok(None)
    }
}

fn open_with_starter(home: &Path, starter: Arc<dyn SessionStarter>) -> support::Server {
    support::open_with(
        home,
        paneflow_serve::Launching {
            support: LaunchSupport::default(),
            starter: Some(starter),
            ..Default::default()
        },
    )
    .expect("the worker opens")
}

pub fn accepting() -> paneflow_serve::Launching {
    paneflow_serve::Launching {
        starter: Some(Arc::new(AcceptingStarter)),
        ..Default::default()
    }
}
pub fn open_starting_terminals(home: &Path) -> support::Server {
    open_with_starter(home, Arc::new(AcceptingStarter))
}

#[allow(dead_code, reason = "only the worktree tests need a host that refuses")]
pub fn open_refusing_terminals(home: &Path) -> support::Server {
    open_with_starter(home, Arc::new(RefusingStarter))
}
