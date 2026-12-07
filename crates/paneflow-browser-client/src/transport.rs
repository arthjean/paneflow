use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

#[cfg(unix)]
pub type Stream = std::os::unix::net::UnixStream;

#[cfg(windows)]
pub type Stream = paneflow_browser_proto::pipe::PipeStream;

#[cfg(unix)]
pub struct Endpoint(PathBuf);

#[cfg(unix)]
pub fn listen(endpoint: &Path) -> io::Result<Endpoint> {
    Ok(Endpoint(endpoint.to_path_buf()))
}

#[cfg(unix)]
pub fn connect(endpoint: Endpoint, _host_pid: u32, _deadline: Duration) -> io::Result<Stream> {
    std::os::unix::net::UnixStream::connect(endpoint.0)
}

#[cfg(unix)]
pub fn set_read_timeout(stream: &Stream, timeout: Option<Duration>) -> io::Result<()> {
    stream.set_read_timeout(timeout)
}

#[cfg(unix)]
pub fn try_clone(stream: &Stream) -> io::Result<Stream> {
    stream.try_clone()
}

#[cfg(unix)]
pub fn close(stream: &Stream) {
    let _ = stream.shutdown(std::net::Shutdown::Both);
}

#[cfg(unix)]
pub fn detach(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}

#[cfg(unix)]
pub struct HostJob;

#[cfg(unix)]
pub fn contain(_host: &std::process::Child) -> io::Result<HostJob> {
    Ok(HostJob)
}

#[cfg(windows)]
pub struct Endpoint {
    name: PathBuf,
    server: paneflow_browser_proto::pipe::PipeServer,
}

#[cfg(windows)]
pub fn listen(endpoint: &Path) -> io::Result<Endpoint> {
    Ok(Endpoint {
        name: endpoint.to_path_buf(),
        server: paneflow_browser_proto::pipe::PipeServer::create(endpoint)?,
    })
}

#[cfg(windows)]
pub fn connect(mut endpoint: Endpoint, host_pid: u32, deadline: Duration) -> io::Result<Stream> {
    use std::os::windows::io::AsHandle;
    let stream = endpoint.server.accept(Some(deadline))?;
    let peer = paneflow_peer::read_pipe_peer(stream.as_handle());
    check_caller(
        peer.identity().map(paneflow_peer::PeerIdentity::pid),
        host_pid,
    )
    .map_err(|reason| {
        stream.shutdown();
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{}: {reason}", endpoint.name.display()),
        )
    })?;
    Ok(stream)
}

#[cfg(any(windows, test))]
pub fn check_caller(caller: Option<u32>, host_pid: u32) -> Result<(), String> {
    match caller {
        Some(pid) if pid == host_pid => Ok(()),
        Some(pid) => Err(format!(
            "the pipe was opened by process {pid}, not by the browser engine {host_pid}"
        )),
        None => Err("the process that opened the pipe could not be identified".to_string()),
    }
}

#[cfg(windows)]
pub fn set_read_timeout(stream: &Stream, timeout: Option<Duration>) -> io::Result<()> {
    stream.set_read_timeout(timeout)
}

#[cfg(windows)]
pub fn try_clone(stream: &Stream) -> io::Result<Stream> {
    stream.try_clone()
}

#[cfg(windows)]
pub fn close(stream: &Stream) {
    stream.shutdown();
}

#[cfg(windows)]
pub fn detach(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};
    command.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
}

#[cfg(windows)]
pub struct HostJob {
    _job: std::os::windows::io::OwnedHandle,
}

#[cfg(windows)]
pub fn contain(host: &std::process::Child) -> io::Result<HostJob> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() {
        return Err(io::Error::last_os_error());
    }
    let job = unsafe { OwnedHandle::from_raw_handle(job) };
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let limited = unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            u32::try_from(std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>()).unwrap_or(0),
        )
    };
    if limited == 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { AssignProcessToJobObject(job.as_raw_handle(), host.as_raw_handle()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(HostJob { _job: job })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_engine_the_window_started_may_hold_its_pipe() {
        assert!(check_caller(Some(42), 42).is_ok());
        let stranger = check_caller(Some(7), 42).unwrap_err();
        assert!(stranger.contains("process 7"), "{stranger}");
        assert!(check_caller(None, 42).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn a_pipe_opened_by_another_process_than_the_engine_is_refused() {
        let name = PathBuf::from(format!(
            r"\\.\pipe\paneflow-client-test-caller-{}",
            std::process::id()
        ));
        let endpoint = listen(&name).unwrap();
        let _client = paneflow_browser_proto::pipe::connect(&name).unwrap();
        let unrelated = std::process::id().wrapping_add(1);
        let error = connect(endpoint, unrelated, Duration::from_secs(30)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(
            error.to_string().contains("not by the browser engine"),
            "{error}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_pipe_opened_by_the_engine_itself_is_accepted() {
        let name = PathBuf::from(format!(
            r"\\.\pipe\paneflow-client-test-engine-{}",
            std::process::id()
        ));
        let endpoint = listen(&name).unwrap();
        let _client = paneflow_browser_proto::pipe::connect(&name).unwrap();
        assert!(connect(endpoint, std::process::id(), Duration::from_secs(30)).is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn closing_the_job_ends_the_engine_it_holds() {
        let mut child = Command::new("cmd")
            .args(["/C", "ping -n 600 127.0.0.1 > NUL"])
            .spawn()
            .unwrap();
        let job = contain(&child).unwrap();
        assert!(child.try_wait().unwrap().is_none());
        drop(job);
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while child.try_wait().unwrap().is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "the job did not end its process"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
