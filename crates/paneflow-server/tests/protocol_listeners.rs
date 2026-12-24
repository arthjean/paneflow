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

const PORT_PROBES: &[&str] = &["crates/paneflow-cli/src/up_cmd.rs"];

const TEST_PROGRAMS: &[&str] = &["crates/paneflow-server/src/bin/paneflow-session-fixture.rs"];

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
        if SERVER_TRANSPORT.contains(&file.as_str()) {
            listening.push(file);
        } else if file != TEST_SERVER
            && !TEST_PROGRAMS.contains(&file.as_str())
            && !PORT_PROBES.contains(&file.as_str())
        {
            offenders.push(file);
        }
    }
    assert!(
        offenders.is_empty(),
        "these files open a listener outside the server transport: {offenders:?}"
    );
    listening.sort();
    let mut expected: Vec<String> = SERVER_TRANSPORT.iter().map(ToString::to_string).collect();
    expected.sort();
    assert_eq!(
        listening, expected,
        "a reviewed server transport file no longer listens; drop it from the list"
    );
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
