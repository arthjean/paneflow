use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::process::Command;

fn release_server_without_its_file() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let asset = format!("paneflow-99.0.0-{}.tar.gz", std::env::consts::ARCH);
    let feed = serde_json::json!({
        "tag_name": "v99.0.0",
        "html_url": base,
        "assets": [{ "name": asset, "browser_download_url": format!("{base}/{asset}") }],
    })
    .to_string();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            let mut header = String::new();
            while reader.read_line(&mut header).unwrap() > 2 {
                header.clear();
            }
            let (status, body) = if request.starts_with("GET /latest ") {
                ("200 OK", feed.as_str())
            } else {
                ("404 Not Found", "")
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    base
}

#[test]
fn an_update_from_the_command_line_names_the_file_the_release_lacks() {
    let home = tempfile::tempdir().unwrap();
    let app = home.path().join(".local/paneflow.app");
    std::fs::create_dir_all(app.join("bin")).unwrap();
    let installed = app.join("bin/paneflow");
    std::fs::hard_link(crate::paneflow_executable(), &installed)
        .or_else(|_| std::fs::copy(crate::paneflow_executable(), &installed).map(drop))
        .unwrap();
    let base = release_server_without_its_file();
    let output = Command::new(&installed)
        .arg("--update-and-exit")
        .env("HOME", home.path())
        .env("PANEFLOW_HOME", home.path().join("state"))
        .env("PANEFLOW_UPDATE_FEED_URL", format!("{base}/latest"))
        .env_remove("XDG_CACHE_HOME")
        .env_remove("APPIMAGE")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("this release has no file at") && stderr.contains(&base),
        "{stderr}"
    );
}
