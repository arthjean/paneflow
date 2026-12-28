use clap::{Parser, Subcommand};
use paneflow_home::NoStateHome;
use paneflow_relay::{AccessList, Config, InvalidAccessList, Ready, default_path};
use paneflow_relay_protocol::Identity;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const EXIT_RUNTIME: u8 = 1;
const EXIT_USAGE: u8 = 2;

#[derive(Parser)]
#[command(
    name = "paneflow-relay",
    version,
    about = "Passes encrypted traffic between your Paneflow servers and the devices they paired with",
    after_help = "Examples:\n  paneflow-relay allow ed25519:<64 digits> home\n  paneflow-relay check\n  paneflow-relay serve"
)]
struct Cli {
    #[arg(
        long,
        global = true,
        value_name = "FILE",
        help = "Settings file (defaults to PANEFLOW_RELAY_CONFIG, then /etc/paneflow-relay/relay.toml, then relay/relay.toml in the Paneflow home)"
    )]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Relay traffic until stopped")]
    Serve,
    #[command(about = "Check the settings, the access list and the certificate, then exit")]
    Check,
    #[command(about = "Let a server use this relay; a running relay applies it within seconds")]
    Allow {
        #[arg(help = "The server's identity, ed25519: followed by 64 digits")]
        server: Identity,
        #[arg(help = "What to call it in the list and in the log")]
        name: String,
    },
    #[command(about = "Stop serving a server and cut its devices off within seconds")]
    Revoke {
        #[arg(help = "The server's name or identity")]
        server: String,
    },
    #[command(about = "List the servers allowed to use this relay")]
    List,
}

struct Failure(u8, String);

impl Failure {
    fn usage(error: impl ToString) -> Self {
        Self(EXIT_USAGE, error.to_string())
    }

    fn runtime(error: impl ToString) -> Self {
        Self(EXIT_RUNTIME, error.to_string())
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure(code, error)) => {
            eprintln!("error: {error}");
            ExitCode::from(code)
        }
    }
}

fn run(cli: Cli) -> Result<(), Failure> {
    let path = match cli.config {
        Some(path) => path,
        None => default_path().map_err(|error| match error {
            NoStateHome::Refused(refused) => Failure::usage(refused),
            NoStateHome::NoUserHome => {
                Failure::usage("no home folder here: name the settings with --config")
            }
        })?,
    };
    let config = Config::read(&path)
        .map_err(|error| Failure::usage(format_args!("{}: {error}", path.display())))?;
    match cli.command {
        Command::Serve => serve(ready(config)?),
        Command::Check => {
            println!("{}", ready(config)?.summary());
            Ok(())
        }
        Command::Allow { server, name } => {
            let mut list = existing(config.servers())?;
            list.allow(server, &name).map_err(Failure::usage)?;
            list.write(config.servers()).map_err(Failure::runtime)?;
            println!("{name} is allowed");
            Ok(())
        }
        Command::Revoke { server } => {
            let mut list = existing(config.servers())?;
            let (_, name) = list
                .revoke(&server)
                .ok_or_else(|| Failure::usage(format_args!("{server} is not in the list")))?;
            list.write(config.servers()).map_err(Failure::runtime)?;
            println!("{name} is revoked");
            Ok(())
        }
        Command::List => {
            for (identity, name) in existing(config.servers())?.iter() {
                println!("{identity} {name}");
            }
            Ok(())
        }
    }
}

fn existing(path: &Path) -> Result<AccessList, Failure> {
    match AccessList::read(path) {
        Err(InvalidAccessList::Io(error)) if error.kind() == ErrorKind::NotFound => {
            Ok(AccessList::default())
        }
        read => read.map_err(|error| Failure::usage(format_args!("{}: {error}", path.display()))),
    }
}

fn ready(config: Config) -> Result<Ready, Failure> {
    Ready::check(config).map_err(Failure::usage)
}

fn serve(ready: Ready) -> Result<(), Failure> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .and_then(|runtime| runtime.block_on(ready.serve()))
        .map_err(Failure::runtime)
}
