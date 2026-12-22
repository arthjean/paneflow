use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::TestAppContext;
use paneflow_config::schema::PaneFlowConfig;

use super::Rig;

const PATIENCE: Duration = Duration::from_secs(60);

fn write_config(text: &str) -> PathBuf {
    let path = paneflow_config::loader::config_path().expect("a config path");
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).expect("the config directory");
    }
    std::fs::write(&path, text).expect("the config file is written");
    path
}

fn stored(path: &Path) -> PaneFlowConfig {
    let text = std::fs::read_to_string(path).expect("the config file");
    paneflow_config::loader::try_parse_and_validate(&text).expect("a valid config")
}

fn wait_until(rig: &mut Rig<'_>, what: &str, done: impl Fn(&mut Rig<'_>) -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done(rig) {
        assert!(
            Instant::now() < deadline,
            "{what} never happened, toasts {:?}",
            rig.toasts()
        );
        rig.act(|_, _, _| {});
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn shown_semantic_tokens(rig: &mut Rig<'_>) -> bool {
    let app = rig.app.clone();
    rig.cx
        .update(|_, cx| app.read(cx).cached_config.editor.semantic_tokens_enabled())
}

#[gpui::test]
fn pin_the_semantic_tokens_switch_writes_the_editor_setting_and_keeps_its_siblings(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_the_semantic_tokens_switch_writes_the_editor_setting_and_keeps_its_siblings,
    ) {
        return;
    }
    let path = write_config("{\"editor\": {\"minimap\": true}}");
    let mut rig = Rig::mount(cx);
    assert!(!shown_semantic_tokens(&mut rig));

    rig.act(|app, _, cx| app.persist_semantic_tokens(true, cx));

    assert!(shown_semantic_tokens(&mut rig));
    wait_until(&mut rig, "the editor setting is written", |_| {
        stored(&path).editor.semantic_tokens == Some(true)
    });
    assert_eq!(stored(&path).editor.minimap, Some(true));
    std::fs::remove_file(&path).expect("the config file is removed");
}

#[gpui::test]
fn pin_a_semantic_tokens_click_on_an_unwritable_config_shows_the_value_actually_stored(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_semantic_tokens_click_on_an_unwritable_config_shows_the_value_actually_stored,
    ) {
        return;
    }
    let original = "{\"editor\": {\"semantic_tokens\": false}}";
    let path = write_config(original);
    let mut permissions = std::fs::metadata(&path).expect("metadata").permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&path, permissions.clone()).expect("read only");
    let mut rig = Rig::mount(cx);

    rig.act(|app, _, cx| app.persist_semantic_tokens(true, cx));
    wait_until(&mut rig, "the failed write is reported", |rig| {
        rig.toasts()
            .contains(&"Could not save setting: editor".to_string())
    });

    assert!(!shown_semantic_tokens(&mut rig));
    assert_eq!(std::fs::read_to_string(&path).expect("config"), original);
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(&path, permissions).expect("writable again");
    std::fs::remove_file(&path).expect("the config file is removed");
}

#[gpui::test]
fn pin_forgetting_language_server_permissions_empties_the_trust_file(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_forgetting_language_server_permissions_empties_the_trust_file)
    {
        return;
    }
    let trust = paneflow_home::language_server_trust_path().expect("a trust path");
    if let Some(dir) = trust.parent() {
        std::fs::create_dir_all(dir).expect("the trust directory");
    }
    let root = tempfile::tempdir().expect("a project root");
    paneflow_lsp::trust::TrustStore::load(&trust)
        .allow("rust-analyzer", root.path())
        .expect("an allowed root");
    let mut rig = Rig::mount(cx);

    rig.act(|app, _, cx| app.forget_language_server_permissions(cx));
    wait_until(&mut rig, "the permissions are forgotten", |rig| {
        rig.toasts()
            .contains(&"Language server permissions forgotten".to_string())
    });

    assert!(
        !paneflow_lsp::trust::TrustStore::load(&trust).is_allowed("rust-analyzer", root.path())
    );
    let text = std::fs::read_to_string(&trust).expect("trust file");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&text).expect("json")["allowed"],
        serde_json::json!([])
    );
    std::fs::remove_file(&trust).expect("the trust file is removed");
}
