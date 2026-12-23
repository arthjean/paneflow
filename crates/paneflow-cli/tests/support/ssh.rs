use std::process::{Command, exit};

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    assert_eq!(&args[..2], ["-T", "-oBatchMode=yes"]);
    assert_eq!(args.last().unwrap(), "paneflow __internal dial-stdio");
    match args[args.len() - 2].as_str() {
        "missing" => exit(127),
        "probe@lab" => assert_eq!(&args[2..5], ["-p", "2222", "--"]),
        _ => {
            eprintln!("Permission denied (publickey).");
            exit(255);
        }
    }
    eprintln!("{}", "noise".repeat(20000));
    let status = Command::new(std::env::var_os("PANEFLOW_TEST_SSH_CONTROLLER").unwrap())
        .args(["__internal", "dial-stdio"])
        .env("PANEFLOW_HOME", std::env::var_os("PANEFLOW_TEST_SSH_REMOTE").unwrap())
        .status()
        .unwrap();
    exit(status.code().unwrap_or(1));
}
