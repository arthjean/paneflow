use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

const COMMIT_ENV: &str = "PANEFLOW_SOURCE_COMMIT";
const DATE_ENV: &str = "SOURCE_DATE_EPOCH";

fn git(arguments: &[&str]) -> Option<String> {
    let output = Command::new("git").args(arguments).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=src");
    println!("cargo::rerun-if-env-changed={COMMIT_ENV}");
    println!("cargo::rerun-if-env-changed={DATE_ENV}");
    if let Some(moves) = git(&["rev-parse", "--git-path", "logs/HEAD"])
        && Path::new(&moves).exists()
    {
        println!("cargo::rerun-if-changed={moves}");
    }
    let commit = std::env::var(COMMIT_ENV)
        .ok()
        .or_else(|| git(&["rev-parse", "HEAD"]));
    println!(
        "cargo::rustc-env=PANEFLOW_BUILD_COMMIT={}",
        commit.unwrap_or_default()
    );
    let release = std::env::var("PROFILE").is_ok_and(|profile| profile == "release");
    let dirty = release
        .then(|| git(&["status", "--porcelain", "--untracked-files=no"]))
        .flatten()
        .map(|changes| (!changes.is_empty()).to_string());
    println!(
        "cargo::rustc-env=PANEFLOW_BUILD_DIRTY={}",
        dirty.unwrap_or_default()
    );
    let built_at = std::env::var(DATE_ENV).ok().unwrap_or_else(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or_else(|_| String::new(), |elapsed| elapsed.as_secs().to_string())
    });
    println!("cargo::rustc-env=PANEFLOW_BUILD_TIME={built_at}");
}
