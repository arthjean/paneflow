use std::fs;
use std::io::{self, BufWriter, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use gpui::Context;
use paneflow_api::methods::terminal_files::{Dropped, ItemToSend, MOST_ITEMS_DROPPED, UPLOAD};
use paneflow_files::{Budget, Plan, shown};
use paneflow_wire::bytes::{self, BYTES_SUBPROTOCOL, ByteStream, EndCode};
use paneflow_wire::data::Ticket;
use paneflow_wire::link::{Link, LinkError};
use serde_json::{Value, json};

use super::host_link::HostRoute;
use super::{TerminalEvent, TerminalView};
use crate::app::diff_dock::code::spawn_blocking_then;
use crate::surface_ui::{DeclaredType, SurfaceDrop};

const ANSWER: Duration = Duration::from_secs(30);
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
        let answer = if self.surface_drop.is_some() {
            self.link
                .call_if_supported(
                    "surface.call",
                    json!({"surface_id": self.surface, "method": "drop", "args": {"items": items}}),
                    ANSWER,
                )
                .map_err(|error| error.message)?
                .map(|response| response.get("result").cloned().unwrap_or(response))
        } else {
            self.call("terminal.drop", json!({"items": items}))
                .map_err(|error| error.message)?
        };
        let Some(answer) = answer else {
            return Ok(Outcome::Unsupported);
        };
        let dropped: Dropped = serde_json::from_value(answer).map_err(|error| error.to_string())?;
        self.send_all(&plans, &dropped.send)?;
        Ok(Outcome::Pasted)
    }

    fn send_all(&self, plans: &[Option<Plan>], items: &[ItemToSend]) -> Result<(), String> {
        let next = AtomicUsize::new(0);
        let failed: Mutex<Option<String>> = Mutex::default();
        let first_failure = || failed.lock().unwrap_or_else(PoisonError::into_inner);
        std::thread::scope(|scope| {
            for _ in 0..SENT_TOGETHER.min(items.len()) {
                scope.spawn(|| {
                    while first_failure().is_none()
                        && let Some(item) = items.get(next.fetch_add(1, Ordering::Relaxed))
                    {
                        let sent = plans
                            .get(item.item as usize)
                            .and_then(Option::as_ref)
                            .ok_or_else(|| "The server can't open what you dropped".to_owned())
                            .and_then(|plan| self.send_item(plan, item));
                        if let Err(reason) = sent {
                            first_failure().get_or_insert(reason);
                        }
                    }
                });
            }
        });
        first_failure().take().map_or(Ok(()), Err)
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
        let connected = self
            .link
            .call(
                "data.connect",
                json!({
                    "surface_id": self.surface,
                    "ref": reference,
                    "subprotocol": BYTES_SUBPROTOCOL,
                }),
                ANSWER,
            )
            .map_err(|error| error.message)?;
        let ticket = connected["ticket"]
            .as_str()
            .and_then(Ticket::decode)
            .ok_or("The server gave no ticket")?;
        bytes::open(
            self.link.endpoint().clone(),
            BYTES_SUBPROTOCOL,
            ticket,
            ANSWER,
        )
        .map_err(|error| error.to_string())
    }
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

    pub(super) fn give_files(&mut self, given: Given, cx: &mut Context<Self>) {
        let Some(route) = self.route_for_files() else {
            return self.paste_paths_here(&given, cx);
        };
        let session = self.terminal.session_id.to_string();
        let surface = self.surface_id();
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
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Instant;

    use gpui::{Entity, ExternalPaths, FileDropEvent, TestAppContext, VisualTestContext};
    use paneflow_config::schema::SessionId;
    use paneflow_wire::link::LinkHello;
    use paneflow_wire::transport::{RecvHalf, RemoteStream, SendHalf};

    use super::*;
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
        ) -> (Self, &mut VisualTestContext) {
            Self::open_surface(endpoint, None, cx)
        }

        fn open_surface<'a>(
            endpoint: impl FnOnce(&TestServer) -> paneflow_wire::Endpoint,
            variant: Option<&str>,
            cx: &'a mut TestAppContext,
        ) -> (Self, &'a mut VisualTestContext) {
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
            let (view, cx) = cx.add_window_view(|_, cx| {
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
            pane.until("the window never attached", cx, |_, cx| {
                view.read_with(cx, |view, _| {
                    view.terminal.host_link == HostLinkState::Attached
                })
            });
            if drawn_id.is_some() {
                return (pane, cx);
            }
            pane.type_in(if cfg!(windows) {
                "echo re^ady\r"
            } else {
                "echo re''ady\r"
            });
            pane.until("the shell never answered", cx, |pane, _| {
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
                cx.run_until_parked();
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

    #[gpui::test]
    fn a_desktop_drop_reaches_a_browser_on_another_server(cx: &mut TestAppContext) {
        let (mut pane, cx) = Pane::open_surface(on_another_machine, Some("files.browser"), cx);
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
        let (mut pane, cx) = Pane::open_surface(on_another_machine, Some("viewer.file"), cx);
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
        let (mut pane, cx) = Pane::open(on_another_machine, cx);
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
        let (mut pane, cx) = Pane::open(on_another_machine, cx);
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
        let (mut pane, cx) = Pane::open(on_another_machine, cx);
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
        let (mut pane, cx) = Pane::open(|server| server.endpoint.as_path().into(), cx);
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
        let (mut pane, cx) = Pane::open(|server| server.endpoint.as_path().into(), cx);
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
        let (pane, cx) = Pane::open(on_another_machine, cx);
        let before = pane.text();
        let given = Given::Paths(vec![pane.desktop.path().join("here")]);
        pane.view.update(cx, |view, cx| {
            assert!(view.terminal.names_files_elsewhere());
            view.paste_paths_here(&given, cx);
        });
        cx.run_until_parked();
        assert_eq!(*pane.notices.borrow(), [SERVER_TOO_OLD]);
        assert_eq!(pane.text(), before);
        pane.close(cx);
    }
}
