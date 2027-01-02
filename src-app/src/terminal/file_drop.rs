use std::cell::RefCell;
use std::fs;
use std::io::{self, BufWriter, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use gpui::{Context, IntoElement, Render, Styled, Window, div};
use paneflow_api::methods::surface_type::{Described, DragCell, Dragged};
use paneflow_api::methods::terminal_files::{Dropped, ItemToSend, MOST_ITEMS_DROPPED, UPLOAD};
use paneflow_files::{Budget, Plan, shown};
use paneflow_wire::bytes::{ByteStream, EndCode};
use paneflow_wire::link::{Link, LinkError};
use serde_json::{Value, json};

use super::drag_out::Offer;
use super::host_link::HostRoute;
use super::{TerminalEvent, TerminalView};
use crate::app::diff_dock::code::spawn_blocking_then;
use crate::surface_ui::{DeclaredType, SurfaceDrop};

pub(super) const ANSWER: Duration = Duration::from_secs(30);
const SENT_TOGETHER: usize = 8;
const PIECE: usize = 64 * 1024;
const LONGEST_REASON: u64 = 4096;
const OUT_OF_MEMORY: &str = "There are too many files to drop at once";
const SERVER_TOO_OLD: &str =
    "The server of this terminal can't receive files yet. Update it, then try again.";

pub(super) enum Given {
    Paths(Vec<PathBuf>),
    Image(PathBuf),
}

#[derive(Default)]
pub(crate) struct SurfaceFileDrag(
    pub(super) Rc<RefCell<Option<DragOrigin>>>,
    pub(super) RefCell<Option<Arc<Offer>>>,
);

impl SurfaceFileDrag {
    pub(crate) fn refused(&self, style: gpui::StyleRefinement) -> gpui::StyleRefinement {
        if self.0.borrow().is_some() {
            style.cursor(gpui::CursorStyle::OperationNotAllowed)
        } else {
            style
        }
    }
}

#[derive(Clone)]
pub(super) struct DragOrigin {
    pub(super) route: HostRoute,
    pub(super) surface: u64,
    pub(super) at: DragCell,
}

pub(super) struct FileDragPreview;

impl Render for FileDragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_0()
    }
}

enum Outcome {
    Pasted,
    Unsupported,
}

struct Target {
    link: Link,
    session: String,
    surface: u64,
    reads_this_disk: bool,
    surface_drop: Option<SurfaceDrop>,
}

impl Target {
    fn call(&self, method: &str, mut params: Value) -> Result<Option<Value>, LinkError> {
        params["session"] = json!(self.session);
        self.link.call_if_supported(method, params, ANSWER)
    }

    fn give(&self, given: &Given) -> Result<Outcome, String> {
        match given {
            Given::Paths(paths) => self.drop_paths(paths),
            Given::Image(path) if self.surface_drop.is_some() => {
                self.drop_paths(std::slice::from_ref(path))
            }
            Given::Image(path) => self.upload(path),
        }
    }

    fn drop_paths(&self, paths: &[PathBuf]) -> Result<Outcome, String> {
        let paths = match self.surface_drop {
            Some(SurfaceDrop::FirstFile) => &paths[..paths.len().min(1)],
            _ => paths,
        };
        if !self.reads_this_disk && paths.len() > MOST_ITEMS_DROPPED {
            return Err(format!(
                "You can drop {MOST_ITEMS_DROPPED} items at a time, and this is {}",
                paths.len()
            ));
        }
        let budget = Arc::new(Budget::default());
        let mut plans = Vec::with_capacity(paths.len());
        let mut items = Vec::with_capacity(paths.len());
        for path in paths {
            let plan = if self.reads_this_disk {
                None
            } else {
                let share = budget.share().map_err(|_| OUT_OF_MEMORY)?;
                let sources = std::slice::from_ref(path);
                let plan = Plan::new(sources, true, share, &|| !self.link.is_closed());
                Some(plan.map_err(|problem| problem.message)?)
            };
            items.push(described(path, plan.as_ref())?);
            plans.push(plan);
        }
        let Some(dropped) = self.request_drop(json!(items), None)? else {
            return Ok(Outcome::Unsupported);
        };
        send_all(&dropped.send, |item| {
            plans
                .get(item.item as usize)
                .and_then(Option::as_ref)
                .ok_or_else(|| "The server can't open what you dropped".to_owned())
                .and_then(|plan| self.send_item(plan, item))
        })?;
        Ok(Outcome::Pasted)
    }

    fn request_drop(&self, items: Value, at: Option<DragCell>) -> Result<Option<Dropped>, String> {
        let mut args = json!({"items": items});
        if let Some(at) = at {
            args["at"] = json!(at);
        }
        let answer = if self.surface_drop.is_some() {
            self.link
                .call_if_supported(
                    "surface.call",
                    json!({"surface_id": self.surface, "method": "drop", "args": args}),
                    ANSWER,
                )
                .map_err(|error| error.message)?
                .map(surface_result)
        } else {
            self.call("terminal.drop", json!({"items": items}))
                .map_err(|error| error.message)?
        };
        answer
            .map(serde_json::from_value)
            .transpose()
            .map_err(|error| error.to_string())
    }

    fn drop_from(&self, origin: DragOrigin, at: DragCell) -> Result<Option<Outcome>, String> {
        let from = origin.route.link().map_err(|error| error.to_string())?;
        let source = described_surface(&from, origin.surface)?;
        let target = described_surface(&self.link, self.surface)?;
        if source.surface.drag.is_empty() || target.surface.drop.is_empty() {
            return Ok(Some(Outcome::Unsupported));
        }
        let same_disk =
            source.surface.host_id.is_some() && source.surface.host_id == target.surface.host_id;
        let result = from
            .call(
                "surface.call",
                json!({"surface_id": origin.surface, "method": "drag", "args": {"at": origin.at}}),
                ANSWER,
            )
            .map_err(|error| error.message)?;
        let Dragged { mut items } =
            serde_json::from_value(surface_result(result)).map_err(|error| error.to_string())?;
        if items.is_empty() {
            return Ok(None);
        }
        if matches!(self.surface_drop, Some(SurfaceDrop::FirstFile)) {
            items.truncate(1);
        }
        let references = items
            .iter_mut()
            .map(|item| {
                if !same_disk {
                    item.path = None;
                }
                item.reference.take()
            })
            .collect::<Vec<_>>();
        let sends_position = target
            .api
            .methods
            .get("drop")
            .is_some_and(|drop| drop.input_schema["properties"].get("at").is_some());
        let Some(dropped) = self.request_drop(json!(items), sends_position.then_some(at))? else {
            return Ok(Some(Outcome::Unsupported));
        };
        send_all(&dropped.send, |item| {
            let reference = references
                .get(item.item as usize)
                .and_then(Option::as_deref)
                .ok_or("The source did not offer the requested file")?;
            let source = open_stream(&from, origin.surface, reference)?;
            let target = self.open(&item.reference)?;
            if let Err(error) = relay_archive(&source, &target) {
                source.end(EndCode::Aborted);
                target.end(EndCode::Aborted);
                return Err(error);
            }
            finish(&target, Ok(()))
        })?;
        Ok(Some(Outcome::Pasted))
    }

    fn send_item(&self, plan: &Plan, item: &ItemToSend) -> Result<(), String> {
        let stream = self.open(&item.reference)?;
        let mut out = BufWriter::with_capacity(PIECE, &stream);
        let packed = plan.pack(&mut out).and_then(|_| out.flush());
        finish(&stream, packed)
    }

    fn upload(&self, path: &Path) -> Result<Outcome, String> {
        let unreadable = |error: io::Error| format!("Can't read {}: {error}", shown(path));
        let content = fs::read(path).map_err(unreadable)?;
        let reference = format!("{UPLOAD}{}", uuid::Uuid::new_v4());
        let ready = self
            .call(
                "terminal.upload_begin",
                json!({"ref": reference, "name": name_of(path)?, "size": content.len()}),
            )
            .map_err(|error| error.message)?;
        if ready.is_none() {
            return Ok(Outcome::Unsupported);
        }
        let stream = self.open(&reference)?;
        finish(&stream, stream.write_all(&content))?;
        Ok(Outcome::Pasted)
    }

    fn open(&self, reference: &str) -> Result<ByteStream, String> {
        open_stream(&self.link, self.surface, reference)
    }
}

fn relay_archive(source: &ByteStream, target: &ByteStream) -> Result<(), String> {
    const TAR_END: usize = 1024;
    let mut buffer = vec![0; PIECE + TAR_END];
    let mut kept = 0;
    loop {
        let read = source
            .read(&mut buffer[kept..])
            .map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        let total = kept + read;
        let forwarded = total.saturating_sub(TAR_END);
        target
            .write_all(&buffer[..forwarded])
            .map_err(|error| error.to_string())?;
        buffer.copy_within(forwarded..total, 0);
        kept = total - forwarded;
    }
    if source.wait_for_the_end() != EndCode::Ok {
        return Err("The copy was interrupted".into());
    }
    target
        .write_all(&buffer[..kept])
        .map_err(|error| error.to_string())
}

fn described_surface(link: &Link, surface: u64) -> Result<Described, String> {
    let response = link
        .call("surface.describe", json!({"surface_id": surface}), ANSWER)
        .map_err(|error| error.message)?;
    serde_json::from_value(response).map_err(|error| error.to_string())
}

pub(super) fn surface_result(response: Value) -> Value {
    response.get("result").cloned().unwrap_or(response)
}

fn send_all(
    items: &[ItemToSend],
    send_item: impl Fn(&ItemToSend) -> Result<(), String> + Sync,
) -> Result<(), String> {
    let next = AtomicUsize::new(0);
    let failed: Mutex<Option<String>> = Mutex::default();
    let first_failure = || failed.lock().unwrap_or_else(PoisonError::into_inner);
    std::thread::scope(|scope| {
        for _ in 0..SENT_TOGETHER.min(items.len()) {
            scope.spawn(|| {
                while first_failure().is_none()
                    && let Some(item) = items.get(next.fetch_add(1, Ordering::Relaxed))
                {
                    if let Err(reason) = send_item(item) {
                        first_failure().get_or_insert(reason);
                    }
                }
            });
        }
    });
    first_failure().take().map_or(Ok(()), Err)
}

pub(super) fn open_stream(
    link: &Link,
    surface: u64,
    reference: &str,
) -> Result<ByteStream, String> {
    link.open_bytes(surface, reference, ANSWER)
        .map_err(|error| error.message)
}

fn finish(stream: &ByteStream, written: io::Result<()>) -> Result<(), String> {
    match written {
        Err(error) if stream.ended().is_none() => Err(error.to_string()),
        _ => {
            stream.finish_writing();
            settled(stream)
        }
    }
}

fn settled(stream: &ByteStream) -> Result<(), String> {
    let mut reason = Vec::new();
    let _ = stream.take(LONGEST_REASON).read_to_end(&mut reason);
    match stream.wait_for_the_end() {
        EndCode::Ok => Ok(()),
        _ if reason.is_empty() => Err("The copy was interrupted".to_owned()),
        _ => Err(String::from_utf8_lossy(&reason).into_owned()),
    }
}

fn name_of(path: &Path) -> Result<&str, String> {
    path.file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("{} has no name that can be sent", shown(path)))
}

fn described(path: &Path, plan: Option<&Plan>) -> Result<Value, String> {
    let told = fs::metadata(path)
        .or_else(|error| match plan {
            None => fs::symlink_metadata(path),
            Some(_) => Err(error),
        })
        .map_err(|error| format!("Can't read {}: {error}", shown(path)))?;
    let mut item = if told.is_dir() {
        json!({"kind": "directory"})
    } else {
        json!({"kind": "file", "size": told.len()})
    };
    if plan.is_none()
        && let Some(path) = path.to_str()
    {
        item["path"] = json!(path);
    }
    if let Some(plan) = plan {
        item["size"] = json!(plan.totals().size);
    }
    match name_of(path) {
        Ok(name) => item["name"] = json!(name),
        Err(_) if item["path"].is_string() => {}
        Err(reason) => return Err(reason),
    }
    Ok(item)
}

impl TerminalView {
    fn route_for_files(&self) -> Option<HostRoute> {
        if self.terminal.exited.is_some() {
            return None;
        }
        self.remote_link.clone().map(HostRoute::Remote).or_else(|| {
            let hosted = self.terminal.hosted.as_ref()?;
            Some(HostRoute::Local(hosted.endpoint.clone()))
        })
    }

    pub(super) fn take_surface_file_drag_origin(&mut self) -> Option<DragOrigin> {
        let (at, _) = self.file_drag_press.take()?;
        self.held_buttons
            .retain(|button| *button != paneflow_api::methods::surface::MouseButton::Left);
        Some(DragOrigin {
            route: self.route_for_files()?,
            surface: self.server_address().1,
            at,
        })
    }

    pub(super) fn offers_surface_file(&self) -> bool {
        matches!(
            self.declared_type().and_then(DeclaredType::surface_drop),
            Some(SurfaceDrop::AllFiles)
        )
    }

    pub(super) fn can_take_surface_file(&self) -> bool {
        self.route_for_files().is_some()
            && self
                .declared_type()
                .is_none_or(|declared| declared.surface_drop().is_some())
    }

    pub(super) fn handle_surface_file_drop(
        &mut self,
        drag: &SurfaceFileDrag,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.can_take_surface_file()
            && let Some(origin) = drag.0.borrow_mut().take()
        {
            self.take_surface_file(origin, window, cx);
        }
    }

    pub(super) fn take_surface_file(
        &mut self,
        origin: DragOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(route), Some(at)) = (
            self.route_for_files(),
            self.file_drag_cell_at(window.mouse_position()),
        ) else {
            return;
        };
        let session = self.terminal.session_id.to_string();
        let surface = self.server_address().1;
        let surface_drop = self.declared_type().and_then(DeclaredType::surface_drop);
        spawn_blocking_then(
            cx,
            move || {
                let link = route.link().map_err(|error| error.to_string())?;
                Target {
                    link,
                    session,
                    surface,
                    reads_this_disk: false,
                    surface_drop,
                }
                .drop_from(origin, at)
            },
            |view: &mut Self, outcome, cx| match outcome {
                Ok(Some(Outcome::Pasted)) => {
                    view.terminal.session_backend().clear_selection();
                    view.show_what_was_pasted(cx);
                }
                Ok(Some(Outcome::Unsupported)) => {
                    cx.emit(TerminalEvent::Notice(SERVER_TOO_OLD.into()))
                }
                Ok(None) => {}
                Err(reason) => cx.emit(TerminalEvent::Notice(reason)),
            },
        );
    }

    pub(super) fn give_files(&mut self, given: Given, cx: &mut Context<Self>) {
        let Some(route) = self.route_for_files() else {
            return self.paste_paths_here(&given, cx);
        };
        let session = self.terminal.session_id.to_string();
        let surface = self.server_address().1;
        let runs_far = self.terminal.on_another_host;
        let surface_drop = self.declared_type().and_then(DeclaredType::surface_drop);
        spawn_blocking_then(
            cx,
            move || {
                let outcome = route
                    .link()
                    .map_err(|error| error.to_string())
                    .and_then(|link| {
                        let reads_this_disk = !runs_far && link.endpoint().local_path().is_some();
                        Target {
                            link,
                            reads_this_disk,
                            session,
                            surface,
                            surface_drop,
                        }
                        .give(&given)
                    });
                (given, outcome)
            },
            move |view: &mut Self, (given, outcome), cx| match outcome {
                Ok(Outcome::Pasted) => {
                    view.terminal.session_backend().clear_selection();
                    view.show_what_was_pasted(cx);
                }
                Ok(Outcome::Unsupported) if surface_drop.is_some() => {
                    cx.emit(TerminalEvent::Notice(SERVER_TOO_OLD.into()));
                }
                Ok(Outcome::Unsupported) => view.paste_paths_here(&given, cx),
                Err(reason) => cx.emit(TerminalEvent::Notice(reason)),
            },
        );
    }

    fn paste_paths_here(&mut self, given: &Given, cx: &mut Context<Self>) {
        if self.terminal.names_files_elsewhere() {
            cx.emit(TerminalEvent::Notice(SERVER_TOO_OLD.to_owned()));
            return;
        }
        let paths = match given {
            Given::Paths(paths) => paths.as_slice(),
            Given::Image(path) => std::slice::from_ref(path),
        };
        if let Some(text) = super::input::paths_to_pty_text(paths, self.terminal.shell_quoting) {
            self.write_paste_text(&text);
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestBackgroundExecutorExt as _;
    use std::cell::RefCell;
    use std::time::Instant;

    use gpui::{
        AppContext, Entity, ExternalPaths, FileDropEvent, Modifiers, MouseButton, ParentElement,
        TestAppContext, VisualTestContext, point, px,
    };
    use paneflow_config::schema::SessionId;
    use paneflow_wire::link::LinkHello;
    use paneflow_wire::transport::{RecvHalf, RemoteStream, SendHalf};

    use super::*;
    use crate::app::layout_pins::ran_in_its_own_home;
    use crate::terminal::host_link::HostLinkState;
    use crate::test_server::TestServer;

    const PATIENCE: Duration = Duration::from_secs(60);

    struct Tunnel {
        peer: paneflow_wire::Peer,
        reader: Mutex<RecvHalf>,
        writer: Mutex<SendHalf>,
    }

    impl RemoteStream for Tunnel {
        fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
            self.reader
                .lock()
                .unwrap()
                .recv(buffer, Instant::now() + timeout)
        }

        fn send_all(&self, payload: &[u8], timeout: Duration) -> io::Result<()> {
            self.writer.lock().unwrap().send_all(payload, timeout)
        }

        fn break_off(&self) {
            self.peer.break_off();
        }
    }

    fn on_another_machine(server: &TestServer) -> paneflow_wire::Endpoint {
        let path = server.endpoint.clone();
        paneflow_wire::Endpoint::remote("lab", move |timeout| {
            let duplex = paneflow_wire::Duplex::connect(&path, timeout)?;
            let peer = duplex.peer();
            let (reader, writer) = duplex.split();
            Ok(Tunnel {
                peer,
                reader: Mutex::new(reader),
                writer: Mutex::new(writer),
            })
        })
        .unwrap()
    }

    struct Pane {
        shell_folder: tempfile::TempDir,
        desktop: tempfile::TempDir,
        session: SessionId,
        view: Entity<TerminalView>,
        notices: Rc<RefCell<Vec<String>>>,
        link: Link,
        server: TestServer,
        _home: tempfile::TempDir,
    }

    impl Pane {
        fn open(
            endpoint: impl FnOnce(&TestServer) -> paneflow_wire::Endpoint,
            cx: &mut TestAppContext,
        ) -> (Self, VisualTestContext) {
            Self::open_surface(endpoint, None, cx)
        }

        fn open_surface(
            endpoint: impl FnOnce(&TestServer) -> paneflow_wire::Endpoint,
            variant: Option<&str>,
            cx: &mut TestAppContext,
        ) -> (Self, VisualTestContext) {
            cx.executor().allow_parking();
            let home = tempfile::tempdir().unwrap();
            let shell_folder = tempfile::tempdir().unwrap();
            let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
            fs::write(
                home.path().join("paneflow.json"),
                json!({"default_shell": shell, "shell_integration": false}).to_string(),
            )
            .unwrap();
            let server = TestServer::start(home.path());
            let hello = LinkHello::new("app", "paneflow-desktop", env!("CARGO_PKG_VERSION"));
            let link = Link::open(endpoint(&server), hello, |_, _| {}).unwrap();
            let call = |method, params| link.call(method, params, PATIENCE).unwrap();
            call("workspace.attach_all", json!({"event_scope": "all"}));
            let workspace = call(
                "workspace.create",
                json!({"name": "files", "cwd": shell_folder.path()}),
            )["workspace_id"]
                .as_u64()
                .unwrap();
            let drawn_id = variant.map(|variant| {
                let options = if variant == "files.browser" {
                    json!({"cwd": shell_folder.path()})
                } else {
                    json!({})
                };
                call(
                    "surface.create",
                    json!({"variant": variant, "options": options}),
                )["surface_id"]
                    .as_u64()
                    .unwrap()
            });
            let deadline = Instant::now() + PATIENCE;
            let surface = loop {
                let shown = call("workspace.view", json!({"workspace_id": workspace}));
                let panes = shown["tabs"][0]["panes"].as_array().unwrap();
                if let Some(surface) = panes.iter().map(|pane| &pane["surface"]).find(|surface| {
                    surface["session"].is_string()
                        && drawn_id.is_none_or(|id| surface["surface_id"] == id)
                }) {
                    break surface.clone();
                }
                assert!(Instant::now() < deadline, "{shown}");
                std::thread::sleep(Duration::from_millis(25));
            };
            let session: SessionId = serde_json::from_value(surface["session"].clone()).unwrap();
            let id = surface["surface_id"].as_u64().unwrap();
            let definition = if drawn_id.is_some() {
                let shown = call("workspace.view", json!({"workspace_id": workspace}));
                let layout: paneflow_layout::Workspace =
                    serde_json::from_value(shown["layout"].clone()).unwrap();
                layout
                    .surfaces()
                    .find(|surface| surface.id.0 == id)
                    .unwrap()
                    .definition
                    .clone()
            } else {
                paneflow_config::schema::SurfaceDefinition::default()
            };
            let through = Some((id, link.clone()));
            let (view, mut cx) = cx.add_window_view(|_, cx| {
                TerminalView::attach_existing(
                    workspace,
                    None,
                    &definition,
                    session.clone(),
                    through,
                    cx,
                )
            });
            let notices = Rc::new(RefCell::new(Vec::new()));
            let heard = Rc::clone(&notices);
            cx.update(|_, cx| {
                cx.subscribe(&view, move |_, event: &TerminalEvent, _| {
                    if let TerminalEvent::Notice(notice) = event {
                        heard.borrow_mut().push(notice.clone());
                    }
                })
                .detach();
            });
            let mut pane = Self {
                shell_folder,
                desktop: tempfile::tempdir().unwrap(),
                session,
                view,
                notices,
                link,
                server,
                _home: home,
            };
            let view = pane.view.clone();
            pane.until("the window never attached", &mut cx, |_, cx| {
                view.read_with(cx, |view, _| {
                    view.terminal.host_link == HostLinkState::Attached
                })
            });
            if drawn_id.is_some() {
                return (pane, cx);
            }
            let view = pane.view.clone();
            pane.until(
                "the shell never got the size of the window",
                &mut cx,
                |pane, cx| {
                    let shown = view.read_with(cx, |view, _| view.window_size_for_test());
                    let told = pane.server.host().inspect(&pane.session).unwrap();
                    let launch = told.manifest.launch;
                    shown.is_some_and(|shown| {
                        (shown.cols, shown.rows)
                            == (usize::from(launch.cols), usize::from(launch.rows))
                    })
                },
            );
            pane.type_in(if cfg!(windows) {
                "echo re^ady\r"
            } else {
                "echo re''ady\r"
            });
            pane.until("the shell never answered", &mut cx, |pane, _| {
                let text = pane.text();
                text.contains("ready") && text.ends_with(['>', '$', '#', '%'])
            });
            (pane, cx)
        }

        fn type_in(&self, text: &str) {
            self.server
                .host()
                .input(&self.session, None, text.as_bytes().to_vec())
                .unwrap();
        }

        fn text(&self) -> String {
            let shown = self.server.host().text(&self.session).unwrap().text;
            shown.split_whitespace().collect()
        }

        fn until(
            &mut self,
            what: &str,
            cx: &mut VisualTestContext,
            mut done: impl FnMut(&Self, &mut VisualTestContext) -> bool,
        ) {
            let deadline = Instant::now() + PATIENCE;
            loop {
                cx.run_until_parked_with_frame();
                if done(self, cx) {
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "{what}: {:?} {}",
                    self.notices.borrow(),
                    self.text()
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        fn drop_from_the_desktop(&self, names: &[&str], cx: &mut VisualTestContext) {
            let paths = names.iter().map(|name| self.desktop.path().join(name));
            let position = gpui::point(gpui::px(60.), gpui::px(60.));
            cx.simulate_event(FileDropEvent::Entered {
                position,
                paths: ExternalPaths(paths.collect()),
            });
            cx.simulate_event(FileDropEvent::Submit { position });
        }

        fn close(self, cx: &mut VisualTestContext) {
            self.view
                .update(cx, |view, _| view.terminal.ghostty_session().shutdown());
            self.link.close();
        }
    }

    const PHOTO: &str = "it's my été.txt";

    struct DropPanes {
        left: Entity<TerminalView>,
        right: Entity<TerminalView>,
        viewer: Entity<TerminalView>,
    }

    impl Render for DropPanes {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let panes = [&self.left, &self.right, &self.viewer];
            div()
                .flex()
                .size_full()
                .children(panes.map(|pane| div().flex_1().min_w_0().h_full().child(pane.clone())))
        }
    }

    #[gpui::test]
    fn a_browser_file_crosses_panes_only_when_the_drag_finishes_on_the_target(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        let name = "from-left.txt";
        fs::write(source.path().join(name), "from the left browser").unwrap();
        let server = TestServer::start(home.path());
        let hello = LinkHello::new("app", "paneflow-desktop", env!("CARGO_PKG_VERSION"));
        let link = Link::open(server.endpoint.as_path(), hello, |_, _| {}).unwrap();
        let call = |method, params| link.call(method, params, PATIENCE).unwrap();
        call("workspace.attach_all", json!({"event_scope": "all"}));
        let workspace = call(
            "workspace.create",
            json!({"name": "files", "cwd": source.path()}),
        )["workspace_id"]
            .as_u64()
            .unwrap();
        let prepare = |variant, options| {
            let created = call(
                "surface.create",
                json!({"variant": variant, "options": options}),
            );
            let id = created["surface_id"].as_u64().unwrap();
            let deadline = Instant::now() + PATIENCE;
            loop {
                let shown = call("workspace.view", json!({"workspace_id": workspace}));
                let layout: paneflow_layout::Workspace =
                    serde_json::from_value(shown["layout"].clone()).unwrap();
                if let Some(surface) = layout.surfaces().find(|surface| surface.id.0 == id)
                    && let Some(session) = &surface.definition.session
                {
                    return (id, session.clone(), surface.definition.clone());
                }
                assert!(Instant::now() < deadline, "{shown}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let (left_id, left_session, left) = prepare("files.browser", json!({"cwd": source.path()}));
        let (right_id, right_session, right) =
            prepare("files.browser", json!({"cwd": destination.path()}));
        let (viewer_id, viewer_session, viewer) = prepare("viewer.file", json!({}));
        let layout = || {
            call(
                "workspace.list_surfaces",
                json!({"workspace_id": workspace}),
            )
        };
        let before = layout()["surfaces"].as_array().unwrap().len();
        let left_read = left_session.clone();
        let viewer_read = viewer_session.clone();
        let (root, mut cx) = cx.add_window_view(|_, cx| {
            let pane = |id, session, definition, cx: &mut Context<DropPanes>| {
                cx.new(|cx| {
                    TerminalView::attach_existing(
                        workspace,
                        None,
                        definition,
                        session,
                        Some((id, link.clone())),
                        cx,
                    )
                })
            };
            DropPanes {
                left: pane(left_id, left_session, &left, cx),
                right: pane(right_id, right_session, &right, cx),
                viewer: pane(viewer_id, viewer_session, &viewer, cx),
            }
        });
        let cx = &mut cx;
        cx.simulate_resize(gpui::size(px(960.), px(480.)));
        let (left, right, viewer) = root.read_with(cx, |root, _| {
            (root.left.clone(), root.right.clone(), root.viewer.clone())
        });
        let notices = Rc::new(RefCell::new(Vec::new()));
        for target in [&right, &viewer] {
            let heard = Rc::clone(&notices);
            cx.update(|_, cx| {
                cx.subscribe(target, move |_, event: &TerminalEvent, _| {
                    if let TerminalEvent::Notice(notice) = event {
                        heard.borrow_mut().push(notice.clone());
                    }
                })
                .detach();
            });
        }
        let deadline = Instant::now() + PATIENCE;
        loop {
            cx.run_until_parked_with_frame();
            let appeared = server.host().text(&left_read).unwrap().text.contains(name);
            let attached = [&left, &right, &viewer].iter().all(|view| {
                view.read_with(cx, |view, _| {
                    view.terminal.host_link == HostLinkState::Attached
                })
            });
            if appeared && attached {
                break;
            }
            assert!(Instant::now() < deadline, "the browser panes did not open");
            std::thread::sleep(Duration::from_millis(20));
        }
        let cell = |view: &Entity<TerminalView>, row: u16, cx: &mut VisualTestContext| {
            let (origin, width, height) = view.read_with(cx, |view, _| view.first_cell_for_test());
            origin + point(px(width * 3.5), px(height * (f32::from(row) + 0.5)))
        };
        let start = cell(&left, 2, cx);
        let end = cell(&right, 4, cx);
        let view_end = cell(&viewer, 4, cx);
        assert!(start.x < end.x && end.x < view_end.x);
        let drag = |cx: &mut VisualTestContext, end| {
            let modifiers = Modifiers::default();
            cx.simulate_mouse_down(start, MouseButton::Left, modifiers);
            left.read_with(cx, |view, _| {
                let (at, _) = view
                    .file_drag_press
                    .as_ref()
                    .expect("the file cell received the press");
                assert_eq!(view.surface_id(), left_id);
                assert_eq!(*at, DragCell { row: 2, column: 3 });
            });
            cx.simulate_mouse_move(
                start + point(px(8.), px(0.)),
                Some(MouseButton::Left),
                modifiers,
            );
            cx.simulate_mouse_move(end, Some(MouseButton::Left), modifiers);
            cx.update(|_, cx| assert!(cx.has_active_drag()));
        };
        let dropped = destination.path().join(name);
        drag(cx, end);
        cx.update(|window, cx| assert!(cx.stop_active_drag(window)));
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
        cx.run_until_parked_with_frame();
        assert!(!dropped.exists());

        drag(cx, end);
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
        let deadline = Instant::now() + PATIENCE;
        while !dropped.exists() {
            cx.run_until_parked_with_frame();
            assert!(
                Instant::now() < deadline && notices.borrow().is_empty(),
                "the browser did not receive the file: {:?}",
                notices.borrow()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            fs::read_to_string(dropped).unwrap(),
            "from the left browser"
        );

        drag(cx, view_end);
        cx.simulate_mouse_up(view_end, MouseButton::Left, Modifiers::default());
        let deadline = Instant::now() + PATIENCE;
        loop {
            cx.run_until_parked_with_frame();
            let text = server.host().text(&viewer_read).unwrap().text;
            if text.contains("from the left browser") {
                break;
            }
            assert!(
                Instant::now() < deadline && notices.borrow().is_empty(),
                "the viewer did not receive the file: {:?}",
                notices.borrow()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(layout()["surfaces"].as_array().unwrap().len(), before);
        link.close();
    }

    #[cfg(windows)]
    fn drag_the_first_row_out(
        pane: &mut Pane,
        name: &str,
        cx: &mut VisualTestContext,
    ) -> crate::terminal::drag_out::windows::Carried {
        pane.type_in("r");
        pane.until("the file is not listed", cx, |pane, _| {
            pane.text().contains(name)
        });
        let start = pane.view.read_with(cx, |view, _| {
            let (origin, width, height) = view.first_cell_for_test();
            origin + point(px(width * 3.5), px(height * 2.5))
        });
        let held = Some(MouseButton::Left);
        let modifiers = Modifiers::default();
        cx.simulate_mouse_down(start, MouseButton::Left, modifiers);
        cx.simulate_mouse_move(start + point(px(8.), px(0.)), held, modifiers);
        cx.update(|_, cx| assert!(cx.has_active_drag()));
        assert!(crate::terminal::drag_out::what_is_outside().is_none());
        cx.simulate_mouse_move(point(px(-40.), start.y), held, modifiers);
        cx.update(|_, cx| assert!(!cx.has_active_drag()));
        let offer = crate::terminal::drag_out::what_is_outside().expect("nothing left the window");
        offer.offered().as_ref().map_err(Clone::clone).unwrap();
        crate::terminal::drag_out::windows::Carried::new(offer)
    }

    #[cfg(windows)]
    fn wait_for_the_copy(path: &Path) -> String {
        let deadline = Instant::now() + PATIENCE;
        loop {
            match fs::read_to_string(path) {
                Ok(text) if !text.is_empty() => return text,
                _ => assert!(
                    Instant::now() < deadline,
                    "{} never arrived",
                    path.display()
                ),
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(windows)]
    #[gpui::test]
    fn a_file_of_another_machine_is_copied_when_the_folder_takes_it(cx: &mut TestAppContext) {
        if ran_in_its_own_home(a_file_of_another_machine_is_copied_when_the_folder_takes_it) {
            return;
        }
        let (mut pane, mut cx) = Pane::open_surface(on_another_machine, Some("files.browser"), cx);
        let cx = &mut cx;
        fs::write(pane.shell_folder.path().join("far.txt"), "from far away").unwrap();
        let carried = drag_the_first_row_out(&mut pane, "far.txt", cx);

        let shown = carried.shown_paths().unwrap();
        assert_eq!(shown.len(), 1);
        assert!(shown[0].ends_with("far.txt"));
        assert!(carried.has_a_picture());
        assert!(!shown[0].exists(), "it was copied before the drop");

        assert_eq!(carried.drop_on_the_folder(pane.desktop.path()), None);
        let dropped = pane.desktop.path().join("far.txt");
        assert_eq!(wait_for_the_copy(&dropped), "from far away");
        assert!(shown[0].exists());
        let mark = fs::read_to_string(format!("{}:Zone.Identifier", shown[0].display())).unwrap();
        assert!(mark.contains("ZoneId=3"));
        pane.close(cx);
    }

    #[cfg(windows)]
    #[gpui::test]
    fn a_folder_of_another_machine_is_copied_whole(cx: &mut TestAppContext) {
        if ran_in_its_own_home(a_folder_of_another_machine_is_copied_whole) {
            return;
        }
        let (mut pane, mut cx) = Pane::open_surface(on_another_machine, Some("files.browser"), cx);
        let cx = &mut cx;
        let notes = pane.shell_folder.path().join("notes");
        fs::create_dir_all(notes.join("deep")).unwrap();
        fs::write(notes.join("deep").join("note.txt"), "a note").unwrap();
        let carried = drag_the_first_row_out(&mut pane, "notes", cx);
        assert!(carried.has_a_picture());
        assert_eq!(carried.drop_on_the_folder(pane.desktop.path()), None);
        let note = pane.desktop.path().join("notes/deep/note.txt");
        assert_eq!(wait_for_the_copy(&note), "a note");
        pane.close(cx);
    }

    #[cfg(windows)]
    #[gpui::test]
    fn a_file_of_this_machine_leaves_from_where_it_is(cx: &mut TestAppContext) {
        if ran_in_its_own_home(a_file_of_this_machine_leaves_from_where_it_is) {
            return;
        }
        let endpoint = |server: &TestServer| server.endpoint.as_path().into();
        let (mut pane, mut cx) = Pane::open_surface(endpoint, Some("files.browser"), cx);
        let cx = &mut cx;
        let near = pane.shell_folder.path().join("near.txt");
        fs::write(&near, "from here").unwrap();
        let carried = drag_the_first_row_out(&mut pane, "near.txt", cx);
        let shown = carried.shown_paths().unwrap();
        assert_eq!(
            fs::canonicalize(&shown[0]).unwrap(),
            fs::canonicalize(&near).unwrap()
        );
        assert!(carried.has_a_picture());
        assert_eq!(carried.drop_on_the_folder(pane.desktop.path()), None);
        let dropped = pane.desktop.path().join("near.txt");
        assert_eq!(wait_for_the_copy(&dropped), "from here");
        assert!(near.exists());
        pane.close(cx);
    }

    #[cfg(windows)]
    #[gpui::test]
    fn a_file_brought_back_to_another_pane_is_copied_by_the_servers(cx: &mut TestAppContext) {
        if ran_in_its_own_home(a_file_brought_back_to_another_pane_is_copied_by_the_servers) {
            return;
        }
        let (mut pane, mut cx) = Pane::open_surface(on_another_machine, Some("files.browser"), cx);
        let cx = &mut cx;
        fs::write(pane.shell_folder.path().join("back.txt"), "back again").unwrap();
        let carried = drag_the_first_row_out(&mut pane, "back.txt", cx);
        let shown = carried.shown_paths().unwrap();
        assert!(!shown[0].exists());
        let (mut other, mut cx) = Pane::open_surface(on_another_machine, Some("files.browser"), cx);
        let cx = &mut cx;
        let position = point(px(60.), px(60.));
        cx.simulate_event(FileDropEvent::Entered {
            position,
            paths: ExternalPaths(shown.into()),
        });
        cx.simulate_event(FileDropEvent::Submit { position });
        other.until("the file did not come back", cx, |other, _| {
            fs::read_to_string(other.shell_folder.path().join("back.txt"))
                .is_ok_and(|text| text == "back again")
        });
        assert!(other.notices.borrow().is_empty());
        other.close(cx);
        pane.close(cx);
    }

    #[cfg(windows)]
    #[gpui::test]
    fn a_copy_that_fails_says_why_and_leaves_nothing(cx: &mut TestAppContext) {
        if ran_in_its_own_home(a_copy_that_fails_says_why_and_leaves_nothing) {
            return;
        }
        let (mut pane, mut cx) = Pane::open_surface(on_another_machine, Some("files.browser"), cx);
        let cx = &mut cx;
        fs::write(pane.shell_folder.path().join("lost.txt"), "lost").unwrap();
        let carried = drag_the_first_row_out(&mut pane, "lost.txt", cx);
        pane.link.close();
        let reason = carried.drop_on_the_folder(pane.desktop.path());
        assert_eq!(
            reason.as_deref(),
            Some("The connection to the computer the drag came from was lost.")
        );
        assert_eq!(fs::read_dir(pane.desktop.path()).unwrap().count(), 0);
        pane.close(cx);
    }

    #[gpui::test]
    fn a_system_that_needs_the_file_at_once_gets_only_what_is_here(cx: &mut TestAppContext) {
        if ran_in_its_own_home(a_system_that_needs_the_file_at_once_gets_only_what_is_here) {
            return;
        }
        let (mut pane, mut cx) = Pane::open_surface(
            |server| server.endpoint.as_path().into(),
            Some("files.browser"),
            cx,
        );
        let cx = &mut cx;
        let near = pane.shell_folder.path().join("near.txt");
        fs::write(&near, "from here").unwrap();
        pane.type_in("r");
        pane.until("the file is not listed", cx, |pane, _| {
            pane.text().contains("near.txt")
        });
        let far = on_another_machine(&pane.server);
        let hello = LinkHello::new("app", "paneflow-desktop", env!("CARGO_PKG_VERSION"));
        let far = Link::open(far, hello, |_, _| {}).unwrap();
        let asked = |route: HostRoute| {
            let surface = pane.view.read_with(cx, |view, _| view.surface_id());
            let at = DragCell { row: 2, column: 3 };
            let drag = SurfaceFileDrag::default();
            *drag.0.borrow_mut() = Some(DragOrigin { route, surface, at });
            drag.ask();
            let offer = drag.1.borrow().clone().unwrap();
            offer.offered().as_ref().map_err(Clone::clone).unwrap();
            drag.payload()
        };
        let here = asked(HostRoute::Local(pane.server.endpoint.clone())).unwrap();
        let Some(gpui::ExternalDragPayload::Files(paths)) = here else {
            panic!("the file of this computer was not offered");
        };
        let [(path, is_a_folder)] = paths.entries() else {
            panic!("one file");
        };
        assert_eq!(fs::read_to_string(path).unwrap(), "from here");
        assert!(!is_a_folder);
        let refusal = asked(HostRoute::Remote(far.clone())).unwrap_err();
        assert!(
            refusal.contains("only the files of this computer"),
            "{refusal}"
        );
        far.close();
        pane.close(cx);
    }

    #[gpui::test]
    fn a_desktop_drop_reaches_a_browser_on_another_server(cx: &mut TestAppContext) {
        let (mut pane, mut cx) = Pane::open_surface(on_another_machine, Some("files.browser"), cx);
        let cx = &mut cx;
        fs::write(pane.desktop.path().join(PHOTO), "a photo").unwrap();
        pane.drop_from_the_desktop(&[PHOTO], cx);
        pane.until(
            "the file never reached the browser folder",
            cx,
            |pane, _| {
                fs::read_to_string(pane.shell_folder.path().join(PHOTO))
                    .as_deref()
                    .ok()
                    == Some("a photo")
            },
        );
        pane.close(cx);
    }

    #[gpui::test]
    fn a_desktop_drop_replaces_a_viewer_on_another_server(cx: &mut TestAppContext) {
        let (mut pane, mut cx) = Pane::open_surface(on_another_machine, Some("viewer.file"), cx);
        let cx = &mut cx;
        fs::write(pane.desktop.path().join(PHOTO), "Uploaded photo marker").unwrap();
        fs::write(
            pane.desktop.path().join("ignored.txt"),
            "Ignored second file",
        )
        .unwrap();
        pane.drop_from_the_desktop(&[PHOTO, "ignored.txt"], cx);
        pane.until("the file never reached the viewer", cx, |pane, _| {
            pane.text().contains("Uploadedphotomarker")
        });
        assert!(!pane.text().contains("Ignoredsecondfile"));
        pane.close(cx);
    }

    #[gpui::test]
    fn what_is_dropped_on_a_terminal_of_another_server_is_copied_there(cx: &mut TestAppContext) {
        let (mut pane, mut cx) = Pane::open(on_another_machine, cx);
        let cx = &mut cx;
        fs::write(pane.desktop.path().join(PHOTO), "a photo").unwrap();
        let notes = pane.desktop.path().join("my notes");
        fs::create_dir_all(notes.join("deep")).unwrap();
        fs::write(notes.join("deep").join("note"), "a note").unwrap();

        pane.drop_from_the_desktop(&[PHOTO, "my notes"], cx);
        let words = if cfg!(windows) {
            "\".\\it'smyété.txt\"\".\\mynotes\""
        } else {
            "./it\\'s\\my\\été.txt./my\\notes"
        };
        pane.until("the paths were never pasted", cx, |pane, _| {
            pane.text().ends_with(words)
        });
        let there = pane.shell_folder.path();
        assert_eq!(fs::read_to_string(there.join(PHOTO)).unwrap(), "a photo");
        let note = there.join("my notes").join("deep").join("note");
        assert_eq!(fs::read_to_string(note).unwrap(), "a note");
        assert!(pane.notices.borrow().is_empty());
        pane.close(cx);
    }

    #[gpui::test]
    fn a_drop_that_cannot_be_copied_says_why_and_pastes_nothing(cx: &mut TestAppContext) {
        let (mut pane, mut cx) = Pane::open(on_another_machine, cx);
        let cx = &mut cx;
        fs::write(pane.desktop.path().join("here"), "here").unwrap();
        let before = pane.text();

        pane.drop_from_the_desktop(&["here", "gone"], cx);
        pane.until("nothing was said", cx, |pane, _| {
            pane.notices
                .borrow()
                .iter()
                .any(|notice| notice.contains("gone"))
        });
        let hidden = pane.desktop.path().join("a\u{202e}b");
        fs::write(&hidden, "").unwrap();
        pane.drop_from_the_desktop(&["here", "a\u{202e}b"], cx);
        pane.until("the refusal was not said", cx, |pane, _| {
            pane.notices
                .borrow()
                .iter()
                .any(|notice| notice.contains("control or invisible character"))
        });
        assert_eq!(pane.text(), before);
        assert_eq!(fs::read_dir(pane.shell_folder.path()).unwrap().count(), 0);
        pane.close(cx);
    }

    #[gpui::test]
    fn an_image_pasted_in_a_terminal_of_another_server_is_sent_to_it(cx: &mut TestAppContext) {
        let (mut pane, mut cx) = Pane::open(on_another_machine, cx);
        let cx = &mut cx;
        let image = pane.desktop.path().join("image.png");
        fs::write(&image, "pixels").unwrap();
        pane.view.update(cx, |view, cx| {
            view.give_files(Given::Image(image.clone()), cx)
        });
        pane.until("the path was never pasted", cx, |pane, _| {
            pane.text().ends_with("image.png")
        });
        let text = pane.text();
        assert!(text.contains("terminal-files"), "{text}");
        assert!(!text.contains(&*pane.desktop.path().to_string_lossy()));
        pane.close(cx);
    }

    #[gpui::test]
    fn what_is_dropped_on_a_terminal_of_this_machine_stays_where_it_is(cx: &mut TestAppContext) {
        let (mut pane, mut cx) = Pane::open(|server| server.endpoint.as_path().into(), cx);
        let cx = &mut cx;
        fs::write(pane.desktop.path().join(PHOTO), "a photo").unwrap();
        pane.drop_from_the_desktop(&[PHOTO], cx);
        let folder = pane.desktop.path().file_name().unwrap().to_owned();
        pane.until("the path was never pasted", cx, |pane, _| {
            pane.text().contains(&*folder.to_string_lossy())
        });
        assert_eq!(fs::read_dir(pane.shell_folder.path()).unwrap().count(), 0);
        pane.close(cx);
    }

    #[gpui::test]
    fn an_invisible_character_or_a_broken_link_of_this_machine_is_still_pasted(
        cx: &mut TestAppContext,
    ) {
        let (mut pane, mut cx) = Pane::open(|server| server.endpoint.as_path().into(), cx);
        let cx = &mut cx;
        let desktop = pane.desktop.path();
        let hidden = "a\u{202e}b";
        fs::write(desktop.join(hidden), "").unwrap();
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink("nowhere", desktop.join("broken"));
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file("nowhere", desktop.join("broken"));
        let mut dropped = vec![hidden];
        dropped.extend(linked.is_ok().then_some("broken"));
        pane.drop_from_the_desktop(&dropped, cx);
        let folder = pane.desktop.path().file_name().unwrap().to_owned();
        let count = dropped.len();
        pane.until("the paths were never pasted", cx, |pane, _| {
            pane.text().matches(&*folder.to_string_lossy()).count() == count
        });
        assert!(pane.notices.borrow().is_empty());
        pane.close(cx);
    }

    #[gpui::test]
    fn a_server_that_takes_no_files_is_told_instead_of_pasting_a_path_of_this_machine(
        cx: &mut TestAppContext,
    ) {
        let (pane, mut cx) = Pane::open(on_another_machine, cx);
        let cx = &mut cx;
        let before = pane.text();
        let given = Given::Paths(vec![pane.desktop.path().join("here")]);
        pane.view.update(cx, |view, cx| {
            assert!(view.terminal.names_files_elsewhere());
            view.paste_paths_here(&given, cx);
        });
        cx.run_until_parked_with_frame();
        assert_eq!(*pane.notices.borrow(), [SERVER_TOO_OLD]);
        assert_eq!(pane.text(), before);
        pane.close(cx);
    }
}
