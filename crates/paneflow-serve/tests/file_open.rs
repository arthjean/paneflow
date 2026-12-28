use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use paneflow_api::methods::surface_type::{
    OpenFormat, OpenRank, SurfaceApi, SurfaceMethod, SurfaceType, SurfaceVariant,
};
use paneflow_serve::Launching;
use paneflow_serve::registry::ServeError;
use paneflow_serve::surface_types::{RunningSurface, Starting, SurfaceDriver};
use serde_json::{Map, Value, json};

use crate::support::{Client, Server, open_with};
use crate::surface_streams::ok;

type Calls = Arc<Mutex<Vec<(&'static str, Value)>>>;

#[derive(Clone)]
struct Opener {
    name: &'static str,
    mime: &'static str,
    rank: OpenRank,
    many: bool,
    declines: bool,
    calls: Calls,
}

impl SurfaceDriver for Opener {
    fn describe(&self) -> SurfaceType {
        SurfaceType {
            name: self.name.into(),
            variants: vec![SurfaceVariant {
                name: "file".into(),
                variant: format!("{}.file", self.name),
                open: vec![OpenFormat {
                    types: vec![self.mime.into()],
                    rank: self.rank,
                    many: self.many,
                }],
                ..SurfaceVariant::default()
            }],
            api: SurfaceApi {
                methods: BTreeMap::from([(
                    "open".into(),
                    SurfaceMethod {
                        description: "Open the requested items.".into(),
                        input_schema: json!({"type":"object"}),
                        output_schema: json!({"type":"object"}),
                        actions: Vec::new(),
                    },
                )]),
                ..SurfaceApi::default()
            },
            ..SurfaceType::default()
        }
    }

    fn start(&self, _: Starting) -> Result<Arc<dyn RunningSurface>, ServeError> {
        Ok(Arc::new(self.clone()))
    }
}

impl RunningSurface for Opener {
    fn call(&self, method: &str, args: Map<String, Value>) -> Result<Value, ServeError> {
        assert_eq!(method, "open");
        self.calls
            .lock()
            .map_err(|_| ServeError::internal("the test call log is poisoned"))?
            .push((self.name, args.into()));
        Ok(json!({"declined": self.declines}))
    }
}

struct Bench {
    home: tempfile::TempDir,
    client: Client,
    workspace: Value,
    anchor: Value,
    calls: Calls,
    _server: Server,
}

impl Bench {
    fn start(config: &str) -> Self {
        let home = tempfile::tempdir().unwrap();
        if !config.is_empty() {
            std::fs::write(home.path().join("init.lua"), config).unwrap();
        }
        let calls = Calls::default();
        let opener = |name, mime, rank, many, declines| -> Arc<dyn SurfaceDriver> {
            Arc::new(Opener {
                name,
                mime,
                rank,
                many,
                declines,
                calls: Arc::clone(&calls),
            })
        };
        let server = open_with(
            home.path(),
            Launching {
                surface_types: vec![
                    opener("a_decliner", "text/csv", OpenRank::Fallback, false, true),
                    opener("b_table", "text/csv", OpenRank::Fallback, true, false),
                    opener("plain", "text/plain", OpenRank::Default, false, false),
                    opener("legacy_csv", "csv", OpenRank::Default, false, false),
                    opener("preferred", "image/*", OpenRank::Default, false, false),
                ],
                first_load_wait: std::time::Duration::from_secs(60),
                ..Launching::default()
            },
        )
        .unwrap();
        let endpoint = paneflow_home::host_endpoint_path(home.path());
        let mut client = Client::connect(&endpoint, "file-opening").unwrap();
        let workspace = ok(
            &mut client,
            "workspace.create",
            json!({"name":"Files", "cwd":home.path()}),
        )["workspace_id"]
            .clone();
        let view = ok(
            &mut client,
            "workspace.view",
            json!({"workspace_id":workspace}),
        );
        let anchor = view["tabs"][0]["panes"][0]["surface"]["surface_id"].clone();
        assert!(anchor.is_u64(), "{view}");
        Self {
            home,
            client,
            workspace,
            anchor,
            calls,
            _server: server,
        }
    }

    fn view(&mut self) -> Value {
        ok(
            &mut self.client,
            "workspace.view",
            json!({"workspace_id":self.workspace}),
        )
    }

    fn items(&self) -> Value {
        let csv = self.home.path().join("data.csv");
        std::fs::write(&csv, "Name,City\nA,B\n").unwrap();
        json!([{"name":"Only loaded if selected"}, {"path":csv,"mime":"application/pdf","size":99}])
    }
}

#[test]
fn the_exact_mime_claim_falls_through_in_private_and_the_winner_splits_once() {
    let mut bench = Bench::start("");
    let before = bench.view();
    let items = bench.items();
    let opened = ok(
        &mut bench.client,
        "surface.open",
        json!({
            "workspace_id": bench.workspace,
            "surface_id": bench.anchor,
            "items": items,
            "index": 1,
            "direction": "horizontal",
            "idempotency_key": "one-file"
        }),
    );
    assert_eq!(opened["variant"], "b_table.file");
    assert_eq!(opened["mime"], "text/csv");
    let calls = bench.calls.lock().unwrap().clone();
    assert_eq!(
        calls.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
        ["a_decliner", "b_table"]
    );
    assert_eq!(calls[0].1["index"], 0);
    assert_eq!(calls[0].1["items"].as_array().unwrap().len(), 1);
    assert_eq!(calls[1].1["index"], 1);
    assert_eq!(calls[1].1["items"][0]["name"], "Only loaded if selected");
    let item = &calls[1].1["items"][1];
    assert_eq!(item["kind"], "file");
    assert_eq!(item["mime"], "text/csv");
    assert_eq!(item["name"], "data.csv");
    assert_eq!(item["size"], 14);
    let after = bench.view();
    assert_eq!(after["revision"], opened["revision"]);
    assert_eq!(
        after["tabs"][0]["panes"].as_array().unwrap().len(),
        before["tabs"][0]["panes"].as_array().unwrap().len() + 1
    );
    assert_eq!(after["tabs"][0]["root"]["direction"], "horizontal");
    let focused = after["tabs"][0]["focused_pane_id"].clone();
    assert!(
        after["tabs"][0]["panes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|pane| {
                pane["pane_id"] == focused && pane["surface"]["surface_id"] == opened["surface_id"]
            })
    );
    let surfaces = ok(
        &mut bench.client,
        "workspace.list_surfaces",
        json!({"workspace_id":bench.workspace}),
    );
    assert!(
        surfaces["surfaces"]
            .as_array()
            .unwrap()
            .iter()
            .all(|surface| surface["type"] != "a_decliner")
    );
    let repeated = ok(
        &mut bench.client,
        "surface.open",
        json!({
            "workspace_id":bench.workspace,"surface_id":bench.anchor,"items":items,"index":1,
            "direction":"horizontal","idempotency_key":"one-file"
        }),
    );
    assert_eq!(repeated, opened);
    assert_eq!(bench.view(), after);
}

#[test]
fn settings_override_the_registry_and_an_explicit_refusal_leaves_the_view_untouched() {
    let mut bench = Bench::start("paneflow.set('open.handlers', {['text/csv']='preferred.file'})");
    let items = bench.items();
    let preferred = ok(
        &mut bench.client,
        "surface.open",
        json!({"items":items, "index":1}),
    );
    assert_eq!(preferred["variant"], "preferred.file");
    let before = bench.view();
    let forced = bench.client.request(
        "surface.open",
        json!({"items":items,"index":1,"with":"a_decliner.file"}),
    );
    assert!(forced.is_err(), "{forced:?}");
    assert_eq!(bench.view(), before);
    let checked = bench
        .client
        .request("surface.open", json!({"items":items,"index":0}));
    assert!(checked.is_err(), "{checked:?}");
    let foreign = bench.client.request(
        "surface.open",
        json!({
            "items":[{"path":items[1]["path"],"host_id":"a-different-machine"}]
        }),
    );
    assert!(foreign.is_err(), "{foreign:?}");
    let too_many = bench
        .client
        .request("surface.open", json!({"items":vec![json!({});4097]}));
    assert!(too_many.is_err(), "{too_many:?}");
    assert_eq!(bench.view(), before);
    let choices = bench.calls.lock().unwrap();
    assert_eq!(
        choices.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
        ["preferred", "a_decliner"]
    );
}

#[test]
fn a_file_opened_while_init_lua_loads_goes_to_the_viewer_it_prefers() {
    let gate = tempfile::tempdir().unwrap();
    let opens = gate.path().join("opens");
    let mut bench = Bench::start(&format!(
        "while not paneflow.fs.exists({:?}) do end\n\
         paneflow.set('open.handlers', {{['text/csv']='preferred.file'}})",
        opens.to_str().unwrap()
    ));
    let items = bench.items();
    let asked = bench
        .client
        .send("surface.open", json!({"items": items, "index": 1}));
    let before = bench.calls.lock().unwrap().len();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    while bench.calls.lock().unwrap().len() == before && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    std::fs::write(&opens, "").unwrap();
    let opened = bench
        .client
        .answer(&asked, std::time::Duration::from_secs(30))
        .unwrap();
    assert_eq!(opened["variant"], "preferred.file");
}

#[test]
fn the_default_side_follows_the_openers_pixel_shape() {
    let mut bench = Bench::start("");
    let view = bench.view();
    let session = &view["tabs"][0]["panes"][0]["surface"]["session"];
    ok(
        &mut bench.client,
        "workspace.attach",
        json!({"workspace_id":bench.workspace}),
    );
    ok(
        &mut bench.client,
        "surface.own",
        json!({"session":session,"mode":"take","preferred_size":
        {"cols":80,"rows":75,"cell":{"width":8,"height":18}}}),
    );
    let size = ok(
        &mut bench.client,
        "terminal.size",
        json!({"session":session}),
    );
    assert_eq!(size["rows"], 75);
    let items = bench.items();
    ok(
        &mut bench.client,
        "surface.open",
        json!({"items":items,"index":1}),
    );
    assert_eq!(bench.view()["tabs"][0]["root"]["direction"], "horizontal");
}

#[test]
fn an_unclaimed_binary_and_directory_open_in_the_viewer() {
    let mut bench = Bench::start("");
    let binary = bench.home.path().join("data.unknown");
    std::fs::write(&binary, [0u8, 1, 2, 255]).unwrap();
    for (path, mime) in [
        (&binary, "application/octet-stream"),
        (&bench.home.path().to_path_buf(), "inode/directory"),
    ] {
        let opened = ok(
            &mut bench.client,
            "surface.open",
            json!({"items":[{"path":path}]}),
        );
        assert_eq!(opened["variant"], "viewer.file");
        assert_eq!(opened["mime"], mime);
    }
}

#[test]
fn the_api_revision_before_open_reports_that_it_needs_an_update() {
    let bench = Bench::start("");
    let endpoint = paneflow_home::host_endpoint_path(bench.home.path());
    let since = paneflow_api::history::History::shipped().method_since("surface.open");
    let mut previous = Client::connect_revision(&endpoint, "previous-api", since - 1).unwrap();
    let error = previous
        .call(
            "surface.open",
            json!({"items": bench.items(), "index": 1}),
            crate::surface_streams::WAIT,
        )
        .unwrap_err();
    assert_eq!(error["code"], "revision_too_low", "{error}");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains(&format!("needs API revision {since}")),
        "{error}"
    );
}

#[test]
fn an_image_signature_and_category_claim_override_the_filename_and_hint() {
    let mut bench = Bench::start("");
    let path = bench.home.path().join("looks-like-a-table.csv");
    std::fs::write(&path, b"\x89PNG\r\n\x1a\n").unwrap();
    let opened = ok(
        &mut bench.client,
        "surface.open",
        json!({
            "items": [{"path":path,"mime":"text/csv"}]
        }),
    );
    assert_eq!(opened["variant"], "preferred.file");
    assert_eq!(opened["mime"], "image/png");
}
