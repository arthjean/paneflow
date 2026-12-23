#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use paneflow_api::methods::config::InvokeContext;
use paneflow_script::{Mailbox, Options, Runtime, SystemClock};
use serde_json::{Value, json};
use support::{CaptureSink, FakeBackend, Harness, failed, harness_with, returned};

fn real_time() -> Harness {
    harness_with(FakeBackend::new(), |options| {
        options.clock = Arc::new(SystemClock::new());
    })
}

fn in_folder(source: &str) -> (Value, tempfile::TempDir) {
    let root = tempfile::tempdir().unwrap();
    let harness = real_time();
    let folder = root.path().to_string_lossy().into_owned();
    harness
        .runtime
        .lua()
        .globals()
        .set("root", format!("{folder}/"))
        .unwrap();
    (returned(harness.run(source)), root)
}

#[test]
fn a_file_is_written_read_described_and_removed() {
    let (value, root) = in_folder(
        "local fs = paneflow.fs local path = root .. 'note.txt' \
         local before = fs.exists(path) \
         assert(fs.write(path, 'one')) assert(fs.write(path, 'a\\0b\\r\\n')) \
         local stat = fs.stat(path) \
         return { before = before, exists = fs.exists(path), read = fs.read(path) == 'a\\0b\\r\\n', \
                  kind = stat.kind, size = stat.size, fresh = math.abs(paneflow.time.now() - stat.mtime) < 3600, \
                  executable = stat.executable, folder = fs.stat(root).kind, \
                  removed = fs.remove(path), again = fs.remove(path), after = fs.exists(path) }",
    );
    assert_eq!(
        value,
        json!({
            "before": false, "exists": true, "read": true, "kind": "file", "size": 5, "fresh": true,
            "executable": false, "folder": "directory", "removed": true, "again": false, "after": false
        })
    );
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
fn directories_are_created_listed_and_removed_when_empty() {
    let (value, _root) = in_folder(
        "local fs = paneflow.fs \
         assert(fs.mkdir(root .. 'a/b')) assert(fs.mkdir(root .. 'a/b')) \
         local twice, reason = fs.mkdir(root .. 'a/b', { exclusive = true }) \
         assert(fs.mkdir(root .. 'a/new/deep', { exclusive = true })) \
         assert(fs.write(root .. 'a/file', '')) \
         local full, why = fs.remove(root .. 'a') \
         return { twice = twice == nil and type(reason), list = fs.list(root .. 'a'), \
                  empty = paneflow.json.encode(fs.list(root .. 'a/b')), \
                  full = full == nil and type(why), removed = fs.remove(root .. 'a/b') }",
    );
    assert_eq!(
        value,
        json!({
            "twice": "string",
            "list": [
                {"name": "b", "kind": "directory", "link": false},
                {"name": "file", "kind": "file", "link": false},
                {"name": "new", "kind": "directory", "link": false}
            ],
            "empty": "[]", "full": "string", "removed": true
        })
    );
}

#[test]
fn a_link_to_a_directory_is_followed_described_and_removed_alone() {
    let (value, root) = in_folder(
        "local fs = paneflow.fs \
         fs.mkdir(root .. 'target') fs.write(root .. 'target/inside', 'x') \
         assert(fs.symlink(root .. 'target', root .. 'link')) \
         local entry = fs.list(root)[1] \
         return { through = fs.read(root .. 'link/inside'), \
                  followed = fs.stat(root .. 'link').kind, \
                  own = fs.stat(root .. 'link', { follow = false }).kind, \
                  entry = entry, \
                  real = fs.realpath(root .. 'link/inside') == fs.realpath(root .. 'target/inside'), \
                  removed = fs.remove(root .. 'link') }",
    );
    assert_eq!(
        value,
        json!({
            "through": "x", "followed": "directory", "own": "link",
            "entry": {"name": "link", "kind": "directory", "link": true},
            "real": true, "removed": true
        })
    );
    assert!(root.path().join("target").join("inside").exists());
}

#[test]
fn realpath_is_a_path_programs_accept() {
    let (value, root) = in_folder("return paneflow.fs.realpath(root)");
    let real = value.as_str().unwrap();
    assert!(!real.starts_with(r"\\?\"), "{real}");
    assert_eq!(
        std::fs::canonicalize(real).unwrap(),
        std::fs::canonicalize(root.path()).unwrap()
    );
}

#[test]
fn a_program_is_executable() {
    let harness = real_time();
    let program = std::env::current_exe().unwrap();
    harness
        .runtime
        .lua()
        .globals()
        .set("program", program.to_string_lossy().into_owned())
        .unwrap();
    assert_eq!(
        returned(harness.run("return paneflow.fs.stat(program).executable")),
        true
    );
}

#[test]
fn a_failed_operation_returns_nil_and_the_path() {
    for call in [
        "stat(path)",
        "list(path)",
        "realpath(path)",
        "read(path)",
        "write(path .. '/inside', 'x')",
    ] {
        let (value, _root) = in_folder(&format!(
            "local path = root .. 'missing' local value, message = paneflow.fs.{call} \
             return {{ value = value == nil, message = message }}"
        ));
        assert_eq!(value["value"], true, "{call}");
        let message = value["message"].as_str().unwrap();
        assert!(message.contains("missing"), "{call}: {message}");
    }
}

#[test]
fn a_server_script_must_name_an_absolute_path() {
    let harness = harness_with(FakeBackend::new(), |options| options.serving = true);
    let message = failed(harness.run("\npaneflow.fs.read('notes.txt')"));
    assert!(message.starts_with("script.lua:2: "), "{message}");
    assert!(message.contains("is not absolute"), "{message}");
}

#[test]
fn script_dir_is_the_folder_of_the_file_that_asks() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().to_path_buf();
    std::fs::create_dir(home.join("lua")).unwrap();
    std::fs::write(
        home.join("lua").join("where.lua"),
        "local dir = paneflow.fs.script_dir() return dir",
    )
    .unwrap();
    let config = home.clone();
    let harness = harness_with(FakeBackend::new(), move |options| {
        options.lua_dir = Some(config.join("lua"));
        options.config_root = Some(config);
        options.serving = true;
    });
    let value = returned(harness.run(
        "return { own = paneflow.fs.script_dir(), required = require('where'), home = paneflow.fs.home_dir() }",
    ));
    let path = |value: &Value| Path::new(value.as_str().unwrap()).to_path_buf();
    assert_eq!(path(&value["own"]), home);
    assert_eq!(path(&value["required"]), home.join("lua"));
    assert_eq!(path(&value["home"]), std::env::home_dir().unwrap());
}

#[cfg(windows)]
fn blocked_file() -> (String, impl FnOnce()) {
    use interprocess::local_socket::{GenericFilePath, ListenerOptions, prelude::*};
    use std::io::Write as _;

    let name = format!(r"\\.\pipe\paneflow-script-fs-{}", std::process::id());
    let listener = ListenerOptions::new()
        .name(name.as_str().to_fs_name::<GenericFilePath>().unwrap())
        .create_sync()
        .unwrap();
    (name, move || {
        let mut reader = listener.accept().unwrap();
        reader.write_all(b"at last").unwrap();
        reader.flush().unwrap();
    })
}

#[cfg(unix)]
fn blocked_file() -> (String, impl FnOnce()) {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("slow");
    let made = std::process::Command::new("mkfifo")
        .arg(&path)
        .status()
        .unwrap();
    assert!(made.success());
    (path.to_string_lossy().into_owned(), move || {
        std::fs::write(&path, "at last").unwrap();
        drop(root);
    })
}

fn invoke(mailbox: &Mailbox, name: &str, key: bool) -> std::sync::mpsc::Receiver<Value> {
    let (sender, receiver) = std::sync::mpsc::channel();
    let reply = Box::new(move |result: paneflow_script::ActionResult| {
        let _ = sender.send(result.unwrap().unwrap_or(Value::Null));
    });
    if key {
        mailbox.invoke_key(name.into(), json!({}), InvokeContext::default(), reply);
    } else {
        mailbox.invoke(name.into(), json!({}), InvokeContext::default(), reply);
    }
    receiver
}

#[test]
fn a_file_operation_that_hangs_stops_neither_timers_nor_keys() {
    const PATIENCE: Duration = Duration::from_secs(60);
    let (path, unblock) = blocked_file();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        let mut options = Options::new(Arc::new(CaptureSink::default()));
        options.serving = true;
        let runtime = Runtime::new(Arc::new(FakeBackend::new()), options).unwrap();
        runtime.lua().globals().set("path", path).unwrap();
        let chunk = runtime
            .compile(
                b"local ticks, reading = 0, false\n\
                  paneflow.every(0.01, function() if reading then ticks = ticks + 1 end end)\n\
                  paneflow.action{ name = 'read', title = 'Read', run = function() reading = true local text = paneflow.fs.read(path) reading = false return text end }\n\
                  paneflow.action{ name = 'key', title = 'Key', run = function() return { reading = reading, ticks = ticks } end }",
                "@init.lua",
            )
            .unwrap();
        runtime.attach().unwrap();
        ready_tx.send(runtime.mailbox()).unwrap();
        runtime.serve(chunk, |report| assert!(report.ok, "{report:?}"));
    });
    let mailbox: Mailbox = ready_rx.recv().unwrap();
    let read = invoke(&mailbox, "read", false);
    let deadline = std::time::Instant::now() + PATIENCE;
    loop {
        let seen = invoke(&mailbox, "key", true)
            .recv_timeout(PATIENCE)
            .unwrap();
        if seen["reading"] == true && seen["ticks"].as_u64().unwrap() >= 3 {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{seen}");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(read.try_recv().is_err(), "the read is still waiting");
    unblock();
    assert_eq!(read.recv_timeout(PATIENCE).unwrap(), "at last");
    mailbox.retire();
    thread.join().unwrap();
}

#[test]
fn a_link_target_written_with_slashes_can_be_read_through() {
    let (value, _root) = in_folder(
        "local fs = paneflow.fs \
         fs.mkdir(root .. 'sub/deep') fs.write(root .. 'sub/deep/f.txt', 'inside') \
         assert(fs.symlink('sub/deep', root .. 'folder')) \
         assert(fs.symlink('sub/deep/f.txt', root .. 'file')) \
         assert(fs.symlink((root:gsub('\\\\', '/')) .. 'sub/deep', root .. 'full')) \
         return { folder = { fs.read(root .. 'folder/f.txt') }, file = { fs.read(root .. 'file') }, \
                  full = { fs.read(root .. 'full/f.txt') } }",
    );
    assert_eq!(
        value,
        json!({"folder": ["inside"], "file": ["inside"], "full": ["inside"]})
    );
}

#[test]
fn script_dir_is_the_same_when_its_call_is_returned() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().to_path_buf();
    std::fs::create_dir(home.join("lua")).unwrap();
    std::fs::write(
        home.join("lua").join("where.lua"),
        "return { ask = function() return paneflow.fs.script_dir() end }",
    )
    .unwrap();
    let config = home.clone();
    let harness = harness_with(FakeBackend::new(), move |options| {
        options.lua_dir = Some(config.join("lua"));
        options.config_root = Some(config);
    });
    let value = returned(harness.run(
        "local where = require('where') \
         local function own() return paneflow.fs.script_dir() end \
         return { required = where.ask(), own = own(), caught = select(2, pcall(paneflow.fs.script_dir)) }",
    ));
    let path = |value: &Value| Path::new(value.as_str().unwrap()).to_path_buf();
    assert_eq!(path(&value["required"]), home.join("lua"));
    assert_eq!(path(&value["own"]), home);
    assert_eq!(path(&value["caught"]), home);
}

#[test]
fn script_dir_is_absolute_for_a_script_run_by_a_relative_path() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("tools").join("sub")).unwrap();
    std::fs::write(
        root.path().join("tools").join("sub").join("mod.lua"),
        "local kept = paneflow.fs.script_dir() \
         return { kept = kept, ask = function() return paneflow.fs.script_dir() end }",
    )
    .unwrap();
    std::env::set_current_dir(root.path()).unwrap();
    let here = std::env::current_dir().unwrap();
    for (folder, name) in [("tools", "@tools/m.lua"), (".", "@m.lua")] {
        if folder == "." {
            std::env::set_current_dir(here.join("tools")).unwrap();
        }
        let harness = harness_with(FakeBackend::new(), |options| {
            options.script_dir = Some(folder.into());
        });
        let chunk = harness
            .runtime
            .compile(
                b"local mod = require('sub.mod') local own = paneflow.fs.script_dir() \
                  return { own = own, kept = mod.kept, asked = mod.ask() }",
                name,
            )
            .unwrap();
        harness.runtime.attach().unwrap();
        let value = returned(harness.runtime.run(chunk));
        let path = |value: &Value| Path::new(value.as_str().unwrap()).to_path_buf();
        assert_eq!(path(&value["own"]), here.join("tools"), "{name}");
        assert_eq!(
            path(&value["kept"]),
            here.join("tools").join("sub"),
            "{name}"
        );
        assert_eq!(value["asked"], value["kept"], "{name}");
    }
    std::env::set_current_dir(std::env::temp_dir()).unwrap();
}

#[cfg(windows)]
#[test]
fn a_write_waits_for_a_program_that_holds_the_file_for_a_moment() {
    use std::os::windows::fs::OpenOptionsExt as _;

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("held.txt");
    std::fs::write(&path, "old").unwrap();
    let harness = real_time();
    harness
        .runtime
        .lua()
        .globals()
        .set("path", path.to_string_lossy().into_owned())
        .unwrap();
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&path)
        .unwrap();
    let holder = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(60));
        drop(held);
    });
    let value = returned(harness.run("return { paneflow.fs.write(path, 'new') }"));
    holder.join().unwrap();
    assert_eq!(value, json!([true]));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
}
