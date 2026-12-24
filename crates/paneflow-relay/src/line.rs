use crate::locked;
use iroh_relay::ExportKeyingMaterial;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll, ready};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::{Instant, Sleep};
use tokio_util::sync::{CancellationToken, WaitForCancellationFutureOwned};

const STRANGER_BYTES: usize = 128 * 1024;
const LARGEST_WRITE: usize = 16 * 1024;
const CREDIT: Duration = Duration::from_millis(250);

#[derive(Debug)]
struct Pace {
    bytes_per_second: u32,
    paid_until: Instant,
}

impl Pace {
    fn new(bytes_per_second: u32) -> Mutex<Self> {
        Mutex::new(Self {
            bytes_per_second,
            paid_until: Instant::now(),
        })
    }

    fn spend(&mut self, bytes: usize, now: Instant) -> Option<Instant> {
        let cost = Duration::from_secs_f64(bytes as f64 / f64::from(self.bytes_per_second));
        self.paid_until = self.paid_until.max(now) + cost;
        self.paid_until
            .checked_sub(CREDIT)
            .filter(|resume| *resume > now)
    }
}

#[derive(Debug)]
pub(crate) struct Quota {
    from_device: Mutex<Pace>,
    to_device: Mutex<Pace>,
}

impl Quota {
    pub(crate) fn new(bytes_per_second: u32) -> Arc<Self> {
        Arc::new(Self {
            from_device: Pace::new(bytes_per_second),
            to_device: Pace::new(bytes_per_second),
        })
    }
}

#[derive(Debug, Default)]
pub(crate) struct Line {
    cut: CancellationToken,
    allowance: OnceLock<Option<Arc<Quota>>>,
}

impl Line {
    pub(crate) fn cut(&self) {
        self.cut.cancel();
    }

    pub(crate) fn grant(&self, quota: Option<Arc<Quota>>) {
        let _ = self.allowance.set(quota);
    }
}

pub(crate) struct Metered<S> {
    inner: S,
    line: Arc<Line>,
    cut: Pin<Box<WaitForCancellationFutureOwned>>,
    read_by_a_stranger: usize,
    read_pause: Option<Pin<Box<Sleep>>>,
    write_pause: Option<Pin<Box<Sleep>>>,
}

impl<S> Metered<S> {
    pub(crate) fn new(inner: S, line: Arc<Line>) -> Self {
        Self {
            inner,
            cut: Box::pin(line.cut.clone().cancelled_owned()),
            line,
            read_by_a_stranger: 0,
            read_pause: None,
            write_pause: None,
        }
    }

    pub(crate) fn get_ref(&self) -> &S {
        &self.inner
    }

    fn poll_cut(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        match self.cut.as_mut().poll(cx) {
            Poll::Ready(()) => Err(io::ErrorKind::ConnectionAborted.into()),
            Poll::Pending => Ok(()),
        }
    }
}

fn poll_pause(pause: &mut Option<Pin<Box<Sleep>>>, cx: &mut Context<'_>) -> Poll<()> {
    if let Some(sleep) = pause {
        ready!(sleep.as_mut().poll(cx));
        *pause = None;
    }
    Poll::Ready(())
}

fn pause_after(pace: &Mutex<Pace>, bytes: usize) -> Option<Pin<Box<Sleep>>> {
    locked(pace)
        .spend(bytes, Instant::now())
        .map(|resume| Box::pin(tokio::time::sleep_until(resume)))
}

impl<S: AsyncRead + Unpin> AsyncRead for Metered<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        this.poll_cut(cx)?;
        if this.read_by_a_stranger >= STRANGER_BYTES && this.line.allowance.get().is_none() {
            return Poll::Ready(Err(io::ErrorKind::FileTooLarge.into()));
        }
        ready!(poll_pause(&mut this.read_pause, cx));
        let before = buffer.filled().len();
        ready!(Pin::new(&mut this.inner).poll_read(cx, buffer))?;
        let bytes = buffer.filled().len() - before;
        match this.line.allowance.get() {
            Some(Some(quota)) => this.read_pause = pause_after(&quota.from_device, bytes),
            Some(None) => {}
            None => this.read_by_a_stranger += bytes,
        }
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Metered<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = &mut *self;
        this.poll_cut(cx)?;
        ready!(poll_pause(&mut this.write_pause, cx));
        let bytes = &bytes[..bytes.len().min(LARGEST_WRITE)];
        let written = ready!(Pin::new(&mut this.inner).poll_write(cx, bytes))?;
        if let Some(Some(quota)) = this.line.allowance.get() {
            this.write_pause = pause_after(&quota.to_device, written);
        }
        Poll::Ready(Ok(written))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_cut(cx)?;
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_cut(cx)?;
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

impl<S: ExportKeyingMaterial> ExportKeyingMaterial for Metered<S> {
    fn export_keying_material<T: AsMut<[u8]>>(
        &self,
        output: T,
        label: &[u8],
        context: Option<&[u8]>,
    ) -> Option<T> {
        self.inner.export_keying_material(output, label, context)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn two_connections_of_a_device_share_one_allowance() {
        let quota = Quota::new(100_000);
        let now = Instant::now();
        let spend = |bytes| locked(&quota.to_device).spend(bytes, now);
        assert_eq!(spend(20_000), None);
        let first = spend(100_000).unwrap() - now;
        let second = spend(100_000).unwrap() - now;
        assert!(first >= Duration::from_millis(900), "{first:?}");
        assert!(second >= Duration::from_millis(1900), "{second:?}");
        assert_eq!(locked(&quota.from_device).spend(20_000, now), None);
    }

    #[tokio::test]
    async fn a_stranger_cannot_make_the_relay_read_without_end() {
        let (near, mut far) = tokio::io::duplex(STRANGER_BYTES * 2);
        far.write_all(&vec![0; STRANGER_BYTES + 1]).await.unwrap();
        let mut stranger = Metered::new(near, Arc::default());
        let mut read = Vec::new();
        assert!(stranger.read_to_end(&mut read).await.is_err());

        let (near, mut far) = tokio::io::duplex(STRANGER_BYTES * 2);
        far.write_all(&vec![0; STRANGER_BYTES + 1]).await.unwrap();
        drop(far);
        let line = Arc::new(Line::default());
        line.grant(None);
        let mut known = Metered::new(near, line);
        assert_eq!(
            known.read_to_end(&mut read).await.unwrap(),
            STRANGER_BYTES + 1
        );
    }

    #[tokio::test(start_paused = true)]
    async fn cutting_a_line_ends_a_write_that_waits_for_its_turn() {
        let (near, _far) = tokio::io::duplex(1024 * 1024);
        let line = Arc::new(Line::default());
        line.grant(Some(Quota::new(1)));
        let mut slow = Metered::new(near, line.clone());
        let writing = tokio::spawn(async move { slow.write_all(&[0; 64 * 1024]).await });
        tokio::task::yield_now().await;
        line.cut();
        let error = writing.await.unwrap().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
    }
}
