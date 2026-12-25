use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::cli_headless::{command, configured_home};
use crate::support::ServerProcess;

const SETTLE: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy)]
enum Shell {
    Bash,
    #[cfg(windows)]
    PowerShell,
}

const SHELLS: &[Shell] = &[
    Shell::Bash,
    #[cfg(windows)]
    Shell::PowerShell,
];

fn bash() -> PathBuf {
    if !cfg!(windows) {
        return "bash".into();
    }
    let core = paneflow_git::fixture::run(&std::env::temp_dir(), &["--exec-path"]);
    Path::new(core.trim())
        .ancestors()
        .map(|folder| folder.join("bin").join("bash.exe"))
        .find(|bash| bash.is_file())
        .expect("Git for Windows brings bash")
}

impl Shell {
    fn typed(self, home: &Path, lines: &[String]) -> (Vec<String>, String) {
        let program = crate::paneflow_executable();
        let (mut shell, script) = match self {
            Self::Bash => {
                let mut shell = Command::new(bash());
                shell.args(["--noprofile", "--norc"]);
                let program = program.replace('\\', "/");
                let typed: String = lines
                    .iter()
                    .map(|line| format!("{line}\necho \"exit $?\"\n"))
                    .collect();
                (
                    shell,
                    format!("paneflow() {{ '{program}' \"$@\"; }}\n{typed}"),
                )
            }
            #[cfg(windows)]
            Self::PowerShell => {
                let mut shell = Command::new("powershell.exe");
                shell.args(["-NoLogo", "-NoProfile", "-Command", "-"]);
                let typed: String = lines
                    .iter()
                    .map(|line| format!("{line}\n\"exit $LASTEXITCODE\"\n"))
                    .collect();
                (shell, format!("Set-Alias paneflow '{program}'\n{typed}"))
            }
        };
        let mut shell_env = command(home, &[]);
        for (key, value) in shell_env.env_remove("PANEFLOW_SERVER").get_envs() {
            match value {
                Some(value) => shell.env(key, value),
                None => shell.env_remove(key),
            };
        }
        let mut child = shell
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|error| panic!("{self:?}: {error}"));
        child
            .stdin
            .take()
            .unwrap()
            .write_all(script.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        let printed = String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(|line| line.trim().to_owned())
            .collect();
        (
            printed,
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }
}

fn paneflow(home: &Path, args: &[&str]) -> String {
    let output = command(home, args).output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        output.status.success(),
        "paneflow {args:?}: {text}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    text
}

fn answer(home: &Path, args: &[&str]) -> Value {
    serde_json::from_str(&paneflow(home, args)).unwrap()
}

struct Places {
    _server: ServerProcess,
    home: tempfile::TempDir,
    _work: tempfile::TempDir,
    api: u64,
    web: u64,
    first_tab: u64,
    second_tab: u64,
    server: u64,
    tests: u64,
    session: String,
    folder: String,
    web_surface: u64,
    web_folder: String,
}

impl Places {
    fn new() -> Self {
        let home = configured_home(json!({}));
        let work = tempfile::tempdir().unwrap();
        let server = ServerProcess::start(home.path());
        for name in ["api", "web"] {
            std::fs::create_dir(work.path().join(name)).unwrap();
            let folder = work.path().join(name).display().to_string();
            paneflow(home.path(), &["new", "--name", name, "--cwd", &folder]);
        }
        let listed = answer(home.path(), &["ls", "--scope", "all"]);
        let row = |title: &str| {
            listed["surfaces"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["workspace_title"] == title)
                .unwrap()
                .clone()
        };
        let (api, web) = (row("api"), row("web"));
        let folder = api["cwd"].as_str().unwrap().to_owned();
        let number = |value: &Value| value.as_u64().unwrap();
        let call = |method: &str, params: Value| {
            answer(
                home.path(),
                &["api", "call", method, "--args", &params.to_string()],
            )
        };
        paneflow(home.path(), &["select", "api"]);
        let first = number(&api["surface_id"]);
        let split = answer(
            home.path(),
            &["split", "v", "--target", &format!("surface:{first}")],
        );
        let second = number(&split["surface_id"]);
        for (surface, name) in [
            (first, "server"),
            (second, "tests"),
            (number(&web["surface_id"]), "tests"),
        ] {
            call(
                "surface.rename",
                json!({"surface_id": surface, "name": name}),
            );
        }
        let workspace = number(&api["workspace_id"]);
        call(
            "layout.apply",
            json!({"ops": [{"op": "open_tab", "workspace": workspace, "fill_empty_active": false,
                "focus": false, "tab": {"id": 1u64 << 52, "name": "logs", "worktree": null, "root": null}}]}),
        );
        let view = call("workspace.view", json!({"workspace_id": workspace}));
        let second_tab = number(&view["tabs"][1]["tab_id"]);
        Self {
            api: workspace,
            web: number(&web["workspace_id"]),
            first_tab: number(&api["tab_id"]),
            second_tab,
            server: first,
            tests: second,
            session: api["session"].as_str().unwrap().to_owned(),
            folder,
            web_surface: number(&web["surface_id"]),
            web_folder: web["cwd"].as_str().unwrap().to_owned(),
            home,
            _work: work,
            _server: server,
        }
    }
}

fn run_an_agent(places: &Places) -> String {
    let home = places.home.path();
    let agent = home.join("claude.exe");
    let line = if cfg!(windows) {
        std::fs::copy(std::env::var_os("ComSpec").unwrap(), &agent).unwrap();
        format!("\"{}\" /Q /K", agent.display())
    } else {
        "bash -c 'exec -a claude bash --norc'".to_owned()
    };
    for surface in [places.server, places.web_surface] {
        let target = format!("surface:{surface}");
        paneflow(home, &["send", &target, &line, "--submit"]);
    }
    let deadline = Instant::now() + SETTLE;
    loop {
        let listed = answer(home, &["ls", "--scope", "all"]);
        let rows = listed["surfaces"].as_array().unwrap();
        let known: Vec<&str> = [places.server, places.web_surface]
            .into_iter()
            .filter_map(|surface| rows.iter().find(|row| row["surface_id"] == surface))
            .filter_map(|row| row["cmd"].as_str())
            .collect();
        if let [here, there] = known[..]
            && here == there
        {
            return here.to_owned();
        }
        assert!(Instant::now() < deadline, "{listed}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn every_form_typed_in_a_real_shell_names_its_target_here_and_on_another_server() {
    let places = Places::new();
    let agent = run_an_agent(&places);
    let elsewhere = configured_home(json!({}));
    let url = paneflow_home::server_url(&paneflow_home::host_endpoint_path(places.home.path()));
    let Places {
        api,
        web,
        first_tab,
        second_tab,
        server,
        tests,
        web_surface,
        ..
    } = places;
    let session = &places.session;
    let digits = session.replace('-', "");
    let end = (12..=32)
        .map(|length| &digits[digits.len() - length..])
        .find(|end| end.contains(|digit: char| digit.is_ascii_alphabetic()))
        .unwrap();
    let in_first = format!("--kind surface --workspace api --tab {first_tab}");
    let forms = [
        (
            format!("--kind workspace {api}"),
            format!("workspace:{api}"),
        ),
        (format!("workspace:{web}"), format!("workspace:{web}")),
        ("--kind workspace WEB".into(), format!("workspace:{web}")),
        (
            "--kind workspace position:1".into(),
            format!("workspace:{api}"),
        ),
        (format!("{second_tab}"), format!("tab:{second_tab}")),
        (format!("tab:{first_tab}"), format!("tab:{first_tab}")),
        ("logs".into(), format!("tab:{second_tab}")),
        (
            "--kind tab --workspace api position:1".into(),
            format!("tab:{first_tab}"),
        ),
        (format!("{tests}"), format!("surface:{tests}")),
        (format!("surface:{server}"), format!("surface:{server}")),
        ("server".into(), format!("surface:{server}")),
        (format!("{in_first} position:2"), format!("surface:{tests}")),
        (format!("session:{session}"), format!("surface:{server}")),
        (format!("--kind surface {end}"), format!("surface:{server}")),
        (
            format!("'cwd:{}'", places.web_folder),
            format!("surface:{web_surface}"),
        ),
        (
            format!("--kind surface --workspace web cmdline:{agent}"),
            format!("surface:{web_surface}"),
        ),
    ];
    let check = |shell: Shell, home: &Path, server: &str| {
        let lines: Vec<String> = forms
            .iter()
            .map(|(typed, _)| format!("paneflow {server}resolve {typed}"))
            .collect();
        let expected: Vec<&str> = forms
            .iter()
            .flat_map(|(_, expected)| [expected.as_str(), "exit 0"])
            .collect();
        let (printed, said) = shell.typed(home, &lines);
        assert_eq!(printed, expected, "{shell:?} {lines:#?}: {said}");
        for (typed, expected) in [
            ("status nothing-here".to_owned(), vec!["no pane matches"]),
            ("resolve position:99".into(), vec!["(not_found)"]),
            ("resolve workspace:999999".into(), vec!["(not_found)"]),
            (
                "status --json tests".into(),
                vec!["ambiguous", "tab 1 of api", "tab 1 of web"],
            ),
            (
                format!("resolve --kind surface --all cmdline:{agent}"),
                vec!["ambiguous", "(server)", "tab 1 of web"],
            ),
            (
                format!("resolve {in_first} 'cwd:{}'", places.folder),
                vec!["ambiguous", "(server)", "(tests)"],
            ),
        ] {
            let line = format!("paneflow {server}{typed}");
            let (printed, said) = shell.typed(home, std::slice::from_ref(&line));
            assert_eq!(printed, ["exit 3"], "{shell:?} {line}: {said}");
            for part in expected {
                assert!(said.contains(part), "{shell:?} {line}: {said}");
            }
        }
    };
    let remote = format!("-S {url} ");
    std::thread::scope(|scope| {
        for shell in SHELLS {
            scope.spawn(|| check(*shell, places.home.path(), ""));
            scope.spawn(|| check(*shell, elsewhere.path(), &remote));
        }
    });
}

#[test]
fn a_pane_finds_its_own_workspace_before_the_one_shown() {
    let places = Places::new();
    let home = places.home.path();
    let program = crate::paneflow_executable();
    let found = home.join("found.txt");
    let surface = format!("surface:{}", places.web_surface);
    let line = format!(
        "\"{program}\" resolve --kind surface tests position:1 > \"{}\"",
        found.display()
    );
    paneflow(home, &["send", &surface, &line, "--submit"]);
    let deadline = Instant::now() + SETTLE;
    let told = loop {
        let told = std::fs::read_to_string(&found).unwrap_or_default();
        if told.lines().count() == 2 {
            break told;
        }
        let shown = paneflow(home, &["read", &surface]);
        assert!(Instant::now() < deadline, "{told}: {shown}");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(
        told.lines().collect::<Vec<_>>(),
        [surface.as_str(), surface.as_str()]
    );
}

fn typed(home: &Path, args: &[&str]) -> (i32, String) {
    let output = command(home, args).output().unwrap();
    (
        output.status.code().unwrap(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn a_number_left_by_a_closed_pane_reaches_no_other_pane() {
    let places = Places::new();
    let home = places.home.path();
    let gone = places.tests.to_string();
    let named = format!("surface:{}", places.server);
    let rename = json!({"surface_id": places.server, "name": format!("{gone}00 rows")});
    paneflow(
        home,
        &[
            "api",
            "call",
            "surface.rename",
            "--args",
            &rename.to_string(),
        ],
    );
    paneflow(home, &["surface", "close", &gone]);
    for args in [
        &["send", &gone, "typed-for-the-closed-pane"][..],
        &["surface", "close", &gone],
        &["focus", &gone],
        &["read", &gone],
    ] {
        let (code, said) = typed(home, args);
        assert_eq!(code, 3, "{args:?}: {said}");
    }
    let shown = paneflow(home, &["read", &named]);
    assert!(!shown.contains("typed-for-the-closed-pane"), "{shown}");

    let listed = answer(home, &["ls", "--scope", "all"]);
    let rows = listed["surfaces"].as_array().unwrap();
    let mut queries: Vec<String> = (0..40).map(|number| number.to_string()).collect();
    queries.extend(
        rows.iter()
            .map(|row| row["name"].as_str().unwrap().to_owned()),
    );
    let mut args = vec!["resolve", "--kind", "surface", "--all", "--json"];
    args.extend(queries.iter().map(String::as_str));
    let output = command(home, &args).output().unwrap();
    let resolved: Value = serde_json::from_slice(&output.stdout).unwrap();
    let results = resolved["results"].as_array().unwrap();
    assert_eq!(results.len(), queries.len());
    for result in results
        .iter()
        .filter(|result| result["status"] == "resolved")
    {
        let target = &result["target"];
        let row = rows
            .iter()
            .find(|row| row["session"] == target["session"])
            .unwrap();
        let query = result["query"].as_str().unwrap();
        assert!(
            row["name"] == query || query.parse::<u64>().is_ok_and(|id| row["surface_id"] == id),
            "{query} reached {row}"
        );
    }
}

#[test]
fn a_number_shown_in_a_scoped_list_reaches_no_other_session() {
    let places = Places::new();
    let home = places.home.path();
    let known = answer(
        home,
        &[
            "api",
            "call",
            "session.inspect",
            "--args",
            &json!({"session": places.session}).to_string(),
        ],
    );
    let workspace = known["manifest"]["workspace"]
        .as_str()
        .or_else(|| known["workspace"].as_str())
        .unwrap_or_else(|| panic!("no workspace: {known}"))
        .to_owned();
    let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
    for index in 0..12 {
        let mut params = json!({"cwd": home, "shell": shell, "title": format!("alone{index}")});
        if index % 3 == 0 {
            params["workspace"] = json!(workspace);
        }
        paneflow(
            home,
            &[
                "api",
                "call",
                "session.create",
                "--args",
                &params.to_string(),
            ],
        );
    }
    let program = crate::paneflow_executable();
    let (list, done) = (home.join("list.json"), home.join("done.txt"));
    let mut lines = vec![format!(
        "\"{program}\" ls --scope workspace > \"{}\"",
        list.display()
    )];
    let numbers = 1..=16;
    for number in numbers.clone() {
        lines.push(format!(
            "\"{program}\" send {number} mark-{number}- --scope workspace"
        ));
    }
    lines.push(format!("echo done > \"{}\"", done.display()));
    let (script, run) = if cfg!(windows) {
        let script = home.join("typed.cmd");
        let run = format!("\"{}\"", script.display());
        (script, run)
    } else {
        let script = home.join("typed.sh");
        let run = format!("sh \"{}\"", script.display());
        (script, run)
    };
    std::fs::write(&script, format!("{}\n", lines.join("\n"))).unwrap();
    let caller = format!("surface:{}", places.server);
    paneflow(home, &["send", &caller, &run, "--submit"]);
    let deadline = Instant::now() + SETTLE;
    while !done.exists() {
        assert!(
            Instant::now() < deadline,
            "{}",
            paneflow(home, &["read", &caller])
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let shown: Value = serde_json::from_slice(&std::fs::read(&list).unwrap()).unwrap();
    let everything = answer(home, &["ls", "--scope", "all"]);
    for row in everything["surfaces"].as_array().unwrap() {
        if row["surface_id"] == places.server {
            continue;
        }
        let session = row["session"].as_str().unwrap();
        let text = paneflow(home, &["read", &format!("session:{session}")]);
        for number in numbers.clone() {
            if !text.contains(&format!("mark-{number}-")) {
                continue;
            }
            let numbered: Vec<&Value> = shown["surfaces"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| row["surface_id"] == number)
                .collect();
            assert!(
                numbered.len() == 1 && numbered[0]["session"] == session,
                "{number} wrote to {row}, the list shows {numbered:?}"
            );
        }
    }
}
