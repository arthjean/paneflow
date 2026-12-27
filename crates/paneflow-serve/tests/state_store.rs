use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use paneflow_config::schema::SessionId;
use paneflow_layout::{Model, State};
use paneflow_serve::state_store::{self, Notice, NoticeReason, OpenedState, Origin, StoreError};
use rusqlite::Connection;
use rusqlite::config::DbConfig;
use serde_json::{Value, json};

use crate::support;

const SAVED_BY_0_20: &str = include_str!("fixtures/session_0_20.json");
const FIRST_FORMAT: &str = include_str!("fixtures/state_1.sql");

fn open(home: &Path) -> OpenedState {
    state_store::open(home).expect("the saved layout opens")
}

fn database(home: &Path) -> PathBuf {
    paneflow_home::state_database_path_in(home)
}

fn session_file(home: &Path) -> PathBuf {
    paneflow_home::session_path_in(home)
}

fn terminal(name: &str) -> Value {
    json!({"surface_type": "terminal", "custom_name": name, "cwd": "/work"})
}

fn session(version: u32) -> Value {
    let pane = |name: &str| json!({"type": "pane", "surfaces": [terminal(name)]});
    let split = json!({
        "type": "split",
        "direction": "vertical",
        "ratios": [0.25, 0.75],
        "children": [pane("left"), pane("right")],
    });
    let mut first = json!({"title": "first", "cwd": "/work/first"});
    if version == 1 {
        first["layout"] = split;
    } else {
        first["tabs"] = json!([
            {"title": "build", "title_source": "user", "layout": split},
            {"title": "notes", "title_source": "user", "layout": pane("notes")},
        ]);
        first["active_tab"] = json!(1);
        first["sidebar_collapsed"] = json!(true);
        first["muted"] = json!(true);
    }
    let second = match version {
        1 => json!({"title": "second", "cwd": "/work/second", "layout": pane("only")}),
        _ => json!({"title": "second", "cwd": "/work/second", "tabs": [
            {"title": "only", "title_source": "user", "layout": pane("only")},
        ]}),
    };
    json!({"version": version, "active_workspace": 1, "workspaces": [first, second]})
}

fn names(state: &State) -> BTreeMap<String, Vec<Vec<String>>> {
    state
        .workspaces
        .iter()
        .map(|workspace| {
            let tabs = workspace
                .tabs
                .iter()
                .map(|tab| {
                    tab.panes()
                        .map(|pane| pane.surface.display_name().unwrap_or_default().to_owned())
                        .collect()
                })
                .collect();
            (workspace.title.clone(), tabs)
        })
        .collect()
}

fn rename_first_workspace(opened: &mut OpenedState, title: &str) -> State {
    let mut state = opened.model.state().clone();
    state.workspaces[0].title = title.to_owned();
    let revision = opened.model.revision() + 1;
    opened
        .store
        .save(&state, opened.model.next_id(), revision)
        .expect("the change is saved");
    state
}

fn seeded(home: &Path) -> State {
    std::fs::write(session_file(home), session(4).to_string()).expect("a session file");
    let state = open(home).model.state().clone();
    std::fs::remove_file(session_file(home)).expect("the session file goes away");
    drop(open(home));
    state
}

fn files(home: &Path) -> BTreeMap<String, Vec<u8>> {
    std::fs::read_dir(home)
        .expect("the home lists")
        .map(|entry| {
            let entry = entry.expect("an entry");
            let name = entry.file_name().to_string_lossy().into_owned();
            (name, std::fs::read(entry.path()).expect("a readable file"))
        })
        .collect()
}

fn kept(home: &Path, kind: &str) -> Vec<PathBuf> {
    let prefix = format!("state.db.{kind}-");
    std::fs::read_dir(home)
        .expect("the home lists")
        .map(|entry| entry.expect("an entry").file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| {
            name.strip_prefix(&prefix)
                .is_some_and(|stamp| stamp.parse::<u64>().is_ok())
        })
        .map(|name| home.join(name))
        .collect()
}

fn only_notice(opened: &OpenedState) -> &Notice {
    assert_eq!(opened.notices.len(), 1, "{:?}", opened.notices);
    &opened.notices[0]
}

#[test]
fn every_released_session_version_is_imported_once_and_its_file_stays() {
    for version in 1..=4 {
        let home = tempfile::tempdir().unwrap();
        let written = session(version).to_string();
        std::fs::write(session_file(home.path()), &written).unwrap();

        let mut imported = open(home.path());
        assert_eq!(imported.origin, Origin::Imported { version });
        assert!(imported.notices.is_empty(), "{:?}", imported.notices);
        let state = imported.model.state().clone();
        assert_eq!(state.active_workspace, 1, "version {version}");
        let shown = names(&state);
        assert_eq!(shown["first"][0], ["left", "right"], "version {version}");
        assert_eq!(shown["second"], [["only"]], "version {version}");
        if version > 1 {
            assert_eq!(shown["first"][1], ["notes"]);
            assert_eq!(state.workspaces[0].active_tab, 1);
            assert!(state.workspaces[0].extras.sidebar_collapsed);
            assert!(state.workspaces[0].extras.muted);
            assert_eq!(state.workspaces[0].tabs[0].name.as_deref(), Some("build"));
        }
        let renamed = rename_first_workspace(&mut imported, "renamed");
        drop(imported);

        let again = open(home.path());
        assert_eq!(again.origin, Origin::Read, "version {version}");
        assert_eq!(*again.model.state(), renamed, "version {version}");
        assert!(again.notices.is_empty(), "{:?}", again.notices);
        assert_eq!(
            std::fs::read_to_string(session_file(home.path())).unwrap(),
            written
        );
    }
}

#[test]
fn a_session_saved_by_0_20_keeps_every_terminal_and_name() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(session_file(home.path()), SAVED_BY_0_20).unwrap();
    let saved: Value = serde_json::from_str(SAVED_BY_0_20).unwrap();
    let expected: Vec<&str> = saved["workspaces"][0]["tabs"][0]["layout"]["children"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|pane| pane["surfaces"].as_array().unwrap())
        .filter_map(|surface| surface["session"].as_str())
        .collect();
    assert!(!expected.is_empty());
    drop(open(home.path()));
    let opened = open(home.path());
    let tab = &opened.model.state().workspaces[0].tabs[0];
    assert_eq!(tab.panes().count(), 40);
    let sessions: Vec<String> = tab
        .panes()
        .filter_map(|pane| pane.surface.session().map(ToString::to_string))
        .collect();
    assert!(
        expected
            .iter()
            .all(|session| sessions.iter().any(|kept| kept == session)),
        "{sessions:?}"
    );
    assert_eq!(opened.origin, Origin::Read);
}

#[test]
fn an_unfinished_session_save_is_imported_before_the_older_one() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(session_file(home.path()), session(3).to_string()).unwrap();
    let mut pending = session(3);
    pending["workspaces"][0]["title"] = json!("newest");
    let path = paneflow_config::session_file::pending_session_path(&session_file(home.path()));
    std::fs::write(&path, pending.to_string()).unwrap();
    assert_eq!(
        open(home.path()).model.state().workspaces[0].title,
        "newest"
    );

    let home = tempfile::tempdir().unwrap();
    std::fs::write(session_file(home.path()), session(3).to_string()).unwrap();
    let path = paneflow_config::session_file::pending_session_path(&session_file(home.path()));
    std::fs::write(&path, "{ cut").unwrap();
    assert_eq!(open(home.path()).model.state().workspaces[0].title, "first");
}

#[cfg(windows)]
#[test]
fn a_session_file_another_program_locks_is_imported_once_it_is_free() {
    use std::os::windows::fs::OpenOptionsExt;

    let home = tempfile::tempdir().unwrap();
    let path = session_file(home.path());
    std::fs::write(&path, session(3).to_string()).unwrap();
    let mut alone = std::fs::OpenOptions::new();
    let locked = alone.read(true).share_mode(0).open(&path).unwrap();
    let Err(StoreError::Unavailable { path: named, .. }) = state_store::open(home.path()) else {
        panic!("a layout that cannot be read is not replaced by an empty one");
    };
    assert_eq!(named, path);
    assert!(!database(home.path()).exists());
    drop(locked);
    let opened = open(home.path());
    assert_eq!(opened.origin, Origin::Imported { version: 3 });
}

#[test]
fn an_unreadable_session_file_is_left_alone_and_the_user_is_told() {
    for (written, cause) in [
        (&b"{ not json"[..], "key must be a string"),
        (&b"\xff\xfe"[..], "expected value"),
        (
            br#"{"version": 99, "active_workspace": 0, "workspaces": []}"#,
            "unknown version 99",
        ),
    ] {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(session_file(home.path()), written).unwrap();
        let opened = open(home.path());
        assert!(opened.model.state().workspaces.is_empty());
        assert!(matches!(opened.origin, Origin::Unreadable(_)));
        let notice = only_notice(&opened);
        assert_eq!(notice.reason, NoticeReason::UnreadableSession);
        assert_eq!(notice.kept, session_file(home.path()));
        assert!(notice.message.contains(cause), "{}", notice.message);
        assert_eq!(std::fs::read(session_file(home.path())).unwrap(), written);
    }
}

#[test]
fn focus_its_order_and_both_zooms_survive_a_restart() {
    let home = tempfile::tempdir().unwrap();
    let pane = |name: &str| json!({"type": "pane", "surfaces": [terminal(name)]});
    let written = json!({"version": 4, "active_workspace": 0, "next_layout_id": 40, "workspaces": [{
        "layout_id": 1, "title": "work", "cwd": "/work", "tabs": [{
            "layout": {"type": "split", "direction": "vertical", "ratios": [0.3, 0.3, 0.4],
                "children": [pane("a"), pane("b"), pane("c")]},
            "layout_ids": {"tab": 2, "panes": [10, 11, 12], "surfaces": [[20], [21], [22]]},
            "floating": [{"layer": 30, "x": 0.1, "y": 0.1, "width": 0.5, "height": 0.5,
                "layout": pane("d"), "panes": [13], "surfaces": [[23]]}],
        }],
    }]});
    std::fs::write(session_file(home.path()), written.to_string()).unwrap();
    let worker = support::open(home.path()).unwrap();
    let client = support::LaneClient::historical(&worker);
    for op in [
        json!({"op": "focus_pane", "pane": 12}),
        json!({"op": "focus_pane", "pane": 10}),
        json!({"op": "focus_pane", "pane": 11}),
        json!({"op": "set_zoom", "tab": 2, "pane": 11}),
        json!({"op": "focus_pane", "pane": 13}),
        json!({"op": "set_zoom", "tab": 2, "pane": 13}),
    ] {
        client
            .request("layout.apply", json!({"op": op}))
            .unwrap_or_else(|error| panic!("{op}: {error}"));
    }
    let before = client.request("layout.view", json!({})).unwrap()["view"]["state"].clone();
    let tab = &before["workspaces"][0]["tabs"][0];
    assert_eq!(tab["zoomed"], 11, "{tab}");
    assert_eq!(tab["floating_zoomed"], 13, "{tab}");
    assert_eq!(tab["focused"], 13, "{tab}");
    assert!(tab["focus_order"].as_array().unwrap().len() > 2, "{tab}");
    drop(client);
    worker.stop();

    let worker = support::open(home.path()).unwrap();
    let client = support::LaneClient::historical(&worker);
    let after = client.request("layout.view", json!({})).unwrap()["view"]["state"].clone();
    assert_eq!(after, before);
    client
        .request(
            "layout.apply",
            json!({"op": {"op": "set_zoom", "tab": 2, "pane": null}}),
        )
        .unwrap();
    let view = client.request("layout.view", json!({})).unwrap();
    let tab = &view["view"]["state"]["workspaces"][0]["tabs"][0];
    assert!(tab["floating_zoomed"].is_null(), "{tab}");
    assert_eq!(
        tab["zoomed"], 11,
        "the tiled zoom stays under the floating one"
    );
    worker.stop();
}

#[test]
fn a_confirmed_change_is_on_disk_while_the_server_still_runs() {
    let home = tempfile::tempdir().unwrap();
    seeded(home.path());
    let mut running = open(home.path());
    let state = rename_first_workspace(&mut running, "confirmed");
    let copy = tempfile::tempdir().unwrap();
    std::mem::forget(running);
    for name in ["state.db", "state.db-wal"] {
        std::fs::copy(home.path().join(name), copy.path().join(name)).unwrap();
    }
    assert_eq!(*open(copy.path()).model.state(), state);
}

#[test]
fn only_one_server_writes_the_database() {
    let home = tempfile::tempdir().unwrap();
    seeded(home.path());
    let mut first = open(home.path());
    let state = rename_first_workspace(&mut first, "mine");
    let refused = state_store::open(home.path()).err().expect("a refusal");
    assert!(matches!(refused, StoreError::InUse(_)), "{refused}");
    let state = {
        let mut state = state;
        state.workspaces[0].title = "still mine".to_owned();
        first.store.save(&state, 500, 9).unwrap();
        state
    };
    drop(first);
    assert_eq!(*open(home.path()).model.state(), state);
    assert!(kept(home.path(), "damaged").is_empty());
}

#[test]
fn a_file_that_is_no_database_is_kept_as_it_was_and_the_user_is_told_until_a_window_shows_it() {
    for garbage in [&b""[..], &b"SQLite format 3\0cut"[..], &[0x41; 9000][..]] {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(database(home.path()), garbage).unwrap();
        std::fs::write(session_file(home.path()), session(4).to_string()).unwrap();
        let opened = open(home.path());
        assert!(
            opened.model.state().workspaces.is_empty(),
            "an old session file must not pass for the lost layout"
        );
        let notice = only_notice(&opened).clone();
        assert_eq!(notice.reason, NoticeReason::Damaged);
        assert_eq!(
            kept(home.path(), "damaged"),
            std::slice::from_ref(&notice.kept)
        );
        assert_eq!(std::fs::read(&notice.kept).unwrap(), garbage);
        assert!(notice.message.contains(&notice.kept.display().to_string()));
        drop(opened);
        let mut again = open(home.path());
        assert_eq!(again.notices, [notice]);
        again.store.forget_notices().unwrap();
        drop(again);
        assert!(open(home.path()).notices.is_empty());
    }
}

#[test]
fn a_damaged_row_costs_only_its_own_tab() {
    let home = tempfile::tempdir().unwrap();
    let whole = seeded(home.path());
    let broken = whole.workspaces[0].tabs[0].id;
    {
        let db = Connection::open(database(home.path())).unwrap();
        db.execute(
            "UPDATE tabs SET body = '{\"id\": ' WHERE id = ?1",
            [broken.get().cast_signed()],
        )
        .unwrap();
        db.pragma_update(None, "wal_checkpoint", "TRUNCATE")
            .unwrap();
    }
    let damaged = std::fs::read(database(home.path())).unwrap();
    let mut opened = open(home.path());
    let shown = names(opened.model.state());
    assert_eq!(shown["first"], [["notes"]]);
    assert_eq!(shown["second"], [["only"]]);
    assert_eq!(opened.model.state().active_workspace, 1);
    let notice = only_notice(&opened);
    assert!(notice.message.contains("2 workspaces"), "{notice:?}");
    assert_eq!(std::fs::read(&notice.kept).unwrap(), damaged);
    let fresh = opened.model.reserve();
    assert!(fresh > broken.get(), "a lost id is never given again");
}

#[test]
fn a_damaged_page_is_found_and_the_file_is_kept() {
    let home = tempfile::tempdir().unwrap();
    seeded(home.path());
    let mut bytes = std::fs::read(database(home.path())).unwrap();
    let place = bytes
        .windows(b"/work/first".len())
        .position(|window| window == b"/work/first")
        .expect("the workspace row");
    let page = place / 4096 * 4096;
    bytes[page..page + 64].fill(0xEE);
    std::fs::write(database(home.path()), &bytes).unwrap();
    let opened = open(home.path());
    let notice = only_notice(&opened);
    assert_eq!(notice.reason, NoticeReason::Damaged);
    assert_eq!(std::fs::read(&notice.kept).unwrap(), bytes);
}

fn save_detached(home: &Path, ids: [u64; 2]) -> State {
    let mut opened = open(home);
    let mut state = opened.model.state().clone();
    state.workspaces[0].detached = ids
        .map(|id| serde_json::from_value(json!({"id": id, "definition": terminal("aside")})))
        .map(|surface| surface.expect("a detached terminal"))
        .into();
    let next = ids[0].max(ids[1]) + 1;
    let revision = opened.model.revision() + 1;
    opened.store.save(&state, next, revision).unwrap();
    state
}

#[test]
fn a_damaged_detached_terminal_costs_only_itself() {
    let home = tempfile::tempdir().unwrap();
    seeded(home.path());
    let mut whole = save_detached(home.path(), [900, 901]);
    let opened = open(home.path());
    assert!(opened.notices.is_empty(), "{:?}", opened.notices);
    assert_eq!(*opened.model.state(), whole);
    drop(opened);
    let db = Connection::open(database(home.path())).unwrap();
    db.execute("UPDATE detached SET body = '{' WHERE id = 900", [])
        .unwrap();
    drop(db);
    let mut opened = open(home.path());
    assert_eq!(only_notice(&opened).reason, NoticeReason::Damaged);
    whole.workspaces[0].detached.remove(0);
    assert_eq!(*opened.model.state(), whole);
    assert!(
        opened.model.reserve() > 901,
        "a lost id is never given again"
    );
}

#[test]
fn a_detached_terminal_never_shares_its_id_with_a_pane() {
    let home = tempfile::tempdir().unwrap();
    let whole = seeded(home.path());
    let shown = whole.workspaces[1].tabs[0].panes().next().unwrap();
    let first = whole.workspaces[0].tabs[0].panes().next().unwrap();
    for taken in [first.surface.id.get(), 0] {
        let state = save_detached(home.path(), [taken, 900]);
        assert_eq!(state.workspaces[0].detached.len(), 2);
        let opened = open(home.path());
        let kept = opened.model.state();
        let detached = &kept.workspaces[0].detached;
        assert_eq!(detached.len(), 1, "{detached:?}");
        assert_eq!(detached[0].id.get(), 900);
        assert_eq!(names(kept), names(&whole));
        assert!(kept.find_surface(shown.surface.id).is_some());
    }
}

#[test]
fn contradictory_rows_are_dropped_and_reported() {
    let home = tempfile::tempdir().unwrap();
    seeded(home.path());
    {
        let db = Connection::open(database(home.path())).unwrap();
        db.execute_batch(
            "INSERT INTO tabs SELECT id + 5000, workspace, 9, body FROM tabs LIMIT 1;",
        )
        .unwrap();
    }
    let opened = open(home.path());
    assert_eq!(only_notice(&opened).reason, NoticeReason::Damaged);
    let state = opened.model.state();
    assert_eq!(state.workspaces[0].tabs.len(), 2);
}

#[test]
fn a_newer_database_is_kept_whole_and_opens_again_in_the_newer_version() {
    let home = tempfile::tempdir().unwrap();
    seeded(home.path());
    {
        let db = Connection::open(database(home.path())).unwrap();
        db.pragma_update(None, "user_version", state_store::SCHEMA_VERSION + 1)
            .unwrap();
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
            .unwrap();
        db.execute_batch(
            "CREATE TABLE later (note TEXT); INSERT INTO later VALUES ('the last change');",
        )
        .unwrap();
    }
    let before = files(home.path());
    assert!(before.contains_key("state.db-wal"), "{:?}", before.keys());
    let opened = open(home.path());
    assert!(opened.model.state().workspaces.is_empty());
    let notice = only_notice(&opened);
    assert_eq!(notice.reason, NoticeReason::Newer);
    assert_eq!(
        kept(home.path(), "newer"),
        std::slice::from_ref(&notice.kept)
    );
    assert_eq!(std::fs::read(&notice.kept).unwrap(), before["state.db"]);
    let wal = PathBuf::from(format!("{}-wal", notice.kept.display()));
    assert_eq!(std::fs::read(&wal).unwrap(), before["state.db-wal"]);
    let message = notice.message.clone();
    drop(opened);
    follow(&message);
    let restored = files(home.path());
    assert_eq!(restored["state.db"], before["state.db"]);
    assert_eq!(restored["state.db-wal"], before["state.db-wal"]);
    let newer = Connection::open(database(home.path())).unwrap();
    let last: String = newer
        .query_row("SELECT note FROM later", [], |row| row.get(0))
        .unwrap();
    assert_eq!(last, "the last change");
}

fn follow(message: &str) {
    let elsewhere = tempfile::tempdir().unwrap();
    let (_, steps) = message.split_once("To get that layout back: ").unwrap();
    for step in steps.trim_end_matches('.').split("; ") {
        let (_, step) = step.split_once(". ").unwrap();
        if let Some(moved) = step
            .strip_prefix("move ")
            .and_then(|step| step.strip_suffix(" to another folder"))
        {
            for path in moved.split(" and, if it is there, ").map(Path::new) {
                if path.exists() {
                    std::fs::rename(path, elsewhere.path().join(path.file_name().unwrap()))
                        .unwrap();
                }
            }
        } else if let Some(named) = step.strip_prefix("rename ") {
            let (from, to) = named.split_once(" to ").unwrap();
            assert!(!Path::new(to).exists(), "{to} is still there");
            std::fs::rename(from, to).unwrap();
        } else {
            assert!(
                [
                    "close Paneflow and run paneflow server stop",
                    "start the newer version"
                ]
                .contains(&step),
                "{step}"
            );
        }
    }
}

#[test]
fn a_crash_while_a_damaged_file_was_set_aside_is_finished_by_the_next_start() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("state.db.damaged-7"), "garbage").unwrap();
    std::fs::write(home.path().join("state.db-wal"), "its journal").unwrap();
    std::fs::write(home.path().join("state.db.new"), "half a copy").unwrap();
    std::fs::write(home.path().join("state.db.new-journal"), "half").unwrap();
    std::fs::write(session_file(home.path()), session(3).to_string()).unwrap();
    let opened = open(home.path());
    let notice = only_notice(&opened);
    assert_eq!(notice.reason, NoticeReason::Damaged);
    assert_eq!(notice.kept, home.path().join("state.db.damaged-7"));
    drop(opened);
    let left = files(home.path());
    assert_eq!(left["state.db.damaged-7"], b"garbage");
    assert_eq!(left["state.db.damaged-7-wal"], b"its journal");
    assert!(!left.contains_key("state.db.new"), "{:?}", left.keys());
    assert!(open(home.path()).model.state().workspaces.is_empty());
}

#[test]
fn a_crash_during_the_import_starts_the_import_again() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(session_file(home.path()), session(2).to_string()).unwrap();
    std::fs::write(home.path().join("state.db.new"), "half a copy").unwrap();
    let opened = open(home.path());
    assert_eq!(opened.origin, Origin::Imported { version: 2 });
    assert_eq!(names(opened.model.state()).len(), 2);
}

#[test]
fn a_session_file_an_older_paneflow_wrote_later_is_reported_once_and_not_imported() {
    let home = tempfile::tempdir().unwrap();
    let state = seeded(home.path());
    std::fs::write(session_file(home.path()), session(3).to_string()).unwrap();
    let mut opened = open(home.path());
    let notice = only_notice(&opened);
    assert_eq!(notice.reason, NoticeReason::SessionFileChanged);
    assert_eq!(*opened.model.state(), state);
    opened.store.forget_notices().unwrap();
    drop(opened);
    assert!(open(home.path()).notices.is_empty());
}

#[test]
fn sessions_of_a_layout_set_aside_are_not_swept_until_its_file_is_moved_away() {
    nothing_is_swept(|home| {
        std::fs::write(database(home), "garbage").unwrap();
    });
}

#[test]
fn sessions_of_a_session_file_left_unread_are_not_swept_until_it_is_moved_away() {
    nothing_is_swept(|home| {
        std::fs::write(session_file(home), "{ not json").unwrap();
    });
}

#[test]
fn sessions_of_a_session_file_read_in_part_are_not_swept_until_it_is_moved_away() {
    nothing_is_swept(|home| {
        let mut saved = session(4);
        saved["workspaces"]
            .as_array_mut()
            .unwrap()
            .push(json!({"title": 7}));
        std::fs::write(session_file(home), saved.to_string()).unwrap();
    });
}

#[test]
fn sessions_an_older_paneflow_saved_are_not_swept_until_its_file_is_moved_away() {
    only_sessions_started_after_are_swept(|home| {
        seeded(home);
        std::fs::write(session_file(home), session(3).to_string()).unwrap();
    });
}

fn nothing_is_swept(change: fn(&Path)) {
    sweeps_until_the_file_is_moved(change, true);
}

fn only_sessions_started_after_are_swept(change: fn(&Path)) {
    sweeps_until_the_file_is_moved(change, false);
}

struct Programs {
    home: tempfile::TempDir,
    host: Option<Arc<paneflow_host::SessionHost>>,
}

struct Cleanup {
    forgotten: Vec<Value>,
    set_aside: Value,
}

impl Programs {
    fn open() -> Self {
        let mut programs = Self {
            home: tempfile::tempdir().unwrap(),
            host: None,
        };
        programs.start_the_host();
        programs
    }

    fn start_the_host(&mut self) {
        let endpoint = paneflow_home::host_endpoint_path(self.path());
        let host = paneflow_host::SessionHost::open(self.path(), &endpoint, Default::default());
        self.host = Some(host.expect("a host"));
    }

    fn stop_the_host(&mut self) {
        let host = self.host.take().expect("a host");
        host.shut_down(true, false).unwrap();
    }

    fn host(&self) -> &Arc<paneflow_host::SessionHost> {
        self.host.as_ref().expect("a host")
    }

    fn path(&self) -> &Path {
        self.home.path()
    }

    fn ended(&self) -> SessionId {
        let (shell, args) = if cfg!(windows) {
            ("cmd.exe", ["/c", "exit"])
        } else {
            ("/bin/sh", ["-c", "exit 0"])
        };
        let session = self
            .host()
            .create(paneflow_host::CreateSession {
                shell: Some(shell.to_owned()),
                args: args.map(str::to_owned).to_vec(),
                ..paneflow_host::CreateSession::default()
            })
            .expect("a session")
            .manifest
            .session;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while self.host().inspect(&session).expect("the record").live {
            assert!(std::time::Instant::now() < deadline, "it never ends");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        session
    }

    fn clean_up(&mut self) -> Cleanup {
        let worker = support::install(self.host(), Default::default()).unwrap();
        let window = support::LaneClient::window(&worker);
        window
            .request("layout.attach", json!({"client": "window"}))
            .unwrap();
        let swept = window
            .request("layout.sweep", json!({"live": true}))
            .unwrap();
        let status = window.request("worker.status", json!({})).unwrap();
        drop(window);
        self.stop_the_host();
        worker.stop();
        self.start_the_host();
        Cleanup {
            forgotten: swept["forgotten"].as_array().unwrap().clone(),
            set_aside: status["layout"]["set_aside"].clone(),
        }
    }

    fn move_away(&self, kept: &Path) {
        let name = kept.file_name().unwrap().to_string_lossy();
        std::fs::rename(kept, self.path().join(format!("moved-{name}"))).unwrap();
    }

    fn save_with_0_20(&self, named: &SessionId) {
        let mut saved = session(3);
        saved["workspaces"][1]["tabs"][0]["layout"]["surfaces"][0]["session"] = json!(named);
        std::fs::write(session_file(self.path()), saved.to_string()).unwrap();
    }
}

fn sweeps_until_the_file_is_moved(change: fn(&Path), holds_a_lost_part: bool) {
    let mut programs = Programs::open();
    let old = programs.ended();
    change(programs.path());
    let first = programs.clean_up();
    assert_eq!(first.forgotten, [] as [Value; 0]);
    let kept = PathBuf::from(first.set_aside[0]["path"].as_str().unwrap());
    let new = programs.ended();
    let swept_now = if holds_a_lost_part {
        vec![]
    } else {
        vec![json!(new)]
    };
    let second = programs.clean_up();
    assert_eq!(second.forgotten, swept_now);
    assert!(
        programs.host().inspect(&old).is_ok(),
        "the file may name it"
    );
    assert_eq!(second.set_aside, json!([{"path": kept, "sessions": [old]}]));
    programs.move_away(&kept);
    let last = programs.clean_up();
    assert!(last.forgotten.contains(&json!(old)), "{:?}", last.forgotten);
    assert_eq!(last.forgotten.contains(&json!(new)), holds_a_lost_part);
    assert_eq!(last.set_aside, json!([]));
}

#[test]
fn files_an_earlier_version_set_aside_stop_the_cleanup_beside_a_healthy_session_file() {
    for name in [
        "session.json.partial-1798100000000",
        "session.json.partial-2026-12-24",
        "session.json.unreadable-1798100000000",
    ] {
        let mut programs = Programs::open();
        let (named, shown) = (programs.ended(), programs.ended());
        let aside = programs.path().join(name);
        std::fs::write(&aside, format!("{{\"session\": \"{named}\", broken")).unwrap();
        programs.save_with_0_20(&shown);
        for start in ["the import", "the next start"] {
            let kept = programs.clean_up();
            assert_eq!(kept.forgotten, [] as [Value; 0], "{name}, {start}");
            assert_eq!(kept.set_aside[0]["path"], json!(aside), "{name}, {start}");
            let sessions = kept.set_aside[0]["sessions"].as_array().unwrap();
            assert!(sessions.contains(&json!(named)), "{name}, {start}");
        }
        programs.move_away(&aside);
        assert_eq!(programs.clean_up().forgotten, [json!(named)], "{name}");
        assert!(
            programs.host().inspect(&shown).is_ok(),
            "the layout shows it"
        );
    }
}

fn a_second_damage_keeps_the_first_protection(started_between: bool, damage: fn(&Path)) {
    let mut programs = Programs::open();
    let old = programs.ended();
    seeded(programs.path());
    programs.save_with_0_20(&old);
    if started_between {
        assert_eq!(programs.clean_up().forgotten, [] as [Value; 0]);
    }
    damage(&database(programs.path()));
    let session_json = json!(session_file(programs.path()));
    let both = programs.clean_up();
    assert_eq!(both.forgotten, [] as [Value; 0]);
    let damaged = kept(programs.path(), "damaged").remove(0);
    let mut listed: Vec<&Value> = both
        .set_aside
        .as_array()
        .unwrap()
        .iter()
        .map(|aside| {
            assert_eq!(aside["sessions"], json!([old]));
            &aside["path"]
        })
        .collect();
    listed.sort_by_key(ToString::to_string);
    assert_eq!(listed, [&session_json, &json!(damaged)]);
    programs.move_away(&damaged);
    let one = programs.clean_up();
    assert_eq!(one.forgotten, [] as [Value; 0], "session.json names it");
    assert_eq!(
        one.set_aside,
        json!([{"path": session_json, "sessions": [old]}])
    );
    programs.move_away(&session_file(programs.path()));
    assert_eq!(programs.clean_up().forgotten, [json!(old)]);
}

fn overwrite(database: &Path) {
    std::fs::write(database, "garbage").unwrap();
}

fn lose_the_header(database: &Path) {
    let db = Connection::open(database).unwrap();
    db.execute("DELETE FROM meta WHERE key = 'layout'", [])
        .unwrap();
}

#[test]
fn a_database_overwritten_after_0_20_ran_keeps_both_files_protected() {
    a_second_damage_keeps_the_first_protection(true, overwrite);
}

#[test]
fn a_database_overwritten_before_the_0_20_file_was_noticed_keeps_both_protected() {
    a_second_damage_keeps_the_first_protection(false, overwrite);
}

#[test]
fn a_database_damaged_after_0_20_ran_keeps_both_files_protected() {
    a_second_damage_keeps_the_first_protection(true, lose_the_header);
}

#[test]
fn a_database_damaged_before_the_0_20_file_was_noticed_keeps_both_protected() {
    a_second_damage_keeps_the_first_protection(false, lose_the_header);
}

#[test]
fn a_session_file_read_in_part_still_stops_the_cleanup_after_the_database_is_overwritten() {
    let mut programs = Programs::open();
    let old = programs.ended();
    let mut saved = session(4);
    saved["workspaces"]
        .as_array_mut()
        .unwrap()
        .push(json!({"title": 7}));
    std::fs::write(session_file(programs.path()), saved.to_string()).unwrap();
    programs.clean_up();
    overwrite(&database(programs.path()));
    programs.clean_up();
    programs.move_away(&kept(programs.path(), "damaged")[0]);
    let new = programs.ended();
    assert_eq!(programs.clean_up().forgotten, [] as [Value; 0]);
    programs.move_away(&session_file(programs.path()));
    let forgotten = programs.clean_up().forgotten;
    assert!(forgotten.contains(&json!(old)) && forgotten.contains(&json!(new)));
}

#[test]
fn a_clock_that_goes_back_takes_no_protection_away() {
    let mut programs = Programs::open();
    let old = programs.ended();
    programs.stop_the_host();
    let record = paneflow_home::host_session_manifest_path_in(programs.path(), old.as_str());
    let mut manifest: Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
    let ahead = manifest["created_at_ms"].as_u64().unwrap() + 86_400_000;
    manifest["created_at_ms"] = json!(ahead);
    std::fs::write(&record, manifest.to_string()).unwrap();
    seeded(programs.path());
    std::fs::write(session_file(programs.path()), session(3).to_string()).unwrap();
    programs.start_the_host();
    for start in ["the first start", "the next start"] {
        let kept = programs.clean_up();
        assert_eq!(kept.forgotten, [] as [Value; 0], "{start}");
        assert_eq!(kept.set_aside[0]["sessions"], json!([old]), "{start}");
    }
}

#[test]
fn a_clock_that_goes_back_never_brings_back_the_layout_of_an_older_damage() {
    let home = tempfile::tempdir().unwrap();
    seeded(home.path());
    let ahead = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 86_400_000;
    let older = home.path().join(format!("state.db.damaged-{ahead}"));
    std::fs::write(&older, "garbage").unwrap();
    lose_the_header(&database(home.path()));
    let opened = open(home.path());
    assert_eq!(names(opened.model.state()).len(), 2);
    assert_ne!(only_notice(&opened).kept, older);
    assert_eq!(std::fs::read(&older).unwrap(), b"garbage");
}

#[test]
fn a_session_file_that_cannot_be_read_now_stops_the_cleanup() {
    let mut programs = Programs::open();
    let old = programs.ended();
    seeded(programs.path());
    programs.save_with_0_20(&old);
    programs.clean_up();
    let new = programs.ended();
    std::fs::remove_file(session_file(programs.path())).unwrap();
    std::fs::create_dir(session_file(programs.path())).unwrap();
    assert_eq!(programs.clean_up().forgotten, [] as [Value; 0]);
    assert!(programs.host().inspect(&new).is_ok());
}

fn pending_file(home: &Path) -> PathBuf {
    home.join("session.json.pending")
}

fn a_later_unfinished_save_is_protected(write: fn(&Path, &SessionId)) {
    let mut programs = Programs::open();
    let old = programs.ended();
    seeded(programs.path());
    std::fs::write(session_file(programs.path()), session(3).to_string()).unwrap();
    drop(open(programs.path()));
    write(programs.path(), &old);
    let pending = pending_file(programs.path());
    let opened = open(programs.path());
    let told = opened.notices.iter().filter(|told| told.kept == pending);
    assert_eq!(told.count(), 1, "{:?}", opened.notices);
    drop(opened);
    for start in ["first", "second"] {
        let cleanup = programs.clean_up();
        assert_eq!(cleanup.forgotten, [] as [Value; 0], "{start}");
        let listed = cleanup.set_aside.as_array().unwrap();
        let aside = listed
            .iter()
            .find(|aside| aside["path"] == json!(pending))
            .expect("the unfinished save is listed");
        assert_eq!(aside["sessions"], json!([old]), "{start}");
    }
    overwrite(&database(programs.path()));
    assert_eq!(programs.clean_up().forgotten, [] as [Value; 0]);
    assert!(programs.host().inspect(&old).is_ok());
}

#[test]
fn an_unfinished_save_0_20_left_after_the_import_is_told_and_protected() {
    a_later_unfinished_save_is_protected(|home, named| {
        let mut saved = session(3);
        saved["workspaces"][1]["tabs"][0]["layout"]["surfaces"][0]["session"] = json!(named);
        std::fs::write(pending_file(home), saved.to_string()).unwrap();
    });
}

#[test]
fn a_broken_unfinished_save_left_after_the_import_is_told_and_protected() {
    a_later_unfinished_save_is_protected(|home, named| {
        std::fs::write(pending_file(home), format!("{{\"session\": \"{named}\", ")).unwrap();
    });
}

#[test]
fn a_broken_unfinished_save_beside_the_imported_file_is_told_and_protected() {
    let mut programs = Programs::open();
    let old = programs.ended();
    let pending = pending_file(programs.path());
    std::fs::write(&pending, format!("{{\"session\": \"{old}\", ")).unwrap();
    std::fs::write(session_file(programs.path()), session(3).to_string()).unwrap();
    let opened = open(programs.path());
    assert_eq!(opened.model.state().workspaces.len(), 2);
    assert_eq!(only_notice(&opened).kept, pending);
    drop(opened);
    for _ in 0..2 {
        assert_eq!(programs.clean_up().forgotten, [] as [Value; 0]);
    }
    programs.move_away(&pending);
    assert_eq!(programs.clean_up().forgotten, [json!(old)]);
}

#[test]
fn every_file_ever_set_aside_is_still_known_after_the_database_is_replaced_again() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(session_file(home.path()), "{ not json").unwrap();
    drop(open(home.path()));
    let db = rusqlite::Connection::open(database(home.path())).unwrap();
    db.execute("DELETE FROM meta WHERE key = 'layout'", [])
        .unwrap();
    drop(db);
    let earlier = home.path().join("session.json.unreadable-7");
    std::fs::write(&earlier, "{").unwrap();
    let opened = open(home.path());
    let known: Vec<_> = opened.set_aside.iter().map(|aside| &aside.kept).collect();
    let damaged = &kept(home.path(), "damaged")[0];
    assert_eq!(known, [&session_file(home.path()), damaged]);
    let found = paneflow_serve::state_store::files_set_aside_in(home.path()).unwrap();
    let found: Vec<_> = found.iter().map(|aside| &aside.kept).collect();
    assert_eq!(found, [&earlier, damaged]);
}

#[test]
fn a_database_of_the_first_format_still_reads_whole() {
    let home = tempfile::tempdir().unwrap();
    {
        let db = Connection::open(database(home.path())).unwrap();
        db.execute_batch(FIRST_FORMAT).unwrap();
    }
    let opened = open(home.path());
    assert!(opened.notices.is_empty(), "{:?}", opened.notices);
    assert_eq!(opened.origin, Origin::Read);
    let state = opened.model.state();
    assert_eq!(opened.model.revision(), 42);
    assert_eq!(
        names(state),
        BTreeMap::from([
            ("home".to_owned(), vec![vec!["idle".to_owned()]]),
            (
                "work".to_owned(),
                vec![vec!["a".to_owned(), "b".to_owned(), "later".to_owned()]]
            ),
        ])
    );
    assert_eq!(state.active_workspace, 1);
    let tab = &state.workspaces[1].tabs[0];
    let aside = &state.workspaces[1].detached;
    assert_eq!((aside.len(), aside[0].id.get()), (1, 55));
    assert_eq!(tab.focused.map(|slot| slot.get()), Some(32));
    assert_eq!(tab.zoomed.map(|slot| slot.get()), Some(31));
    assert_eq!(tab.floating_zoomed.map(|slot| slot.get()), Some(32));
    let order: Vec<u64> = tab.focus_order.iter().map(|slot| slot.get()).collect();
    assert_eq!(order, [31, 32]);
    let later = tab.panes().last().expect("the floating pane");
    assert_eq!(
        later.surface.definition.surface_type.as_deref(),
        Some("a_type_from_later"),
        "a block type this version does not know keeps its name"
    );
}

#[test]
fn a_fresh_home_starts_empty_and_saves_an_empty_layout() {
    let home = tempfile::tempdir().unwrap();
    let opened = open(home.path());
    assert_eq!(opened.origin, Origin::Missing);
    assert_eq!(opened.model.state(), Model::new().state());
    drop(opened);
    assert_eq!(
        files(home.path()).into_keys().collect::<Vec<_>>(),
        ["state.db"]
    );
    assert_eq!(open(home.path()).origin, Origin::Read);
}

#[cfg(unix)]
#[test]
fn the_database_is_readable_by_its_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    seeded(home.path());
    let mut opened = open(home.path());
    rename_first_workspace(&mut opened, "private");
    for name in ["state.db", "state.db-wal"] {
        let mode = std::fs::metadata(home.path().join(name))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{name}");
    }
}

#[cfg(windows)]
#[test]
fn a_layout_an_administrator_saved_opens_in_a_home_of_this_user() {
    use crate::administrator_files::made_by_an_administrator;

    if paneflow_process::rights::ran_with_ordinary_rights(
        a_layout_an_administrator_saved_opens_in_a_home_of_this_user,
    )
    .unwrap()
    {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    seeded(home.path());
    let mut running = open(home.path());
    let state = rename_first_workspace(&mut running, "only in the journal");
    let left = tempfile::tempdir().unwrap();
    let main_alone = tempfile::tempdir().unwrap();
    std::fs::copy(database(home.path()), database(main_alone.path())).unwrap();
    let _restored = ["state.db", "state.db-wal"].map(|name| {
        let file = left.path().join(name);
        std::fs::copy(home.path().join(name), &file).unwrap();
        made_by_an_administrator(&file)
    });
    assert_ne!(*open(main_alone.path()).model.state(), state);

    let opened = open(left.path());
    assert!(matches!(opened.origin, Origin::Read));
    assert_eq!(*opened.model.state(), state);
}
