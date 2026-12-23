#[cfg(not(unix))]
pub fn load_login_shell_env() {}

#[cfg(unix)]
pub fn load_login_shell_env() {
    if unsafe { libc::isatty(libc::STDIN_FILENO) } == 1 {
        return;
    }
    match paneflow_process::login_path() {
        Ok(path) => {
            unsafe { std::env::set_var("PATH", &path) };
            log::info!(
                "login-shell env: adopted the login PATH ({} bytes)",
                path.len()
            );
        }
        Err(message) => {
            log::warn!("login-shell env: {message}; keeping the inherited PATH");
        }
    }
}
