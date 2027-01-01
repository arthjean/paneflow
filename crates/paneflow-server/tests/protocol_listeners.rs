#![allow(clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

const LISTENER_CALLS: &[&str] = &[
    "ListenerOptions::new",
    "UnixListener::bind",
    "TcpListener::bind",
    "ServerOptions::new",
    "CreateNamedPipe",
];

const SERVER_TRANSPORT: &[&str] = &[
    "crates/paneflow-host/src/server.rs",
    "crates/paneflow-host/src/server/network.rs",
];

const PLUGIN_CHANNELS: &[&str] = &[
    "crates/paneflow-host/src/server/network_plugins.rs",
    "crates/paneflow-serve/src/plugins/data.rs",
];

const LOOPBACK_ONLY: &str = "TcpListener::bind((Ipv4Addr::LOCALHOST, 0))";

const FORWARDS_A_USER_OPENS: &[&str] = &[
    "crates/paneflow-serve/src/surface_types/tunnel/socket.rs",
    "src-app/src/port_forward/listener.rs",
];

const PORT_PROBES: &[&str] = &["crates/paneflow-cli/src/up_cmd.rs"];

const TEST_PROGRAMS: &[&str] = &[
    "crates/paneflow-server/src/bin/paneflow-session-fixture.rs",
    "crates/paneflow-server/src/bin/session-fixture/network_plugin.rs",
];

const TEST_FIXTURES: &[&str] = &[
    "crates/paneflow-git/src/fixture/watched_share.rs",
    "src-app/src/app/layout_bridge/sync/remote/view/cuts/forwards.rs",
    "src-app/src/app/layout_bridge/sync/remote/view/cuts/pages.rs",
    "src-app/src/app/layout_pins/update_failures.rs",
];

const TEST_SERVER: &str = "src-app/src/test_server.rs";

const SKIPPED_DIRECTORIES: &[&str] = &["target", "vendor", "node_modules", "tests", "benches"];

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("the crate sits two levels below the repository root")
        .to_path_buf()
}

fn rust_sources(directory: &Path, sources: &mut Vec<PathBuf>) {
    let entries = std::fs::read_dir(directory)
        .unwrap_or_else(|error| panic!("cannot list {}: {error}", directory.display()));
    for entry in entries {
        let path = entry.expect("directory entry").path();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if path.is_dir() {
            if !name.starts_with('.') && !SKIPPED_DIRECTORIES.contains(&name) {
                rust_sources(&path, sources);
            }
        } else if name.ends_with(".rs") && name != "tests.rs" && !name.ends_with("_tests.rs") {
            sources.push(path);
        }
    }
}

fn shipping_part(source: &str) -> &str {
    let mut offset = 0;
    let mut attribute_at = None;
    for line in source.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with("#[cfg(test)]") || trimmed.starts_with("#[cfg(all(test") {
            attribute_at.get_or_insert(offset);
        } else if let Some(start) = attribute_at {
            if trimmed.starts_with("mod ")
                || trimmed.starts_with("pub mod ")
                || trimmed.starts_with("pub(crate) mod ")
                || trimmed.starts_with("pub(super) mod ")
            {
                return &source[..start];
            }
            if !trimmed.starts_with("#[") {
                attribute_at = None;
            }
        }
        offset += line.len();
    }
    source
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .expect("every source sits under the repository root")
        .to_string_lossy()
        .replace('\\', "/")
}

#[test]
fn only_the_server_transport_opens_a_protocol_listener() {
    let root = repository_root();
    let mut sources = Vec::new();
    rust_sources(&root.join("crates"), &mut sources);
    rust_sources(&root.join("src-app"), &mut sources);
    let mut reviewed = [
        SERVER_TRANSPORT,
        PLUGIN_CHANNELS,
        FORWARDS_A_USER_OPENS,
        PORT_PROBES,
        TEST_PROGRAMS,
        TEST_FIXTURES,
        &[TEST_SERVER],
    ]
    .concat();
    let mut offenders = Vec::new();
    let mut listening = Vec::new();
    for path in &sources {
        let text = std::fs::read_to_string(path)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
        let shipping = shipping_part(&text);
        if !LISTENER_CALLS.iter().any(|call| shipping.contains(call)) {
            continue;
        }
        let file = relative(&root, path);
        if PLUGIN_CHANNELS.contains(&file.as_str()) {
            let calls: usize = LISTENER_CALLS
                .iter()
                .map(|call| shipping.matches(call).count())
                .sum();
            assert_eq!(
                shipping.matches(LOOPBACK_ONLY).count(),
                calls,
                "{file} listens beyond this computer"
            );
        }
        if reviewed.contains(&file.as_str()) {
            listening.push(file);
        } else {
            offenders.push(file);
        }
    }
    assert!(
        offenders.is_empty(),
        "these files open a listener outside the server transport: {offenders:?}"
    );
    listening.sort();
    reviewed.sort_unstable();
    assert_eq!(
        listening, reviewed,
        "a reviewed file no longer listens; drop it from its list"
    );
}

#[test]
fn the_git_fixtures_never_ship() {
    let root = repository_root();
    let read = |file: &str| {
        std::fs::read_to_string(root.join(file))
            .unwrap_or_else(|error| panic!("cannot read {file}: {error}"))
            .replace("\r\n", "\n")
    };
    let library = read("crates/paneflow-git/src/lib.rs");
    let gate = library
        .find("#[cfg(any(test, feature = \"test-support\"))]")
        .expect("the fixtures are gated");
    assert_eq!(library.matches("pub mod fixture;").count(), 1);
    assert!(library[gate..].contains("pub mod fixture;"));
    let mut manifests = vec!["src-app/Cargo.toml".to_owned()];
    for entry in std::fs::read_dir(root.join("crates")).expect("the crates are listed") {
        let manifest = entry.expect("directory entry").path().join("Cargo.toml");
        if manifest.is_file() {
            manifests.push(relative(&root, &manifest));
        }
    }
    for manifest in manifests {
        let mut section = String::new();
        for line in read(&manifest).lines() {
            if line.starts_with('[') {
                line.clone_into(&mut section);
            }
            assert!(
                !(line.starts_with("paneflow-git") && line.contains("test-support"))
                    || section.ends_with("dev-dependencies]"),
                "{manifest} ships the Git fixtures: {line}"
            );
        }
    }
}

#[test]
fn the_apps_test_server_never_ships() {
    let main = std::fs::read_to_string(repository_root().join("src-app/src/main.rs"))
        .expect("the app has a main file");
    let main = main.replace("\r\n", "\n");
    assert_eq!(main.matches("mod test_server;").count(), 1);
    assert!(main.contains("#[cfg(test)]\nmod test_server;"));
}

#[test]
fn the_shipping_part_stops_at_the_first_inline_test_module() {
    let source = "fn shipped() {}\n#[cfg(test)]\n#[allow(dead_code)]\nmod tests {\n    fn listen() { TcpListener::bind(\"x\"); }\n}\n";
    assert_eq!(shipping_part(source), "fn shipped() {}\n");
    let gated = "#[cfg(test)]\nfn helper() {}\nfn shipped() { TcpListener::bind(\"x\"); }\n";
    assert_eq!(shipping_part(gated), gated);
}
