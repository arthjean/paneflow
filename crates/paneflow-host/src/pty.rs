use std::borrow::Cow;

#[cfg(windows)]
mod windows;

pub const RESIZE_PULLS_SCROLLBACK: bool = !cfg!(windows);

pub(crate) fn program_input(bytes: &[u8]) -> Cow<'_, [u8]> {
    #[cfg(windows)]
    return windows::application_commands_as_keys(bytes);
    #[cfg(not(windows))]
    Cow::Borrowed(bytes)
}

pub(crate) fn keep_only_the_cursor_row(master: &dyn portable_pty::MasterPty) -> Result<(), String> {
    #[cfg(windows)]
    if let Some(master) = master.downcast_ref::<portable_pty::win::conpty::ConPtyMasterPty>() {
        return master
            .clear_except_cursor_row()
            .map_err(|error| error.to_string());
    }
    let _ = master;
    Ok(())
}

#[cfg(windows)]
pub(crate) fn start_in_jobs(
    pty: &portable_pty::PtyPair,
    command: portable_pty::CommandBuilder,
    outermost_first: &[std::os::windows::io::BorrowedHandle<'_>],
) -> Option<Box<dyn portable_pty::Child + Send + Sync>> {
    let master: &dyn portable_pty::MasterPty = pty.master.as_ref();
    master
        .downcast_ref::<portable_pty::win::conpty::ConPtyMasterPty>()?
        .spawn_command_in_jobs(command, outermost_first)
        .inspect_err(|error| {
            log::debug!("paneflow-host: a program is put in its jobs once started: {error}");
        })
        .ok()
}

pub fn open(size: portable_pty::PtySize) -> Result<portable_pty::PtyPair, String> {
    #[cfg(windows)]
    windows::initialize()?;
    #[cfg(windows)]
    windows::deliver_ctrl_c_to_children()?;
    #[cfg(windows)]
    crate::console_guard::watch_this_server();

    portable_pty::native_pty_system()
        .openpty(size)
        .map_err(|error| error.to_string())
}
