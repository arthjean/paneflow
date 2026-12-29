#![cfg(windows)]

use std::process::Command;

use paneflow_resume_handoff::{CwdSource, Handoff};

#[test]
fn a_resumed_program_that_crashes_leaves_its_own_exit_code() {
    let folder = tempfile::TempDir::new().unwrap();
    for (typed, left) in [
        ("exit -1073741819", 0xC000_0005_u32),
        ("exit 259", 259),
        ("exit 3", 3),
        ("exit 0", 0),
    ] {
        let handoff = folder.path().join("resume.handoff");
        let program = std::env::var("ComSpec").unwrap();
        std::fs::write(
            &handoff,
            paneflow_resume_handoff::encode(&Handoff {
                attempt: "0123456789abcdef0123456789abcdef".to_owned(),
                cwd: folder.path().display().to_string(),
                cwd_source: CwdSource::Spawn,
                program_path: None,
                argv: [&program, "/d", "/c", typed].map(str::to_owned).to_vec(),
                variables: Vec::new(),
            }),
        )
        .unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_paneflow-resume"))
            .arg(&handoff)
            .env_remove("PANEFLOW_SESSION_ID")
            .env_remove("PANEFLOW_HOST_ENDPOINT")
            .env("PANEFLOW_HOME", folder.path())
            .output()
            .unwrap();
        assert_eq!(
            output.status.code().map(i32::cast_unsigned),
            Some(left),
            "{typed}: {output:?}"
        );
    }
}
