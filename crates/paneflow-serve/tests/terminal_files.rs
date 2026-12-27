use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use paneflow_files::{Entry, Kind, Used, Working, Writer};
use paneflow_host::transfers::TransferLimits;
use paneflow_serve::Launching;
use paneflow_wire::bytes::{ByteStream, EndCode};
use serde_json::{Value, json};

use crate::support::{self, Client};
use crate::surface_streams::{WAIT, ok, open, ticket};

const ODD: &str = if cfg!(windows) {
    "it's an été & 100% (1) $x.txt"
} else {
    "it's an \"été\" & 100% (1) $x.txt"
};

struct Shell {
    program: PathBuf,
    ready: &'static str,
    says_ready: &'static str,
    reads: &'static str,
}

fn cmd() -> Shell {
    Shell {
        program: "cmd.exe".into(),
        ready: "",
        says_ready: "echo re^ady",
        reads: "type ",
    }
}

fn bash() -> Option<Shell> {
    let program = if cfg!(windows) {
        PathBuf::from(std::env::var_os("ProgramFiles")?).join(r"Git\usr\bin\bash.exe")
    } else {
        "/bin/bash".into()
    };
    program.exists().then_some(Shell {
        program,
        ready: "PROMPT_COMMAND=; PS1='> '; give() { for f; do echo \"$(<\"$f\")\"; done; }",
        says_ready: "echo re''ady",
        reads: "give ",
    })
}

fn usual() -> Shell {
    if cfg!(windows) {
        cmd()
    } else {
        Shell {
            program: "/bin/sh".into(),
            ready: "",
            says_ready: "echo re''ady",
            reads: "cat ",
        }
    }
}

struct Terminal {
    home: tempfile::TempDir,
    folder: tempfile::TempDir,
    server: support::Server,
    client: Client,
    session: Value,
    surface: u64,
    reads: &'static str,
}

impl Terminal {
    fn new() -> Self {
        Self::running(&usual())
    }

    fn running(shell: &Shell) -> Self {
        let home = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        fs::write(
            home.path().join("paneflow.json"),
            json!({"default_shell": shell.program, "shell_integration": false}).to_string(),
        )
        .unwrap();
        let server = support::open_with(home.path(), Launching::default()).unwrap();
        server.host().limit_transfers(TransferLimits {
            left_free: 0,
            ..TransferLimits::default()
        });
        let endpoint = paneflow_home::host_endpoint_path(home.path());
        let mut client = Client::connect(&endpoint, "terminal-files").unwrap();
        ok(
            &mut client,
            "workspace.create",
            json!({"name": "w", "cwd": folder.path()}),
        );
        let made = ok(
            &mut client,
            "surface.create",
            json!({"variant": "terminal.shell", "detached": true, "options": {"cwd": folder.path()}}),
        );
        let mut terminal = Self {
            session: made["session"].clone(),
            surface: made["surface_id"].as_u64().unwrap(),
            home,
            folder,
            server,
            client,
            reads: shell.reads,
        };
        terminal.enter(shell.ready);
        terminal.enter(shell.says_ready);
        terminal.shows("ready");
        terminal
    }

    fn call(&mut self, method: &str, mut args: Value) -> Value {
        args["session"] = self.session.clone();
        ok(&mut self.client, method, args)
    }

    fn refused(&mut self, method: &str, mut args: Value) -> (String, String) {
        args["session"] = self.session.clone();
        let error = self
            .client
            .call(method, args, WAIT)
            .expect_err("the call is refused");
        let text = |name: &str| error[name].as_str().unwrap_or_default().to_owned();
        (text("code"), text("message"))
    }

    fn write(&mut self, text: &str) {
        self.call("terminal.input", json!({"parts": [{"text": text}]}));
    }

    fn enter(&mut self, line: &str) {
        self.call(
            "terminal.input",
            json!({"parts": [{"text": line}, {"key": "enter"}]}),
        );
    }

    fn screen(&mut self) -> String {
        self.call("terminal.format", json!({"unwrap": true}))["content"]
            .as_str()
            .unwrap()
            .split_whitespace()
            .collect()
    }

    fn shows(&mut self, wanted: &str) -> String {
        let wanted: String = wanted.split_whitespace().collect();
        let deadline = Instant::now() + WAIT;
        loop {
            let screen = self.screen();
            if screen.contains(&wanted) {
                return screen;
            }
            assert!(
                Instant::now() < deadline,
                "{wanted:?} never shows: {screen}"
            );
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    fn typed_so_far(&mut self) -> String {
        let mark = format!("typed{}", uuid::Uuid::new_v4().simple());
        self.write(&mark);
        self.shows(&mark)
    }

    fn shows_nothing_new_since(&mut self, before: &str) {
        let mark = format!("mark{}", uuid::Uuid::new_v4().simple());
        self.write(&mark);
        let after = self.shows(&mark);
        assert_eq!(after, format!("{before}{mark}"));
    }

    fn stream(&mut self, reference: &str) -> ByteStream {
        let ticket = ticket(&mut self.client, self.surface, reference);
        open(
            &*paneflow_home::host_endpoint_path(self.home.path()),
            ticket,
        )
        .unwrap()
    }

    fn sends(&mut self, reference: &str, content: &[u8]) -> (EndCode, String) {
        let stream = self.stream(reference);
        let _ = stream.write_all(content);
        stream.finish_writing();
        ended(&stream)
    }

    fn drop_on(&mut self, items: &Value) -> Vec<String> {
        let answer = self.call("terminal.drop", json!({"items": items}));
        let sent = answer["send"].as_array().cloned().unwrap_or_default();
        for (at, wanted) in sent.iter().enumerate() {
            assert_eq!(wanted["item"], at as u64, "{answer}");
        }
        sent.iter()
            .map(|wanted| wanted["ref"].as_str().unwrap().to_owned())
            .collect()
    }

    fn kept(&self) -> Vec<PathBuf> {
        files_under(&self.home.path().join("terminal-files"))
    }

    fn holds_no_part_of_a_copy(&self) {
        let deadline = Instant::now() + WAIT;
        let journal = self.home.path().join("terminal-copies");
        loop {
            let left = [
                names(self.folder.path()),
                self.kept()
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect(),
                names(&journal),
            ];
            if left.iter().all(Vec::is_empty) {
                return;
            }
            assert!(Instant::now() < deadline, "something stays: {left:?}");
            std::thread::sleep(Duration::from_millis(10));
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

fn files_under(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for name in names(folder) {
        let path = folder.join(name);
        if path.is_dir() {
            found.extend(files_under(&path));
        } else {
            found.push(path);
        }
    }
    found
}

fn ended(stream: &ByteStream) -> (EndCode, String) {
    let mut told = Vec::new();
    let _ = { stream }.read_to_end(&mut told);
    (stream.wait_for_the_end(), String::from_utf8(told).unwrap())
}

fn tar(entries: &[(&str, Option<&str>)]) -> Vec<u8> {
    let mut writer = Writer::new(Vec::new());
    for (path, content) in entries {
        let size = content.unwrap_or_default().len() as u64;
        writer
            .entry(&Entry {
                path: (*path).into(),
                kind: content.map_or(Kind::Folder, |_| Kind::File { size }),
                mode: if content.is_some() { 0o644 } else { 0o755 },
                modified: None,
            })
            .unwrap();
        if let Some(content) = content {
            writer.data(content.as_bytes()).unwrap();
            writer.end_of_data(size).unwrap();
        }
    }
    writer.finish().unwrap()
}

fn new_ref(kind: &str) -> String {
    format!("{kind}:{}", uuid::Uuid::new_v4())
}

fn file(name: &str, content: &str) -> Value {
    json!({"kind": "file", "name": name, "size": content.len()})
}

fn an_odd_name_is_pasted_whole_and_never_run(shell: &Shell) {
    let mut terminal = Terminal::running(shell);
    let reads = terminal.reads;
    terminal.write(reads);
    let refs = terminal.drop_on(&json!([
        {"kind": "directory", "name": "dossier à moi", "size": 4},
        file(ODD, "file-says-it"),
    ]));
    let folder = tar(&[("x", None), ("x/deep", Some("deep"))]);
    assert_eq!(
        terminal.sends(&refs[0], &folder),
        (EndCode::Ok, String::new())
    );
    let waiting = terminal.screen();
    assert!(!waiting.contains("dossier"), "pasted too early: {waiting}");
    let content = tar(&[("whatever", Some("file-says-it"))]);
    assert_eq!(
        terminal.sends(&refs[1], &content),
        (EndCode::Ok, String::new())
    );
    let pasted = terminal.shows(".txt");
    assert!(pasted.contains("dossier"), "{pasted}");
    assert!(!pasted.contains("file-says-it"), "a path was run: {pasted}");
    terminal.call("terminal.input", json!({"parts": [{"key": "enter"}]}));
    terminal.shows("file-says-it");
}

#[test]
fn a_dropped_name_with_spaces_quotes_and_accents_is_one_word_in_bash() {
    if let Some(shell) = bash() {
        an_odd_name_is_pasted_whole_and_never_run(&shell);
    }
}

#[cfg(windows)]
#[test]
fn a_dropped_name_with_spaces_quotes_and_accents_is_one_word_in_cmd() {
    an_odd_name_is_pasted_whole_and_never_run(&cmd());
}

#[cfg(windows)]
#[test]
fn a_dropped_name_with_spaces_quotes_and_accents_is_one_word_in_powershell() {
    let root = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    an_odd_name_is_pasted_whole_and_never_run(&Shell {
        program: root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
        ready: "function give { $args | % { gc -LiteralPath $_ -ErrorAction Ignore } }",
        says_ready: "echo ('re' + 'ady')",
        reads: "give ",
    });
}

#[test]
fn a_drop_at_a_prompt_lands_in_the_folder_of_the_shell_and_replaces_nothing() {
    let mut terminal = Terminal::new();
    fs::write(terminal.folder.path().join("report.txt"), "mine").unwrap();
    let there = terminal.folder.path().join("report.txt");
    let refs = terminal.drop_on(&json!([file("report.txt", "theirs")]));
    let sent = terminal.sends(&refs[0], &tar(&[("report.txt", Some("theirs"))]));
    assert_eq!(sent, (EndCode::Ok, String::new()));
    let word = if cfg!(windows) {
        "\".\\report 2.txt\""
    } else {
        "./report\\ 2.txt"
    };
    terminal.shows(word);
    assert_eq!(
        names(terminal.folder.path()),
        ["report 2.txt", "report.txt"]
    );
    assert_eq!(fs::read_to_string(&there).unwrap(), "mine");
    let copy = terminal.folder.path().join("report 2.txt");
    assert_eq!(fs::read_to_string(copy).unwrap(), "theirs");
    assert!(names(&terminal.home.path().join("terminal-copies")).is_empty());

    let here = json!([{"kind": "file", "path": there}]);
    assert!(terminal.drop_on(&here).is_empty(), "nothing was copied");
    let name = there.file_name().unwrap().to_str().unwrap();
    terminal.shows(&format!("{word}{}", there.parent().unwrap().display()));
    terminal.shows(name);
}

#[test]
fn files_sent_together_are_pasted_in_order_once_the_last_one_came() {
    let mut terminal = Terminal::new();
    let batch = uuid::Uuid::new_v4().to_string();
    let refs = [new_ref("upload"), new_ref("upload")];
    for (index, reference) in refs.iter().enumerate() {
        terminal.call(
            "terminal.upload_begin",
            json!({"ref": reference, "name": format!("../n{index}.txt"), "size": 3,
                "batch": batch, "index": index, "count": 2}),
        );
    }
    let before = terminal.typed_so_far();
    assert_eq!(terminal.sends(&refs[1], b"two").0, EndCode::Ok);
    assert_eq!(terminal.screen(), before);
    assert_eq!(terminal.sends(&refs[0], b"one").0, EndCode::Ok);
    let screen = terminal.shows("n1.txt");
    assert!(screen.find("n0.txt") < screen.find("n1.txt"), "{screen}");
    let kept = terminal.kept();
    let contents: Vec<_> = kept
        .iter()
        .map(|path| fs::read_to_string(path).unwrap())
        .collect();
    assert_eq!(contents, ["one", "two"], "{kept:?}");
    let again = json!({"ref": new_ref("upload"), "name": "x", "size": 1,
        "batch": batch, "index": 0, "count": 2});
    assert_eq!(
        terminal.refused("terminal.upload_begin", again).0,
        "conflict"
    );
}

#[test]
fn a_cut_batch_pastes_nothing_and_leaves_nothing() {
    let mut terminal = Terminal::new();
    let before = terminal.typed_so_far();
    let batch = uuid::Uuid::new_v4().to_string();
    let part = |index: u32, size: u32| {
        json!({"ref": new_ref("upload"), "name": format!("n{index}"), "size": size,
            "batch": batch, "index": index, "count": 3})
    };
    let parts = [part(0, 3), part(1, 3), part(2, 500_000)];
    for part in &parts {
        terminal.call("terminal.upload_begin", part.clone());
    }
    let named = |part: &Value| part["ref"].as_str().unwrap().to_owned();
    assert_eq!(terminal.sends(&named(&parts[0]), b"one").0, EndCode::Ok);
    let waits = terminal.stream(&named(&parts[1]));
    let cut = terminal.stream(&named(&parts[2]));
    cut.write_all(&vec![7; 300_000]).unwrap();
    drop(cut);
    assert_eq!(waits.wait_for_the_end(), EndCode::Aborted);
    terminal.holds_no_part_of_a_copy();
    let (code, _) = terminal.refused("terminal.upload_begin", part(0, 3));
    assert_eq!(code, "conflict", "a batch that failed is not used again");

    let refs =
        terminal.drop_on(&json!([file("a", "aa"), {"kind": "directory", "name": "b", "size": 9}]));
    let first = terminal.sends(&refs[0], &tar(&[("a", Some("aa"))]));
    assert_eq!(first.0, EndCode::Ok);
    let whole = tar(&[("b", None), ("b/c", Some("123456789"))]);
    let cut = terminal.stream(&refs[1]);
    cut.write_all(&whole[..whole.len() / 2]).unwrap();
    drop(cut);
    terminal.holds_no_part_of_a_copy();

    let refs = terminal.drop_on(&json!([file("a", "aa"), file("b", "bb")]));
    let (code, why) = terminal.sends(&refs[1], &tar(&[("b", None)]));
    assert_eq!(code, EndCode::Policy, "a folder is not the file announced");
    assert!(why.contains("\"b\""), "{why}");
    terminal.holds_no_part_of_a_copy();
    terminal.shows_nothing_new_since(&before);
}

#[test]
fn a_batch_whose_client_leaves_or_waits_too_long_is_given_up() {
    let mut terminal = Terminal::new();
    let endpoint = paneflow_home::host_endpoint_path(terminal.home.path());
    let before = terminal.typed_so_far();
    let part = |index: u32| {
        json!({"session": terminal.session, "ref": new_ref("upload"), "name": "n", "size": 1,
            "batch": "123e4567-e89b-42d3-a456-426614174001", "index": index, "count": 2})
    };
    let (mine, theirs) = (part(0), part(0));
    let mut other = Client::connect(&endpoint, "leaves").unwrap();
    ok(&mut other, "terminal.upload_begin", theirs.clone());
    let foreign = theirs["ref"].as_str().unwrap();
    let refused = terminal
        .client
        .call(
            "data.connect",
            json!({"surface_id": terminal.surface, "ref": foreign}),
            WAIT,
        )
        .expect_err("the ref of another client opens nothing");
    assert_eq!(refused["code"], "not_found");
    drop(other);
    terminal.holds_no_part_of_a_copy();

    terminal.server.host().limit_transfers(TransferLimits {
        left_free: 0,
        waits: Duration::from_millis(200),
        ..TransferLimits::default()
    });
    terminal.call("terminal.upload_begin", mine.clone());
    terminal.sends(mine["ref"].as_str().unwrap(), b"1");
    terminal.holds_no_part_of_a_copy();
    terminal.shows_nothing_new_since(&before);
}

#[test]
fn what_cannot_be_taken_is_refused_with_its_reason_before_any_content() {
    let mut terminal = Terminal::new();
    let before = terminal.typed_so_far();
    let send =
        |name: &str, size: u64| json!({"ref": new_ref("upload"), "name": name, "size": size});
    let drops =
        |name: &str, size: u64| json!({"items": [{"kind": "file", "name": name, "size": size}]});
    for name in ["a\nrm -rf b", "a\u{1b}]0;x", "a\u{202e}txt"] {
        for (method, args) in [
            ("terminal.upload_begin", send(name, 1)),
            ("terminal.drop", drops(name, 1)),
        ] {
            let (code, why) = terminal.refused(method, args);
            assert_eq!(code, "bad_request");
            assert!(why.contains("control or invisible character"), "{why}");
        }
    }
    let limits = TransferLimits {
        file: 100,
        batch: 150,
        left_free: 0,
        ..TransferLimits::default()
    };
    terminal.server.host().limit_transfers(limits);
    let (code, why) = terminal.refused("terminal.upload_begin", send("big", 101));
    assert_eq!(code, "too_large");
    assert!(why.contains("101 bytes") && why.contains("100"), "{why}");
    let batch = uuid::Uuid::new_v4().to_string();
    let part = |index: u32| {
        json!({"ref": new_ref("upload"), "name": "n", "size": 90, "batch": batch,
            "index": index, "count": 2})
    };
    terminal.call("terminal.upload_begin", part(0));
    let (code, why) = terminal.refused("terminal.upload_begin", part(1));
    assert_eq!(code, "too_large");
    assert!(why.contains("180 bytes together"), "{why}");
    terminal.holds_no_part_of_a_copy();

    let short = send("short", 5);
    terminal.call("terminal.upload_begin", short.clone());
    let (code, why) = terminal.sends(short["ref"].as_str().unwrap(), b"123456");
    assert_eq!(code, EndCode::Policy);
    assert!(why.contains("more than the 5 bytes"), "{why}");

    terminal.server.host().limit_transfers(TransferLimits {
        left_free: u64::MAX / 2,
        ..limits
    });
    for (method, args) in [
        ("terminal.upload_begin", send("n", 1)),
        ("terminal.drop", drops("n", 1)),
    ] {
        let (code, why) = terminal.refused(method, args);
        assert_eq!(code, "too_large");
        assert!(why.contains("free"), "{why}");
    }
    terminal.holds_no_part_of_a_copy();
    terminal.shows_nothing_new_since(&before);
}

#[test]
fn a_disk_that_fills_while_a_file_comes_stops_it() {
    let mut terminal = Terminal::new();
    let before = terminal.typed_so_far();
    let size = 20 * 1024 * 1024;
    let begun = json!({"ref": new_ref("upload"), "name": "n", "size": size});
    terminal.call("terminal.upload_begin", begun.clone());
    let refs = terminal.drop_on(&json!([{"kind": "file", "name": "n", "size": size}]));
    terminal.server.host().limit_transfers(TransferLimits {
        left_free: u64::MAX / 2,
        ..TransferLimits::default()
    });
    let content = "x".repeat(size);
    for (reference, content) in [
        (begun["ref"].as_str().unwrap(), content.clone().into_bytes()),
        (refs[0].as_str(), tar(&[("n", Some(&content))])),
    ] {
        let (code, why) = terminal.sends(reference, &content);
        assert_eq!(code, EndCode::ResourceExhausted, "{why}");
        assert!(why.contains("free"), "{why}");
    }
    terminal.holds_no_part_of_a_copy();
    terminal.shows_nothing_new_since(&before);
}

fn open_files() -> usize {
    fs::read_dir("/dev/fd").map_or(0, Iterator::count)
}

#[test]
fn hundreds_of_dropped_files_wait_for_the_last_one_without_staying_open() {
    let mut terminal = Terminal::new();
    let items: Vec<Value> = (0..300)
        .map(|index| file(&format!("n{index}"), "x"))
        .collect();
    let refs = terminal.drop_on(&json!(items));
    let before = open_files();
    let content = tar(&[("x", Some("x"))]);
    let (last, others) = refs.split_last().unwrap();
    for reference in others {
        assert_eq!(
            terminal.sends(reference, &content),
            (EndCode::Ok, String::new())
        );
    }
    let deadline = Instant::now() + WAIT;
    while open_files() > before + 50 {
        assert!(Instant::now() < deadline, "{before} then {}", open_files());
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(terminal.sends(last, &content), (EndCode::Ok, String::new()));
    assert_eq!(names(terminal.folder.path()).len(), 300);
}

#[test]
fn what_a_terminal_takes_shares_the_memory_of_every_other_copy() {
    let mut terminal = Terminal::new();
    let budget = terminal.server.host().copies_budget();
    let upload = || json!({"ref": new_ref("upload"), "name": "n", "size": 1});
    terminal.call("terminal.upload_begin", upload());
    assert_eq!(budget.used().copies, 1);
    terminal.drop_on(&json!([file("a", "a"), file("b", "b")]));
    assert_eq!(budget.used().copies, 2);
    let mut others = Vec::new();
    while let Ok(share) = budget.share() {
        others.push(share);
    }
    let one = json!({"items": [file("a", "a")]});
    for (method, args) in [
        ("terminal.upload_begin", upload()),
        ("terminal.drop", one.clone()),
    ] {
        let (code, why) = terminal.refused(method, args);
        assert_eq!(code, "conflict");
        assert!(why.contains("copies already run"), "{why}");
    }
    others.clear();
    terminal.call("terminal.drop", one);
    ok(
        &mut terminal.client,
        "layout.apply",
        json!({"ops": [{"op": "close_surface", "surface": terminal.surface}]}),
    );
    let deadline = Instant::now() + WAIT;
    while budget.used() != Used::default() {
        assert!(Instant::now() < deadline, "{:?}", budget.used());
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn files_that_come_together_each_count_the_memory_they_work_in() {
    let mut terminal = Terminal::new();
    let budget = terminal.server.host().copies_budget();
    let refs = terminal.drop_on(&json!([file("a", "x"), file("b", "x"), file("c", "x")]));
    let before = budget.used().bytes;
    let streams: Vec<ByteStream> = refs
        .iter()
        .map(|reference| terminal.stream(reference))
        .collect();
    let deadline = Instant::now() + WAIT;
    while budget.used().bytes < before + refs.len() * Working::TO_RECEIVE {
        assert!(Instant::now() < deadline, "{:?}", budget.used());
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(budget.used().copies, 1);
    for stream in streams {
        stream.end(EndCode::Aborted);
    }
    while budget.used() != Used::default() {
        assert!(Instant::now() < deadline, "{:?}", budget.used());
        std::thread::sleep(Duration::from_millis(20));
    }
    terminal.holds_no_part_of_a_copy();
}

#[test]
fn kept_files_stay_under_their_limit_and_leave_with_their_terminal() {
    let mut terminal = Terminal::new();
    terminal.server.host().limit_transfers(TransferLimits {
        kept: 5,
        left_free: 0,
        ..TransferLimits::default()
    });
    for name in ["first", "second", "third"] {
        let begun = json!({"ref": new_ref("upload"), "name": name, "size": 2});
        terminal.call("terminal.upload_begin", begun.clone());
        let sent = terminal.sends(begun["ref"].as_str().unwrap(), b"ok");
        assert_eq!(sent.0, EndCode::Ok);
    }
    let kept = |terminal: &Terminal| -> Vec<String> {
        let mut names: Vec<_> = terminal
            .kept()
            .iter()
            .map(|path| path.file_name().unwrap().to_str().unwrap().to_owned())
            .collect();
        names.sort();
        names
    };
    assert_eq!(kept(&terminal), ["second", "third"]);
    let session = terminal.session.clone();
    ok(
        &mut terminal.client,
        "layout.apply",
        json!({"ops": [{"op": "close_surface", "surface": terminal.surface}]}),
    );
    let _ = terminal
        .client
        .call("session.remove", json!({"session": session}), WAIT);
    let deadline = Instant::now() + WAIT;
    while !kept(&terminal).is_empty() {
        assert!(Instant::now() < deadline, "{:?}", kept(&terminal));
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_terminal_reads_files_and_folders_from_where_its_shell_is() {
    let mut terminal = Terminal::new();
    let sub = terminal.folder.path().join("sub");
    fs::create_dir_all(sub.join("Panes")).unwrap();
    fs::write(sub.join("pan.txt"), "seen from here").unwrap();
    fs::write(sub.join("other"), "").unwrap();
    terminal.enter("cd sub");
    let deadline = Instant::now() + WAIT;
    let listed = loop {
        let listed = terminal.call("terminal.list_dir", json!({"prefix": "PAN", "files": true}));
        if !listed["entries"].as_array().unwrap().is_empty() {
            break listed;
        }
        assert!(Instant::now() < deadline, "{listed}");
    };
    let mut entries = listed["entries"].as_array().unwrap().clone();
    entries.sort_by_key(ToString::to_string);
    assert_eq!(
        entries,
        [
            json!({"name": "Panes"}),
            json!({"file": true, "name": "pan.txt"})
        ]
    );
    let cut = terminal.call("terminal.list_dir", json!({"files": true, "limit": 1}));
    assert_eq!(cut["truncated"], true);
    for (path, status) in [("nowhere", "missing"), ("other", "not_dir"), ("~", "ok")] {
        let listed = terminal.call("terminal.list_dir", json!({"path": path}));
        assert_eq!(listed["status"], status, "{path}: {listed}");
    }

    let path = sub.join("pan.txt");
    let earlier = std::time::SystemTime::now() - Duration::from_secs(90);
    let opened = fs::File::options().write(true).open(&path).unwrap();
    opened.set_modified(earlier).unwrap();
    drop(opened);
    let asked = |version: &Value| json!({"ref": new_ref("download"), "path": "pan.txt", "if_none_match": version});
    let first = asked(&Value::Null);
    let ready = terminal.call("terminal.download_begin", first.clone());
    assert_eq!(
        (&ready["name"], &ready["size"]),
        (&json!("pan.txt"), &json!(14))
    );
    let known = terminal.call("terminal.download_begin", asked(&ready["version"]));
    assert_eq!(known["not_modified"], true, "{known}");
    fs::remove_file(&path).unwrap();
    let stream = terminal.stream(first["ref"].as_str().unwrap());
    stream.finish_writing();
    assert_eq!(ended(&stream), (EndCode::Ok, "seen from here".into()));
    assert_eq!(
        terminal
            .refused("terminal.download_begin", asked(&Value::Null))
            .0,
        "not_found"
    );
    let folder = json!({"ref": new_ref("download"), "path": "Panes"});
    assert_eq!(
        terminal.refused("terminal.download_begin", folder).0,
        "bad_request"
    );
}

#[test]
fn a_program_reads_back_only_what_a_program_of_the_same_terminal_copied() {
    let mut terminal = Terminal::new();
    let read = |args: Value| ("terminal.clipboard_read", args);
    let (method, args) = read(json!({}));
    assert_eq!(terminal.refused(method, args).0, "not_found");
    let copies = "\u{1b}]52;c;Y29waWVkIMOpdMOp\u{7}";
    let file = terminal.folder.path().join("copies");
    fs::write(&file, copies).unwrap();
    terminal.enter(if cfg!(windows) {
        "type copies"
    } else {
        "cat copies"
    });
    let deadline = Instant::now() + WAIT;
    let whole = loop {
        let args = json!({"session": terminal.session});
        match terminal.client.call("terminal.clipboard_read", args, WAIT) {
            Ok(whole) => break whole,
            Err(error) => assert!(Instant::now() < deadline, "{error}"),
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    assert_eq!(whole["data"], "copied été");
    assert_eq!((&whole["total"], &whole["eof"]), (&json!(12), &json!(true)));
    let id = whole["id"].clone();
    let part = terminal.call(
        "terminal.clipboard_read",
        json!({"id": id, "offset": 7, "max_bytes": 6}),
    );
    assert_eq!(part["data"], "été");
    let (method, args) = read(json!({"id": id.as_u64().unwrap() + 1}));
    assert_eq!(terminal.refused(method, args).0, "not_found");

    let other = ok(
        &mut terminal.client,
        "surface.create",
        json!({"variant": "terminal.shell", "detached": true}),
    );
    let refused = terminal
        .client
        .call(
            "terminal.clipboard_read",
            json!({"session": other["session"]}),
            WAIT,
        )
        .expect_err("another terminal has no copy");
    assert_eq!(refused["code"], "not_found");
}

#[test]
fn a_program_that_is_no_shell_gets_the_full_path_of_a_kept_copy() {
    let mut terminal = Terminal::new();
    terminal.enter(if cfg!(windows) { "more" } else { "cat" });
    let program = if cfg!(windows) { "more" } else { "cat" };
    let deadline = Instant::now() + WAIT;
    while !terminal.call("terminal.process", json!({}))["foreground"]["name"]
        .as_str()
        .unwrap_or_default()
        .starts_with(program)
    {
        assert!(Instant::now() < deadline, "{program} never starts");
        std::thread::sleep(Duration::from_millis(30));
    }
    let refs = terminal.drop_on(&json!([file("my notes", "notes")]));
    let sent = terminal.sends(&refs[0], &tar(&[("x", Some("notes"))]));
    assert_eq!(sent, (EndCode::Ok, String::new()));
    assert!(names(terminal.folder.path()).is_empty());
    let kept = terminal.kept();
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(fs::read_to_string(&kept[0]).unwrap(), "notes");
    let path = if cfg!(unix) {
        kept[0].canonicalize().unwrap()
    } else {
        kept[0].clone()
    };
    terminal.shows(&format!("\"{}\"", path.display()));
}

const RELAYED_TO: &str = "PF_TEST_RELAYED_TO";

#[test]
#[ignore = "helper subprocess that hands the lines it reads to a shell, as ssh does"]
fn relay_to_a_shell() {
    let Some(shell) = std::env::var_os(RELAYED_TO) else {
        return;
    };
    let name = Path::new(&shell).file_stem().unwrap().to_str().unwrap();
    println!("relay-ready");
    for line in std::io::stdin().lines() {
        let line = line.unwrap();
        let mut command = std::process::Command::new(&shell);
        match name {
            #[cfg(windows)]
            "cmd" => std::os::windows::process::CommandExt::raw_arg(
                &mut command,
                format!("/d /s /c \"echo [{line}]\""),
            ),
            "powershell" | "pwsh" => command.args([
                "-NoProfile",
                "-Command",
                &format!("function show {{ '[' + ($args -join '|') + ']' }}; show {line}"),
            ]),
            _ => command.args(["-c", &format!("printf '[%s]\\n' {line}")]),
        };
        command.status().unwrap();
    }
}

fn a_name_reaches_a_shell_behind_a_program_whole(shell: &Path, taken: &[&str], refused: &[&str]) {
    if fs::symlink_metadata(shell).is_err() {
        return;
    }
    let mut terminal = Terminal::new();
    let test = std::env::current_exe().unwrap();
    let (test, shell_path) = (test.display(), shell.display());
    let runs = "--exact terminal_files::relay_to_a_shell --ignored --nocapture";
    terminal.enter(&if cfg!(windows) {
        format!("set \"{RELAYED_TO}={shell_path}\"&& \"{test}\" {runs}")
    } else {
        format!("{RELAYED_TO}='{shell_path}' '{test}' {runs}")
    });
    terminal.shows("relay-ready");
    let desktop = tempfile::tempdir().unwrap();
    for name in taken {
        let path = desktop.path().join(name);
        fs::write(&path, "").unwrap();
        terminal.drop_on(&json!([{"kind": "file", "path": path}]));
        terminal.call("terminal.input", json!({"parts": [{"key": "enter"}]}));
        let path = path.display();
        if shell.file_stem().is_some_and(|name| name == "cmd") {
            terminal.shows(&format!("[\"{path}\"]"));
        } else {
            terminal.shows(&format!("[{path}]"));
        }
    }
    for name in refused {
        let path = desktop.path().join(name);
        fs::write(&path, "").unwrap();
        let before = terminal.screen();
        let items = json!({"items": [{"kind": "file", "path": path}]});
        let (code, why) = terminal.refused("terminal.drop", items);
        assert_eq!(code, "bad_request");
        assert!(why.contains("rename"), "{why}");
        assert_eq!(terminal.screen(), before);
    }
}

const NO_SAFE_FORM: [&str; 5] = [
    "complete at 100%.txt",
    "budget%year%.txt",
    "bang!!.txt",
    "\u{201c}quoted\u{201d}.txt",
    if cfg!(windows) { "$price.txt" } else { "a b\\" },
];

#[test]
fn a_name_reaches_a_posix_shell_behind_a_program_whole_and_runs_nothing() {
    let taken = [
        "it's an été & (1).txt",
        "semi;colon {x} @y #z.txt",
        "Arts & Culture.txt",
    ];
    let shells: Vec<PathBuf> = if cfg!(windows) {
        let git = PathBuf::from(std::env::var_os("ProgramFiles").unwrap()).join(r"Git\usr\bin");
        vec![git.join("bash.exe"), git.join("dash.exe")]
    } else {
        ["/bin/bash", "/bin/dash", "/bin/sh"]
            .map(PathBuf::from)
            .into()
    };
    for shell in shells {
        a_name_reaches_a_shell_behind_a_program_whole(&shell, &taken, &NO_SAFE_FORM);
    }
}

#[cfg(windows)]
#[test]
fn a_name_reaches_a_windows_shell_behind_a_program_whole_and_runs_nothing() {
    let root = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
    let newer = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|folder| folder.join("pwsh.exe"))
        .find(|pwsh| fs::symlink_metadata(pwsh).is_ok());
    let shells = [
        root.join("cmd.exe"),
        root.join(r"WindowsPowerShell\v1.0\powershell.exe"),
    ];
    let taken = [
        "it's an été & (1).txt",
        "semi;colon {x} @y #z.txt",
        "Arts & Culture.txt",
    ];
    for shell in shells.into_iter().chain(newer) {
        a_name_reaches_a_shell_behind_a_program_whole(&shell, &taken, &NO_SAFE_FORM);
    }
}

#[cfg(windows)]
#[test]
fn a_cmd_that_expands_exclamation_marks_reads_a_name_whole() {
    let mut terminal = Terminal::new();
    terminal.enter("cmd /v:on");
    terminal.enter("set X=RAN& echo nes^ted");
    terminal.shows("nested");
    let path = terminal.folder.path().join("a !X! ^b.txt");
    fs::write(&path, "file-says-it").unwrap();
    terminal.write("type ");
    terminal.drop_on(&json!([{"kind": "file", "path": path}]));
    terminal.call("terminal.input", json!({"parts": [{"key": "enter"}]}));
    terminal.shows("file-says-it");
}

#[cfg(windows)]
#[test]
fn a_dropped_folder_with_a_final_separator_pastes_before_the_next_file() {
    let mut terminal = Terminal::new();
    let desktop = tempfile::tempdir().unwrap();
    let folder = desktop.path().join("july reports");
    let file = desktop.path().join("meeting notes.txt");
    fs::create_dir(&folder).unwrap();
    fs::write(&file, "notes").unwrap();
    let spelling = format!("{}{sep}", folder.display(), sep = std::path::MAIN_SEPARATOR);
    let items = json!([
        {"kind": "directory", "path": spelling},
        {"kind": "file", "path": &file},
    ]);
    assert!(terminal.drop_on(&items).is_empty());
    terminal.shows(&format!("\"{}\" \"{}\"", folder.display(), file.display()));
}

#[test]
fn a_drop_of_what_is_on_this_machine_has_no_limit_and_takes_every_visible_path() {
    let mut terminal = Terminal::new();
    let here = terminal.folder.path().join("a\u{202e}b");
    fs::write(&here, "").unwrap();
    let items = vec![json!({"kind": "file", "path": here}); 1001];
    assert!(terminal.drop_on(&json!(items)).is_empty());
}
