use std::collections::HashMap;
use std::io;
use std::sync::{Mutex, Weak};

use paneflow_wire::bytes::{self, ByteStream, EndCode};
use paneflow_wire::data::Ticket;
use paneflow_wire::link::{Link, LinkHello};
use serde_json::json;

use super::{CALL_TIMEOUT, CLIENT_KIND, FarError, Machine, lock};
use crate::host::SessionHost;
use crate::server::MAX_CONNECTIONS;
use crate::worker_lane::SurfaceStream;

#[derive(Default)]
pub(super) struct SurfaceClients(Mutex<HashMap<(String, u64), Link>>);

impl SurfaceClients {
    pub(super) fn hang_up(&self) {
        let links = std::mem::take(&mut *lock(&self.0));
        for (_, link) in links {
            link.close();
        }
    }

    pub(super) fn link(
        &self,
        machine: &Machine,
        client: &str,
        workspace: u64,
        host: Option<&Weak<SessionHost>>,
    ) -> Result<Link, FarError> {
        let alive = || {
            host.and_then(Weak::upgrade)
                .is_some_and(|host| host.knows_remote_surface_client(client))
        };
        let departed = || FarError::unreachable("the client of the remote surface has left");
        let key = (client.to_string(), workspace);
        {
            let mut active = lock(&self.0);
            if !alive() {
                return Err(departed());
            }
            active.retain(|_, link| !link.is_closed());
            if let Some(link) = active.get(&key) {
                return Ok(link.clone());
            }
            if active.len() >= MAX_CONNECTIONS {
                return Err(FarError::unreachable("too many clients of remote surfaces"));
            }
        }
        let link = Link::open_once(
            machine.link.endpoint().clone(),
            LinkHello::new(
                CLIENT_KIND,
                &crate::machine::name(),
                env!("CARGO_PKG_VERSION"),
            ),
            |_, _| {},
        )
        .map_err(|error| FarError::answered(&machine.label, error))?;
        if let Err(error) = link.call(
            "workspace.attach",
            json!({"workspace_id": workspace}),
            CALL_TIMEOUT,
        ) {
            link.close();
            return Err(FarError::answered(&machine.label, error));
        }
        let mut active = lock(&self.0);
        if !alive() {
            drop(active);
            link.close();
            return Err(departed());
        }
        if let Some(company) = active.get(&key).cloned() {
            drop(active);
            link.close();
            return Ok(company);
        }
        if active.len() >= MAX_CONNECTIONS {
            drop(active);
            link.close();
            return Err(FarError::unreachable("too many clients of remote surfaces"));
        }
        active.insert(key, link.clone());
        Ok(link)
    }

    pub(super) fn take_client(&self, client: &str) -> Vec<Link> {
        lock(&self.0)
            .extract_if(|(known, _), _| known == client)
            .map(|(_, link)| link)
            .collect()
    }
}

impl Drop for SurfaceClients {
    fn drop(&mut self) {
        self.hang_up();
    }
}

pub(super) fn relay(
    machine: &Machine,
    surface: u64,
    workspace: u64,
    host: Option<&Weak<SessionHost>>,
    stream: SurfaceStream,
) {
    if stream.bytes.ended().is_some() {
        return;
    }
    let remote = connect(machine, surface, workspace, host, &stream);
    let near = stream.bytes;
    let Ok(far) = remote else {
        near.end(EndCode::Internal);
        return;
    };
    std::thread::scope(|scope| {
        let sender = std::thread::Builder::new()
            .name("paneflow-far-surface-input".into())
            .spawn_scoped(scope, || match io::copy(&mut &near, &mut &far) {
                Ok(_) => far.finish_writing(),
                Err(_) => far.end(EndCode::Aborted),
            });
        if sender.is_err() {
            near.end(EndCode::ResourceExhausted);
            far.end(EndCode::Aborted);
            return;
        }
        if io::copy(&mut &far, &mut &near).is_ok() {
            near.finish_writing();
            near.end(far.wait_for_the_end());
        } else {
            far.end(EndCode::Aborted);
            near.end(far.ended().unwrap_or(EndCode::Aborted));
        }
        near.stop_reading();
    });
}

fn connect(
    machine: &Machine,
    surface: u64,
    workspace: u64,
    host: Option<&Weak<SessionHost>>,
    stream: &SurfaceStream,
) -> Result<ByteStream, FarError> {
    let link = machine
        .surface_clients
        .link(machine, &stream.client_id, workspace, host)?;
    if let Some(run) = machine.learn_run(surface) {
        machine.runs.shows(surface, &stream.client_id, run);
    }
    let ticket = link
        .call(
            "data.connect",
            json!({
                "workspace_id": workspace, "surface_id": surface, "ref": stream.reference,
                "subprotocol": stream.subprotocol, "channel_nonce": stream.nonce.to_string(),
            }),
            CALL_TIMEOUT,
        )
        .map_err(|error| FarError::answered(&machine.label, error))?;
    let ticket = ticket["ticket"]
        .as_str()
        .and_then(Ticket::decode)
        .ok_or_else(|| machine.unexpected("data.connect"))?;
    bytes::open(
        link.endpoint().clone(),
        &stream.subprotocol,
        ticket,
        CALL_TIMEOUT,
    )
    .map_err(|error| {
        FarError::unreachable(format!(
            "{} did not open the data stream: {error}",
            machine.label
        ))
    })
}
