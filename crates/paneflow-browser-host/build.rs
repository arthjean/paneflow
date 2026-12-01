use std::path::Path;

fn main() {
    println!("cargo::rerun-if-env-changed=DEP_CEF_DLL_WRAPPER_CEF_DIR");
    let Some(sdk) = std::env::var_os("DEP_CEF_DLL_WRAPPER_CEF_DIR") else {
        eprintln!(
            "the cef-dll-sys build reported no CEF directory: run scripts/fetch-cef.sh, which places and unpacks the pinned CEF archive under native/cef/"
        );
        std::process::exit(1);
    };
    let sdk = Path::new(&sdk);
    if !sdk.join("archive.json").is_file() {
        eprintln!(
            "{} is not an unpacked CEF archive: run scripts/fetch-cef.sh",
            sdk.display()
        );
        std::process::exit(1);
    }
    println!("cargo::rustc-env=PANEFLOW_CEF_SDK_DIR={}", sdk.display());
    let archive = sdk.join("archive.json");
    println!("cargo::rerun-if-changed={}", archive.display());
    let sha1 = std::fs::read_to_string(&archive)
        .ok()
        .and_then(|text| {
            text.lines().find_map(|line| {
                let value = line.trim().strip_prefix("\"sha1\":")?;
                Some(
                    value
                        .trim()
                        .trim_end_matches(',')
                        .trim_matches('"')
                        .to_string(),
                )
            })
        })
        .filter(|sha1| sha1.len() == 40 && sha1.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let Some(sha1) = sha1 else {
        eprintln!(
            "{} names no archive SHA-1: run scripts/fetch-cef.sh",
            archive.display()
        );
        std::process::exit(1);
    };
    println!("cargo::rustc-env=PANEFLOW_CEF_ARCHIVE_SHA1={sha1}");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo::rustc-link-arg=-Wl,-rpath,$ORIGIN");
        println!("cargo::rustc-link-arg=-Wl,-rpath,{}", sdk.display());
    }
}
