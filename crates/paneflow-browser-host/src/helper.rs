#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::unwrap_in_result,
        clippy::panic
    )
)]

use std::process::ExitCode;

#[cfg(target_os = "macos")]
#[allow(
    dead_code,
    reason = "the helper uses only the sandbox and the engine loader"
)]
#[path = "engine_macos.rs"]
mod engine_macos;

fn main() -> ExitCode {
    match platform::run() {
        Ok(code) => code,
        Err(message) => {
            eprintln!("paneflow-browser-host helper: {message}");
            ExitCode::from(1)
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::process::ExitCode;

    use crate::engine_macos::{Engine, Role, Sandbox};

    pub fn run() -> Result<ExitCode, String> {
        let _sandbox = Sandbox::enter()?;
        let _engine = Engine::load(Role::Helper)?;
        let _ = cef::api_hash(cef::sys::CEF_API_VERSION_LAST, 0);
        let args = cef::args::Args::new();
        let code = cef::execute_process(Some(args.as_main_args()), None, std::ptr::null_mut());
        Ok(ExitCode::from(u8::try_from(code).unwrap_or(1)))
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use std::process::ExitCode;

    pub fn run() -> Result<ExitCode, String> {
        Err("this helper belongs to the macOS runtime bundle; on this platform the host is its own helper".to_string())
    }
}
