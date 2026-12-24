#![allow(clippy::unwrap_used, clippy::panic)]

use std::io::{BufRead, BufReader};
use std::process::{Child, ChildStdout, Command, Stdio};

use paneflow_peer::{LeaderStamp, Lineage, LineageReader, LiveLineage, process_start_time};

const LINKS: [&str; 3] = ["paneflow-shim", "claude", "agy"];

#[test]
#[ignore = "helper subprocess"]
fn wait_for_the_end_of_standard_input() {
    std::io::copy(&mut std::io::stdin(), &mut std::io::sink()).unwrap();
}

fn output_once_it_runs(child: &mut Child) -> BufReader<ChildStdout> {
    let mut output = BufReader::new(child.stdout.take().unwrap());
    assert_ne!(output.read_line(&mut String::new()).unwrap(), 0);
    output
}

fn executable_of(child: &Child) -> std::path::PathBuf {
    let stamp = LeaderStamp {
        pid: child.id(),
        started_at: process_start_time(child.id()).unwrap(),
    };
    match LiveLineage.lineage(stamp.pid, stamp.started_at, stamp) {
        Lineage::ToLeader(mut chain) => chain.remove(0).executable.unwrap(),
        Lineage::Broken { reason } => panic!("{reason}"),
    }
}

#[test]
fn processes_started_from_hard_links_of_one_program_keep_the_name_of_their_own_link() {
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path().canonicalize().unwrap();
    let paths = LINKS.map(|name| dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)));
    std::fs::copy(std::env::current_exe().unwrap(), &paths[0]).unwrap();
    for link in &paths[1..] {
        std::fs::hard_link(&paths[0], link).unwrap();
    }
    let mut children = paths.each_ref().map(|path| {
        Command::new(path)
            .args(["--ignored", "--exact", "wait_for_the_end_of_standard_input"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    });
    let _outputs = children.each_mut().map(output_once_it_runs);
    let executables = children.each_ref().map(executable_of);
    for child in &mut children {
        drop(child.stdin.take());
    }
    for mut child in children {
        assert!(child.wait().unwrap().success());
    }
    for (executable, launched) in executables.iter().zip(&paths) {
        assert_eq!(executable.file_name(), launched.file_name());
        assert_eq!(executable.parent().unwrap().canonicalize().unwrap(), dir);
    }
}
