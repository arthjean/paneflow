#[cfg(test)]
pub(crate) mod bench_corpus;
pub mod blink;
mod clipboard_gate;
mod clipboard_image;
mod drag_out;
pub mod element;
mod file_drop;
pub(crate) use file_drop::SurfaceFileDrag;
mod find_bar;
mod ghostty_session;
pub(crate) use ghostty_session::{ShownReceipt, note_ownership_scope_change};
pub(crate) mod held_keys;
pub(crate) mod host_link;
mod input;
pub(crate) use input::Prefill;
pub mod kitty;
pub(crate) mod link_fallback;
mod linked_files;
pub(crate) use linked_files::LinkedFile;
mod marks;
pub(crate) mod palette;
mod path_picker;
pub(crate) use path_picker::project_files;
pub(crate) mod program_resume;
mod pty_session;
pub(crate) use paneflow_terminal_ghostty::is_executable_path_title;
pub(crate) use paneflow_terminal_ghostty::osc7::path_of_a_file_url;
mod scroll_motion;
pub(crate) use scroll_motion::platform_of_this_session;
mod scrollbar_reveal;
mod search;
mod service_detector;
pub mod shell;
pub mod types;
pub mod view;

pub(crate) use pty_session::TerminalSessionBackend;
pub use pty_session::TerminalState;
#[cfg(test)]
pub(crate) use pty_session::{
    start_render_content_timing_probe, take_render_content_lock_durations,
};
pub use service_detector::ServiceInfo;
pub use view::{TerminalEvent, TerminalView};

#[cfg(debug_assertions)]
pub(crate) use view::probe_enabled;

pub(crate) const MAX_SEARCH_QUERY_LEN: usize = paneflow_terminal_ghostty::MAX_QUERY_LEN;

pub(crate) fn engine_description() -> String {
    let identity = paneflow_terminal_ghostty::build_identity();
    format!(
        "libghostty {} (API {})",
        paneflow_terminal_ghostty::GHOSTTY_APP_VERSION,
        identity.api_version
    )
}
