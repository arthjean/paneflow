#![allow(clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

const PLATFORM_STATE_DIRS: &[&str] = &[
    "config_dir",
    "config_local_dir",
    "cache_dir",
    "data_dir",
    "data_local_dir",
    "state_dir",
    "preference_dir",
];

const ALLOWED_FILES: &[&str] = &[
    "crates/paneflow-home/src/lib.rs",
    "crates/paneflow-home/src/endpoint.rs",
    "crates/paneflow-agent-integrations/src/legacy_mcp.rs",
    "crates/paneflow-browser-host/tests/profiles.rs",
    "src-app/src/app_icon/shortcut.rs",
    "src-app/src/runtime_paths.rs",
];

const SKIPPED_DIRECTORIES: &[&str] = &["target", "vendor", "node_modules"];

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
        } else if name.ends_with(".rs") {
            sources.push(path);
        }
    }
}

fn platform_state_lookups(source: &str) -> Vec<String> {
    PLATFORM_STATE_DIRS
        .iter()
        .map(|name| format!("dirs::{name}("))
        .filter(|call| source.contains(call.as_str()))
        .collect()
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .expect("every source sits under the repository root")
        .to_string_lossy()
        .replace('\\', "/")
}

#[test]
fn only_reviewed_files_resolve_a_platform_state_directory() {
    let root = repository_root();
    let mut sources = Vec::new();
    rust_sources(&root.join("crates"), &mut sources);
    rust_sources(&root.join("src-app"), &mut sources);
    let mut matched_allowed = 0;
    let mut offenders = Vec::new();
    for path in &sources {
        let text = std::fs::read_to_string(path)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
        let lookups = platform_state_lookups(&text);
        if lookups.is_empty() {
            continue;
        }
        let file = relative(&root, path);
        if ALLOWED_FILES.contains(&file.as_str()) {
            matched_allowed += 1;
        } else {
            offenders.push(format!("{file}: {}", lookups.join(", ")));
        }
    }
    assert!(
        matched_allowed > 0,
        "no allowed file resolves a platform directory, so the scan matched nothing"
    );
    assert!(
        offenders.is_empty(),
        "Paneflow's state lives under paneflow_home (RULES.md R1.5). Resolve it through \
         paneflow_home, or add the file to ALLOWED_FILES if it reads another tool's \
         directory:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn every_allowed_file_still_exists() {
    let root = repository_root();
    for file in ALLOWED_FILES {
        assert!(
            root.join(file).is_file(),
            "{file} is in ALLOWED_FILES but no longer exists: remove it"
        );
    }
}

#[test]
fn the_lookup_matcher_finds_a_platform_directory_call() {
    let call = ["dirs", "::", "data_local_dir", "()"].concat();
    assert_eq!(platform_state_lookups(&call), [&call[..call.len() - 1]]);
    assert!(platform_state_lookups("paneflow_home::cache_dir()").is_empty());
}
