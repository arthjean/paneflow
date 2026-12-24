#[cfg(unix)]
pub(crate) fn of_terminal(
    terminal: std::os::fd::BorrowedFd<'_>,
) -> std::io::Result<paneflow_api::methods::terminal::InputMode> {
    use std::os::fd::AsRawFd as _;
    let mut attributes = std::mem::MaybeUninit::<libc::termios>::uninit();
    if unsafe { libc::tcgetattr(terminal.as_raw_fd(), attributes.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let flags = unsafe { attributes.assume_init() }.c_lflag;
    Ok(paneflow_api::methods::terminal::InputMode {
        echo: flags & libc::ECHO != 0,
        canonical: flags & libc::ICANON != 0,
        signals: flags & libc::ISIG != 0,
    })
}

#[cfg(windows)]
pub(crate) use console::of_console;
#[cfg(windows)]
pub use console::{PROBE_COMMAND, answer_probe};

#[cfg(windows)]
mod console {
    use std::io;
    use std::os::windows::process::CommandExt as _;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use paneflow_api::methods::terminal::InputMode;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Console::{
        AttachConsole, ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT, FreeConsole,
        GetConsoleMode, SetConsoleCtrlHandler,
    };
    use windows_sys::Win32::System::Threading::DETACHED_PROCESS;

    pub const PROBE_COMMAND: &str = "console-input-mode";
    const KNOWN: u32 = 0x4000;
    const FLAGS: u32 = ENABLE_ECHO_INPUT | ENABLE_LINE_INPUT | ENABLE_PROCESSED_INPUT;
    const PROBE_DEADLINE: Duration = Duration::from_secs(5);
    const PROBE_POLL: Duration = Duration::from_millis(2);

    pub(crate) fn of_console(program: Command, pid: u32) -> io::Result<InputMode> {
        let mut program = program;
        let mut probe = program
            .arg(PROBE_COMMAND)
            .arg(pid.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(DETACHED_PROCESS)
            .spawn()?;
        let deadline = Instant::now() + PROBE_DEADLINE;
        let status = loop {
            if let Some(status) = probe.try_wait()? {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = probe.kill();
                let _ = probe.wait();
                return Err(io::ErrorKind::TimedOut.into());
            }
            std::thread::sleep(PROBE_POLL);
        };
        let answer = status.code().map_or(0, i32::cast_unsigned);
        if answer & !FLAGS != KNOWN {
            return Err(io::Error::other(format!(
                "the console could not be read (exit code {answer})"
            )));
        }
        Ok(InputMode {
            echo: answer & ENABLE_ECHO_INPUT != 0,
            canonical: answer & ENABLE_LINE_INPUT != 0,
            signals: answer & ENABLE_PROCESSED_INPUT != 0,
        })
    }

    pub fn answer_probe(pid: u32) -> i32 {
        read_mode(pid).map_or(1, |mode| (KNOWN | (mode & FLAGS)).cast_signed())
    }

    fn read_mode(pid: u32) -> Option<u32> {
        let name: Vec<u16> = "CONIN$\0".encode_utf16().collect();
        unsafe {
            SetConsoleCtrlHandler(None, 1);
            FreeConsole();
            if AttachConsole(pid) == 0 {
                return None;
            }
            let input = CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            );
            if input == INVALID_HANDLE_VALUE {
                FreeConsole();
                return None;
            }
            let mut mode = 0;
            let read = GetConsoleMode(input, &mut mode) != 0;
            CloseHandle(input);
            FreeConsole();
            read.then_some(mode)
        }
    }
}
