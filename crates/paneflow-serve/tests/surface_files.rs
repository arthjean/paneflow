use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use paneflow_api::history::API_REVISION;
use paneflow_files::{Budget, Entry, Kind, Problem, Reader, Reason, Report, Trash, Used, Writer};
use paneflow_host::server::RemoteAccess;
use paneflow_serve::Launching;
use paneflow_serve::surface_types::files::Files;
use paneflow_wire::Endpoint;
use paneflow_wire::bytes::{ByteStream, EndCode};
use paneflow_wire::client::call_once;
use paneflow_wire::data::Ticket;
use serde_json::{Value, json};

use crate::cutting_link::{Cut, Cuts};
use crate::support::{self, Client};
use crate::surface_streams::{WAIT, device, ok, open, ticket};

#[derive(Default)]
struct Bin {
    taken: Mutex<Vec<PathBuf>>,
    is_missing: bool,
}

impl Trash for Bin {
    fn take(&self, path: &Path) -> Result<(), Problem> {
        if self.is_missing {
            return Err(Problem::new(Reason::Unsupported, "there is no trash"));
        }
        self.taken
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(path.to_path_buf());
        Ok(())
    }
}

struct Machine {
    home: tempfile::TempDir,
    disk: tempfile::TempDir,
    server: support::Server,
    client: Client,
    files: u64,
}

impl Machine {
    fn with(bin: Arc<Bin>, left_free: u64) -> Self {
        Self::having(|files| files.with_trash(bin).leaving_free(left_free))
    }

    fn having(set: impl FnOnce(Files) -> Files) -> Self {
        let home = tempfile::tempdir().unwrap();
        let disk = tempfile::tempdir().unwrap();
        let files = set(Files::new(home.path()));
        let server = support::open_with(
            home.path(),
            Launching {
                surface_types: vec![Arc::new(files)],
                ..Launching::default()
            },
        )
        .unwrap();
        let endpoint = paneflow_home::host_endpoint_path(home.path());
        let mut client = Client::connect(&endpoint, "surface-files").unwrap();
        ok(
            &mut client,
            "workspace.create",
            json!({"name": "w", "cwd": home.path()}),
        );
        let made = ok(
            &mut client,
            "surface.create",
            json!({"variant": "files", "detached": true, "options": {"cwd": disk.path()}}),
        );
        Self {
            files: made["surface_id"].as_u64().unwrap(),
            home,
            disk,
            server,
            client,
        }
    }

    fn new() -> Self {
        Self::with(Arc::default(), 0)
    }

    fn at(&self, name: &str) -> PathBuf {
        self.disk.path().join(name)
    }

    fn params(&self, method: &str, args: Value) -> Value {
        json!({"surface_id": self.files, "method": method, "args": args})
    }

    fn call(&mut self, method: &str, args: Value) -> Value {
        let params = self.params(method, args);
        ok(&mut self.client, "surface.call", params)
    }

    fn refused(&mut self, method: &str, args: Value) -> (String, String) {
        let params = self.params(method, args);
        let error = self
            .client
            .call("surface.call", params, WAIT)
            .expect_err("the call is refused");
        let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
        (text(&error["code"]), text(&error["data"]["reason"]))
    }

    fn stream(&mut self, reference: &str) -> ByteStream {
        let ticket = ticket(&mut self.client, self.files, reference);
        open(
            &*paneflow_home::host_endpoint_path(self.home.path()),
            ticket,
        )
        .unwrap()
    }

    fn names(&self) -> Vec<String> {
        names(self.disk.path())
    }

    fn is_clean(&self) {
        let deadline = Instant::now() + WAIT;
        let journal = self.home.path().join("file-copies");
        while names(self.disk.path())
            .iter()
            .any(|name| name.starts_with('.'))
            || !names(&journal).is_empty()
        {
            assert!(
                Instant::now() < deadline,
                "a cut copy stays: {:?} {:?}",
                self.names(),
                names(&journal)
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .into_iter()
        .flatten()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn new_ref(kind: &str) -> String {
    format!("{kind}:{}", uuid::Uuid::new_v4())
}

fn everything(stream: &ByteStream) -> Vec<u8> {
    let mut all = Vec::new();
    { stream }.read_to_end(&mut all).unwrap();
    assert_eq!(stream.wait_for_the_end(), EndCode::Ok);
    all
}

fn report(stream: &ByteStream) -> Report {
    serde_json::from_slice(&everything(stream)).unwrap()
}

struct Far {
    endpoint: Endpoint,
    files: u64,
}

impl Far {
    fn of(machine: &Machine) -> Self {
        let access = RemoteAccess::authenticated("the other machine".into());
        Self {
            endpoint: device(&machine.server, &access),
            files: machine.files,
        }
    }

    fn ask(&self, method: &str, payload: Value) -> Value {
        let ask = json!({"api_revision": API_REVISION, "method": method, "payload": payload});
        let answer = call_once(&self.endpoint, &ask, WAIT)
            .unwrap()
            .json()
            .unwrap();
        assert!(answer["payload"].is_object(), "{method}: {answer}");
        answer["payload"].clone()
    }

    fn begin(&self, method: &str, args: Value) -> (Value, ByteStream) {
        let begun = self.ask(
            "surface.call",
            json!({"surface_id": self.files, "method": method, "args": args}),
        );
        let connected = self.ask(
            "data.connect",
            json!({"surface_id": self.files, "ref": args["ref"]}),
        );
        let ticket = Ticket::decode(connected["ticket"].as_str().unwrap()).unwrap();
        (begun, open(self.endpoint.clone(), ticket).unwrap())
    }
}

#[test]
fn a_tree_goes_from_one_machine_to_another() {
    let (from, to) = (Machine::new(), Machine::new());
    let mut deep = from.at("arbre 日本語");
    fs::create_dir_all(deep.join("empty é")).unwrap();
    fs::write(deep.join("🦀"), vec![3; 3_000_000]).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::write(deep.join("run"), "x").unwrap();
        fs::set_permissions(deep.join("run"), fs::Permissions::from_mode(0o751)).unwrap();
        std::os::unix::fs::symlink("🦀", deep.join("link")).unwrap();
    }
    let top = deep.clone();
    for _ in 0..5 {
        deep.push("d".repeat(70));
    }
    let verbatim = |path: &Path| {
        PathBuf::from(if cfg!(windows) {
            format!(r"\\?\{}", path.display())
        } else {
            path.display().to_string()
        })
    };
    fs::create_dir_all(verbatim(&deep)).unwrap();
    fs::write(verbatim(&deep.join("leaf")), "deep").unwrap();

    let (source, target) = (Far::of(&from), Far::of(&to));
    let (begun, download) = source.begin(
        "download_begin",
        json!({"ref": new_ref("download"), "paths": [top], "recursive": true}),
    );
    let (landing, upload) = target.begin(
        "upload_begin",
        json!({"ref": new_ref("upload"), "path": "", "roots": begun["roots"],
            "entries": begun["entries"], "size": begun["size"]}),
    );
    assert_eq!(landing["expires_in_ms"], 60_000);
    std::io::copy(&mut &download, &mut &upload).unwrap();
    assert_eq!(download.wait_for_the_end(), EndCode::Ok);
    upload.finish_writing();
    let report = report(&upload);
    assert_eq!(
        (report.placed, report.failures),
        (begun["entries"].as_u64().unwrap(), vec![])
    );

    let copied = to.at("arbre 日本語");
    assert_eq!(names(&copied), names(&top));
    assert!(names(&copied.join("empty é")).is_empty());
    assert_eq!(fs::read(copied.join("🦀")).unwrap(), vec![3; 3_000_000]);
    let leaf = to.at("").join(deep.strip_prefix(from.disk.path()).unwrap());
    let leaf = verbatim(&to.disk.path().join(leaf).join("leaf"));
    assert!(leaf.as_os_str().len() > 360);
    assert_eq!(fs::read(leaf).unwrap(), b"deep");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(copied.join("run"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o751);
        assert_eq!(fs::read_link(copied.join("link")).unwrap(), Path::new("🦀"));
    }
    to.is_clean();
}

fn tar_of(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = Writer::new(Vec::new());
    for (path, content) in files {
        let size = content.len() as u64;
        writer
            .entry(&Entry {
                path: (*path).into(),
                kind: Kind::File { size },
                mode: 0o644,
                modified: None,
            })
            .unwrap();
        writer.data(content).unwrap();
        writer.end_of_data(size).unwrap();
    }
    writer.finish().unwrap()
}

fn upload(machine: &mut Machine, args: Value) -> ByteStream {
    let reference = new_ref("upload");
    let mut args = args;
    args["ref"] = json!(reference);
    machine.call("upload_begin", args);
    machine.stream(&reference)
}

#[test]
fn a_file_that_fails_is_told_both_ways_and_the_others_are_copied() {
    let mut machine = Machine::new();
    for name in ["a", "b", "c"] {
        fs::write(machine.at(name), name).unwrap();
    }
    let reference = new_ref("download");
    let paths = json!([machine.at("[a-c]")]);
    let begun = machine.call("download_begin", json!({"ref": reference, "paths": paths}));
    assert_eq!((&begun["roots"], &begun["size"]), (&json!(3), &json!(3)));
    fs::remove_file(machine.at("b")).unwrap();
    let tar = everything(&machine.stream(&reference));
    let mut reader = Reader::new(&tar[..]);
    let mut seen = Vec::new();
    while let Some(entry) = reader.next_entry().unwrap() {
        seen.push((entry.path, matches!(entry.kind, Kind::Failed(_))));
    }
    assert_eq!(
        seen,
        [("a".into(), false), ("b".into(), true), ("c".into(), false)]
    );

    let args = json!({"path": "", "roots": 2, "entries": 2, "size": 6});
    let stream = upload(&mut machine, args.clone());
    let tar = tar_of(&[("a", b"new"), ("d", b"new")]);
    stream.write_all(&tar).unwrap();
    stream.finish_writing();
    let kept = report(&stream);
    assert_eq!((kept.placed, kept.failed), (1, 1));
    assert_eq!(kept.failures[0].path, "a");
    assert_eq!(kept.failures[0].problem.reason, Reason::Exists);
    assert_eq!(fs::read(machine.at("a")).unwrap(), b"a");
    assert_eq!(fs::read(machine.at("d")).unwrap(), b"new");

    let mut args = args;
    args["replace"] = json!(true);
    let stream = upload(&mut machine, args);
    stream.write_all(&tar).unwrap();
    stream.finish_writing();
    assert_eq!(report(&stream).placed, 2);
    assert_eq!(fs::read(machine.at("a")).unwrap(), b"new");
}

#[test]
fn a_cancelled_upload_leaves_nothing_under_its_final_name() {
    let mut machine = Machine::new();
    let content = vec![1; 3_000_000];
    let tar = tar_of(&[("one", b"1"), ("two", &content)]);
    let args = json!({"path": "", "roots": 2, "entries": 2, "size": 3_000_001});
    for how in [
        "cancelled",
        "dropped",
        "ended early",
        "closed with its surface",
    ] {
        let stream = upload(&mut machine, args.clone());
        stream.write_all(&tar[..2_000_000]).unwrap();
        let deadline = Instant::now() + WAIT;
        while !machine.names().iter().any(|name| name.starts_with('.')) {
            assert!(Instant::now() < deadline, "the copy never starts");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        match how {
            "cancelled" => stream.end(EndCode::Aborted),
            "dropped" => drop(stream),
            "ended early" => {
                stream.finish_writing();
                assert_eq!(stream.wait_for_the_end(), EndCode::Policy);
            }
            _ => {
                let close = json!({"op": {"op": "close_surface", "surface": machine.files}});
                ok(&mut machine.client, "layout.apply", close);
                assert_eq!(stream.wait_for_the_end(), EndCode::SurfaceClosed);
            }
        }
        machine.is_clean();
        assert_eq!(machine.names(), [""; 0], "{how}");
    }
}

#[test]
fn a_hostile_tar_is_refused_whole_and_writes_nothing_outside() {
    let mut machine = Machine::new();
    fs::create_dir(machine.at("into")).unwrap();
    for path in ["../out", "/out", "a/../../out"] {
        let args = json!({"path": "into", "roots": 9, "entries": 9, "size": 99});
        let stream = upload(&mut machine, args);
        let tar = tar_of(&[("fine", b"x"), (path, b"x")]);
        let _ = stream.write_all(&tar);
        stream.finish_writing();
        assert_eq!(stream.wait_for_the_end(), EndCode::Policy, "{path}");
        machine.is_clean();
        assert_eq!(machine.names(), ["into"], "{path}");
        assert!(names(&machine.at("into")).is_empty(), "{path}");
    }
}

#[test]
fn a_copy_survives_a_cut_connection() {
    let mut machine = Machine::new();
    let content = vec![9; 2_000_000];
    let reference = new_ref("upload");
    machine.call(
        "upload_begin",
        json!({"ref": reference, "path": "named", "roots": 1, "entries": 1, "size": 2_000_000}),
    );
    let ticket = ticket(&mut machine.client, machine.files, &reference);
    let cuts = Cuts::planned(&[Cut::AfterSending(700_000)]);
    let endpoint = paneflow_home::host_endpoint_path(machine.home.path());
    let stream = open(cuts.endpoint("files-upload", &endpoint), ticket).unwrap();
    stream.write_all(&tar_of(&[("given", &content)])).unwrap();
    stream.finish_writing();
    assert_eq!(report(&stream).placed, 1);
    assert_eq!(cuts.made(), 1);
    assert_eq!(machine.names(), ["named"]);
    assert_eq!(fs::read(machine.at("named")).unwrap(), content);
}

fn is_whole(budget: &Budget, when: &str) {
    let deadline = Instant::now() + WAIT;
    while budget.used() != Used::default() {
        assert!(Instant::now() < deadline, "{when}: {:?}", budget.used());
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn the_memory_of_a_copy_is_given_back_however_it_ends() {
    let budget = Arc::new(Budget::default());
    let mut machine = Machine::having(|files| files.leaving_free(0).sharing(Arc::clone(&budget)));
    let content = vec![1; 3_000_000];
    let tar = tar_of(&[("one", b"1"), ("two", &content)]);
    let args = json!({"path": "", "roots": 2, "entries": 2, "size": 3_000_001, "replace": true});

    let stream = upload(&mut machine, args.clone());
    stream.write_all(&tar).unwrap();
    stream.finish_writing();
    assert_eq!(report(&stream).placed, 2);
    is_whole(&budget, "success");

    let download = new_ref("download");
    machine.call("download_begin", json!({"ref": download, "paths": ["*"]}));
    assert!(budget.used().bytes > 0);
    let stream = machine.stream(&download);
    assert!(!everything(&stream).is_empty());
    is_whole(&budget, "a download");
    machine.refused(
        "download_begin",
        json!({"ref": new_ref("download"), "paths": ["*", "gone"]}),
    );
    is_whole(&budget, "a refused download");

    let stream = upload(&mut machine, args.clone());
    stream.write_all(&[7; 2048]).unwrap();
    assert_eq!(stream.wait_for_the_end(), EndCode::Policy);
    is_whole(&budget, "error");

    for how in ["cancel", "a dropped stream", "its surface closed"] {
        let reference = new_ref("upload");
        let mut args = args.clone();
        args["ref"] = json!(reference);
        machine.call("upload_begin", args);
        let before = budget.used().bytes;
        let ticket = ticket(&mut machine.client, machine.files, &reference);
        let endpoint = paneflow_home::host_endpoint_path(machine.home.path());
        let stream = open(&*endpoint, ticket).unwrap();
        stream.write_all(&tar[..2_000_000]).unwrap();
        let deadline = Instant::now() + WAIT;
        while budget.used().bytes == before {
            assert!(Instant::now() < deadline, "the copy never starts");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        match how {
            "cancel" => stream.end(EndCode::Aborted),
            "a dropped stream" => drop(stream),
            _ => {
                machine.call(
                    "download_begin",
                    json!({"ref": new_ref("download"), "paths": ["one"]}),
                );
                let close = json!({"op": {"op": "close_surface", "surface": machine.files}});
                ok(&mut machine.client, "layout.apply", close);
            }
        }
        is_whole(&budget, how);
    }
}

#[test]
fn the_memory_of_a_copy_whose_connection_never_comes_back_is_given_back() {
    const LOST_FOR_GOOD: std::time::Duration = std::time::Duration::from_secs(120);

    let budget = Arc::new(Budget::default());
    let mut machine = Machine::having(|files| files.leaving_free(0).sharing(Arc::clone(&budget)));
    let reference = new_ref("upload");
    machine.call(
        "upload_begin",
        json!({"ref": reference, "path": "named", "roots": 1, "entries": 1, "size": 2_000_000}),
    );
    let ticket = ticket(&mut machine.client, machine.files, &reference);
    let mut cuts = vec![Cut::AfterSending(0); 1000];
    cuts[0] = Cut::AfterSending(700_000);
    let cuts = Cuts::planned(&cuts);
    let endpoint = paneflow_home::host_endpoint_path(machine.home.path());
    let stream = open(cuts.endpoint("files-lost", &endpoint), ticket).unwrap();
    stream
        .write_all(&tar_of(&[("given", &vec![9; 2_000_000])])[..800_000])
        .unwrap();
    let deadline = Instant::now() + WAIT;
    while cuts.made() == 0 {
        assert!(Instant::now() < deadline, "the connection is never cut");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    drop(stream);
    assert_eq!(budget.used().copies, 1);
    let deadline = Instant::now() + LOST_FOR_GOOD;
    while budget.used() != Used::default() {
        assert!(Instant::now() < deadline, "{:?}", budget.used());
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    machine.is_clean();
    assert_eq!(machine.names(), [""; 0]);
}

#[test]
fn a_copy_that_finds_no_memory_left_is_told_so() {
    let budget = Arc::new(Budget::default());
    let mut machine = Machine::having(|files| files.leaving_free(0).sharing(Arc::clone(&budget)));
    let mut held = Vec::new();
    while let Ok(share) = budget.share() {
        held.push(share);
    }
    fs::write(machine.at("a"), "a").unwrap();
    let begin = |kind: &str| json!({"ref": new_ref(kind), "path": "", "paths": ["a"], "roots": 1, "entries": 1, "size": 1});
    for kind in ["upload", "download"] {
        let mut args = begin(kind);
        let other = if kind == "upload" { "paths" } else { "path" };
        args.as_object_mut().unwrap().remove(other);
        if kind == "download" {
            for name in ["roots", "entries", "size"] {
                args.as_object_mut().unwrap().remove(name);
            }
        }
        assert_eq!(
            machine.refused(&format!("{kind}_begin"), args),
            ("conflict".into(), "busy".into())
        );
    }
    held.pop();
    let stream = upload(
        &mut machine,
        json!({"path": "", "roots": 1, "entries": 1, "size": 1}),
    );
    stream.write_all(&tar_of(&[("b", b"b")])).unwrap();
    stream.finish_writing();
    assert_eq!(report(&stream).placed, 1);
}

#[test]
fn a_ref_serves_one_stream_and_sixteen_wait_at_most() {
    let mut machine = Machine::new();
    let begin = |reference: &str| json!({"ref": reference, "path": "x", "roots": 1, "entries": 1, "size": 1});
    for wrong in [
        "x",
        "upload:x",
        "download:0b8f4b5e-0c39-4f0e-8d3a-2b1c5e6f7a80",
    ] {
        let (code, _) = machine.refused("upload_begin", begin(wrong));
        assert_eq!(code, "bad_request", "{wrong}");
    }
    let refs: Vec<_> = (0..16).map(|_| new_ref("upload")).collect();
    for reference in &refs {
        machine.call("upload_begin", begin(reference));
    }
    let more = new_ref("upload");
    assert_eq!(
        machine.refused("upload_begin", begin(&more)),
        ("conflict".into(), "busy".into())
    );
    let stream = machine.stream(&refs[0]);
    stream.write_all(&tar_of(&[("y", b"y")])).unwrap();
    stream.finish_writing();
    assert_eq!(report(&stream).placed, 1);
    machine.call("upload_begin", {
        let mut free = begin(&more);
        free["path"] = json!("z");
        free
    });
    let again = machine.stream(&refs[0]);
    assert_eq!(again.wait_for_the_end(), EndCode::RefNotFound);
}

#[test]
fn a_pattern_that_takes_too_long_is_refused_and_leaves_the_service_free() {
    let mut machine = Machine::having(|files| files.counting_for(std::time::Duration::ZERO));
    fs::write(machine.at("a"), "a").unwrap();
    for paths in [json!(["*"]), json!(["a"])] {
        let args = json!({"ref": new_ref("download"), "paths": paths});
        let params = machine.params("download_begin", args);
        let refused = machine
            .client
            .call("surface.call", params, WAIT)
            .expect_err("nothing is counted in no time");
        assert!(refused.to_string().contains("in time"), "{refused}");
    }
    assert_eq!(machine.call("list", json!({}))["total"], 1);
}

#[test]
fn a_copy_that_would_fill_the_disk_is_refused_before_it_starts() {
    let mut machine = Machine::with(Arc::default(), u64::MAX / 2);
    let args = json!({"ref": new_ref("upload"), "path": "x", "roots": 1, "entries": 1, "size": 1});
    assert_eq!(
        machine.refused("upload_begin", args),
        ("too_large".into(), "no_space".into())
    );
    assert_eq!(machine.names(), [""; 0]);
}

#[test]
fn files_are_listed_renamed_created_and_trashed() {
    let bin = Arc::new(Bin::default());
    let mut machine = Machine::with(Arc::clone(&bin), 0);
    machine.call("create", json!({"path": "folder", "kind": "folder"}));
    machine.call("create", json!({"path": "folder/é"}));
    machine.call("rename", json!({"path": "folder/é", "name": "ü"}));
    fs::write(machine.at("folder/a"), "abc").unwrap();
    let page = machine.call("list", json!({"path": "folder", "limit": 1}));
    assert_eq!((&page["total"], &page["next"]), (&json!(2), &json!("a")));
    assert_eq!(page["entries"][0]["size"], 3);
    let page = machine.call("list", json!({"path": "folder", "after": "a"}));
    assert_eq!(page["entries"][0]["name"], "ü");
    assert_eq!(page["next"], Value::Null);

    let taken = ("conflict".to_string(), "exists".to_string());
    assert_eq!(machine.refused("create", json!({"path": "folder"})), taken);
    let rename = json!({"path": "folder/a", "name": "ü"});
    assert_eq!(machine.refused("rename", rename), taken);
    let (code, _) = machine.refused("rename", json!({"path": "folder/a", "name": "../b"}));
    assert_eq!(code, "bad_request");
    let (code, _) = machine.refused("list", json!({"path": "gone"}));
    assert_eq!(code, "not_found");

    machine.call("trash", json!({"path": "folder/a"}));
    let taken = bin.taken.lock().unwrap().clone();
    assert_eq!(taken.len(), 1);
    assert!(taken[0].ends_with("folder/a"), "{taken:?}");
}

#[test]
fn a_file_that_cannot_go_to_the_trash_stays_and_the_call_says_so() {
    let bin = Bin {
        is_missing: true,
        ..Bin::default()
    };
    let mut machine = Machine::with(Arc::new(bin), 0);
    fs::write(machine.at("kept"), "x").unwrap();
    assert_eq!(
        machine.refused("trash", json!({"path": "kept"})),
        ("bad_request".into(), "unsupported".into())
    );
    assert_eq!(machine.names(), ["kept"]);
}

#[test]
fn a_server_told_so_offers_no_files() {
    for files in [true, false] {
        let home = tempfile::tempdir().unwrap();
        let launching = Launching {
            files,
            ..Launching::default()
        };
        let _server = support::open_with(home.path(), launching).unwrap();
        let endpoint = paneflow_home::host_endpoint_path(home.path());
        let mut client = Client::connect(&endpoint, "no-files").unwrap();
        let listed = ok(&mut client, "surface_type.list", json!({}));
        let types = listed["types"].as_array().unwrap();
        assert_eq!(types.iter().any(|known| known["name"] == "files"), files);
    }
}

fn browser(machine: &mut Machine) -> u64 {
    let made = ok(
        &mut machine.client,
        "surface.create",
        json!({"variant": "files.browser", "options": {"cwd": machine.disk.path()}}),
    );
    let id = made["surface_id"].as_u64().unwrap();
    machine.files = id;
    id
}

fn read_selection(machine: &mut Machine, expected: &str) -> Value {
    wait_for_value(&format!("selection should become {expected:?}"), || {
        let result = machine
            .client
            .call(
                "surface.call",
                json!({"surface_id": machine.files, "method": "selected"}),
                WAIT,
            )
            .ok()?;
        (result["items"][0]["name"] == expected).then(|| result["items"][0].clone())
    })
}

fn wait_for_value(message: &str, mut ask: impl FnMut() -> Option<Value>) -> Value {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(result) = ask() {
            return result;
        }
        assert!(Instant::now() < deadline, "{message}");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn the_browser_filters_renames_and_restores_the_selected_file() {
    let mut machine = Machine::new();
    fs::create_dir(machine.at("folder")).unwrap();
    fs::write(machine.at("folder/a.txt"), b"a").unwrap();
    fs::write(machine.at("folder/b.txt"), b"b").unwrap();
    fs::write(machine.at("folder/.private"), b"x").unwrap();
    let browser = browser(&mut machine);
    assert_eq!(read_selection(&mut machine, "folder")["kind"], "directory");
    machine.call("enter_folder", json!({}));
    read_selection(&mut machine, "a.txt");
    machine.call("toggle_hidden", json!({}));
    machine.call("select_first", json!({}));
    read_selection(&mut machine, ".private");
    machine.call("toggle_hidden", json!({}));
    read_selection(&mut machine, "a.txt");
    machine.call("page_down", json!({}));
    read_selection(&mut machine, "b.txt");
    machine.call("page_up", json!({}));
    read_selection(&mut machine, "a.txt");
    machine.call("select_last", json!({}));
    read_selection(&mut machine, "b.txt");
    machine.call("select_previous", json!({}));
    read_selection(&mut machine, "a.txt");
    machine.call("select_next", json!({}));
    read_selection(&mut machine, "b.txt");
    machine.call("filter", json!({"text": "B.TXT"}));
    machine.call("select_first", json!({}));
    read_selection(&mut machine, "b.txt");
    machine.call("clear_filter", json!({}));
    machine.call("rename", json!({"path": "a.txt", "name": "first.txt"}));
    read_selection(&mut machine, "first.txt");
    machine.call("select_first", json!({}));
    read_selection(&mut machine, "b.txt");
    machine.call("rename", json!({"name": "last.txt"}));
    let renamed = read_selection(&mut machine, "last.txt");
    assert_eq!(fs::read(machine.at("folder/last.txt")).unwrap(), b"b");
    assert_eq!(renamed["mime"], "text/plain");
    assert_eq!(renamed["size"], 1);
    assert!(
        renamed["modified_at"]
            .as_str()
            .is_some_and(|time| time.ends_with('Z'))
    );
    let path = &renamed["path"];
    let cwd = machine.at("folder");
    let described = ok(
        &mut machine.client,
        "surface.describe",
        json!({"surface_id": browser}),
    );
    let session = &described["surface"]["session"];
    assert!(session.is_string());
    assert_eq!(
        machine.call("shortcuts", json!({}))["actions"]
            .as_array()
            .unwrap()
            .len(),
        21
    );
    wait_for_value("the screen reports its directory", || {
        let answer = machine
            .client
            .call("terminal.cwd", json!({"session": session}), WAIT)
            .ok()?;
        (Path::new(answer["cwd"].as_str()?) == cwd).then_some(answer)
    });
    machine.call("copy_path", json!({}));
    wait_for_value("the screen copies the selected path", || {
        let answer = machine
            .client
            .call("terminal.clipboard_read", json!({"session": session}), WAIT)
            .ok()?;
        (&answer["data"] == path).then_some(answer)
    });
    machine.call("copy_folder_path", json!({}));
    wait_for_value("the screen copies the visible folder", || {
        let answer = machine
            .client
            .call("terminal.clipboard_read", json!({"session": session}), WAIT)
            .ok()?;
        (answer["data"] == paneflow_files::shown(&cwd)).then_some(answer)
    });
    let Machine {
        home,
        disk,
        server,
        client,
        ..
    } = machine;
    drop(client);
    server.stop();
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let server = support::open_with(
        home.path(),
        Launching {
            surface_types: vec![Arc::new(Files::new(home.path()).leaving_free(0))],
            ..Launching::default()
        },
    )
    .unwrap();
    server.worker().restore_sessions(
        paneflow_serve::surface_types::Restored::DrawnByTheServer,
        || (),
    );
    let client = Client::connect(&endpoint, "browser-restarted").unwrap();
    let mut machine = Machine {
        home,
        disk,
        server,
        client,
        files: browser,
    };
    read_selection(&mut machine, "last.txt");
    machine.call("go_parent", json!({}));
    read_selection(&mut machine, "folder");
    fs::write(machine.at("new.txt"), b"new").unwrap();
    machine.call("reload", json!({}));
    machine.call("select_last", json!({}));
    wait_for_value("reload sees the newly added file", || {
        let result = machine.call("selected", json!({}));
        if result["items"][0]["name"] == "new.txt" {
            return Some(result);
        }
        machine.call("select_last", json!({}));
        None
    });
    machine.call("go_home", json!({}));
    let home = std::env::home_dir().unwrap();
    wait_for_value("the browser reports the account home directory", || {
        let answer = machine
            .client
            .call("terminal.cwd", json!({"session": session}), WAIT)
            .ok()?;
        (Path::new(answer["cwd"].as_str()?) == home).then_some(answer)
    });
    machine.call("close", json!({}));
    wait_for_value("the browser closes", || {
        machine
            .client
            .call("surface.describe", json!({"surface_id": browser}), WAIT)
            .err()
            .filter(|error| error["code"] == "not_found")
    });
}

#[test]
fn a_local_drop_copies_the_tree_without_replacing_existing_items() {
    let mut machine = Machine::new();
    let source = tempfile::tempdir().unwrap();
    let notes = source.path().join("notes");
    fs::create_dir(&notes).unwrap();
    fs::write(notes.join("summary.txt"), b"the incoming copy").unwrap();
    fs::create_dir(machine.at("notes")).unwrap();
    fs::write(machine.at("notes/summary.txt"), b"the existing copy").unwrap();
    browser(&mut machine);
    machine.call(
        "drop",
        json!({"items": [{"kind": "directory", "path": notes}]}),
    );
    assert_eq!(
        fs::read(machine.at("notes/summary.txt")).unwrap(),
        b"the existing copy"
    );
    assert_eq!(
        fs::read(machine.at("notes 2/summary.txt")).unwrap(),
        b"the incoming copy"
    );
}

#[test]
fn a_browser_opens_markdown_beside_it_through_the_registered_viewer() {
    let mut machine = Machine::new();
    fs::write(machine.at("notes.md"), b"# Notes").unwrap();
    let explorer = browser(&mut machine);
    read_selection(&mut machine, "notes.md");
    let described = ok(
        &mut machine.client,
        "surface.describe",
        json!({"surface_id": explorer}),
    );
    let workspace = &described["surface"]["workspace_id"];
    let tab = &described["surface"]["tab_id"];
    machine.call("open_entry", json!({"path": "notes.md"}));
    let opened = wait_for_value("a Markdown surface opens in the browser's tab", || {
        let response = machine
            .client
            .call(
                "workspace.list_surfaces",
                json!({"workspace_id": workspace}),
                WAIT,
            )
            .ok()?;
        response["surfaces"]
            .as_array()?
            .iter()
            .find(|surface| surface["variant"] == "document.markdown")
            .cloned()
    });
    assert_eq!(&opened["tab_id"], tab);
    assert_ne!(opened["pane_id"], described["surface"]["pane_id"]);
    assert_eq!(opened["ui"][0], "document");
}

#[test]
fn a_drop_lands_in_the_browser_folder_even_if_it_changes_before_copying() {
    let mut machine = Machine::new();
    fs::create_dir(machine.at("another")).unwrap();
    fs::write(machine.at("drop.txt"), b"The existing file").unwrap();
    browser(&mut machine);
    let far = Far::of(&machine);
    let result = far.ask(
        "surface.call",
        json!({"surface_id": machine.files, "method": "drop", "args": {
            "items": [{"kind": "file", "name": "drop.txt", "size": 6}]
        }}),
    );
    machine.call("go_to", json!({"path": "another"}));
    let another = machine.at("another");
    let id = machine.files;
    let described = ok(
        &mut machine.client,
        "surface.describe",
        json!({"surface_id": id}),
    );
    let session = &described["surface"]["session"];
    wait_for_value(
        "the browser has changed folders before the copy starts",
        || {
            let answer = machine
                .client
                .call("terminal.cwd", json!({"session": session}), WAIT)
                .ok()?;
            (Path::new(answer["cwd"].as_str()?) == another).then_some(answer)
        },
    );
    let ticket = far.ask(
        "data.connect",
        json!({"surface_id": machine.files, "ref": result["send"][0]["ref"]}),
    );
    let ticket = Ticket::decode(ticket["ticket"].as_str().unwrap()).unwrap();
    let stream = open(far.endpoint, ticket).unwrap();
    stream
        .write_all(&tar_of(&[("drop.txt", b"copied")]))
        .unwrap();
    stream.finish_writing();
    assert_eq!(stream.wait_for_the_end(), EndCode::Ok);
    assert_eq!(
        fs::read(machine.at("drop.txt")).unwrap(),
        b"The existing file"
    );
    assert_eq!(fs::read(machine.at("drop 2.txt")).unwrap(), b"copied");
    assert!(names(&machine.at("another")).is_empty());
}

#[test]
fn a_browser_drag_offers_only_the_entry_under_the_cell_and_relays_its_tree() {
    let mut source = Machine::new();
    let mut target = Machine::new();
    fs::create_dir(source.at("notes")).unwrap();
    fs::write(source.at("notes/saved.txt"), b"the folder marker").unwrap();
    fs::write(source.at("readme.txt"), b"the file marker").unwrap();
    let source_id = browser(&mut source);
    browser(&mut target);
    read_selection(&mut source, "notes");
    let description = ok(
        &mut source.client,
        "surface.describe",
        json!({"surface_id": source_id}),
    );
    assert_eq!(description["surface"]["drag"], json!(["file", "directory"]));
    assert!(description["api"]["methods"]["drag"].is_object());
    assert_eq!(
        source.call("drag", json!({"at": {"row": 0, "column": 4}})),
        json!({})
    );
    assert_eq!(
        source.call("drag", json!({"at": {"row": 5, "column": 4}})),
        json!({})
    );

    for (row, kind, name, mime, size) in [
        (
            2,
            "directory",
            "notes",
            "inode/directory",
            b"the folder marker".len(),
        ),
        (
            3,
            "file",
            "readme.txt",
            "text/plain",
            b"the file marker".len(),
        ),
    ] {
        let drag = source.call("drag", json!({"at": {"row": row, "column": 4}}));
        let mut item = drag["items"][0].as_object().unwrap().clone();
        assert_eq!(item["kind"], kind);
        assert_eq!(item["name"], name);
        assert_eq!(item["mime"], mime);
        assert_eq!(item["size"], size);
        assert!(!item.contains_key("data"));
        assert_eq!(Path::new(item["path"].as_str().unwrap()), source.at(name));
        let send_from = item.remove("ref").unwrap();
        item.remove("path");
        let drop = target.call("drop", json!({"items": [item]}));
        let send_to = drop["send"][0]["ref"].as_str().unwrap();
        let input = source.stream(send_from.as_str().unwrap());
        let output = target.stream(send_to);
        io::copy(&mut &input, &mut &output).unwrap();
        assert_eq!(input.wait_for_the_end(), EndCode::Ok);
        output.finish_writing();
        assert_eq!(output.wait_for_the_end(), EndCode::Ok);
    }
    assert_eq!(
        fs::read(target.at("notes/saved.txt")).unwrap(),
        b"the folder marker"
    );
    assert_eq!(
        fs::read(target.at("readme.txt")).unwrap(),
        b"the file marker"
    );
    target.is_clean();
}

#[test]
fn a_browser_commits_three_hundred_drops_together_and_leaves_no_copy_when_aborted() {
    let mut target = Machine::new();
    browser(&mut target);
    let offer = |target: &mut Machine, count| {
        let items: Vec<_> = (0..count)
            .map(|index| json!({"kind":"file","name":format!("entry-{index:03}.txt"),"size":1}))
            .collect();
        target.call("drop", json!({"items": items}))
    };

    let aborted = offer(&mut target, 2);
    let completed = target.stream(aborted["send"][0]["ref"].as_str().unwrap());
    completed
        .write_all(&tar_of(&[("entry-000.txt", b"a")]))
        .unwrap();
    completed.finish_writing();
    assert_eq!(completed.wait_for_the_end(), EndCode::Ok);
    assert!(!target.at("entry-000.txt").exists());
    let cut = target.stream(aborted["send"][1]["ref"].as_str().unwrap());
    cut.end(EndCode::Aborted);
    assert_eq!(cut.wait_for_the_end(), EndCode::Aborted);
    target.is_clean();
    assert!(target.names().is_empty());

    let batch = offer(&mut target, 300);
    let send = batch["send"].as_array().unwrap();
    assert_eq!(send.len(), 300);
    for (index, item) in send.iter().enumerate() {
        assert_eq!(item["item"], index);
        let stream = target.stream(item["ref"].as_str().unwrap());
        let name = format!("entry-{index:03}.txt");
        let content = [(index % 256) as u8];
        stream.write_all(&tar_of(&[(&name, &content)])).unwrap();
        stream.finish_writing();
        assert_eq!(stream.wait_for_the_end(), EndCode::Ok);
        if index < send.len() - 1 {
            assert!(!target.at("entry-000.txt").exists());
        }
    }
    for index in 0..300 {
        let path = target.at(&format!("entry-{index:03}.txt"));
        assert_eq!(fs::read(path).unwrap(), [(index % 256) as u8]);
    }
    let id = target.files;
    let described = ok(
        &mut target.client,
        "surface.describe",
        json!({"surface_id": id}),
    );
    let session = &described["surface"]["session"];
    wait_for_value("the browser displays the count of copied entries", || {
        let read = target
            .client
            .call("surface.read", json!({"session": session}), WAIT)
            .ok()?;
        read["text"]
            .as_str()?
            .contains("300 entries")
            .then_some(read)
    });
    target.is_clean();
}
