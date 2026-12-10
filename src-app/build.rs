#![allow(clippy::panic)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const EMBED_SIZE_LIMIT_BYTES: u64 = 908_288;
const RESUME_SIZE_LIMIT_BYTES: u64 = 524_288;
const CAPPED_TOGETHER: [&str; 2] = ["paneflow-shim", "paneflow-ai-hook"];
const RESUME_HELPER: &str = "paneflow-resume";
const EMBEDDED_HELPERS: [&str; 3] = ["paneflow-shim", "paneflow-ai-hook", RESUME_HELPER];
fn main() {
    println!("cargo:rerun-if-env-changed=PANEFLOW_SKIP_EMBED_BUILD");

    assert_ghostty_target_is_supported();

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-lib=framework=Metal");
    }

    let target = std::env::var("TARGET").expect("cargo always sets TARGET for build scripts");
    println!("cargo:rustc-env=PANEFLOW_TARGET_TRIPLE={target}");
    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");
    println!("cargo:rustc-env=PANEFLOW_BUILD_DATE={}", build_date());

    let manifest_dir = PathBuf::from(
        std::env::var("CARGO_MANIFEST_DIR")
            .expect("cargo always sets CARGO_MANIFEST_DIR for build scripts"),
    );
    let workspace_root = manifest_dir
        .parent()
        .expect("src-app manifest dir has a parent (the workspace root)")
        .to_path_buf();

    #[cfg(windows)]
    embed_windows_app_icon(&workspace_root);

    let embed_root = manifest_dir.join("target").join("embed").join("bin");
    let embed_dir = embed_root.join(&target);
    fs::create_dir_all(&embed_dir).unwrap_or_else(|e| {
        panic!(
            "US-008: cannot create embed staging dir {}: {e}",
            embed_dir.display()
        )
    });

    println!(
        "cargo:rerun-if-changed={}",
        workspace_root.join("crates/paneflow-shim").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        workspace_root.join("crates/paneflow-ai-hook").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        workspace_root.join("crates").join(RESUME_HELPER).display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        workspace_root.join("Cargo.toml").display()
    );
    let skip_nested_build =
        std::env::var_os("PANEFLOW_SKIP_EMBED_BUILD").is_some_and(|value| value == "1");
    if !skip_nested_build {
        stage_ai_hook_binaries(&workspace_root, &target, &embed_dir);
    } else {
        println!(
            "cargo:warning=PANEFLOW_SKIP_EMBED_BUILD=1 - assuming {} is already populated",
            embed_dir.display()
        );
    }

    enforce_embed_size_budget(&embed_dir);
}

fn build_date() -> String {
    let seconds = std::env::var("SOURCE_DATE_EPOCH")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs())
                .unwrap_or_default()
        });
    let days = i64::try_from(seconds / 86_400).unwrap_or_default();
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}")
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn stage_ai_hook_binaries(workspace_root: &Path, target: &str, embed_dir: &Path) {
    let nested_target_dir = workspace_root.join("target").join("embed-build");

    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let profile = "release-min";

    let mut cmd = Command::new(&cargo);
    cmd.current_dir(workspace_root)
        .arg("build")
        .arg("--locked")
        .arg("--profile")
        .arg(profile)
        .arg("--target")
        .arg(target)
        .arg("--target-dir")
        .arg(&nested_target_dir)
        .arg("-p")
        .arg("paneflow-shim")
        .arg("-p")
        .arg("paneflow-ai-hook")
        .arg("-p")
        .arg(RESUME_HELPER)
        .env_remove("CARGO_TARGET_DIR");

    let status = cmd
        .status()
        .unwrap_or_else(|e| panic!("US-008: failed to spawn nested cargo build: {e}"));
    if !status.success() {
        panic!(
            "US-008: nested `cargo build --locked --profile {profile} -p paneflow-shim -p paneflow-ai-hook -p {RESUME_HELPER} --target {target}` \
             failed with {status}. Re-run the outer build with verbose logging to see the child cargo output."
        );
    }

    let artifact_dir = nested_target_dir.join(target).join(profile);

    let bin_exe = if target.contains("windows") {
        ".exe"
    } else {
        ""
    };

    remove_retired_helpers(embed_dir, bin_exe);

    for bin in EMBEDDED_HELPERS {
        let src = artifact_dir.join(format!("{bin}{bin_exe}"));
        let dst = embed_dir.join(format!("{bin}{bin_exe}"));

        if !src.exists() {
            panic!(
                "US-008: expected nested build artifact {} is missing - \
                 did the child cargo build silently skip this binary?",
                src.display()
            );
        }
        fs::copy(&src, &dst).unwrap_or_else(|e| {
            panic!(
                "US-008: copy {} → {} failed: {e}",
                src.display(),
                dst.display()
            )
        });
    }
}

fn remove_retired_helpers(embed_dir: &Path, bin_exe: &str) {
    let iter = match fs::read_dir(embed_dir) {
        Ok(iter) => iter,
        Err(e) => panic!(
            "US-008: cannot read embed staging dir {}: {e}",
            embed_dir.display()
        ),
    };
    let staged: Vec<String> = EMBEDDED_HELPERS
        .iter()
        .map(|bin| format!("{bin}{bin_exe}"))
        .collect();
    for entry in iter.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if staged.contains(&name) || !entry.path().is_file() {
            continue;
        }
        fs::remove_file(entry.path()).unwrap_or_else(|e| {
            panic!(
                "US-012: cannot remove the retired helper {} from the embed staging dir: {e}",
                entry.path().display()
            )
        });
    }
}

fn enforce_embed_size_budget(embed_dir: &Path) {
    let mut total: u64 = 0;
    let mut resume: u64 = 0;
    let mut per_file: BTreeMap<String, u64> = BTreeMap::new();
    let iter = match fs::read_dir(embed_dir) {
        Ok(iter) => iter,
        Err(e) => panic!(
            "US-008: cannot read embed staging dir {}: {e}",
            embed_dir.display()
        ),
    };
    for entry in iter {
        let entry = entry
            .unwrap_or_else(|e| panic!("US-008: broken embed dir entry in {embed_dir:?}: {e}"));
        let metadata = entry
            .metadata()
            .unwrap_or_else(|e| panic!("US-008: cannot stat {}: {e}", entry.path().display()));
        if metadata.is_file() {
            let size = metadata.len();
            let name = entry.file_name().to_string_lossy().into_owned();
            let stem = name.strip_suffix(".exe").unwrap_or(&name);
            if CAPPED_TOGETHER.contains(&stem) {
                total = total.saturating_add(size);
            } else if stem == RESUME_HELPER {
                resume = size;
            }
            per_file.insert(name, size);
        }
    }

    if resume > RESUME_SIZE_LIMIT_BYTES {
        panic!(
            "EP-002: the embedded {RESUME_HELPER} is {resume} bytes, over its {RESUME_SIZE_LIMIT_BYTES}-byte cap.\n\
             Staging dir: {}\n\
             Shrink it via smaller deps or a tighter release-min profile, \
             or raise RESUME_SIZE_LIMIT_BYTES with a fresh measurement note.",
            embed_dir.display()
        );
    }

    if total > EMBED_SIZE_LIMIT_BYTES {
        let mut details = String::new();
        for (name, size) in &per_file {
            details.push_str(&format!("  {name}: {size} bytes\n"));
        }
        panic!(
            "US-008/EP-001: paneflow-shim and paneflow-ai-hook exceed their {EMBED_SIZE_LIMIT_BYTES}-byte combined cap ({total} bytes).\n\
             Staging dir: {}\n\
             Per-file:\n{details}\
             Shrink shim/ai-hook via smaller deps or a tighter release-min profile, \
             or raise EMBED_SIZE_LIMIT_BYTES with a fresh measurement note.",
            embed_dir.display()
        );
    }
}

fn assert_ghostty_target_is_supported() {
    let cfg = |key: &str| std::env::var(key).unwrap_or_default();
    let arch = cfg("CARGO_CFG_TARGET_ARCH");
    let supported = match cfg("CARGO_CFG_TARGET_OS").as_str() {
        "linux" => arch == "x86_64" || arch == "aarch64",
        "macos" => arch == "aarch64",
        "windows" => arch == "x86_64" && cfg("CARGO_CFG_TARGET_ENV") == "msvc",
        _ => false,
    };
    assert!(
        supported,
        "paneflow-app has no libghostty archive for target {}. Ghostty is the only terminal \
         backend, so this target cannot be built. Declare it in \
         native/libghostty/manifest.toml and produce its archive with the matching \
         scripts/build-libghostty-* recipe first.",
        std::env::var("TARGET").unwrap_or_else(|_| "<unknown>".to_owned())
    );
}

#[cfg(windows)]
fn embed_windows_app_icon(workspace_root: &Path) {
    let icon = workspace_root.join("assets").join("PaneFlow.ico");
    let Some(icon_str) = icon.to_str() else {
        println!(
            "cargo:warning=winresource: icon path {} is not valid UTF-8; skipping exe icon embed",
            icon.display()
        );
        return;
    };
    if !icon.exists() {
        println!("cargo:warning=winresource: {icon_str} not found; skipping exe icon embed");
        return;
    }
    println!("cargo:rerun-if-changed={icon_str}");
    let mut res = winresource::WindowsResource::new();
    res.set_icon(icon_str);
    if let Err(e) = res.compile() {
        println!(
            "cargo:warning=winresource: failed to embed {icon_str} into paneflow.exe ({e}); \
             the exe will use the default Windows icon"
        );
    }
}
