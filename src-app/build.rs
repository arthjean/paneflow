#![allow(clippy::panic)]

#[cfg(windows)]
#[path = "src/app_icon/ico.rs"]
mod ico;
#[cfg(windows)]
#[path = "src/app_icon/resources.rs"]
mod resources;
#[cfg(windows)]
use std::path::Path;
use std::path::PathBuf;

fn main() {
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

    println!(
        "cargo:rerun-if-changed={}",
        workspace_root.join("Cargo.toml").display()
    );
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
    let output = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo build directory"));
    let assets = workspace_root.join("src-app/assets/icons/app");
    for (slug, id) in resources::ICONS {
        let images = ico::SIZES.map(|size| {
            let path = assets.join(format!("{slug}-{size}.png"));
            println!("cargo:rerun-if-changed={}", path.display());
            let bytes = std::fs::read(path).expect("app icon asset");
            image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
                .expect("valid icon PNG")
                .into_rgba8()
        });
        let path = output.join(format!("{slug}.ico"));
        std::fs::write(&path, ico::encode(&images).expect("valid icon sizes"))
            .expect("write icon resource");
        res.set_icon_with_id(
            path.to_str().expect("UTF-8 build directory"),
            &id.to_string(),
        );
    }
    if let Err(e) = res.compile() {
        println!(
            "cargo:warning=winresource: failed to embed {icon_str} into paneflow.exe ({e}); \
             the exe will use the default Windows icon"
        );
    }
}
