use std::{
    io::{ErrorKind, Write},
    os::fd::{AsRawFd, BorrowedFd, OwnedFd},
    sync::Arc,
    time::Instant,
};

use calloop::{InsertError, LoopHandle, PostAction};
use filedescriptor::{FileDescriptor, Pipe};
use wayland_client::{Connection, Proxy as _, protocol::wl_data_offer::WlDataOffer};
use wayland_protocols::wp::primary_selection::zv1::client::zwp_primary_selection_offer_v1::ZwpPrimarySelectionOfferV1;

use crate::linux::platform::{
    MAX_PIPE_READ_BYTES, PIPE_READ_TIMEOUT, clipboard_image, read_fd_with_deadline,
};
use gpui::{
    BackgroundExecutor, ClipboardImagePreferences, ClipboardItem, ClipboardReadError, Image,
    ImageFormat, Task,
};

/// Text mime types that we'll offer to other programs.
pub(crate) const TEXT_MIME_TYPES: [&str; 3] =
    ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];
pub(crate) const FILE_LIST_MIME_TYPE: &str = "text/uri-list";

/// Text mime types that we'll accept from other programs.
pub(crate) const ALLOWED_TEXT_MIME_TYPES: [&str; 2] = ["text/plain;charset=utf-8", "UTF8_STRING"];

const MAX_IMAGE_READ_ATTEMPTS: usize = 9;

type ReadTask = Task<Result<Option<ClipboardItem>, ClipboardReadError>>;

pub(crate) struct Clipboard {
    connection: Connection,
    loop_handle: LoopHandle<'static, ()>,
    background_executor: BackgroundExecutor,
    self_mime: String,
    standard: Selection<WlDataOffer>,
    primary: Selection<ZwpPrimarySelectionOfferV1>,
}

/// The state of the clipboard or the primary selection.
struct Selection<T: ReceiveData> {
    /// What this application last copied.
    contents: Option<ClipboardItem>,
    /// What the compositor last offered, including from this application.
    offer: Option<DataOffer<T>>,
    /// What an earlier read got from `offer`.
    cached_read: Option<ClipboardItem>,
}

pub(crate) trait ReceiveData {
    /// Asks for the data to be written to `fd`. Returns whether the offer was still valid.
    fn receive_data(&self, mime_type: String, fd: BorrowedFd<'_>) -> bool;
}

impl ReceiveData for WlDataOffer {
    fn receive_data(&self, mime_type: String, fd: BorrowedFd<'_>) -> bool {
        self.receive(mime_type, fd);
        self.is_alive()
    }
}

impl ReceiveData for ZwpPrimarySelectionOfferV1 {
    fn receive_data(&self, mime_type: String, fd: BorrowedFd<'_>) -> bool {
        self.receive(mime_type, fd);
        self.is_alive()
    }
}

#[derive(Clone, Debug)]
/// Wrapper for `WlDataOffer` and `ZwpPrimarySelectionOfferV1`, used to help track mime types.
pub(crate) struct DataOffer<T: ReceiveData> {
    pub(super) inner: T,
    mime_types: Vec<String>,
}

impl<T: ReceiveData> DataOffer<T> {
    pub(super) fn new(offer: T) -> Self {
        Self {
            inner: offer,
            mime_types: Vec::new(),
        }
    }

    pub(super) fn add_mime_type(&mut self, mime_type: String) {
        self.mime_types.push(mime_type)
    }

    fn has_mime_type(&self, mime_type: &str) -> bool {
        self.mime_types.iter().any(|t| t == mime_type)
    }

    /// Reads the text, or else an image, if it arrives before `deadline`.
    fn read(
        &self,
        connection: &Connection,
        preferences: &ClipboardImagePreferences,
        deadline: Instant,
    ) -> Option<ClipboardItem> {
        self.read_text(connection, deadline)
            .or_else(|| self.read_image(connection, preferences, deadline))
    }

    fn read_bytes(
        &self,
        connection: &Connection,
        mime_type: &str,
        deadline: Instant,
    ) -> Option<Vec<u8>> {
        // Don't request another format after one timed out.
        if Instant::now() >= deadline {
            return None;
        }
        let pipe = Pipe::new().ok()?;
        let requested = self.inner.receive_data(mime_type.to_string(), unsafe {
            // SAFETY: The write end stays open through the receive request.
            BorrowedFd::borrow_raw(pipe.write.as_raw_fd())
        });
        // A newer offer can replace this one during a background read. Nothing
        // is written then, which would look like empty contents.
        if !requested {
            return None;
        }
        let fd = pipe.read;
        drop(pipe.write);

        connection.flush().ok()?;

        match read_fd_with_deadline(fd, deadline, MAX_PIPE_READ_BYTES) {
            Ok(bytes) => Some(bytes),
            Err(err) => {
                log::error!("error reading clipboard pipe: {err:?}");
                None
            }
        }
    }

    fn read_text(&self, connection: &Connection, deadline: Instant) -> Option<ClipboardItem> {
        let mime_type = self.mime_types.iter().find(|&mime_type| {
            ALLOWED_TEXT_MIME_TYPES
                .iter()
                .any(|&allowed| allowed == mime_type)
        })?;
        let bytes = self.read_bytes(connection, mime_type, deadline)?;
        let text_content = match String::from_utf8(bytes) {
            Ok(content) => content,
            Err(e) => {
                log::error!("Failed to convert clipboard content to UTF-8: {}", e);
                return None;
            }
        };

        // Normalize the text to unix line endings, otherwise
        // copying from eg: firefox inserts a lot of blank
        // lines, and that is super annoying.
        let result = text_content.replace("\r\n", "\n");
        Some(ClipboardItem::new_string(result))
    }

    fn read_image(
        &self,
        connection: &Connection,
        preferences: &ClipboardImagePreferences,
        deadline: Instant,
    ) -> Option<ClipboardItem> {
        let mut candidates = self
            .mime_types
            .iter()
            .filter_map(|mime| Some((ImageFormat::from_mime_type(mime)?, mime)))
            .collect::<Vec<_>>();
        candidates.sort_by_key(|(format, _)| preferences.rank(format));
        candidates
            .into_iter()
            .take(MAX_IMAGE_READ_ATTEMPTS)
            .find_map(|(format, mime)| {
                let bytes = self
                    .read_bytes(connection, mime, deadline)
                    .filter(|bytes| !bytes.is_empty())?;
                Some(Image::from_bytes(format, bytes).into())
            })
    }
}

impl<T: ReceiveData> Selection<T> {
    fn new() -> Self {
        Self {
            contents: None,
            offer: None,
            cached_read: None,
        }
    }

    fn set_offer(&mut self, offer: Option<DataOffer<T>>) {
        self.cached_read = None;
        self.offer = offer;
    }

    /// The contents, or the offer to read them from if only another application has them.
    fn contents_or_offer(&self, self_mime: &str) -> Result<Option<ClipboardItem>, &DataOffer<T>> {
        let Some(offer) = self.offer.as_ref() else {
            return Ok(None);
        };
        if self.cached_read.is_some() {
            return Ok(self.cached_read.clone());
        }
        if offer.has_mime_type(self_mime) {
            return Ok(self.contents.clone());
        }
        Err(offer)
    }

    fn read(
        &mut self,
        connection: &Connection,
        self_mime: &str,
        preferences: &ClipboardImagePreferences,
    ) -> Option<ClipboardItem> {
        let offer = match self.contents_or_offer(self_mime) {
            Ok(contents) => return contents,
            Err(offer) => offer,
        };
        let item = offer.read(connection, preferences, Instant::now() + PIPE_READ_TIMEOUT)?;
        self.cached_read = Some(item.clone());
        Some(item)
    }

    fn read_async(
        &self,
        connection: &Connection,
        self_mime: &str,
        preferences: &ClipboardImagePreferences,
        executor: &BackgroundExecutor,
    ) -> ReadTask
    where
        T: Clone + Send + 'static,
    {
        let offer = match self.contents_or_offer(self_mime) {
            Ok(contents) => return Task::ready(Ok(contents)),
            Err(offer) => offer.clone(),
        };
        let connection = connection.clone();
        let preferences = preferences.clone();
        executor.spawn_blocking(move || {
            let deadline = Instant::now() + PIPE_READ_TIMEOUT;
            Ok(offer.read(&connection, &preferences, deadline))
        })
    }
}

impl Clipboard {
    pub(super) fn new(
        connection: Connection,
        loop_handle: LoopHandle<'static, ()>,
        background_executor: BackgroundExecutor,
    ) -> Self {
        Self {
            connection,
            loop_handle,
            background_executor,
            self_mime: format!("pid/{}", std::process::id()),
            standard: Selection::new(),
            primary: Selection::new(),
        }
    }

    pub(super) fn set(&mut self, item: ClipboardItem) {
        self.standard.contents = Some(item);
    }

    pub(super) fn set_primary(&mut self, item: ClipboardItem) {
        self.primary.contents = Some(item);
    }

    pub(super) fn set_offer(&mut self, data_offer: Option<DataOffer<WlDataOffer>>) {
        self.standard.set_offer(data_offer);
    }

    pub(super) fn set_primary_offer(
        &mut self,
        data_offer: Option<DataOffer<ZwpPrimarySelectionOfferV1>>,
    ) {
        self.primary.set_offer(data_offer);
    }

    pub(super) fn self_mime(&self) -> String {
        self.self_mime.clone()
    }

    /// The mime types to offer for `item`: its image's, then text.
    pub(super) fn mime_types(item: &ClipboardItem) -> Vec<String> {
        let mut types = Vec::new();
        if let Some(image) = clipboard_image(item) {
            types.push(image.format.mime_type().to_string());
        }
        if item.text().is_some() {
            types.extend(TEXT_MIME_TYPES.map(str::to_owned));
        }
        types
    }

    pub(super) fn send(&self, mime_type: String, fd: OwnedFd) {
        let Some(contents) = self.standard.contents.as_ref() else {
            return;
        };
        if let Some(image) = clipboard_image(contents)
            && image.format.mime_type() == mime_type
        {
            self.send_bytes(fd, image.bytes.clone());
        } else if TEXT_MIME_TYPES.contains(&mime_type.as_str())
            && let Some(text) = contents.text()
        {
            self.send_bytes(fd, text.into_bytes());
        }
    }

    pub(super) fn send_primary(&self, _mime_type: String, fd: OwnedFd) {
        if let Some(text) = self
            .primary
            .contents
            .as_ref()
            .and_then(|contents| contents.text())
        {
            self.send_bytes(fd, text.as_bytes().to_owned());
        }
    }

    pub(super) fn invalidate_reads(&mut self) {
        self.standard.cached_read = None;
        self.primary.cached_read = None;
    }

    pub(super) fn read(
        &mut self,
        preferences: &ClipboardImagePreferences,
    ) -> Option<ClipboardItem> {
        self.standard
            .read(&self.connection, &self.self_mime, preferences)
    }

    pub(super) fn read_primary(
        &mut self,
        preferences: &ClipboardImagePreferences,
    ) -> Option<ClipboardItem> {
        self.primary
            .read(&self.connection, &self.self_mime, preferences)
    }

    pub(super) fn read_async(&self, preferences: &ClipboardImagePreferences) -> ReadTask {
        self.standard.read_async(
            &self.connection,
            &self.self_mime,
            preferences,
            &self.background_executor,
        )
    }

    pub(super) fn read_primary_async(&self, preferences: &ClipboardImagePreferences) -> ReadTask {
        self.primary.read_async(
            &self.connection,
            &self.self_mime,
            preferences,
            &self.background_executor,
        )
    }

    pub(super) fn send_bytes(&self, fd: OwnedFd, bytes: Vec<u8>) {
        // The receiver creates the pipe, usually in blocking mode. Writing more
        // than it holds would then stop the event loop until the receiver reads.
        let mut fd = FileDescriptor::new(fd);
        if let Err(err) = fd.set_non_blocking(true) {
            log::error!("error preparing clipboard pipe: {err:?}");
            return;
        }
        let bytes = Arc::new(bytes);
        let mut written = 0;
        let inserted = self.loop_handle.insert_source(
            calloop::generic::Generic::new(fd, calloop::Interest::WRITE, calloop::Mode::Level),
            {
                let bytes = bytes.clone();
                move |_, fd, _| {
                    // SAFETY: The descriptor is only written to, not replaced or closed.
                    let fd = unsafe { fd.get_mut() };
                    Ok(write_available(fd, &bytes, &mut written))
                }
            },
        );
        let Err(InsertError { inserted, error }) = inserted else {
            return;
        };
        // epoll rejects regular files and `/dev/null`, which a receiver can pass
        // instead of a pipe.
        log::debug!("writing clipboard contents in the background: {error}");
        let mut fd = inserted.unwrap();
        self.background_executor
            .spawn_blocking(move || {
                let result = fd
                    .set_non_blocking(false)
                    .map_err(anyhow::Error::from)
                    .and_then(|()| Ok(fd.write_all(&bytes)?));
                if let Err(err) = result {
                    log::error!("error writing clipboard contents: {err:?}");
                }
            })
            .detach();
    }
}

/// Writes `bytes` from `written` on until `fd` is full, and returns whether to wait for more room.
fn write_available(fd: &mut impl Write, bytes: &[u8], written: &mut usize) -> PostAction {
    while *written < bytes.len() {
        match fd.write(&bytes[*written..]) {
            Ok(0) => return PostAction::Remove,
            Ok(n) => *written += n,
            Err(err) if err.kind() == ErrorKind::WouldBlock => return PostAction::Continue,
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            Err(_) => return PostAction::Remove,
        }
    }
    PostAction::Remove
}

#[cfg(test)]
mod tests {
    use super::*;
    use calloop::EventLoop;
    use gpui::TestAppContext;
    use std::{
        fs::File,
        io::{Read, Seek},
        os::unix::net::UnixStream,
        sync::{Mutex, mpsc},
        thread,
        time::Duration,
    };

    fn connection() -> (Connection, UnixStream) {
        let (client, server) = UnixStream::pair().unwrap();
        (Connection::from_socket(client).unwrap(), server)
    }

    #[test]
    fn an_image_is_offered_in_its_own_format_and_text_as_text() {
        let png = Image::from_bytes(ImageFormat::PNG, vec![1, 2, 3]);
        let image = ClipboardItem::new_image(&png);
        assert_eq!(Clipboard::mime_types(&image), [png.format.mime_type()]);
        let text = ClipboardItem::new_string("hello".into());
        assert_eq!(Clipboard::mime_types(&text), TEXT_MIME_TYPES);
    }

    #[test]
    fn empty_image_transfer_falls_back_to_next_offer() {
        struct Source;

        impl ReceiveData for Source {
            fn receive_data(&self, mime_type: String, fd: BorrowedFd<'_>) -> bool {
                if mime_type == "image/png" {
                    File::from(fd.try_clone_to_owned().unwrap())
                        .write_all(b"png")
                        .unwrap();
                }
                true
            }
        }

        let (connection, _server) = connection();
        let mut offer = DataOffer::new(Source);
        offer.add_mime_type("image/png".into());
        offer.add_mime_type("image/jxl".into());
        let jxl = ImageFormat::from_mime_type("image/jxl").unwrap();
        let preferences = ClipboardImagePreferences::new(&[jxl]);
        assert_eq!(
            offer.read_image(
                &connection,
                &preferences,
                Instant::now() + PIPE_READ_TIMEOUT
            ),
            Some(Image::from_bytes(ImageFormat::PNG, b"png".to_vec()).into())
        );
    }

    #[test]
    fn an_unresponsive_owner_is_asked_for_one_format() {
        #[derive(Default)]
        struct Source(Mutex<Vec<(String, OwnedFd)>>);

        impl ReceiveData for Source {
            fn receive_data(&self, mime_type: String, fd: BorrowedFd<'_>) -> bool {
                // Keeps the pipe open without writing to it.
                let fd = fd.try_clone_to_owned().unwrap();
                self.0.lock().unwrap().push((mime_type, fd));
                true
            }
        }

        let (connection, _server) = connection();
        let mut offer = DataOffer::new(Source::default());
        for mime_type in ["UTF8_STRING", "image/png", "image/bmp"] {
            offer.add_mime_type(mime_type.into());
        }
        let deadline = Instant::now() + Duration::from_millis(50);
        assert_eq!(
            offer.read(&connection, &ClipboardImagePreferences::default(), deadline),
            None
        );
        let requests = offer.inner.0.into_inner().unwrap();
        let requested = requests.iter().map(|(mime_type, _)| mime_type.as_str());
        assert_eq!(requested.collect::<Vec<_>>(), ["UTF8_STRING"]);
    }

    /// Writes its text when asked, unless a newer offer replaced it.
    #[derive(Clone)]
    struct TextSource {
        requests: Arc<Mutex<usize>>,
        alive: bool,
    }

    impl ReceiveData for TextSource {
        fn receive_data(&self, _: String, fd: BorrowedFd<'_>) -> bool {
            *self.requests.lock().unwrap() += 1;
            if self.alive {
                File::from(fd.try_clone_to_owned().unwrap())
                    .write_all(b"text")
                    .unwrap();
            }
            self.alive
        }
    }

    #[gpui::test]
    async fn an_async_read_does_not_wait_on_the_calling_thread(cx: &mut TestAppContext) {
        let text = ClipboardItem::new_string("text".into());
        for (alive, expected) in [(true, Some(text)), (false, None)] {
            let (connection, _server) = connection();
            let requests = Arc::new(Mutex::new(0));
            let mut offer = DataOffer::new(TextSource {
                requests: requests.clone(),
                alive,
            });
            offer.add_mime_type("UTF8_STRING".into());
            let mut selection = Selection::new();
            selection.set_offer(Some(offer));

            let preferences = ClipboardImagePreferences::default();
            let read = selection.read_async(&connection, "pid/1", &preferences, &cx.executor());
            assert_eq!(*requests.lock().unwrap(), 0);
            assert_eq!(read.await, Ok(expected));
            assert_eq!(*requests.lock().unwrap(), 1);
        }
    }

    #[gpui::test]
    fn sending_to_a_file_writes_it_in_the_background(cx: &mut TestAppContext) {
        let (connection, _server) = connection();
        let mut event_loop = EventLoop::<()>::try_new().unwrap();
        let clipboard = Clipboard::new(connection, event_loop.handle(), cx.executor());

        let path = std::env::temp_dir().join(format!("gpui-clipboard-{}", std::process::id()));
        let mut file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        std::fs::remove_file(&path).unwrap();
        let null = File::options().write(true).open("/dev/null").unwrap();

        clipboard.send_bytes(file.try_clone().unwrap().into(), b"text".to_vec());
        clipboard.send_bytes(null.into(), b"text".to_vec());
        // kqueue accepts files, so they are written here on FreeBSD.
        event_loop.dispatch(Duration::ZERO, &mut ()).unwrap();
        cx.run_until_parked();

        let mut written = String::new();
        file.rewind().unwrap();
        file.read_to_string(&mut written).unwrap();
        assert_eq!(written, "text");
    }

    #[test]
    fn writing_retries_interruptions_and_stops_when_nothing_is_accepted() {
        struct Receiver(Vec<std::io::Result<usize>>);

        impl Write for Receiver {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                self.0.remove(0)
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let mut written = 0;
        let mut receiver = Receiver(vec![
            Ok(1),
            Err(ErrorKind::Interrupted.into()),
            Ok(1),
            Err(ErrorKind::WouldBlock.into()),
            Ok(0),
        ]);
        assert!(matches!(
            write_available(&mut receiver, b"text", &mut written),
            PostAction::Continue
        ));
        assert_eq!(written, 2);
        assert!(matches!(
            write_available(&mut receiver, b"text", &mut written),
            PostAction::Remove
        ));
        assert_eq!(written, 2);
    }

    #[gpui::test]
    fn sending_to_a_receiver_that_is_not_reading_does_not_block_the_event_loop(
        cx: &mut TestAppContext,
    ) {
        let (connection, _server) = connection();
        let mut event_loop = EventLoop::<()>::try_new().unwrap();
        let clipboard = Clipboard::new(connection, event_loop.handle(), cx.executor());

        // More than a pipe holds.
        let bytes = (0..1u32 << 18)
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        let (mut read, write) = std::io::pipe().unwrap();
        let (dispatched, wait_for_dispatch) = mpsc::channel();
        let receiver = thread::spawn(move || {
            // The timeout only ends a failing test, by unblocking the event loop.
            let event_loop_returned = wait_for_dispatch
                .recv_timeout(Duration::from_secs(10))
                .is_ok();
            let mut received = Vec::new();
            read.read_to_end(&mut received).unwrap();
            (event_loop_returned, received)
        });

        clipboard.send_bytes(write.into(), bytes.clone());
        event_loop.dispatch(Duration::ZERO, &mut ()).unwrap();
        dispatched.send(()).ok();
        while !receiver.is_finished() {
            event_loop
                .dispatch(Duration::from_millis(10), &mut ())
                .unwrap();
        }

        let (event_loop_returned, received) = receiver.join().unwrap();
        assert!(event_loop_returned, "the write blocked the event loop");
        assert!(received == bytes, "received {} bytes", received.len());
    }
}
