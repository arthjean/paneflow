use std::time::Instant;

use super::*;
use crate::fixture::{self, WatchedShare};
use crate::status::{StatusOptions, StatusScope, UntrackedFiles};

const REASON: &str = "which is on a network share: move the file";

struct Bench {
    dir: tempfile::TempDir,
}

impl Bench {
    fn new() -> Self {
        let bench = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        fixture::committed_repo(&bench.repo(), &[("a.txt", "a\n")]);
        bench
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn repo(&self) -> PathBuf {
        self.at("repo")
    }

    fn is_served_as_a_share(&self) -> bool {
        let served = std::fs::read_dir(as_a_share(&self.repo())).is_ok();
        if !served {
            eprintln!("skipped: this computer does not serve its drives over loopback");
        }
        served
    }

    fn use_settings(&self, settings: &[(&str, String)]) {
        let settings = settings
            .iter()
            .map(|(key, value)| ((*key).to_string(), value.clone()))
            .collect();
        crate::directory_env::publish(vec![(self.at(""), settings)]);
    }
}

fn as_a_share(path: &Path) -> String {
    let path = path.to_str().unwrap().replace('\\', "/");
    let (drive, below) = path.split_once(":/").unwrap();
    format!("//127.0.0.1/{drive}$/{below}")
}

fn write(folder: &Path, name: &str, content: &str) {
    let file = folder.join(name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, content).unwrap();
}

fn status(repo: &Path) -> Result<(), String> {
    let options = StatusOptions {
        untracked: UntrackedFiles::All,
        ignore_submodules: None,
        scope: StatusScope::Repository,
        output_cap: 1 << 20,
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    crate::status::status(repo, &options, deadline).map(drop)
}

fn diff(repo: &Path) -> Result<(), String> {
    let mut diff = git(GitProfile::Probe, ["diff", "--stat"]);
    diff.current_dir(repo);
    crate::command::run(diff, Duration::from_secs(30), 1 << 20)
        .map(drop)
        .map_err(|error| error.to_string())
}

#[test]
fn git_visits_a_share_the_repository_names_unless_its_thread_refuses_them() {
    let share = WatchedShare::open();
    if !share.this_computer_serves_it() {
        eprintln!("skipped: this computer does not serve its own shares");
        return;
    }
    let bench = Bench::new();
    let config = bench.repo().join(".git/config");
    let settings = std::fs::read_to_string(&config).unwrap();
    let settings = format!("{settings}[include]\n\tpath = {}\n", share.path());
    std::fs::write(config, settings).unwrap();

    let allowed = share.visits_during(|| drop(status(&bench.repo())));
    let refused = share.visits_during(|| {
        let _refused = refuse_indirect_shares(&bench.repo()).unwrap();
        let _ = status(&bench.repo());
    });

    assert!(allowed > 0);
    assert_eq!(refused, 0);
}

#[test]
fn settings_kept_on_a_share_are_named_when_shares_are_refused() {
    let bench = Bench::new();
    if !bench.is_served_as_a_share() {
        return;
    }
    let kept = bench.at("company");
    write(&kept, "gitconfig", "[user]\n\tname = Of the share\n");
    write(&kept, "ignore", "private.local\n");
    let share = as_a_share(&kept);
    let global = |file: String| vec![("GIT_CONFIG_GLOBAL", file)];
    let naming = |name: &str, content: String| {
        write(&bench.at("named"), name, &content);
        global(bench.at("named").join(name).display().to_string())
    };
    let include = |file: &str| format!("[include]\n\tpath = {share}/{file}\n");
    let core = |key: &str, file: &str| format!("[core]\n\t{key} = {share}/{file}\n");

    for (settings, file) in [
        (global(format!("{share}/gitconfig")), "gitconfig"),
        (vec![("XDG_CONFIG_HOME", share.clone())], r"git\ignore"),
        (naming("include", include("gitconfig")), "gitconfig"),
        (naming("missing", include("none")), "none"),
        (naming("rules", core("excludesFile", "ignore")), "ignore"),
        (naming("marks", core("attributesFile", "marks")), "marks"),
    ] {
        bench.use_settings(&settings);
        status(&bench.repo()).unwrap();
        let _refused = refuse_indirect_shares(&bench.repo()).unwrap();
        for (asked, refusal) in [
            ("status", status(&bench.repo())),
            ("diff", diff(&bench.repo())),
        ] {
            let refusal = refusal.err().unwrap_or_default();
            assert!(
                refusal.contains(REASON) && refusal.replace('/', r"\").contains(file),
                "{asked}, {settings:?}: {refusal:?}"
            );
        }
    }
}

#[test]
fn a_home_on_a_share_is_refused_however_it_is_named() {
    let bench = Bench::new();
    if !bench.is_served_as_a_share() {
        return;
    }
    let home = as_a_share(&bench.at("company"));
    let (computer, folder) = home.split_at(home.find("$/").map(|at| at - 2).unwrap());
    let _refused = refuse_indirect_shares(&bench.repo()).unwrap();

    for named_by in [
        vec![("HOME", home.as_str())],
        vec![("HOMEDRIVE", computer), ("HOMEPATH", folder)],
    ] {
        let mut command = git(GitProfile::Probe, ["status"]);
        command
            .current_dir(bench.repo())
            .env_remove("GIT_CONFIG_GLOBAL")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("HOME")
            .envs(named_by.iter().copied());
        let refusal = crate::command::run(command, Duration::from_secs(30), 1 << 20)
            .map(drop)
            .unwrap_err()
            .to_string();
        assert!(refusal.contains(REASON), "{named_by:?}: {refusal}");
    }
}

#[test]
fn a_file_missing_on_a_local_drive_is_skipped_as_git_does() {
    let bench = Bench::new();
    let missing = bench.at("none").display().to_string().replace('\\', "/");
    let settings = format!(
        "[include]\n\tpath = {missing}\n[core]\n\texcludesFile = {missing}\n\
         \tattributesFile = {missing}\n"
    );
    write(&bench.at(""), "settings", &settings);
    let file = bench.at("settings").display().to_string();
    bench.use_settings(&[("GIT_CONFIG_GLOBAL", file)]);
    let _refused = refuse_indirect_shares(&bench.repo()).unwrap();

    status(&bench.repo()).unwrap();
    diff(&bench.repo()).unwrap();
}
