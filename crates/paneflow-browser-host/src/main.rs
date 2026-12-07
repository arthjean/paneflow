use std::process::ExitCode;

#[cfg(not(windows))]
fn main() -> ExitCode {
    ExitCode::from(paneflow_browser_engine::run(std::ptr::null_mut()))
}

#[cfg(windows)]
fn main() -> ExitCode {
    eprintln!(
        "paneflow-browser-host: {}",
        paneflow_browser_engine::BOOTSTRAP_REQUIRED
    );
    ExitCode::from(64)
}
