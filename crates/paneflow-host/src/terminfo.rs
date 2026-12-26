pub const NAME: &str = "xterm-paneflow";
pub const FALLBACK: &str = "xterm-256color";
pub const SOURCE: &str = concat!(
    "xterm-paneflow|Paneflow terminal emulator,\n",
    "\tTc, RGB,\n",
    "\tSmulx=\\E[4:%p1%dm,\n",
    "\tSetulc=\\E[58:2::%p1%{65536}%/%d:%p1%{256}%/%{255}%&%d:%p1%{255}%&%dm,\n",
    "\tuse=xterm-256color,\n",
);

#[cfg(unix)]
mod unix;
#[cfg(target_os = "linux")]
pub use unix::TerminfoSystem;
#[cfg(unix)]
pub use unix::{TerminfoHome, terminal_name};

pub fn requested_term() -> Option<String> {
    std::env::var("PANEFLOW_TERM").ok().filter(|term| {
        !term.is_empty()
            && term != "auto"
            && !term.starts_with('-')
            && term
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:".contains(&byte))
    })
}

#[cfg(not(unix))]
pub fn terminal_name() -> String {
    requested_term().unwrap_or_else(|| FALLBACK.into())
}
