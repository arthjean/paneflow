use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use paneflow_serve::surface_types::Restored;
use paneflow_wire::bytes::EndCode;
use serde_json::{Value, json};

use crate::support::{self, Client, Server};
use crate::surface_streams::{ok, open as open_stream, ticket};

const WAIT: Duration = Duration::from_secs(30);

struct Bench {
    home: tempfile::TempDir,
    server: Option<Server>,
}

impl Bench {
    fn open() -> Self {
        let home = tempfile::tempdir().unwrap();
        let server = support::open(home.path()).unwrap();
        Self {
            home,
            server: Some(server),
        }
    }

    fn endpoint(&self) -> PathBuf {
        paneflow_home::host_endpoint_path(self.home.path())
    }

    fn client(&self) -> Client {
        Client::connect(&self.endpoint(), "viewer-tests").unwrap()
    }

    fn workspace(&self, client: &mut Client) {
        ok(
            client,
            "workspace.create",
            json!({"name": "Viewer", "cwd": self.home.path()}),
        );
    }

    fn restart(&mut self) {
        self.server.take().unwrap().stop();
        self.start();
    }

    fn start(&mut self) {
        let server = support::open(self.home.path()).unwrap();
        server
            .worker()
            .restore_sessions(Restored::DrawnByTheServer, || ());
        self.server = Some(server);
    }
}

fn pane(client: &mut Client, variant: &str, path: Option<&Path>) -> Value {
    let options = path.map_or_else(|| json!({}), |path| json!({"path": path}));
    ok(
        client,
        "surface.create",
        json!({"variant": variant, "options": options}),
    )
}

fn inline(content: impl AsRef<[u8]>) -> Value {
    json!({"kind": "data", "data": STANDARD.encode(content)})
}

fn show(client: &mut Client, made: &Value, items: Value, index: usize) {
    ok(
        client,
        "surface.call",
        json!({
            "surface_id": made["surface_id"],
            "method": "open",
            "args": {"items": items, "index": index}
        }),
    );
}

fn visible(client: &mut Client, made: &Value, expected: &str) -> String {
    let deadline = Instant::now() + WAIT;
    loop {
        let read = client.call("surface.read", json!({"session": made["session"]}), WAIT);
        match &read {
            Ok(read) => {
                let text = read["text"].as_str().unwrap_or_default();
                if text.contains(expected) {
                    return text.to_string();
                }
            }
            Err(error) if error["data"]["reason"] == "launch_pending" => {}
            Err(error) => panic!("surface.read: {error}"),
        }
        assert!(
            Instant::now() < deadline,
            "wanted {expected:?}; saw {read:?}"
        );
        std::thread::sleep(Duration::from_millis(40));
    }
}

fn scrolls_to(client: &mut Client, made: &Value, expected: &str) {
    let deadline = Instant::now() + WAIT;
    loop {
        let read = ok(client, "surface.read", json!({"session": made["session"]}));
        if read["text"].as_str().unwrap_or_default().contains(expected) {
            return;
        }
        assert!(Instant::now() < deadline, "no {expected:?} in {read}");
        ok(
            client,
            "surface.send_text",
            json!({"session": made["session"], "text": "j"}),
        );
        std::thread::sleep(Duration::from_millis(40));
    }
}

fn sparse_file(path: &Path) {
    let mut file = File::create(path).unwrap();
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::IO::DeviceIoControl;
        use windows_sys::Win32::System::Ioctl::FSCTL_SET_SPARSE;

        let mut returned = 0;
        assert_ne!(
            unsafe {
                DeviceIoControl(
                    file.as_raw_handle(),
                    FSCTL_SET_SPARSE,
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    &mut returned,
                    std::ptr::null_mut(),
                )
            },
            0,
            "{}",
            std::io::Error::last_os_error()
        );
    }
    file.set_len(1024 * 1024 * 1024).unwrap();
    file.write_all("Sparse text marker\n".repeat(256).as_bytes())
        .unwrap();
}

#[test]
fn a_viewer_reads_code_markdown_an_image_and_a_sparse_gibibyte_in_the_terminal() {
    let bench = Bench::open();
    let mut client = bench.client();
    bench.workspace(&mut client);
    let root = bench.home.path();
    let code = root.join("sample.rs");
    let markdown = root.join("sample.md");
    let image = root.join("sample.png");
    let binary = root.join("sample.bin");
    let large = root.join("large.txt");
    std::fs::write(&code, "fn chosen_code() {}\n").unwrap();
    std::fs::write(&markdown, "# Rendered Markdown\n\nA **small example**.").unwrap();
    image::RgbaImage::from_pixel(16, 8, image::Rgba([45, 80, 120, 255]))
        .save(&image)
        .unwrap();
    std::fs::write(&binary, [0x01, 0x02, 0x00, 0xFF]).unwrap();
    sparse_file(&large);

    let made = pane(&mut client, "viewer.file", None);
    let advertised = ok(&mut client, "surface_type.list", json!({}));
    let viewer = advertised["types"]
        .as_array()
        .unwrap()
        .iter()
        .find(|ty| ty["name"] == "viewer")
        .unwrap();
    let variant = &viewer["variants"][0];
    assert_eq!(variant["variant"], "viewer.file");
    assert_eq!(
        variant["options_schema"]["properties"]["path"]["type"],
        "string"
    );
    assert!(variant["options_schema"]["required"].is_null());
    assert_eq!(
        variant["open"],
        json!([{"types":["*/*"], "rank":"fallback", "many":true}])
    );
    assert_eq!(variant["drop"], json!(["file", "directory", "text/plain"]));
    visible(&mut client, &made, "No file is open.");
    let items = json!([{"path": code}, {"path": markdown}, {"path": image}, {"path": binary}, {"path": large}]);
    show(&mut client, &made, items.clone(), 0);
    visible(&mut client, &made, "chosen_code");
    let styled = ok(
        &mut client,
        "terminal.format",
        json!({"session": made["session"], "format": "vt"}),
    );
    let styled = styled["content"].as_str().unwrap();
    assert!(
        styled.contains("\x1b[95mfn") || styled.contains("\x1b[38;5;13mfn"),
        "{styled:?}"
    );
    show(&mut client, &made, items.clone(), 1);
    let text = visible(&mut client, &made, "A small example.");
    assert!(text.contains("Rendered Markdown"));
    assert!(!text.contains("**small example**"));
    show(&mut client, &made, items.clone(), 2);
    visible(&mut client, &made, "Image · 16 × 8");
    show(&mut client, &made, items.clone(), 3);
    let description = visible(&mut client, &made, "Binary file · 4 bytes");
    assert!(description.contains("01 02 00 FF"), "{description}");
    show(&mut client, &made, items, 4);
    visible(&mut client, &made, "Sparse text marker");
    ok(&mut client, "server.status", json!({}));
}

#[test]
fn the_viewer_loads_items_on_navigation_and_restores_the_selected_item_after_restart() {
    let mut bench = Bench::open();
    let mut client = bench.client();
    bench.workspace(&mut client);
    let first = bench.home.path().join("first.txt");
    let next = bench.home.path().join("next.txt");
    let absent = bench.home.path().join("absent.txt");
    std::fs::write(&first, "first content marker").unwrap();
    std::fs::write(
        &next,
        format!(
            "second content marker\n{}",
            "Scroll through this line.\n".repeat(60)
        ),
    )
    .unwrap();

    let made = pane(&mut client, "viewer.file", Some(&first));
    visible(&mut client, &made, "first content marker");
    show(
        &mut client,
        &made,
        json!([{"path":first}, {"path":next}, {"path":absent}]),
        0,
    );
    visible(&mut client, &made, "first content marker");
    ok(
        &mut client,
        "surface.send_text",
        json!({"session":made["session"],"text":"]"}),
    );
    visible(&mut client, &made, "second content marker");
    OpenOptions::new()
        .append(true)
        .open(&next)
        .unwrap()
        .write_all(b"\nfile growth marker")
        .unwrap();
    let deadline = Instant::now() + WAIT;
    let grown = loop {
        let read = ok(
            &mut client,
            "surface.read",
            json!({"session": made["session"]}),
        );
        let text = read["text"].as_str().unwrap_or_default();
        if text.contains("file growth marker") {
            break text.to_string();
        }
        assert!(
            Instant::now() < deadline,
            "the viewer never reached the appended line: {read}"
        );
        ok(
            &mut client,
            "surface.send_text",
            json!({"session":made["session"],"text":"j"}),
        );
        std::thread::sleep(Duration::from_millis(40));
    };
    assert!(!grown.contains("second content marker"), "{grown}");

    drop(client);
    bench.restart();
    let mut client = bench.client();
    let restored = visible(&mut client, &made, "file growth marker");
    assert!(!restored.contains("second content marker"), "{restored}");
    ok(
        &mut client,
        "surface.send_text",
        json!({"session":made["session"],"text":"]"}),
    );
    let failed = visible(&mut client, &made, "3/3");
    assert!(!failed.contains("second content marker"), "{failed}");
}

#[test]
fn a_viewer_hides_and_shows_its_navigator_without_leaving_the_item() {
    let bench = Bench::open();
    let mut client = bench.client();
    bench.workspace(&mut client);
    let first = bench.home.path().join("first.txt");
    let next = bench.home.path().join("next.txt");
    std::fs::write(&first, "first content marker").unwrap();
    std::fs::write(&next, "second content marker").unwrap();
    let made = pane(&mut client, "viewer.file", None);
    ok(
        &mut client,
        "workspace.attach",
        json!({"workspace_id": made["workspace_id"]}),
    );
    ok(
        &mut client,
        "surface.own",
        json!({"session": made["session"], "mode": "take", "preferred_size":
            {"cols": 100, "rows": 25, "cell": {"width": 10, "height": 20}}}),
    );
    show(&mut client, &made, json!([{"path":first},{"path":next}]), 0);
    let shown = visible(&mut client, &made, "next.txt");
    assert!(shown.contains("first content marker"), "{shown}");
    ok(
        &mut client,
        "surface.send_text",
        json!({"session":made["session"],"text":"n"}),
    );
    let deadline = Instant::now() + WAIT;
    loop {
        let read = ok(
            &mut client,
            "surface.read",
            json!({"session": made["session"]}),
        );
        let text = read["text"].as_str().unwrap_or_default();
        if text.contains("first content marker") && !text.contains("next.txt") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the navigator stayed on screen: {read}"
        );
        std::thread::sleep(Duration::from_millis(40));
    }
    ok(
        &mut client,
        "surface.send_text",
        json!({"session":made["session"],"text":"n"}),
    );
    visible(&mut client, &made, "next.txt");
}

#[test]
fn a_streamed_drop_replaces_the_view_only_after_the_copy_and_survives_restart() {
    let mut bench = Bench::open();
    let mut client = bench.client();
    bench.workspace(&mut client);
    let made = pane(&mut client, "viewer.file", None);
    let drop = |client: &mut Client, items| {
        ok(
            client,
            "surface.call",
            json!({
                "surface_id": made["surface_id"], "method": "drop", "args":{"items":items}
            }),
        )
    };
    let folder = tempfile::tempdir().unwrap();
    let marker = folder.path().join("folder entry marker.txt");
    std::fs::write(&marker, "a file in the dropped folder").unwrap();
    drop(
        &mut client,
        json!([{"kind":"directory","path":folder.path()}]),
    );
    visible(&mut client, &made, "folder entry marker.txt");
    let declined = client.call("surface.call", json!({
        "surface_id":made["surface_id"],"method":"open","args":{"items":[{"path":folder.path().join("missing.txt")}]}
    }), WAIT);
    assert!(declined.is_err(), "{declined:?}");
    visible(&mut client, &made, "folder entry marker.txt");
    drop(&mut client, json!([inline("initial text marker")]));
    visible(&mut client, &made, "initial text marker");
    let unencoded = client.call(
        "surface.call",
        json!({"surface_id": made["surface_id"], "method": "drop", "args": {
            "items": [{"kind": "data", "data": "text that is not encoded"}]
        }}),
        WAIT,
    );
    assert!(
        unencoded.as_ref().is_err_and(|error| {
            error["code"] == "bad_request" && error.to_string().contains("base64")
        }),
        "{unencoded:?}"
    );
    visible(&mut client, &made, "initial text marker");

    let superseded = drop(
        &mut client,
        json!([{"kind":"file","name":"aborted.txt","size":4096}]),
    );
    let reference = superseded["send"][0]["ref"].as_str().unwrap();
    let issued = ticket(&mut client, made["surface_id"].as_u64().unwrap(), reference);
    let replaced_stream = open_stream(&*bench.endpoint(), issued).unwrap();
    drop(
        &mut client,
        json!([
            inline(format!(
                "replacement text marker\n{}replacement last line",
                "Scroll through this line.\n".repeat(60)
            )),
            inline("ignored second item")
        ]),
    );
    assert_ne!(replaced_stream.wait_for_the_end(), EndCode::Ok);
    let replaced = visible(&mut client, &made, "replacement text marker");
    assert!(!replaced.contains("ignored second item"), "{replaced}");

    let content = "streamed content marker";
    let pending = drop(
        &mut client,
        json!([{"kind":"file","name":"drop.txt","size":content.len()}]),
    );
    visible(&mut client, &made, "replacement text marker");
    let local = tempfile::tempdir().unwrap();
    let file = local.path().join("drop.txt");
    std::fs::write(&file, content).unwrap();
    let budget = std::sync::Arc::<paneflow_files::Budget>::default();
    let archive =
        paneflow_files::Plan::new(&[file], true, budget.share().unwrap(), &|| true).unwrap();
    let reference = pending["send"][0]["ref"].as_str().unwrap();
    let issued = ticket(&mut client, made["surface_id"].as_u64().unwrap(), reference);
    let stream = open_stream(&*bench.endpoint(), issued).unwrap();
    let mut packed = Vec::new();
    archive.pack(&mut packed).unwrap();
    let (last, first) = packed.split_last().unwrap();
    stream.write_all(first).unwrap();
    scrolls_to(&mut client, &made, "replacement last line");
    stream.write_all(&[*last]).unwrap();
    stream.finish_writing();
    assert_eq!(stream.wait_for_the_end(), EndCode::Ok);
    visible(&mut client, &made, content);

    std::mem::drop(client);
    bench.restart();
    visible(&mut bench.client(), &made, content);
}

#[test]
fn inline_content_is_shown_by_its_type_and_survives_restart() {
    let mut bench = Bench::open();
    let mut client = bench.client();
    bench.workspace(&mut client);
    let mut picture = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(16, 8, image::Rgba([45, 80, 120, 255]))
        .write_to(&mut picture, image::ImageFormat::Png)
        .unwrap();
    let shown = [
        (inline("Déjà vu"), "Déjà vu"),
        (inline(picture.into_inner()), "Image · 16 × 8"),
        (inline([0x01, 0x02, 0x00, 0xFF]), "Binary file · 4 bytes"),
    ]
    .map(|(item, expected)| {
        let made = pane(&mut client, "viewer.file", None);
        ok(
            &mut client,
            "surface.call",
            json!({"surface_id": made["surface_id"], "method": "drop", "args": {"items": [item]}}),
        );
        let text = visible(&mut client, &made, expected);
        assert!(text.contains("Dropped text"), "{text}");
        (made, expected)
    });

    std::mem::drop(client);
    bench.restart();
    let mut client = bench.client();
    for (made, expected) in &shown {
        visible(&mut client, made, expected);
    }
}

#[test]
fn text_that_starts_like_an_image_is_read_and_a_damaged_image_is_reported() {
    let mut bench = Bench::open();
    let mut client = bench.client();
    bench.workspace(&mut client);
    let text = "BMW is a car brand";
    let path = bench.home.path().join("brands.txt");
    std::fs::write(&path, text).unwrap();
    let opened = pane(&mut client, "viewer.file", Some(&path));
    visible(&mut client, &opened, text);

    let mut picture = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(16, 8, image::Rgba([45, 80, 120, 255]))
        .write_to(&mut picture, image::ImageFormat::Png)
        .unwrap();
    let damaged = &picture.get_ref()[..40];
    let shown = [
        (inline(text), text),
        (inline(damaged), "unexpected end of file"),
    ]
    .map(|(item, expected)| {
        let made = pane(&mut client, "viewer.file", None);
        ok(
            &mut client,
            "surface.call",
            json!({"surface_id": made["surface_id"], "method": "drop", "args": {"items": [item]}}),
        );
        let read = visible(&mut client, &made, expected);
        assert!(!read.contains("Binary file"), "{read}");
        (made, expected)
    });

    std::mem::drop(client);
    bench.restart();
    let mut client = bench.client();
    visible(&mut client, &opened, text);
    for (made, expected) in &shown {
        visible(&mut client, made, expected);
    }
}

fn drop_a_folder(bench: &Bench, client: &mut Client, made: &Value) {
    let id = made["surface_id"].as_u64().unwrap();
    let source = tempfile::tempdir().unwrap();
    let root = source.path().join("drop folder");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("streamed folder marker.txt"), b"payload").unwrap();
    let budget = std::sync::Arc::<paneflow_files::Budget>::default();
    let archive =
        paneflow_files::Plan::new(&[root], true, budget.share().unwrap(), &|| true).unwrap();
    let pending = ok(
        client,
        "surface.call",
        json!({"surface_id": id, "method": "drop", "args": {
            "items": [{"kind": "directory", "name": "drop folder", "size": archive.totals().size}]
        }}),
    );
    let reference = pending["send"][0]["ref"].as_str().unwrap();
    let issued = ticket(client, id, reference);
    let stream = open_stream(&*bench.endpoint(), issued).unwrap();
    archive.pack(&mut &stream).unwrap();
    stream.finish_writing();
    assert_eq!(stream.wait_for_the_end(), EndCode::Ok);
    visible(client, made, "streamed folder marker.txt");
}

#[test]
fn a_streamed_folder_is_rendered_and_restored_by_the_viewer() {
    let mut bench = Bench::open();
    let mut client = bench.client();
    bench.workspace(&mut client);
    let made = pane(&mut client, "viewer.file", None);
    drop_a_folder(&bench, &mut client, &made);

    std::mem::drop(client);
    bench.restart();
    visible(&mut bench.client(), &made, "streamed folder marker.txt");
}

fn found_under(folder: &Path, name: &str) -> Option<PathBuf> {
    std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .find_map(|entry| {
            if entry.file_name() == name {
                return Some(entry.path());
            }
            found_under(&entry.path(), name)
        })
}

#[cfg(windows)]
fn made_unreadable(file: &Path) -> impl FnOnce() + Send + use<> {
    use std::os::windows::fs::OpenOptionsExt as _;

    let held = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(file)
        .unwrap();
    move || std::mem::drop(held)
}

#[cfg(unix)]
fn made_unreadable(file: &Path) -> impl FnOnce() + Send + use<> {
    use std::os::unix::fs::PermissionsExt as _;

    let file = file.to_path_buf();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o0)).unwrap();
    move || {
        let released = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600));
        assert!(released.is_ok() || !file.exists(), "{released:?}");
    }
}

fn moved_away(folder: &Path) -> impl FnOnce() + Send + 'static {
    let folder = folder.to_path_buf();
    let away = folder.with_file_name("away");
    std::fs::rename(&folder, &away).unwrap();
    move || {
        let _ = std::fs::rename(away, folder);
    }
}

#[test]
fn a_received_folder_that_cannot_be_read_for_a_moment_is_saved_by_a_stopping_server() {
    for moves in [true, false] {
        let mut bench = Bench::open();
        let mut client = bench.client();
        bench.workspace(&mut client);
        let made = pane(&mut client, "viewer.file", None);
        drop_a_folder(&bench, &mut client, &made);
        std::mem::drop(client);
        let contents = paneflow_home::surface_states_dir_in(bench.home.path())
            .join(made["surface_id"].to_string())
            .join("contents");
        let versions = || -> Vec<_> {
            let listed = std::fs::read_dir(&contents).into_iter().flatten().flatten();
            listed.map(|version| version.file_name()).collect()
        };
        let until = Instant::now() + WAIT;
        while found_under(&contents, "viewer.json").is_none() || versions().len() != 1 {
            assert!(Instant::now() < until, "the drop is never saved");
            std::thread::sleep(Duration::from_millis(20));
        }
        let before = versions();
        let folder = found_under(bench.home.path(), "drop folder").unwrap();
        let release: Box<dyn FnOnce() + Send> = if moves {
            Box::new(moved_away(&folder))
        } else {
            Box::new(made_unreadable(&folder.join("streamed folder marker.txt")))
        };
        let freed = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(700));
            release();
        });
        bench.server.take().unwrap().stop();
        freed.join().unwrap();
        assert_ne!(versions(), before, "moved away: {moves}");
        let server = support::open(bench.home.path()).unwrap();
        server
            .worker()
            .restore_sessions(Restored::DrawnByTheServer, || ());
        bench.server = Some(server);
        let shown = visible(&mut bench.client(), &made, "streamed folder marker.txt");
        assert!(shown.starts_with("drop folder"), "{shown}");
    }
}

fn viewer_outside_the_tabs(client: &mut Client) -> Value {
    ok(
        client,
        "surface.create",
        json!({"variant": "viewer.file", "detached": true}),
    )
}

fn call_drop(client: &mut Client, made: &Value, item: Value) -> Result<Value, Value> {
    client.call(
        "surface.call",
        json!({"surface_id": made["surface_id"], "method": "drop", "args": {"items": [item]}}),
        WAIT,
    )
}

fn send_content(bench: &Bench, client: &mut Client, made: &Value, asked: &Value, content: &[u8]) {
    let source = tempfile::tempdir().unwrap();
    let file = source.path().join("sent");
    std::fs::write(&file, content).unwrap();
    let budget = std::sync::Arc::<paneflow_files::Budget>::default();
    let archive =
        paneflow_files::Plan::new(&[file], true, budget.share().unwrap(), &|| true).unwrap();
    let reference = asked["send"][0]["ref"].as_str().unwrap();
    let issued = ticket(client, made["surface_id"].as_u64().unwrap(), reference);
    let stream = open_stream(&*bench.endpoint(), issued).unwrap();
    archive.pack(&mut &stream).unwrap();
    stream.finish_writing();
    assert_eq!(stream.wait_for_the_end(), EndCode::Ok);
}

fn below_the_title(shown: &str) -> String {
    let lines = shown.lines().skip(1).map(str::trim_end);
    lines.collect::<Vec<_>>().join("\n").trim_end().to_owned()
}

#[test]
fn the_same_bytes_look_the_same_by_every_way_in_and_after_a_restart() {
    let mut bench = Bench::open();
    let mut client = bench.client();
    bench.workspace(&mut client);
    let mut shown = Vec::new();
    for (at, (content, expected)) in [
        (
            b"\x1b[31mred marker\x1b[0m\n".as_slice(),
            "\u{fffd}[31mred marker\u{fffd}[0m",
        ),
        (b"caf\xe9 marker\n", "caf\u{fffd} marker"),
        (b"BMW marker\n", "BMW marker"),
        (b"\x01\x02\x00\xff", "Binary file · 4 bytes"),
        (b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n", "Binary file · 15 bytes"),
        (b"\xff\xfe\x2d\x4e\x87\x65", "Binary file · 6 bytes"),
    ]
    .into_iter()
    .enumerate()
    {
        let path = bench.home.path().join(format!("sample-{at}"));
        std::fs::write(&path, content).unwrap();
        let mut ways = vec![pane(&mut client, "viewer.file", Some(&path))];
        for mime in [None, Some("text/plain"), Some("image/png")] {
            let made = viewer_outside_the_tabs(&mut client);
            let mut item = json!({"path": path});
            if let Some(mime) = mime {
                item["mime"] = json!(mime);
            }
            show(&mut client, &made, json!([item]), 0);
            ways.push(made);
        }
        let opened = ok(
            &mut client,
            "surface.open",
            json!({"items": [{"path": path, "mime": "text/plain"}]}),
        );
        assert_eq!(opened["variant"], "viewer.file");
        let listed = ok(
            &mut client,
            "surface.describe",
            json!({"surface_id": opened["surface_id"]}),
        );
        ways.push(
            json!({"surface_id": opened["surface_id"], "session": listed["surface"]["session"]}),
        );
        for item in [
            json!({"kind": "file", "path": path}),
            inline(content),
            json!({"kind": "text-fragment", "mime": "image/png", "data": STANDARD.encode(content)}),
        ] {
            let made = viewer_outside_the_tabs(&mut client);
            let dropped = call_drop(&mut client, &made, item).unwrap();
            assert_eq!(dropped, json!({}), "{dropped}");
            ways.push(made);
        }
        for kind in ["file", "data", "text-fragment"] {
            let made = viewer_outside_the_tabs(&mut client);
            let item = json!({"kind": kind, "name": "sent", "size": content.len()});
            let asked = call_drop(&mut client, &made, item).unwrap();
            send_content(&bench, &mut client, &made, &asked, content);
            ways.push(made);
        }
        let first = below_the_title(&visible(&mut client, &ways[0], expected));
        for made in &ways {
            let text = visible(&mut client, made, expected);
            assert_eq!(below_the_title(&text), first, "{made}");
        }
        shown.push((ways, expected, first));
    }

    std::mem::drop(client);
    bench.restart();
    let mut client = bench.client();
    for (ways, expected, first) in &shown {
        for made in ways {
            let text = visible(&mut client, made, expected);
            assert_eq!(&below_the_title(&text), first, "{made}");
        }
    }
}

#[test]
fn a_dropped_item_of_an_unknown_kind_is_shown_from_its_path_or_its_empty_content() {
    let bench = Bench::open();
    let mut client = bench.client();
    bench.workspace(&mut client);
    let path = bench.home.path().join("note.txt");
    std::fs::write(&path, "note in place marker").unwrap();
    let made = pane(&mut client, "viewer.file", None);
    for kind in ["data", "text-fragment"] {
        call_drop(&mut client, &made, inline("content before marker")).unwrap();
        visible(&mut client, &made, "content before marker");
        call_drop(&mut client, &made, json!({"kind": kind, "path": path})).unwrap();
        visible(&mut client, &made, "note in place marker");
        let empty = json!({"kind": kind, "name": "empty one", "size": 0});
        call_drop(&mut client, &made, empty).unwrap();
        let text = visible(&mut client, &made, "empty one");
        assert_eq!(below_the_title(&text), "");
    }
    let opened = client.call(
        "surface.call",
        json!({"surface_id": made["surface_id"], "method": "open", "args": {
            "items": [{"kind": "text-fragment", "path": path}]
        }}),
        WAIT,
    );
    assert_eq!(opened.unwrap(), json!({"declined": true}));
}

#[test]
fn a_drop_on_a_full_server_counts_without_the_content_it_replaces() {
    const LARGEST: u64 = 100_000_000;
    let bench = Bench::open();
    let mut client = bench.client();
    bench.workspace(&mut client);
    let largest = || json!({"kind": "file", "name": "large.txt", "size": LARGEST});
    let kept = viewer_outside_the_tabs(&mut client);
    let mut content = b"kept content marker\n".to_vec();
    content.resize(60_000_000, b'x');
    let item = json!({"kind": "file", "name": "kept.txt", "size": content.len()});
    let asked = call_drop(&mut client, &kept, item).unwrap();
    send_content(&bench, &mut client, &kept, &asked, &content);
    visible(&mut client, &kept, "kept content marker");
    let waiting = (0..20)
        .map(|_| {
            let made = viewer_outside_the_tabs(&mut client);
            call_drop(&mut client, &made, largest()).unwrap();
            made
        })
        .collect::<Vec<_>>();
    let other = viewer_outside_the_tabs(&mut client);
    let refused = call_drop(&mut client, &other, largest()).unwrap_err();
    assert!(refused.to_string().contains("no space left"), "{refused}");

    call_drop(&mut client, &waiting[0], largest()).unwrap();
    call_drop(&mut client, &kept, largest()).unwrap();
    call_drop(&mut client, &kept, largest()).unwrap();
    visible(&mut client, &kept, "kept content marker");
    let refused = call_drop(&mut client, &other, largest()).unwrap_err();
    assert!(refused.to_string().contains("no space left"), "{refused}");
    call_drop(&mut client, &kept, inline("small content marker")).unwrap();
    visible(&mut client, &kept, "small content marker");
    call_drop(&mut client, &other, largest()).unwrap();
}

#[test]
fn text_given_to_open_is_refused_whole_and_says_what_to_call_instead() {
    let bench = Bench::open();
    let mut client = bench.client();
    bench.workspace(&mut client);
    let placed = pane(&mut client, "viewer.file", None);
    let detached = viewer_outside_the_tabs(&mut client);
    let file = bench.home.path().join("beside.txt");
    std::fs::write(&file, "beside marker").unwrap();
    let text = |content: &str| json!({"kind": "text", "name": "typed", "data": content});
    let older = Client::connect_revision(
        &bench.endpoint(),
        "older-viewer-client",
        paneflow_api::history::API_REVISION - 1,
    )
    .unwrap();
    for client in [&mut client, &mut { older }] {
        for made in [&placed, &detached] {
            call_drop(client, made, inline("content before marker")).unwrap();
            let described = ok(
                client,
                "surface.describe",
                json!({"surface_id": made["surface_id"]}),
            );
            let item = &described["api"]["methods"]["open"]["input_schema"]["properties"]["items"]
                ["items"]["properties"];
            assert!(item["path"].is_object(), "{described}");
            assert_eq!(item["data"], Value::Null);
            for (items, index) in [
                (json!([text("alone")]), 0),
                (json!([text("one"), text("two"), text("three")]), 1),
                (json!([{"path": file}, text("after a file")]), 0),
                (json!([text(&"x".repeat(70_000))]), 0),
            ] {
                let refused = client
                    .call(
                        "surface.call",
                        json!({"surface_id": made["surface_id"], "method": "open",
                            "args": {"items": items, "index": index}}),
                        WAIT,
                    )
                    .unwrap_err();
                assert_eq!(refused["code"], "bad_request", "{refused}");
                let message = refused["message"].as_str().unwrap();
                assert!(message.contains("call drop"), "{message}");
                visible(client, made, "content before marker");
            }
        }
    }
}

#[test]
fn content_saved_by_an_earlier_version_is_still_shown() {
    let mut bench = Bench::open();
    let mut client = bench.client();
    bench.workspace(&mut client);
    let made = pane(&mut client, "viewer.file", None);
    call_drop(&mut client, &made, inline("content to replace")).unwrap();
    visible(&mut client, &made, "content to replace");
    std::mem::drop(client);
    bench.server.take().unwrap().stop();
    let contents = paneflow_home::surface_states_dir_in(bench.home.path())
        .join(made["surface_id"].to_string());
    let saved = found_under(&contents, "viewer.json").unwrap();
    let on_disk = bench.home.path().join("third.txt");
    std::fs::write(&on_disk, "third kept marker").unwrap();
    let earlier = json!({"index": 0, "offset": 0, "navigator": true, "received": false, "items": [
        {"kind": "text", "name": null, "path": null, "mime": "text/plain",
            "data": "\u{1b}[32mfirst kept marker", "size": null},
        {"kind": "data", "data": "BM second kept marker"},
        {"kind": "text", "path": on_disk},
    ]});
    std::fs::write(&saved, earlier.to_string()).unwrap();
    let server = support::open(bench.home.path()).unwrap();
    server
        .worker()
        .restore_sessions(Restored::DrawnByTheServer, || ());
    bench.server = Some(server);
    let mut client = bench.client();
    let text = visible(&mut client, &made, "first kept marker");
    assert!(text.starts_with("Dropped text · 1/3"), "{text}");
    for next in ["BM second kept marker", "third kept marker"] {
        ok(
            &mut client,
            "surface.send_text",
            json!({"session": made["session"], "text": "]"}),
        );
        visible(&mut client, &made, next);
    }
}

#[test]
fn a_terminal_client_reads_a_document_with_the_native_markdown_interface() {
    let bench = Bench::open();
    let mut client = bench.client();
    bench.workspace(&mut client);
    let document = bench.home.path().join("document.md");
    std::fs::write(&document, "# Markdown fallback marker").unwrap();
    let made = pane(&mut client, "document.markdown", Some(&document));
    visible(&mut client, &made, "Markdown fallback marker");
    let details = ok(
        &mut client,
        "surface.describe",
        json!({"surface_id": made["surface_id"]}),
    );
    assert_eq!(details["surface"]["ui"], json!(["document", "terminal"]));
}

fn drop_a_folder_and_hold(
    bench: &Bench,
    client: &mut Client,
    made: &Value,
    (name, held): (&str, Option<&str>),
) -> Box<dyn FnOnce() + Send> {
    let id = made["surface_id"].as_u64().unwrap();
    let source = tempfile::tempdir().unwrap();
    let root = source.path().join(name);
    std::fs::create_dir_all(root.join("inside")).unwrap();
    for file in ["inside/fragile.txt", "kept marker.txt", "zz last.txt"] {
        std::fs::write(root.join(file), file).unwrap();
    }
    let budget = std::sync::Arc::<paneflow_files::Budget>::default();
    let plan = paneflow_files::Plan::new(&[root], true, budget.share().unwrap(), &|| true).unwrap();
    let mut archive = Vec::new();
    plan.pack(&mut archive).unwrap();
    let pending = ok(
        client,
        "surface.call",
        json!({"surface_id": id, "method": "drop", "args": {
            "items": [{"kind": "directory", "name": name, "size": plan.totals().size}]
        }}),
    );
    let reference = pending["send"][0]["ref"].as_str().unwrap();
    let issued = ticket(client, id, reference);
    let stream = open_stream(&*bench.endpoint(), issued).unwrap();
    let (files, end) = archive.split_at(archive.len() - 1024);
    stream.write_all(files).unwrap();
    let mut release: Box<dyn FnOnce() + Send> = Box::new(|| ());
    if let Some(held) = held {
        let drops = bench.home.path().join("viewer-drops");
        let until = Instant::now() + WAIT;
        let last = loop {
            let folder = found_under(&drops, name);
            if let Some(last) = folder.and_then(|folder| found_under(&folder, "zz last.txt")) {
                break last;
            }
            assert!(Instant::now() < until, "the files never arrive");
            std::thread::sleep(Duration::from_millis(20));
        };
        release = Box::new(made_unreadable(&last.with_file_name("inside").join(held)));
    }
    stream.write_all(end).unwrap();
    stream.finish_writing();
    assert_eq!(stream.wait_for_the_end(), EndCode::Ok);
    release
}

fn nothing_unreadable(client: &mut Client, made: &Value) -> String {
    let until = Instant::now() + WAIT * 4;
    loop {
        let shown = visible(client, made, "kept marker.txt");
        if !shown.contains("Unreadable") {
            return shown;
        }
        assert!(Instant::now() < until, "the file never comes back: {shown}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

const FRAGILE: &str = "Unreadable, not saved · inside/fragile.txt";

#[test]
fn the_rest_of_a_received_folder_comes_back_and_names_the_file_that_was_lost() {
    let mut bench = Bench::open();
    let mut client = bench.client();
    bench.workspace(&mut client);
    let made = pane(&mut client, "viewer.file", None);
    let held = ("received", Some("fragile.txt"));
    let release = drop_a_folder_and_hold(&bench, &mut client, &made, held);
    let shown = visible(&mut client, &made, FRAGILE);
    assert!(shown.contains("kept marker.txt"), "{shown}");
    std::mem::drop(client);
    for _ in 0..2 {
        bench.restart();
        let shown = visible(&mut bench.client(), &made, FRAGILE);
        assert!(shown.starts_with("received"), "{shown}");
        assert!(shown.contains("kept marker.txt"), "{shown}");
    }
    release();
}

#[test]
fn a_file_that_can_be_read_again_comes_back_while_the_server_runs_and_as_it_stops() {
    for (stops, late) in [(true, true), (true, false), (false, false)] {
        let mut bench = Bench::open();
        let mut client = bench.client();
        bench.workspace(&mut client);
        let made = pane(&mut client, "viewer.file", None);
        let held = ("received", Some("fragile.txt"));
        let release = drop_a_folder_and_hold(&bench, &mut client, &made, held);
        visible(&mut client, &made, FRAGILE);
        let mut release = Some(release);
        if !late {
            release.take().unwrap()();
        }
        if !stops {
            nothing_unreadable(&mut client, &made);
        }
        std::mem::drop(client);
        let surface = paneflow_home::surface_states_dir_in(bench.home.path())
            .join(made["surface_id"].to_string());
        let version = || found_under(&surface, "viewer.json");
        let released = release.map(|release| {
            let (surface, before) = (surface.clone(), version());
            std::thread::spawn(move || {
                let until = Instant::now() + WAIT;
                let saved_again =
                    || found_under(&surface, "viewer.json").is_some_and(|now| Some(now) != before);
                while !saved_again() && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(5));
                }
                release();
            })
        });
        bench.server.take().unwrap().stop();
        if let Some(released) = released {
            released.join().unwrap();
        }
        bench.start();
        nothing_unreadable(&mut bench.client(), &made);
        let received = found_under(&bench.home.path().join("viewer-drops"), "fragile.txt");
        assert_eq!(
            std::fs::read_to_string(received.unwrap()).unwrap(),
            "inside/fragile.txt"
        );
    }
}

#[test]
fn a_server_that_stops_while_a_new_file_is_held_brings_the_whole_new_content_back() {
    for before in [None, Some("before")] {
        let mut bench = Bench::open();
        let mut client = bench.client();
        bench.workspace(&mut client);
        let made = pane(&mut client, "viewer.file", None);
        if let Some(before) = before {
            let _ = drop_a_folder_and_hold(&bench, &mut client, &made, (before, None));
        }
        std::mem::drop(client);
        bench.restart();
        let mut client = bench.client();
        visible(&mut client, &made, before.unwrap_or("No file is open."));
        let held = ("after", Some("fragile.txt"));
        let release = drop_a_folder_and_hold(&bench, &mut client, &made, held);
        visible(&mut client, &made, FRAGILE);
        std::mem::drop(client);
        bench.server.take().unwrap().stop();
        release();
        bench.start();
        for _ in 0..2 {
            let shown = nothing_unreadable(&mut bench.client(), &made);
            assert!(shown.starts_with("after"), "{shown}");
            let received = found_under(&bench.home.path().join("viewer-drops"), "fragile.txt");
            assert_eq!(
                std::fs::read_to_string(received.unwrap()).unwrap(),
                "inside/fragile.txt"
            );
            bench.restart();
        }
    }
}

#[test]
fn a_file_lost_after_a_complete_save_stops_no_later_save_and_comes_back() {
    let mut bench = Bench::open();
    let mut client = bench.client();
    bench.workspace(&mut client);
    let made = pane(&mut client, "viewer.file", None);
    let _ = drop_a_folder_and_hold(&bench, &mut client, &made, ("received", None));
    let surfaces = paneflow_home::surface_states_dir_in(bench.home.path());
    let saved_as = |navigator: bool| {
        let until = Instant::now() + WAIT;
        loop {
            let state = found_under(&surfaces, "viewer.json");
            let state = state.and_then(|state| std::fs::read_to_string(state).ok());
            if state.is_some_and(|state| state.contains(&format!("\"navigator\":{navigator}"))) {
                return;
            }
            assert!(Instant::now() < until, "the view is not saved");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    saved_as(true);
    let folder = found_under(&bench.home.path().join("viewer-drops"), "received").unwrap();
    let release = made_unreadable(&folder.join("inside").join("fragile.txt"));
    ok(
        &mut client,
        "surface.send_text",
        json!({"session": made["session"], "text": "n"}),
    );
    saved_as(false);
    std::mem::drop(client);
    bench.restart();
    let shown = visible(&mut bench.client(), &made, "kept marker.txt");
    assert!(!shown.contains("Unreadable"), "{shown}");
    release();
}

#[test]
fn a_damaged_saved_copy_stops_neither_the_server_nor_the_other_viewers() {
    for damaged in ["viewer.json", "content"] {
        let mut bench = Bench::open();
        let mut client = bench.client();
        bench.workspace(&mut client);
        let broken = pane(&mut client, "viewer.file", None);
        let intact = pane(&mut client, "viewer.file", None);
        for made in [&broken, &intact] {
            let _ = drop_a_folder_and_hold(&bench, &mut client, made, ("received", None));
        }
        std::mem::drop(client);
        bench.server.take().unwrap().stop();
        let contents = paneflow_home::surface_states_dir_in(bench.home.path())
            .join(broken["surface_id"].to_string());
        let file = found_under(&contents, damaged).unwrap();
        std::fs::write(&file, b"damaged").unwrap();
        for _ in 0..2 {
            let server = support::open(bench.home.path()).unwrap();
            server
                .worker()
                .restore_sessions(Restored::DrawnByTheServer, || ());
            bench.server = Some(server);
            let mut client = bench.client();
            visible(&mut client, &intact, "kept marker.txt");
            visible(&mut client, &broken, "Error:");
            std::mem::drop(client);
            bench.server.take().unwrap().stop();
            assert_eq!(std::fs::read(&file).unwrap(), b"damaged");
        }
    }
}

struct Unsaved {
    bench: Bench,
    last_versions: Vec<PathBuf>,
}

impl Unsaved {
    fn of(bench: Bench, viewers: &[&Value]) -> Self {
        let saved = paneflow_home::surface_states_dir_in(bench.home.path());
        let last_versions: Vec<_> = viewers
            .iter()
            .map(|made| {
                let contents = saved.join(made["surface_id"].to_string()).join("contents");
                std::fs::create_dir_all(&contents).unwrap();
                contents.join(u64::MAX.to_string())
            })
            .collect();
        for version in &last_versions {
            std::fs::write(version, "").unwrap();
        }
        Self {
            bench,
            last_versions,
        }
    }

    fn stopped(mut self) -> Bench {
        self.bench.server.take().unwrap().stop();
        for version in &self.last_versions {
            std::fs::remove_file(version).unwrap();
        }
        self.bench
    }
}

fn drop_a_file(bench: &Bench, client: &mut Client, made: &Value, name: &str, content: &[u8]) {
    let asked = call_drop(client, made, json!({"kind": "file", "name": name})).unwrap();
    send_content(bench, client, made, &asked, content);
}

fn received(bench: &Bench, name: &str) -> PathBuf {
    found_under(&bench.home.path().join("viewer-drops"), name).unwrap()
}

fn saved_once(bench: &Bench, made: &Value) {
    let surface = paneflow_home::surface_states_dir_in(bench.home.path())
        .join(made["surface_id"].to_string());
    let note = bench
        .home
        .path()
        .join("viewer-drops/unsaved")
        .join(made["surface_id"].to_string());
    let until = Instant::now() + WAIT;
    while found_under(&surface, "content").is_none() || note.exists() {
        assert!(Instant::now() < until, "the drop is never saved");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn shows_no_private_path(bench: &Bench, shown: &str) {
    let home = bench.home.path().file_name().unwrap().to_str().unwrap();
    for private in [home, "viewer-drops", ".paneflow-copy-"] {
        assert!(!shown.contains(private), "{shown}");
    }
}

#[test]
fn a_file_added_beside_the_kept_content_never_deletes_it() {
    for is_a_folder in [false, true] {
        let bench = Bench::open();
        let mut client = bench.client();
        bench.workspace(&mut client);
        let made = pane(&mut client, "viewer.file", None);
        let unsaved = Unsaved::of(bench, &[&made]);
        let name = if is_a_folder {
            drop(drop_a_folder_and_hold(
                &unsaved.bench,
                &mut client,
                &made,
                ("received", None),
            ));
            "received"
        } else {
            drop_a_file(
                &unsaved.bench,
                &mut client,
                &made,
                "sent.txt",
                b"kept marker.txt",
            );
            "sent"
        };
        std::mem::drop(client);
        let mut bench = unsaved.stopped();
        for beside in ["desktop.ini", "zz"] {
            std::fs::write(received(&bench, name).with_file_name(beside), "").unwrap();
        }
        for _ in 0..2 {
            bench.start();
            let shown = visible(&mut bench.client(), &made, "kept marker.txt");
            assert!(!shown.contains("no longer kept"), "{shown}");
            saved_once(&bench, &made);
            bench.server.take().unwrap().stop();
        }
    }
}

#[test]
fn a_kept_file_that_cannot_be_opened_leaves_the_viewer_as_it_was_and_comes_back() {
    let bench = Bench::open();
    let mut client = bench.client();
    bench.workspace(&mut client);
    let made = pane(&mut client, "viewer.file", None);
    drop_a_file(&bench, &mut client, &made, "before.txt", b"shown before");
    saved_once(&bench, &made);
    let unsaved = Unsaved::of(bench, &[&made]);
    drop_a_file(
        &unsaved.bench,
        &mut client,
        &made,
        "after.txt",
        b"shown after",
    );
    std::mem::drop(client);
    let mut bench = unsaved.stopped();
    let release = made_unreadable(&received(&bench, "sent"));
    for _ in 0..2 {
        bench.start();
        let mut client = bench.client();
        let shown = visible(&mut client, &made, "shown before");
        assert!(shown.contains("\"after.txt\" cannot be opened"), "{shown}");
        shows_no_private_path(&bench, &shown);
        std::mem::drop(client);
        bench.server.take().unwrap().stop();
    }
    bench.start();
    let mut client = bench.client();
    visible(&mut client, &made, "shown before");
    release();
    let until = Instant::now() + WAIT * 4;
    while !ok(
        &mut client,
        "surface.read",
        json!({"session": made["session"]}),
    )["text"]
        .as_str()
        .unwrap()
        .contains("shown after")
    {
        assert!(Instant::now() < until, "the file never comes back");
        std::thread::sleep(Duration::from_millis(100));
    }
    saved_once(&bench, &made);
    std::mem::drop(client);
    bench.restart();
    let shown = visible(&mut bench.client(), &made, "shown after");
    assert!(!shown.contains("cannot be opened"), "{shown}");
}

#[test]
fn a_kept_file_replaced_by_a_folder_is_told_and_leaves_what_was_saved_before() {
    let bench = Bench::open();
    let mut client = bench.client();
    bench.workspace(&mut client);
    let made = pane(&mut client, "viewer.file", None);
    drop_a_file(&bench, &mut client, &made, "before.txt", b"shown before");
    saved_once(&bench, &made);
    let unsaved = Unsaved::of(bench, &[&made]);
    drop_a_file(
        &unsaved.bench,
        &mut client,
        &made,
        "after.txt",
        b"shown after",
    );
    std::mem::drop(client);
    let mut bench = unsaved.stopped();
    let file = received(&bench, "sent");
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    bench.start();
    let shown = visible(&mut bench.client(), &made, "shown before");
    assert!(shown.contains("\"after.txt\" is no longer kept"), "{shown}");
    shows_no_private_path(&bench, &shown);
}

#[test]
fn a_damaged_note_harms_the_content_of_no_other_viewer() {
    let bench = Bench::open();
    let mut client = bench.client();
    bench.workspace(&mut client);
    let older = pane(&mut client, "viewer.file", None);
    let newer = pane(&mut client, "viewer.file", None);
    let unsaved = Unsaved::of(bench, &[&older, &newer]);
    drop_a_file(
        &unsaved.bench,
        &mut client,
        &older,
        "older.txt",
        b"older content",
    );
    drop_a_file(
        &unsaved.bench,
        &mut client,
        &newer,
        "newer.txt",
        b"newer content",
    );
    std::mem::drop(client);
    let mut bench = unsaved.stopped();
    let note = bench
        .home
        .path()
        .join("viewer-drops/unsaved")
        .join(newer["surface_id"].to_string());
    let mut told: Value = serde_json::from_slice(&std::fs::read(&note).unwrap()).unwrap();
    told["arrived"] = u64::MAX.into();
    told["received_at"] = (told["received_at"].as_u64().unwrap() + 60).into();
    std::fs::write(&note, told.to_string()).unwrap();
    bench.start();
    let mut client = bench.client();
    visible(&mut client, &older, "older content");
    visible(&mut client, &newer, "\"newer.txt\" is no longer kept");
}

#[test]
fn kept_content_that_changed_on_the_disk_is_told_until_it_is_replaced() {
    for is_a_folder in [false, true] {
        let bench = Bench::open();
        let mut client = bench.client();
        bench.workspace(&mut client);
        let made = pane(&mut client, "viewer.file", None);
        let unsaved = Unsaved::of(bench, &[&made]);
        let name = if is_a_folder {
            drop(drop_a_folder_and_hold(
                &unsaved.bench,
                &mut client,
                &made,
                ("received", None),
            ));
            "fragile.txt"
        } else {
            drop_a_file(
                &unsaved.bench,
                &mut client,
                &made,
                "sent.txt",
                b"was readable",
            );
            "sent"
        };
        std::mem::drop(client);
        let mut bench = unsaved.stopped();
        let file = received(&bench, name);
        let length = std::fs::metadata(&file).unwrap().len();
        std::fs::write(&file, vec![0; usize::try_from(length).unwrap()]).unwrap();
        let told = if is_a_folder {
            "Damaged · inside/fragile.txt"
        } else {
            "\"sent.txt\" was damaged"
        };
        for _ in 0..2 {
            bench.start();
            visible(&mut bench.client(), &made, told);
            saved_once(&bench, &made);
            bench.server.take().unwrap().stop();
        }
        bench.start();
        let mut client = bench.client();
        visible(&mut client, &made, told);
        call_drop(&mut client, &made, inline("another item")).unwrap();
        let shown = visible(&mut client, &made, "another item");
        assert!(!shown.to_lowercase().contains("damaged"), "{shown}");
    }
}

#[test]
fn nothing_stays_of_a_viewer_closed_before_it_started_or_of_a_note_cut_by_a_crash() {
    let bench = Bench::open();
    let mut client = bench.client();
    bench.workspace(&mut client);
    let closed = pane(&mut client, "viewer.file", None);
    let kept = pane(&mut client, "viewer.file", None);
    drop_a_file(&bench, &mut client, &closed, "before.txt", b"shown before");
    saved_once(&bench, &closed);
    let unsaved = Unsaved::of(bench, &[&closed, &kept]);
    for made in [&closed, &kept] {
        drop_a_file(
            &unsaved.bench,
            &mut client,
            made,
            "after.txt",
            b"shown after",
        );
    }
    std::mem::drop(client);
    let mut bench = unsaved.stopped();
    let drops = bench.home.path().join("viewer-drops");
    let notes = drops.join("unsaved");
    let note = |made: &Value| notes.join(made["surface_id"].to_string());
    let cut = notes.join(paneflow_home::temporary_name_for("7".as_ref()));
    std::fs::write(&cut, "{").unwrap();
    let state = paneflow_home::surface_states_dir_in(bench.home.path())
        .join(closed["surface_id"].to_string());
    std::fs::write(found_under(&state, "viewer.json").unwrap(), "damaged").unwrap();
    let told: Value = serde_json::from_slice(&std::fs::read(note(&closed)).unwrap()).unwrap();
    let staging = drops.join(format!(".paneflow-copy-{}", told["id"].as_str().unwrap()));
    let release = made_unreadable(&staging.join("sent"));
    bench.start();
    let mut client = bench.client();
    visible(&mut client, &closed, "Error:");
    release();
    ok(
        &mut client,
        "surface.close",
        json!({"surface_id": closed["surface_id"]}),
    );
    let until = Instant::now() + WAIT;
    while note(&closed).exists() || staging.exists() || cut.exists() {
        assert!(Instant::now() < until, "received files stay");
        std::thread::sleep(Duration::from_millis(50));
    }
    visible(&mut client, &kept, "shown after");
}
