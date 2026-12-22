use std::collections::HashMap;
use std::io;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::System::IO::{
    CreateIoCompletionPort, GetQueuedCompletionStatus, OVERLAPPED,
};
use windows_sys::Win32::System::JobObjects::{
    JOBOBJECT_ASSOCIATE_COMPLETION_PORT, JobObjectAssociateCompletionPortInformation,
    SetInformationJobObject,
};
use windows_sys::Win32::System::SystemServices::{
    JOB_OBJECT_MSG_ABNORMAL_EXIT_PROCESS, JOB_OBJECT_MSG_EXIT_PROCESS, JOB_OBJECT_MSG_NEW_PROCESS,
};
use windows_sys::Win32::System::Threading::INFINITE;

type Counts = HashMap<usize, Arc<AtomicU64>>;

#[derive(Debug)]
struct JobPort {
    port: OwnedHandle,
    counts: Mutex<Counts>,
    last_key: AtomicUsize,
    failure: OnceLock<String>,
}

impl JobPort {
    fn shared() -> io::Result<&'static Self> {
        static SHARED: OnceLock<io::Result<JobPort>> = OnceLock::new();
        SHARED
            .get_or_init(Self::open)
            .as_ref()
            .map_err(|error| io::Error::new(error.kind(), error.to_string()))
    }

    fn open() -> io::Result<Self> {
        let port =
            unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, std::ptr::null_mut(), 0, 1) };
        if port.is_null() {
            return Err(io::Error::last_os_error());
        }
        let port = unsafe { OwnedHandle::from_raw_handle(port) };
        std::thread::Builder::new()
            .name("paneflow-pane-jobs".into())
            .spawn(|| {
                if let Ok(port) = Self::shared() {
                    port.count_messages();
                }
            })?;
        Ok(Self::receiving_on(port))
    }

    fn receiving_on(port: OwnedHandle) -> Self {
        Self {
            port,
            counts: Mutex::default(),
            last_key: AtomicUsize::new(0),
            failure: OnceLock::new(),
        }
    }

    fn counts(&self) -> MutexGuard<'_, Counts> {
        self.counts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn count_messages(&self) {
        loop {
            let mut message = 0u32;
            let mut key = 0usize;
            let mut process: *mut OVERLAPPED = std::ptr::null_mut();
            let received = unsafe {
                GetQueuedCompletionStatus(
                    self.port.as_raw_handle(),
                    &mut message,
                    &mut key,
                    &mut process,
                    INFINITE,
                )
            };
            if received == 0 {
                let error = io::Error::last_os_error();
                self.failure.get_or_init(|| error.to_string());
                return;
            }
            if matches!(
                message,
                JOB_OBJECT_MSG_NEW_PROCESS
                    | JOB_OBJECT_MSG_EXIT_PROCESS
                    | JOB_OBJECT_MSG_ABNORMAL_EXIT_PROCESS
            ) && let Some(count) = self.counts().get(&key)
            {
                count.fetch_add(1, Ordering::Release);
            }
        }
    }
}

#[derive(Debug)]
pub(crate) struct JobChanges {
    port: &'static JobPort,
    key: usize,
    count: Arc<AtomicU64>,
}

impl JobChanges {
    pub(crate) fn of_empty_job(job: BorrowedHandle<'_>) -> io::Result<Self> {
        let changes = Self::counted_by(JobPort::shared()?);
        let association = JOBOBJECT_ASSOCIATE_COMPLETION_PORT {
            CompletionKey: std::ptr::without_provenance_mut(changes.key),
            CompletionPort: changes.port.port.as_raw_handle(),
        };
        let associated = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectAssociateCompletionPortInformation,
                (&raw const association).cast(),
                std::mem::size_of::<JOBOBJECT_ASSOCIATE_COMPLETION_PORT>() as u32,
            )
        };
        if associated == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(changes)
    }

    fn counted_by(port: &'static JobPort) -> Self {
        let key = port.last_key.fetch_add(1, Ordering::Relaxed) + 1;
        let count = Arc::new(AtomicU64::new(0));
        port.counts().insert(key, Arc::clone(&count));
        Self { port, key, count }
    }

    pub(crate) fn count(&self) -> Result<u64, &str> {
        match self.port.failure.get() {
            Some(failure) => Err(failure),
            None => Ok(self.count.load(Ordering::Acquire)),
        }
    }
}

impl Drop for JobChanges {
    fn drop(&mut self) {
        self.port.counts().remove(&self.key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_port_that_fails_gives_its_jobs_the_reason_instead_of_a_frozen_count() {
        let no_port = OwnedHandle::from(tempfile::tempfile().unwrap());
        let port: &'static JobPort = Box::leak(Box::new(JobPort::receiving_on(no_port)));
        let changes = JobChanges::counted_by(port);
        assert_eq!(changes.count(), Ok(0));

        port.count_messages();

        assert!(changes.count().is_err_and(|reason| !reason.is_empty()));
    }
}
