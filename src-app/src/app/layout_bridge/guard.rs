use std::path::{Path, PathBuf};

const PROJECTION_MODULE: &str = "app/layout_bridge/";

fn rust_sources(root: &Path) -> Vec<(String, String)> {
    let mut sources = Vec::new();
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let text = std::fs::read_to_string(&path)
                .unwrap()
                .replace("\r\n", "\n");
            sources.push((rel, text));
        }
    }
    sources
}

fn layout_write_patterns() -> regex::RegexSet {
    regex::RegexSet::new([
        r"\.(root|saved_layout|floating|floating_zoomed)\s*=[^=]",
        r"\.(root|saved_layout|floating|floating_zoomed)\s*\.\s*(take|replace|insert|get_or_insert|get_or_insert_with|as_mut|as_deref_mut)\s*\(",
        r"&mut\s+[A-Za-z_][A-Za-z0-9_.()\[\]]*\.(root|saved_layout|floating|floating_zoomed)\b",
        r"mem::(take|replace|swap)\s*\([^)]*\.(root|saved_layout|floating|floating_zoomed)\b",
    ])
    .unwrap()
}

fn layout_writes(patterns: &regex::RegexSet, text: &str) -> Vec<usize> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| patterns.is_match(line))
        .map(|(idx, _)| idx + 1)
        .collect()
}

#[test]
fn only_the_projection_module_writes_a_tab_layout() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let patterns = layout_write_patterns();
    let violations: Vec<String> = rust_sources(&root)
        .into_iter()
        .filter(|(rel, _)| !rel.starts_with(PROJECTION_MODULE))
        .flat_map(|(rel, text)| {
            layout_writes(&patterns, &text)
                .into_iter()
                .map(move |line| format!("{rel}:{line}"))
        })
        .collect();
    assert!(
        violations.is_empty(),
        "a tab's tiled or floating layout is written outside {PROJECTION_MODULE}: {violations:?}"
    );
}
