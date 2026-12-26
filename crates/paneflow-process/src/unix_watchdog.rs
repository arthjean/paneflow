use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::process::CommandExt as _;
use std::process::Command;

pub(super) fn guard(command: &mut Command) -> io::Result<io::PipeWriter> {
    let (listen, alive) = io::pipe()?;
    let limit = unsafe { libc::sysconf(libc::_SC_OPEN_MAX) };
    let limit = i32::try_from(limit)
        .ok()
        .filter(|value| *value > 0)
        .ok_or_else(|| io::Error::other("cannot determine the open file descriptor limit"))?;
    unsafe {
        command.pre_exec(move || {
            let group = libc::getpid();
            if libc::getpgrp() != group {
                return Err(io::Error::from_raw_os_error(libc::EINVAL));
            }
            match libc::fork() {
                0 => watch(listen.as_raw_fd(), limit, group),
                pid if pid < 0 => Err(io::Error::last_os_error()),
                _ => Ok(()),
            }
        });
    }
    Ok(alive)
}

fn watch(read: RawFd, limit: i32, group: libc::pid_t) -> ! {
    let mut blocked = std::mem::MaybeUninit::uninit();
    unsafe {
        if libc::sigfillset(blocked.as_mut_ptr()) == 0 {
            libc::sigprocmask(libc::SIG_SETMASK, blocked.as_ptr(), std::ptr::null_mut());
        }
        if libc::dup2(read, libc::STDIN_FILENO) >= 0 {
            close_above_stdin(limit);
            let mut byte: u8 = 0;
            while libc::read(libc::STDIN_FILENO, (&raw mut byte).cast(), 1) > 0 {}
        }
        libc::kill(-group, libc::SIGKILL);
        libc::_exit(0);
    }
}

fn close_above_stdin(limit: RawFd) {
    #[cfg(target_os = "linux")]
    if unsafe { libc::syscall(libc::SYS_close_range, 1_u32, u32::MAX, 0_u32) } == 0 {
        return;
    }
    for fd in 1..limit {
        unsafe { libc::close(fd) };
    }
}
