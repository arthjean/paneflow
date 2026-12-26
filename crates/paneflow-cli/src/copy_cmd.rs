use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use clap::Args;
use paneflow_api::methods::files::{DOWNLOAD, DownloadBegun, FILES_SURFACE, UPLOAD};
use paneflow_api::methods::{hosts::labels_match, target::TargetKind};
use paneflow_files::{
    Budget, Destination, Plan, Problem, ROOM_LEFT_FREE, Reason, Report, Staged, Totals,
};
use paneflow_wire::bytes::{self, BYTES_SUBPROTOCOL, ByteStream, EndCode};
use paneflow_wire::data::Ticket;
use serde_json::{Value, json};

use super::server::{self, Server};
use super::{CliError, EXIT_OK, EXIT_RUNTIME, EXIT_UNREACHABLE, print_json, resolve_cmd};

const STREAM_WAIT: Duration = Duration::from_secs(30);
const MAX_REPLY: u64 = 16 * 1024 * 1024;

#[derive(Debug, Args)]
pub(super) struct CopyArgs {
    #[arg(required = true, num_args = 2.., value_name = "PATH", help = "Sources followed by the destination. Use HOST:PATH for a saved host, or :PATH for the selected server")]
    paths: Vec<String>,
    #[arg(short = 'r', long, help = "Copy folders and their contents")]
    recursive: bool,
    #[arg(long, help = "Report transfer progress on standard error")]
    progress: bool,
    #[arg(
        short = 's',
        long,
        help = "Workspace for the file service on the selected server"
    )]
    session: Option<String>,
    #[arg(long, help = "Replace existing files")]
    replace: bool,
    #[arg(long, help = "Print the transfer report as JSON")]
    json: bool,
}

#[derive(Clone, Copy)]
struct Place<'a> {
    host: Option<&'a str>,
    path: &'a str,
}

impl<'a> Place<'a> {
    fn parse(text: &'a str) -> Self {
        if let Some((host, path)) = text.split_once(':')
            && !host.contains(['/', '\\'])
            && !(cfg!(windows) && host.len() == 1 && host.as_bytes()[0].is_ascii_alphabetic())
        {
            return Self {
                host: Some(host),
                path,
            };
        }
        Self {
            host: None,
            path: text,
        }
    }
}

fn failure(error: impl std::fmt::Display) -> CliError {
    CliError::runtime(error.to_string())
}

fn file_error(error: Problem) -> CliError {
    if error.reason == Reason::NotFound {
        CliError::target(error.message)
    } else {
        CliError::runtime(error.message)
    }
}

fn local_path(given: &str) -> Result<PathBuf, CliError> {
    let cwd = std::env::current_dir().map_err(failure)?;
    let home = dirs::home_dir().unwrap_or_else(|| cwd.clone());
    paneflow_files::resolve(&cwd, &home, given).map_err(file_error)
}

struct Files<'a> {
    server: &'a Server,
    surface: u64,
}

impl<'a> Files<'a> {
    fn open(server: &'a Server, session: Option<&str>) -> Result<Self, CliError> {
        let workspace = session
            .map(|target| resolve_cmd::one(server, TargetKind::Workspace, target))
            .transpose()?
            .and_then(|target| target.workspace_id);
        let options = workspace
            .map(|workspace_id| {
                let view = server.call("workspace.view", json!({"workspace_id":workspace_id}))?;
                let cwd = view["layout"]["cwd"]
                    .as_str()
                    .ok_or_else(|| failure("The workspace view has no working directory."))?;
                Ok::<_, CliError>(json!({"cwd":cwd}))
            })
            .transpose()?;
        let result = server.call(
            "surface.create",
            json!({"variant":FILES_SURFACE,"detached":true,"workspace_id":workspace,"options":options}),
        )?;
        let surface = result["surface_id"]
            .as_u64()
            .ok_or_else(|| failure("The server did not return a file service ID."))?;
        Ok(Self { server, surface })
    }

    fn call(&self, method: &str, args: Value) -> Result<Value, CliError> {
        self.server.call(
            "surface.call",
            json!({"surface_id":self.surface,"method":method,"args":args}),
        )
    }

    fn stream(&self, reference: &str) -> Result<ByteStream, CliError> {
        let reply = self.server.call(
            "data.connect",
            json!({"surface_id":self.surface,"ref":reference,"subprotocol":BYTES_SUBPROTOCOL}),
        )?;
        let ticket = reply["ticket"]
            .as_str()
            .and_then(Ticket::decode)
            .ok_or_else(|| failure("The server did not return a valid stream ticket."))?;
        bytes::open(
            self.server.endpoint(),
            BYTES_SUBPROTOCOL,
            ticket,
            STREAM_WAIT,
        )
        .map_err(failure)
    }
}

impl Drop for Files<'_> {
    fn drop(&mut self) {
        if let Err(error) = self
            .server
            .call("surface.close", json!({"surface_id":self.surface}))
        {
            eprintln!(
                "paneflow: could not close file service {}: {}",
                self.surface, error.message
            );
        }
    }
}

fn completed(stream: &ByteStream) -> Result<(), CliError> {
    match stream.wait_for_the_end() {
        EndCode::Ok => Ok(()),
        code => Err(failure(format!(
            "The file stream ended with {}.",
            code.name()
        ))),
    }
}

fn upload(
    files: &Files<'_>,
    sources: &[Place<'_>],
    destination: &str,
    args: &CopyArgs,
) -> Result<Report, CliError> {
    let share = Arc::new(Budget::default()).share().map_err(failure)?;
    let mut expanded = Vec::new();
    for source in sources {
        let local = local_path(source.path)?;
        let matches = paneflow_files::expand(&local, &share, &|| !files.server.link().is_closed())
            .map_err(file_error)?;
        expanded.extend(matches.iter().cloned());
    }
    let plan = Plan::new(&expanded, args.recursive, share, &|| {
        !files.server.link().is_closed()
    })
    .map_err(file_error)?;
    let totals = plan.totals();
    let reference = format!("{UPLOAD}{}", uuid::Uuid::new_v4());
    files.call(
        "upload_begin",
        json!({"ref":reference,"path":destination,"roots":totals.roots,
        "entries":totals.entries,"size":totals.size,"replace":args.replace}),
    )?;
    if args.progress {
        eprintln!(
            "Sending {} entries containing {} bytes",
            totals.entries, totals.size
        );
    }
    let stream = files.stream(&reference)?;
    let _ = plan.pack(&stream).map_err(failure)?;
    stream.finish_writing();
    let mut reply = Vec::new();
    (&stream)
        .take(MAX_REPLY + 1)
        .read_to_end(&mut reply)
        .map_err(failure)?;
    if reply.len() as u64 > MAX_REPLY {
        return Err(failure(
            "The upload report exceeded the file service's reply limit.",
        ));
    }
    completed(&stream)?;
    serde_json::from_slice(&reply).map_err(failure)
}

fn download(
    files: &Files<'_>,
    sources: &[Place<'_>],
    destination: &str,
    args: &CopyArgs,
) -> Result<Report, CliError> {
    let reference = format!("{DOWNLOAD}{}", uuid::Uuid::new_v4());
    let paths = sources.iter().map(|source| source.path).collect::<Vec<_>>();
    let started: DownloadBegun = serde_json::from_value(files.call(
        "download_begin",
        json!({"ref":reference,"paths":paths,"recursive":args.recursive}),
    )?)
    .map_err(failure)?;
    let path = local_path(destination)?;
    let destination = Destination::find(
        &path,
        paneflow_files::asks_for_a_folder(destination),
        started.roots,
    )
    .map_err(failure)?;
    destination
        .check(started.size, ROOM_LEFT_FREE, args.replace)
        .map_err(failure)?;
    let share = Arc::new(Budget::default()).share().map_err(failure)?;
    let staged = Staged::beside(destination, None, Arc::new(share)).map_err(failure)?;
    if args.progress {
        eprintln!(
            "Receiving up to {} entries containing {} bytes",
            started.entries, started.size
        );
    }
    let stream = files.stream(&reference)?;
    stream.finish_writing();
    let received = staged
        .receive(
            &stream,
            Totals {
                roots: started.roots,
                entries: started.entries,
                size: started.size,
            },
            ROOM_LEFT_FREE,
        )
        .map_err(failure)?;
    completed(&stream)?;
    received.place(args.replace).map_err(failure)
}

fn selected(client: &Server, host: &str) -> Result<Option<Server>, CliError> {
    if host.is_empty() {
        return Ok(None);
    }
    let record = server::find_host(client.hosts()?, host)?;
    server::saved(&record)
        .map(|(server, _, _)| Some(server))
        .map_err(|error| CliError {
            code: EXIT_UNREACHABLE,
            message: error.message,
        })
}

pub(super) fn run(client: &Server, args: CopyArgs) -> Result<i32, CliError> {
    let paths = args
        .paths
        .iter()
        .map(|path| Place::parse(path))
        .collect::<Vec<_>>();
    let Some((destination, [first, remaining @ ..])) = paths.split_last() else {
        return Err(CliError {
            code: 2,
            message: "Supply source paths and a destination.".into(),
        });
    };
    if paths.iter().any(|place| place.path.is_empty()) {
        return Err(CliError {
            code: 2,
            message: "Every source and destination needs a path.".into(),
        });
    }
    let (host, to_remote) = match (destination.host, first.host) {
        (Some(host), None) if remaining.iter().all(|place| place.host.is_none()) => (host, true),
        (None, Some(host))
            if remaining
                .iter()
                .all(|place| place.host.is_some_and(|label| labels_match(host, label))) =>
        {
            (host, false)
        }
        _ => {
            return Err(CliError { code: 2, message: "Use HOST:PATH (or :PATH) on exactly one side of the copy, with all remote paths on the same host.".into() });
        }
    };
    let sources = &paths[..paths.len() - 1];
    let elsewhere = selected(client, host)?;
    let files = Files::open(
        elsewhere.as_ref().unwrap_or(client),
        args.session.as_deref(),
    )?;
    let report = if to_remote {
        upload(&files, sources, destination.path, &args)?
    } else {
        download(&files, sources, destination.path, &args)?
    };
    if args.json {
        print_json(&json!(report))?;
    } else {
        println!(
            "Copied {} entries; {} failed.",
            report.placed, report.failed
        );
        for error in &report.failures {
            eprintln!("{}: {}", Path::new(&error.path).display(), error.problem);
        }
    }
    Ok(if report.failed == 0 {
        EXIT_OK
    } else {
        EXIT_RUNTIME
    })
}
