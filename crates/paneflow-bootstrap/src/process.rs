const CLAUDECODE_ENV: &str = "CLAUDECODE";

pub unsafe fn scrub_claudecode_env_before_threads() {
    unsafe {
        std::env::remove_var(CLAUDECODE_ENV);
    }
}

#[cfg(target_os = "windows")]
mod windows_impl {
    use win32job::{ExtendedLimitInfo, Job};

    pub(super) fn install() -> Result<(), Box<dyn std::error::Error>> {
        let mut info = ExtendedLimitInfo::default();
        info.limit_kill_on_job_close().limit_breakaway_ok();
        let job = Job::create_with_limit_info(&info)?;
        job.assign_current_process()?;
        std::mem::forget(job);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
enum ParentGuardStatus {
    Installed,
    Unsupported,
}

fn install_process_job() -> Result<ParentGuardStatus, Box<dyn std::error::Error>> {
    #[cfg(target_os = "windows")]
    {
        windows_impl::install()?;
        Ok(ParentGuardStatus::Installed)
    }
    #[cfg(not(target_os = "windows"))]
    {
        Ok(ParentGuardStatus::Unsupported)
    }
}

pub fn guard_process_tree() {
    match install_process_job() {
        Ok(ParentGuardStatus::Installed) => {}
        Ok(ParentGuardStatus::Unsupported) => {
            log::debug!(
                "parent_guard: process-wide job guard unsupported on Unix; shim-wrapped agents use shim guards"
            );
        }
        Err(err) => {
            log::warn!(
                "parent_guard: failed to install Job Object; kill -9 of Paneflow may orphan agent CLIs ({err})"
            );
        }
    }
}
