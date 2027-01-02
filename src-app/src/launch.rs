use super::*;
use paneflow_cli::Edition;
use paneflow_cli::launch::{self as cli_launch, Invocation};

fn should_load_login_shell_env_for_startup(
    invocation: Option<Invocation>,
    is_update_and_exit: bool,
) -> bool {
    invocation.is_none() && !is_update_and_exit
}

pub(crate) fn refused_update(err: &anyhow::Error) -> (i32, String) {
    use crate::update::error::UpdateError;

    let reason = UpdateError::classify(err);
    match reason {
        UpdateError::IntegrityMismatch { .. } => (4, format!("hash mismatch - {err}")),
        UpdateError::ReleaseUnsigned => (4, reason.user_message()),
        _ => (
            1,
            format!("install failed - {} ({err:#})", reason.user_message()),
        ),
    }
}

fn run_update_and_exit() -> i32 {
    use crate::update::checker::{UpdateStatus, check_github_release};
    use crate::update::install_method::{self, InstallMethod};

    let method = install_method::detect();
    log::info!("--update-and-exit: install method = {method:?}");

    let null_telemetry = crate::telemetry::client::TelemetryClient::disabled();
    let status = check_github_release(&null_telemetry);
    let (version, asset_url) = match status {
        UpdateStatus::Available {
            version,
            asset_url: Some(url),
            ..
        } => (version, url),
        UpdateStatus::Available {
            asset_url: None, ..
        } => {
            eprintln!("paneflow-update: no asset matched the install method - nothing to install");
            return 5;
        }
        UpdateStatus::UpToDate => {
            eprintln!("paneflow-update: already up to date");
            return 2;
        }
        UpdateStatus::Failed(reason) => {
            eprintln!(
                "paneflow-update: feed unreachable at {} ({reason}) - check PANEFLOW_UPDATE_FEED_URL",
                crate::update::checker::update_feed_url()
            );
            return 3;
        }
        UpdateStatus::Checking => {
            eprintln!("paneflow-update: checker returned Checking - should never happen");
            return 1;
        }
    };

    log::info!("--update-and-exit: installing v{version} from {asset_url}");

    match method {
        InstallMethod::TarGz { .. } => match crate::update::linux::targz::run_update(&asset_url) {
            Ok(new_bin) => {
                println!("paneflow-update: ok new={}", new_bin.display());
                0
            }
            Err(err) => {
                let (exit_code, message) = refused_update(&err);
                eprintln!("paneflow-update: {message}");
                exit_code
            }
        },
        InstallMethod::AppImage { source_path, .. } => {
            match crate::update::linux::appimage::run_update(&source_path, &asset_url) {
                Ok(new_bin) => {
                    println!("paneflow-update: ok new={}", new_bin.display());
                    0
                }
                Err(err) => {
                    let (exit_code, message) = refused_update(&err);
                    eprintln!("paneflow-update: AppImage {message}");
                    exit_code
                }
            }
        }
        other => {
            eprintln!(
                "paneflow-update: --update-and-exit does not support install method {other:?}"
            );
            5
        }
    }
}

#[cfg(windows)]
fn should_detach_windows_console(
    is_scriptable_invocation: bool,
    console_process_count: u32,
) -> bool {
    !is_scriptable_invocation && console_process_count == 1
}

#[cfg(windows)]
fn detach_lonely_windows_console_for_gui_launch(is_scriptable_invocation: bool) {
    use windows_sys::Win32::System::Console::{FreeConsole, GetConsoleProcessList};

    let mut processes = [0_u32; 2];
    let count = unsafe { GetConsoleProcessList(processes.as_mut_ptr(), processes.len() as u32) };
    if should_detach_windows_console(is_scriptable_invocation, count) {
        unsafe {
            let _ = FreeConsole();
        }
    }
}

const DEFAULT_LOG_FILTER: &str = "warn,gpui_renderer_wgpu::wgpu_context=info,wgpu_hal=off,naga=warn,gpui_platform_apple::text_system=error,zbus=warn,zbus::proxy=error,tracing::span=warn";

#[cfg(all(target_os = "linux", target_env = "gnu"))]
const DESKTOP_MALLOC_ARENAS: i32 = 2;

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn cap_malloc_arenas() {
    if std::env::var_os("MALLOC_ARENA_MAX").is_none()
        && unsafe { libc::mallopt(libc::M_ARENA_MAX, DESKTOP_MALLOC_ARENAS) } != 1
    {
        log::warn!("paneflow: the malloc arena count could not be capped");
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn cap_malloc_arenas() {}

pub(crate) const MAIN_WINDOW_TITLE: &str = "Paneflow";

#[cfg_attr(target_os = "macos", allow(clippy::needless_update))]
fn main_window_titlebar() -> gpui::TitlebarOptions {
    gpui::TitlebarOptions {
        title: Some(MAIN_WINDOW_TITLE.into()),
        appears_transparent: true,
        #[cfg(target_os = "macos")]
        traffic_light_position: Some(crate::window_chrome::traffic_lights::origin_centered_in(
            crate::app::constants::TITLE_BAR_MIN_HEIGHT,
        )),
        ..Default::default()
    }
}

fn open_main_window<V: Render + 'static>(
    cx: &mut App,
    config: paneflow_config::schema::PaneFlowConfig,
    mount: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
) -> gpui::Task<anyhow::Result<gpui::WindowHandle<V>>> {
    let bounds = crate::window_state::initial_bounds(cx);
    let decorations = match config.window_decorations.as_deref() {
        Some("server") => WindowDecorations::Server,
        Some("client") | None => WindowDecorations::Client,
        Some(other) => {
            log::warn!(
                "Invalid window_decorations value '{}', using 'client'",
                other
            );
            WindowDecorations::Client
        }
    };

    let titlebar_options = main_window_titlebar();

    startup_trace::mark("window_requested");
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(crate::window_state::minimum_size()),
        window_decorations: Some(decorations),
        titlebar: Some(titlebar_options),
        window_background: crate::app::constants::initial_window_background(&config),
        app_id: Some("paneflow".into()),
        icon: crate::app_icon::window_icon(config.resolved_app_icon()),
        ..crate::frame_policy::paced_window_options()
    };
    cx.open_window(options, move |window, cx| {
        crate::app_icon::apply_to_window(window, config.resolved_app_icon());
        #[cfg(target_os = "windows")]
        if crate::app::constants::windows_supports_system_backdrop() {
            crate::window_chrome::backdrop::apply_system_backdrop(
                window,
                crate::theme::active_palette().background.l > 0.5,
                crate::window_chrome::frame_backdrop(&config, window).is_blended(),
            );
        }
        #[cfg(target_os = "linux")]
        crate::window_chrome::linux_backdrop::sync_window_backdrop(
            window,
            crate::window_chrome::frame_backdrop(&config, window).is_blended(),
            cx,
        );

        startup_trace::mark("window_created");
        mount(window, cx)
    })
}

pub(crate) fn run() {
    #[cfg(windows)]
    crate::tray::start_beside_a_login_server();
    cli_launch::enter();
    if let Some(code) = crate::tray::run_if_asked() {
        std::process::exit(code);
    }
    startup_trace::begin();
    let args: Vec<String> = std::env::args().collect();
    if let Err(refused) = cli_launch::open_home(&args) {
        refused_home::exit(&args, &refused);
    }
    startup_trace::mark("home_migrated");
    #[cfg(target_os = "windows")]
    if external_open::is_open_url_helper_invocation(&args) {
        std::process::exit(external_open::run_open_url_helper_from_args(&args));
    }
    let link = crate::app::workspace_links::asked_at_launch(&args);
    if let Some(link) = link {
        if crate::app::workspace_links::was_taken_by_the_open_window(link) {
            std::process::exit(0);
        }
        crate::app::workspace_links::open_once_shown(link);
    }
    let invocation = Invocation::of(&args).filter(|_| link.is_none());
    let is_update_and_exit = link.is_none()
        && matches!(invocation, None | Some(Invocation::Unknown))
        && args.iter().any(|a| a == "--update-and-exit");

    #[cfg(windows)]
    {
        let is_msi_relay = update::windows::msi::is_relay_invocation(&args);
        detach_lonely_windows_console_for_gui_launch(
            is_msi_relay || invocation.is_some() || is_update_and_exit,
        );
        if is_msi_relay {
            std::process::exit(update::windows::msi::run_relay_from_args(&args));
        }
    }

    if let Some(about) = invocation.filter(|invocation| invocation.is_about()) {
        std::process::exit(about.run(&args, Edition::Desktop));
    }

    unsafe { paneflow_bootstrap::process::scrub_claudecode_env_before_threads() };

    let logger = env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or(DEFAULT_LOG_FILTER),
    )
    .build();
    let max_level = logger.filter();
    if log::set_boxed_logger(Box::new(crate::probe_log::ProbeAwareLogger::new(
        paneflow_host::pairing::ConfidentialLogger(logger),
        crate::probe_log::presentation_probe_running,
    )))
    .is_ok()
    {
        log::set_max_level(max_level);
    }
    cap_malloc_arenas();
    crate::terminal::kitty::install_png_decoder();

    paneflow_bootstrap::process::guard_process_tree();
    startup_trace::mark("process_job_installed");

    if should_load_login_shell_env_for_startup(invocation, is_update_and_exit) {
        login_shell_env::load_login_shell_env();
    }
    startup_trace::mark("login_shell_env_loaded");

    if let Some(invocation) = invocation.filter(|_| !is_update_and_exit) {
        std::process::exit(invocation.run(&args, Edition::Desktop));
    }

    runtime_paths::augment_path_for_gui_launch();

    if is_update_and_exit {
        std::process::exit(run_update_and_exit());
    }

    unsafe { runtime_paths::shed_inherited_instance_env() };

    warn_if_legacy_run_install();

    if let Err(error) =
        paneflow_bootstrap::extract::remove_retired_bridge_off_thread(runtime_paths::data_dir)
    {
        log::warn!("paneflow: cannot start the retired MCP bridge removal ({error})");
    }
    if let Err(error) = paneflow_bootstrap::extract::ensure_home_helpers_extracted() {
        log::warn!("paneflow: AI hook extraction failed ({error:#})");
    }
    if let Err(error) = paneflow_bootstrap::extract::ensure_binaries_extracted() {
        log::warn!("paneflow: agent shim extraction failed ({error:#})");
    }
    #[cfg(unix)]
    if let (Some(home), Ok(controller)) = (paneflow_home::paneflow_home(), std::env::current_exe())
    {
        paneflow_bootstrap::home::link_commands(&home, &controller);
    }
    startup_trace::mark("helpers_extracted");

    let legacy = paneflow_home::paneflow_home()
        .and_then(|home| paneflow_host::bootstrap::legacy_host(&home).map(|host| (home, host)));
    if legacy.is_none() {
        worker_bootstrap::start_in_background();
        host_bootstrap::start_in_background();
    }

    #[cfg(target_os = "windows")]
    if let Err(err) = windows_app_identity::ensure_process_app_user_model_id() {
        log::warn!("paneflow: Windows app identity setup failed: {err}");
    }

    let _timer_resolution = app::win_timer::high_resolution_timer();

    let application = application().with_assets(assets::Assets);
    #[cfg(target_os = "macos")]
    application.on_open_urls(|links| {
        links
            .iter()
            .for_each(|link| crate::app::workspace_links::open_once_shown(link));
    });
    application.run(move |cx: &mut App| {
        startup_trace::mark("gpui_app_ready");
        let config = paneflow_config::loader::load_config();
        startup_trace::mark("config_loaded");
        crate::theme::set_adaptive_palette(config.adaptive_color_palette_enabled());
        crate::theme::set_active_theme(config.theme.as_deref());
        cx.set_text_rendering_mode(gpui::TextRenderingMode::Grayscale);
        keybindings::register_editing_keys(cx);

        if let Err(e) = assets::Assets.load_fonts(cx) {
            log::warn!(
                "Assets::load_fonts failed: {e}; text rendering may fail on \
                     systems without a system monospace font"
            );
        }
        startup_trace::mark("fonts_loaded");
        cx.background_spawn(async {
            crate::file_icons::warm_file_icons();
            crate::app::sidebar::context_menu::detect_installed_editors();
        })
        .detach();

        #[cfg(target_os = "macos")]
        {
            install_macos_menu_bar(&[], cx);
            install_macos_menu_action_fallbacks(cx);
        }

        if let Some((home, host)) = legacy {
            let opening = open_main_window(cx, config, |window, cx| {
                migration::confirm(home, host, window, cx)
            });
            activate_once_open(opening, cx);
        } else {
            let opening = open_main_window(cx, config, mount_paneflow_app);
            activate_once_open(opening, cx);
        }
    });
}

fn activate_once_open<V: 'static>(
    opening: gpui::Task<anyhow::Result<gpui::WindowHandle<V>>>,
    cx: &App,
) {
    cx.spawn(async move |cx| {
        let opened = opening.await;
        startup_trace::mark("window_open_returned");
        match opened {
            Ok(_) => cx.update(|cx| cx.activate(true)),
            Err(e) => {
                    log::error!("Failed to open the Paneflow window: {e}");
                    #[cfg(target_os = "linux")]
                    eprintln!("{}", linux_window_failure_message(&e.to_string()));
                    #[cfg(target_os = "windows")]
                    eprintln!(
                        "Error: Paneflow could not create its GPU-backed window on Windows.\n\n\
                         Update your GPU driver from NVIDIA, AMD, Intel, or your PC vendor, then restart Paneflow.\n\n\
                         Underlying error: {e}"
                    );
                    #[cfg(target_os = "macos")]
                    eprintln!(
                        "Error: Paneflow could not create its GPU-backed window on macOS.\n\n\
                         Update macOS and restart Paneflow. If this started after choosing the Blended background style, set\n\
                         \x20 \"background_style\": \"themed\"\n\
                         in paneflow.json and restart.\n\n\
                         Underlying error: {e}"
                    );
                    std::process::exit(1);
            }
        }
    })
    .detach();
}

mod migration;
mod refused_home;

#[cfg(target_os = "linux")]
fn linux_window_failure_message(underlying: &str) -> String {
    format!(
        "Error: Paneflow found no GPU that can draw into this window.\n\n\
         Each GPU was tried in turn, and the reason each one was rejected is logged at the info level:\n\
         \x20 RUST_LOG=info paneflow\n\n\
         Common causes:\n\
         \x20 - No Vulkan driver is installed. Install mesa-vulkan-drivers (AMD, Intel) or your GPU's \
         proprietary driver, then check with `vulkaninfo`.\n\
         \x20 - A variable such as VK_ICD_FILENAMES, VK_DRIVER_FILES or DRI_PRIME restricts Paneflow \
         to a GPU other than the one your desktop draws on. Unset it and try again.\n\n\
         Underlying error: {underlying}"
    )
}

#[cfg(all(test, target_os = "linux"))]
mod linux_window_failure_tests {
    use super::linux_window_failure_message;

    #[test]
    fn the_linux_window_failure_points_at_the_adapter_log_and_a_forced_gpu() {
        let message = linux_window_failure_message("No GPU adapter found");
        assert!(message.starts_with("Error: Paneflow "));
        assert!(message.contains("RUST_LOG=info"));
        assert!(message.contains("VK_ICD_FILENAMES"));
        assert!(message.ends_with("Underlying error: No GPU adapter found"));
        assert!(!message.contains("PaneFlow"));
    }
}

#[cfg(all(test, windows))]
mod windows_startup_console_tests {
    use super::should_detach_windows_console;

    #[test]
    fn gui_launch_detaches_only_a_lonely_console() {
        assert!(should_detach_windows_console(false, 1));
        assert!(!should_detach_windows_console(false, 0));
        assert!(!should_detach_windows_console(false, 2));
    }

    #[test]
    fn scriptable_invocation_keeps_console_even_when_lonely() {
        assert!(!should_detach_windows_console(true, 1));
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_LOG_FILTER, Invocation, MAIN_WINDOW_TITLE, main_window_titlebar, refused_update,
        should_load_login_shell_env_for_startup,
    };

    #[test]
    fn the_main_window_is_named_paneflow_for_window_managers_and_switchers() {
        let titlebar = main_window_titlebar();
        assert_eq!(titlebar.title.as_deref(), Some(MAIN_WINDOW_TITLE));
        assert_eq!(MAIN_WINDOW_TITLE, "Paneflow");
        assert!(titlebar.appears_transparent);
    }

    #[test]
    fn an_update_asked_from_the_command_line_says_what_is_missing() {
        use crate::update::error::{IntegrityMismatch, UpdateError};
        let refused = |reason| refused_update(&anyhow::Error::new(reason).context("verify update"));

        let (code, message) = refused(UpdateError::ReleaseUnsigned);
        assert_eq!(code, 4);
        assert!(message.contains("this release is not signed"), "{message}");
        assert!(!message.contains("releases page"), "{message}");

        let url = "https://github.com/arthjean/paneflow/gone.tar.gz".to_string();
        let (code, message) = refused(UpdateError::ReleaseAssetMissing { url: url.clone() });
        assert_eq!(code, 1);
        assert!(message.contains(&url), "{message}");

        let (code, message) = refused(UpdateError::HttpStatus {
            what: "update file",
            status: 503,
        });
        assert_eq!(code, 1);
        assert!(message.contains("HTTP 503"), "{message}");

        let corrupt = anyhow::Error::new(IntegrityMismatch {
            expected: "a".to_string(),
            got: "b".to_string(),
        });
        assert_eq!(refused_update(&corrupt).0, 4);
    }

    fn logs_by_default(target: &str, level: log::Level) -> bool {
        let logger = env_logger::Builder::new()
            .parse_filters(DEFAULT_LOG_FILTER)
            .build();
        log::Log::enabled(
            &logger,
            &log::Metadata::builder().target(target).level(level).build(),
        )
    }

    #[test]
    fn the_default_log_names_a_gpu_adapter_the_surface_test_rejects() {
        assert!(logs_by_default(
            "gpui_renderer_wgpu::wgpu_context",
            log::Level::Info
        ));
        assert!(!logs_by_default(
            "gpui_renderer_wgpu::wgpu_context",
            log::Level::Debug
        ));
        assert!(!logs_by_default(
            "gpui_renderer_wgpu::wgpu_renderer",
            log::Level::Info
        ));
        assert!(!logs_by_default("paneflow_app", log::Level::Info));
        assert!(!logs_by_default("wgpu_hal::vulkan", log::Level::Error));
    }

    #[test]
    fn login_shell_env_capture_only_runs_for_gui_launches() {
        assert!(should_load_login_shell_env_for_startup(None, false));
        assert!(!should_load_login_shell_env_for_startup(None, true));
        for invocation in [
            Invocation::DialStdio,
            Invocation::Mcp,
            Invocation::Hooks,
            Invocation::Integrations,
            Invocation::Verb,
            Invocation::Unknown,
        ] {
            assert!(
                !should_load_login_shell_env_for_startup(Some(invocation), false),
                "{invocation:?}"
            );
        }
    }
}
