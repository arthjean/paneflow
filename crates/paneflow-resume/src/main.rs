#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::unwrap_in_result,
        clippy::panic
    )
)]

use std::ffi::OsString;
use std::process::ExitCode;

mod attempt;
mod diagnose;
mod launcher;
mod report;

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [command, rest @ ..] if command == report::PROGRAM_RESUME_ARG && rest.len() <= 1 => {
            report::run(rest.first().map(OsString::as_os_str));
            ExitCode::SUCCESS
        }
        _ => launcher::run(&args),
    }
}
