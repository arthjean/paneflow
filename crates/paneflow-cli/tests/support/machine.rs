use std::io::{BufRead as _, Write as _};
use std::path::PathBuf;

use serde_json::{Value, json};

pub const SHELL: &str = "sh";

struct Machine {
    file: PathBuf,
    state: Value,
}

impl Machine {
    fn read(file: PathBuf) -> Self {
        let state = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        Self { file, state }
    }

    fn text(&self, key: &str) -> String {
        self.state[key].as_str().unwrap_or_default().to_owned()
    }

    fn set(&mut self, key: &str, value: Value) {
        self.state[key] = value;
        std::fs::write(&self.file, self.state.to_string()).unwrap();
    }

    fn begin(&mut self, step: &str) {
        let mut steps = self.state["steps"].as_array().cloned().unwrap_or_default();
        steps.push(step.into());
        self.set("steps", steps.into());
        self.cut_at(&format!("before {step}"));
    }

    fn cut_at(&mut self, moment: &str) {
        if self.text("cut") == moment {
            self.set("cut", Value::Null);
            std::process::exit(255);
        }
    }

    fn program(&self) -> &'static str {
        if self.text("owner") == "package" {
            "/usr/bin/paneflow"
        } else {
            "/home/dev/.local/bin/paneflow"
        }
    }

    fn status(&self) -> Value {
        let mut status = json!({});
        if self.state["running"].is_string() {
            status = json!({
                "version": self.state["running"],
                "session_count": self.state["programs"].as_u64().unwrap_or(0),
            });
        }
        if self.state["service"] == json!(true) {
            let lingers = self.state["lingers"] == json!(true);
            status["service"] = json!({
                "starts_at": if lingers { "boot" } else { "login" },
                "boot_refused": (!lingers).then(|| json!({"reason": "off"})),
                "program_missing": false,
            });
        }
        status
    }

    fn installs(&mut self, script: &str) -> (i32, String) {
        let owner = if script.contains("'--package'") {
            "package"
        } else {
            "account"
        };
        let (installed, latest) = (self.text("installed"), self.text("latest"));
        if script.contains("'--check'") {
            self.begin("check");
            let mirror = script.contains("'--base-url' 'https://mirror.example/pf'");
            let release = script.contains("'--version' '1.2.3'");
            self.set("mirrored_release", (mirror && release).into());
            if let Some(refusal) = self.state["refusal"].as_str() {
                return (1, format!("paneflow: {refusal}"));
            }
            if installed.is_empty() && self.text("owner") != "application" {
                self.set("owner", owner.into());
            }
            let action = if installed == latest {
                "none"
            } else {
                "install"
            };
            return (
                0,
                format!(
                    "owner={}\nprogram={}\ninstalled={installed}\nversion={latest}\naction={action}",
                    self.text("owner"),
                    self.program()
                ),
            );
        }
        self.begin(&format!("install {owner}"));
        assert!(script.contains(&format!("'--version' '{latest}'")));
        assert!(script.contains(&format!("'--replaces' '{installed}'")));
        self.set("installed", latest.clone().into());
        self.cut_at("after install");
        let hostile = "\u{1b}]0;owned\u{7}\u{1b}[2J";
        (
            0,
            format!("{hostile}Paneflow server {latest} is installed."),
        )
    }

    fn answers(&mut self, script: &str) -> (i32, String) {
        if script.contains("paneflow-server-install '") {
            return self.installs(script);
        }
        if script.contains("server install --help") {
            return (0, self.text("help"));
        }
        if script.contains("fact system") {
            self.begin("probe");
            let fact = |key: &str| format!("{key}={}\n", self.text(key));
            return (
                0,
                ["system", "account", "systemd", "sudo"].map(fact).concat(),
            );
        }
        if script.contains("dial-stdio") {
            self.begin("reach");
            return (0, "noise\npaneflow-dial-stdio/1".into());
        }
        if script.contains("server status") {
            return (0, self.status().to_string());
        }
        if script.contains("--version") {
            return (0, format!("paneflow {}", self.text("installed")));
        }
        if script.contains("enable-linger") {
            self.begin("linger");
            self.set("lingers", true.into());
            return (0, String::new());
        }
        if script.contains("server stop --if-idle") || script.contains("server restart") {
            self.begin("restart");
            self.set("running", self.text("installed").into());
            return (0, String::new());
        }
        if script.contains("server install") {
            self.begin("service");
            self.set("service", true.into());
            self.cut_at("after service");
            self.set("running", self.text("installed").into());
            return (0, "Started the server.".into());
        }
        if script.contains("host start") {
            self.begin("start");
            self.set("running", self.text("installed").into());
            return (0, String::new());
        }
        (127, format!("unexpected: {script}"))
    }
}

pub fn serve(file: PathBuf) -> ! {
    let mut machine = Machine::read(file);
    if machine.text("system") == "Windows" {
        eprintln!("'sh' is not recognized as an internal or external command");
        std::process::exit(1);
    }
    let mut lines = std::io::stdin().lock().lines();
    let greeting = lines.next().unwrap().unwrap();
    let start = greeting.find("'paneflow-").unwrap() + 1;
    let mark = greeting[start..].split('\'').next().unwrap().to_owned();
    println!("Last login: yesterday\n\n{mark}");
    let end = format!("printf '\\n%s %s\\n' '{mark}'");
    let mut script = String::new();
    while let Some(Ok(line)) = lines.next() {
        if line.starts_with(&end) {
            let (status, said) = machine.answers(&std::mem::take(&mut script));
            println!("{said}\n\n{mark} {status}");
            std::io::stdout().flush().unwrap();
        } else {
            script.push_str(&line);
            script.push('\n');
        }
    }
    std::process::exit(0);
}
