use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::TestAppContext;

use super::Rig;
use crate::ToastAction;
use crate::update::UpdateError;
use crate::update::checker::UpdateStatus;
use crate::update::install_method::InstallMethod;

const PATIENCE: Duration = Duration::from_secs(60);
const RELEASE_FILE: &[u8] = b"not an archive";

fn offered(asset_url: &str) -> UpdateStatus {
    UpdateStatus::Available {
        version: "99.0.0".to_string(),
        url: "https://github.com/arthjean/paneflow/releases/tag/v99.0.0".to_string(),
        asset_url: Some(asset_url.to_string()),
        asset_format: None,
    }
}

struct Release {
    asset_url: String,
    signature: Arc<Mutex<Option<String>>>,
    signature_requests: Arc<Mutex<usize>>,
}

fn publish_an_unsigned_release() -> Release {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let asset_url = format!("http://{}/update.tar.gz", listener.local_addr().unwrap());
    let signature = Arc::new(Mutex::new(None::<String>));
    let signature_requests = Arc::new(Mutex::new(0));
    let (published, requests) = (signature.clone(), signature_requests.clone());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            let request = lines.next().unwrap().unwrap();
            while lines
                .next()
                .is_some_and(|line| line.is_ok_and(|l| !l.is_empty()))
            {}
            let body = if request.contains(".minisig ") {
                *requests.lock().unwrap() += 1;
                published.lock().unwrap().clone().map(String::into_bytes)
            } else {
                Some(RELEASE_FILE.to_vec())
            };
            let status = if body.is_some() {
                "200 OK"
            } else {
                "404 Not Found"
            };
            let body = body.unwrap_or_default();
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(&body);
        }
    });
    Release {
        asset_url,
        signature,
        signature_requests,
    }
}

fn check_for_updates(rig: &mut Rig, found: UpdateStatus) {
    rig.act(|app, _, cx| {
        *app.self_update.pending_update.lock().unwrap() = Some(found);
        app.process_update_check(cx);
    });
    let deadline = Instant::now() + PATIENCE;
    while rig.act(|app, _, _| app.self_update.self_update_status.is_busy()) {
        assert!(Instant::now() < deadline, "the update never ended");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[gpui::test]
fn pin_a_signature_added_later_is_found_by_the_periodic_check(cx: &mut TestAppContext) {
    const PUBLISHED_SIGNATURE: &str = "PANEFLOW_TEST_RELEASE_SIGNATURE";
    let Ok(signature) = std::env::var(PUBLISHED_SIGNATURE) else {
        let pair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        let public = pair.pk.to_box().unwrap().into_string();
        let signature = minisign::sign(None, &pair.sk, RELEASE_FILE, None, None).unwrap();
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".local")).unwrap();
        let name = "app::layout_pins::update_failures::pin_a_signature_added_later_is_found_by_the_periodic_check";
        let output = super::isolated_child(home.path(), &["--exact", name])
            .env(PUBLISHED_SIGNATURE, signature.into_string())
            .env(
                crate::update::signature::TEST_PUBKEY_ENV,
                public.lines().nth(1).unwrap(),
            )
            .env("HOME", home.path())
            .env_remove("XDG_CACHE_HOME")
            .output()
            .unwrap();
        let shown = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && shown.contains("1 passed"),
            "{shown}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    };
    let release = publish_an_unsigned_release();
    let mut rig = Rig::mount(cx);
    rig.act(|app, _, _| {
        app.self_update.install_method = InstallMethod::TarGz {
            app_dir: Default::default(),
        };
    });

    let rounds = 5;
    for round in 1..=rounds {
        check_for_updates(&mut rig, offered(&release.asset_url));
        assert_eq!(*release.signature_requests.lock().unwrap(), round);
    }
    assert_eq!(rig.toasts(), [UpdateError::ReleaseUnsigned.user_message()]);

    *release.signature.lock().unwrap() = Some(signature);
    check_for_updates(&mut rig, offered(&release.asset_url));
    let failure = rig.act(|app, _, _| app.self_update.last_failure.clone());
    assert!(
        matches!(&failure, Some(UpdateError::Other(_))),
        "the signed file is opened: {failure:?}"
    );
    assert_eq!(rig.toasts().len(), 1);

    let after_opening = *release.signature_requests.lock().unwrap();
    check_for_updates(&mut rig, offered(&release.asset_url));
    assert_eq!(*release.signature_requests.lock().unwrap(), after_opening);
}

#[gpui::test]
fn pin_a_version_refused_as_unsigned_keeps_the_user_off_the_releases_page(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_a_version_refused_as_unsigned_keeps_the_user_off_the_releases_page,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    for (unsigned_first, sent_there) in [(true, false), (false, true)] {
        let sent = rig.act(|app, _, cx| {
            app.toast = None;
            app.toast_queue.clear();
            app.self_update.install_method = InstallMethod::Unknown;
            app.self_update.version_refused_as_unsigned = None;
            app.self_update.update_attempt_count = 0;
            app.self_update.update_status = Some(offered("http://127.0.0.1:9/update.tar.gz"));
            if unsigned_first {
                let unsigned = anyhow::Error::new(UpdateError::ReleaseUnsigned);
                app.record_update_failure("test", &unsigned, cx);
            }
            for _ in 0..3 {
                let offline = anyhow::Error::new(UpdateError::Network(String::new()));
                app.record_update_failure("test", &offline, cx);
            }
            app.kickoff_self_update_install(cx);
            app.toast
                .iter()
                .chain(app.toast_queue.iter())
                .any(|toast| toast.message.starts_with("Update keeps failing"))
        });
        assert_eq!(sent, sent_there);
    }
}

#[gpui::test]
fn pin_an_unsigned_release_never_leads_to_the_releases_page(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_an_unsigned_release_never_leads_to_the_releases_page) {
        return;
    }
    let mut rig = Rig::mount(cx);
    let refusals = 4;
    for _ in 0..refusals {
        rig.act(|app, _, cx| {
            let unsigned = anyhow::Error::new(UpdateError::ReleaseUnsigned);
            app.record_update_failure("test", &unsigned, cx);
        });
    }
    let attempts = rig.act(|app, _, _| {
        for toast in app.toast.iter().chain(app.toast_queue.iter()) {
            assert!(toast.message.contains("Wait for a signed release"));
            assert!(toast.actions.is_empty());
        }
        app.self_update.update_attempt_count
    });
    assert!(!rig.toasts().is_empty());
    assert_eq!(attempts, 0);

    rig.act(|app, _, cx| {
        app.toast = None;
        app.toast_queue.clear();
        let offline = anyhow::Error::new(UpdateError::Network(String::new()));
        app.record_update_failure("test", &offline, cx);
        assert_eq!(app.self_update.update_attempt_count, 1);
        let shown = app.toast.as_ref().expect("the failure is shown");
        assert!(shown.actions == [ToastAction::RetryUpdate]);
    });
}

fn click(rig: &mut Rig, control: &'static str) {
    rig.cx.run_until_parked_with_frame();
    let target = rig
        .cx
        .debug_bounds(control)
        .unwrap_or_else(|| panic!("{control} is painted"))
        .center();
    rig.cx.simulate_click(target, gpui::Modifiers::none());
    rig.cx.run_until_parked_with_frame();
}

fn paints(rig: &mut Rig, label: &'static str) -> bool {
    rig.cx.run_until_parked_with_frame();
    rig.cx.debug_bounds(label).is_some()
}

#[gpui::test]
fn pin_a_check_from_the_about_dialog_is_told_in_the_button_and_one_toast(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_a_check_from_the_about_dialog_is_told_in_the_button_and_one_toast,
    ) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    rig.act(|app, _, _| app.self_update.install_method = InstallMethod::Unknown);
    click(&mut rig, "title-bar-app-icon");
    assert!(paints(&mut rig, "Check for Updates"));

    click(&mut rig, "about-check-updates");
    assert_eq!(rig.toasts(), ["Checking for updates…"]);
    assert!(paints(&mut rig, "Checking for Updates…"));
    assert!(
        rig.act(|app, _, _| app._toast_task.is_none()),
        "the toast stays until the check answers"
    );

    check_for_updates(&mut rig, UpdateStatus::UpToDate);
    assert_eq!(rig.toasts(), ["Paneflow is up to date"]);
    assert!(paints(&mut rig, "Up to Date"));

    click(&mut rig, "about-close");
    click(&mut rig, "title-bar-app-icon");
    assert!(paints(&mut rig, "Check for Updates"));

    click(&mut rig, "about-check-updates");
    check_for_updates(
        &mut rig,
        UpdateStatus::Failed("no route to host".to_string()),
    );
    assert_eq!(
        rig.toasts(),
        ["Update failed\nCouldn't check for updates: no route to host"]
    );
    assert!(paints(&mut rig, "Check for Updates"));

    rig.act(|app, _, cx| app.show_toast("Copied", cx));
    assert_eq!(rig.toasts()[0], "Copied");
    rig.act(|app, _, cx| app.dismiss_toast(cx));
    click(&mut rig, "toast-dismiss");
    assert!(rig.toasts().is_empty());
    assert!(
        rig.act(|app, _, _| app.about_dialog.is_some()),
        "a press on a toast leaves the dialog open"
    );
}

#[gpui::test]
fn pin_the_about_dialog_opens_after_an_earlier_check(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_about_dialog_opens_after_an_earlier_check) {
        return;
    }
    crate::update::last_check::record();
    let mut rig = Rig::mount_rendered(cx);
    click(&mut rig, "title-bar-app-icon");
    assert!(paints(&mut rig, "Check for Updates"));
    check_for_updates(&mut rig, offered("http://127.0.0.1:9/update.msi"));
    assert!(paints(&mut rig, "Install Update"));
}

#[gpui::test]
fn pin_a_release_found_in_the_background_shows_a_toast_and_a_dot_on_the_app_icon(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_release_found_in_the_background_shows_a_toast_and_a_dot_on_the_app_icon,
    ) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    rig.act(|app, _, _| {
        app.self_update.install_method = InstallMethod::WindowsMsi {
            install_path: Default::default(),
        };
    });
    assert!(!paints(&mut rig, "title-bar-update-dot"));

    check_for_updates(&mut rig, offered("http://127.0.0.1:9/update.msi"));
    assert_eq!(rig.toasts(), ["An update is available"]);
    assert!(paints(&mut rig, "title-bar-update-dot"));
    let icon = rig.cx.debug_bounds("title-bar-app-icon-glyph").unwrap();
    let dot = rig.cx.debug_bounds("title-bar-update-dot").unwrap();
    assert_eq!(dot.center(), icon.top_right());
    assert_eq!(dot.size, gpui::size(gpui::px(8.), gpui::px(8.)));

    click(&mut rig, "toast-dismiss");
    assert!(rig.toasts().is_empty());
    check_for_updates(&mut rig, offered("http://127.0.0.1:9/update.msi"));
    assert!(rig.toasts().is_empty(), "a known release is told once");
    assert!(paints(&mut rig, "title-bar-update-dot"));
    click(&mut rig, "title-bar-app-icon");
    assert!(paints(&mut rig, "Install Update"));
}
