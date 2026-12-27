use paneflow_api::methods::ports::ListeningProcess;
use paneflow_peer::PortHolder;

use crate::program_status::is_hidden_control;

const MAX_TEXT_BYTES: usize = 2048;
const INTERPRETERS: &[&str] = &[
    "node", "nodejs", "bun", "deno", "python", "pythonw", "pypy", "ruby", "perl", "php", "lua",
    "tsx", "ts-node",
];
const SUBCOMMANDS: &[&str] = &["run", "exec", "x", "serve", "task", "watch"];
const FLAGS_WITH_A_VALUE: &[&str] = &[
    "-r",
    "--require",
    "--import",
    "--loader",
    "--experimental-loader",
    "--conditions",
    "--env-file",
    "--config",
    "--cwd",
    "-W",
    "-X",
    "-I",
];

fn plain(text: &str) -> Option<String> {
    let text: String = text
        .chars()
        .filter(|c| !c.is_control() && !is_hidden_control(*c))
        .take(MAX_TEXT_BYTES + 1)
        .collect();
    let text = text.trim();
    (!text.is_empty() && text.len() <= MAX_TEXT_BYTES).then(|| text.to_string())
}

fn interpreter(program: &str) -> Option<&'static str> {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let name = name.to_ascii_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    let name = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    INTERPRETERS.iter().copied().find(|known| *known == name)
}

fn carries_code(interpreter: &str, argument: &str) -> bool {
    if let Some(long) = argument.strip_prefix("--") {
        let name = long.split('=').next().unwrap_or(long);
        return ["eval", "print", "command", "run", "define"].contains(&name);
    }
    let code_letters: &[char] = match interpreter {
        "python" | "pythonw" | "pypy" => &['c'],
        "perl" => &['e', 'E'],
        "ruby" | "lua" => &['e'],
        "php" => &['r', 'R', 'B', 'E', 'd'],
        _ => &['e', 'p'],
    };
    argument
        .strip_prefix('-')
        .is_some_and(|letters| letters.contains(code_letters))
}

fn script(name: &str, argv: &[String]) -> Option<String> {
    let (program, arguments) = argv.split_first()?;
    let interpreter = interpreter(program).or_else(|| interpreter(name))?;
    let is_python = ["python", "pythonw", "pypy"].contains(&interpreter);
    let mut arguments = arguments.iter().map(String::as_str);
    let mut subcommand_allowed = true;
    while let Some(argument) = arguments.next() {
        if is_python && argument == "-m" {
            return arguments.next().and_then(plain);
        }
        if carries_code(interpreter, argument) {
            return None;
        }
        if !(is_python && argument == "-I") && FLAGS_WITH_A_VALUE.contains(&argument) {
            arguments.next()?;
            continue;
        }
        if argument.starts_with('-') {
            continue;
        }
        if std::mem::take(&mut subcommand_allowed) && SUBCOMMANDS.contains(&argument) {
            continue;
        }
        return plain(argument);
    }
    None
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

#[cfg(unix)]
const SHORTEST_CUT_NAME: usize = 15;

#[cfg(unix)]
fn whole_name(known_to_the_kernel: String, path: Option<&str>, argv: &[String]) -> String {
    if known_to_the_kernel.len() < SHORTEST_CUT_NAME {
        return known_to_the_kernel;
    }
    path.into_iter()
        .chain(argv.iter().take(2).map(String::as_str))
        .map(file_name)
        .find(|name| name.starts_with(&known_to_the_kernel))
        .map(str::to_string)
        .unwrap_or(known_to_the_kernel)
}

#[cfg(unix)]
fn name(pid: u32, path: Option<&str>, argv: &[String]) -> Option<String> {
    let (_, known_to_the_kernel) = crate::runtime_observer::process_stamp(pid)?;
    Some(whole_name(known_to_the_kernel, path, argv))
}

#[cfg(not(unix))]
fn name(_pid: u32, path: Option<&str>, _argv: &[String]) -> Option<String> {
    path.map(|path| file_name(path).to_string())
}

pub(super) fn process(holder: PortHolder) -> Option<ListeningProcess> {
    let pid = holder.pid;
    let path = crate::owner_facts::executable(pid);
    let argv = crate::process::process_argv(pid).unwrap_or_default();
    let name = name(pid, path.as_deref(), &argv)?;
    let described = ListeningProcess {
        pid,
        path: path.and_then(|path| plain(&path)),
        argv0: argv.first().and_then(|argv0| plain(argv0)),
        script: script(&name, &argv),
        cwd: crate::owner_facts::cwd(pid).and_then(|cwd| plain(&cwd)),
        name: plain(&name)?,
    };
    (paneflow_peer::process_start_time(pid) == Some(holder.started_at)).then_some(described)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script_of(argv: &[&str]) -> Option<String> {
        let argv: Vec<String> = argv.iter().map(ToString::to_string).collect();
        let name = argv[0].rsplit(['/', '\\']).next().unwrap().to_string();
        script(&name, &argv)
    }

    #[test]
    fn the_script_of_an_interpreter_is_named_and_nothing_else_it_was_given() {
        for (argv, expected) in [
            (
                &["node", "/app/vite.js", "--token", "s3cret"][..],
                Some("/app/vite.js"),
            ),
            (
                &["node", "--inspect", "-r", "./hook.js", "server.js"],
                Some("server.js"),
            ),
            (&[r"C:\node\node.exe", r"C:\app\next"], Some(r"C:\app\next")),
            (
                &["/usr/bin/python3.12", "-u", "-m", "http.server", "80"],
                Some("http.server"),
            ),
            (&["bun", "run", "dev"], Some("dev")),
            (&["deno", "run", "-A", "main.ts"], Some("main.ts")),
            (&["ruby3.2", "bin/rails", "server"], Some("bin/rails")),
            (&["node", "-e", "serve('s3cret')"], None),
            (&["python", "-c", "s3cret"], None),
            (&["php", "-r", "s3cret"], None),
            (&["node", "--eval=s3cret"], None),
            (&["python3", "-uc", "s3cret"], None),
            (&["php", "-r", "s3cret", "s3cret"], None),
            (&["python3", "-I", "app.py"], Some("app.py")),
            (&["python3", "-cpass", "s3cret"], None),
            (&["perl", "-we", "s3cret"], None),
            (&["perl", "-E", "s3cret"], None),
            (&["ruby", "-ne", "s3cret"], None),
            (&["php", "-d", "s3cret=1", "index.php"], None),
            (&["python3", "-E", "app.py"], Some("app.py")),
            (&["postgres", "-D", "/data"], None),
            (&["node"], None),
        ] {
            assert_eq!(script_of(argv).as_deref(), expected, "{argv:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_name_the_kernel_cut_is_given_whole() {
        let whole = |known: &str, path: &str, argv: &[&str]| {
            let argv: Vec<String> = argv.iter().map(ToString::to_string).collect();
            whole_name(known.to_string(), Some(path), &argv)
        };
        let server = "/app/language-server-proxy";
        for (known, path, argv, expected) in [
            (
                "language-server",
                server,
                &[server][..],
                "language-server-proxy",
            ),
            (
                "language-server",
                "/bin/bash",
                &["/bin/bash", server],
                "language-server-proxy",
            ),
            ("python3", "/usr/bin/python3.12", &["python3"], "python3"),
            ("renamed-by-itself", server, &[server], "renamed-by-itself"),
        ] {
            assert_eq!(whole(known, path, argv), expected);
        }
    }

    #[test]
    fn hostile_text_loses_its_controls_and_an_endless_one_is_not_sent() {
        assert_eq!(
            plain("no\u{1b}[31mde\u{202e}\n\u{200b}\u{7}").as_deref(),
            Some("no[31mde")
        );
        assert_eq!(plain("\u{202e}\n "), None);
        assert_eq!(plain(&"é".repeat(MAX_TEXT_BYTES / 2 + 1)), None);
    }
}
