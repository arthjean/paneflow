#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::unwrap_in_result,
        clippy::panic
    )
)]

mod app;
mod connection;
#[cfg(target_os = "macos")]
#[allow(dead_code, reason = "the sandbox entry belongs to the helper binary")]
mod engine_macos;
mod gpu;
mod handlers;
mod host;
mod input;
mod inspector;
mod mac_keys;
mod present;
mod sandbox;
mod security;
mod shm;
mod ui;

use std::path::{Path, PathBuf};

use cef::*;
use paneflow_browser_proto::{ENDPOINT_ARG, GPU_FRAMES_ARG, GpuSupport, PROFILES_ARG, Refusal};

use crate::connection::Accepted;

const LOCK_FILE_NAME: &str = "paneflow-host.lock";
const RUNTIME_INFO_ARG: &str = "--paneflow-runtime-info";
const CEF_ARCHIVE_SHA1: &str = env!("PANEFLOW_CEF_ARCHIVE_SHA1");
const LOG_FILE_NAME: &str = "host.log";

struct Options {
    endpoint: PathBuf,
    profiles: PathBuf,
}

fn option_value(name: &str) -> Option<PathBuf> {
    let prefix = format!("{name}=");
    std::env::args_os().find_map(|argument| {
        argument
            .to_str()
            .and_then(|argument| argument.strip_prefix(&prefix))
            .map(PathBuf::from)
    })
}

fn options() -> Result<Options, String> {
    let endpoint = option_value(ENDPOINT_ARG).ok_or(format!("missing {ENDPOINT_ARG}=<path>"))?;
    let profiles = option_value(PROFILES_ARG).ok_or(format!("missing {PROFILES_ARG}=<path>"))?;
    if !profiles.is_absolute() {
        return Err(format!("{PROFILES_ARG} must be an absolute path"));
    }
    Ok(Options { endpoint, profiles })
}

fn runtime_info() -> String {
    serde_json::json!({
        "protocol_versions": [paneflow_browser_proto::PROTOCOL_VERSION],
        "cef_version": app::engine_version().trim_start_matches("CEF ").to_string(),
        "cef_archive_sha1": CEF_ARCHIVE_SHA1,
    })
    .to_string()
}

pub const BOOTSTRAP_REQUIRED: &str = "on Windows the browser host runs only through CEF's bootstrap executable, paneflow-browser-host.exe beside paneflow-browser-host.dll, which gives it the Chromium sandbox";

#[cfg(windows)]
#[unsafe(no_mangle)]
pub extern "C" fn RunConsoleMain(
    _argc: std::os::raw::c_int,
    _argv: *mut *mut std::os::raw::c_char,
    sandbox_info: *mut std::ffi::c_void,
    _version_info: *mut std::ffi::c_void,
) -> std::os::raw::c_int {
    if sandbox_info.is_null() {
        eprintln!("paneflow-browser-host: {BOOTSTRAP_REQUIRED}");
        return 1;
    }
    std::os::raw::c_int::from(run(sandbox_info.cast()))
}

pub fn run(sandbox_info: *mut u8) -> u8 {
    if let Err(message) = sandbox::leave_launch_profile() {
        eprintln!("paneflow-browser-host: {message}");
        return 1;
    }
    if std::env::args_os().any(|argument| argument == RUNTIME_INFO_ARG) {
        println!("{}", runtime_info());
        return 0;
    }
    #[cfg(target_os = "macos")]
    let _engine = match engine_macos::Engine::load(engine_macos::Role::Browser) {
        Ok(engine) => engine,
        Err(message) => {
            eprintln!("paneflow-browser-host: {message}");
            return 1;
        }
    };
    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);
    let args = args::Args::new();
    let is_browser = args
        .as_cmd_line()
        .is_some_and(|line| line.has_switch(Some(&CefString::from("type"))) != 1);
    let (gpu_support, gpu) = if is_browser {
        gpu_frames()
    } else {
        (GpuSupport::NotRequested, None)
    };
    #[cfg(target_os = "macos")]
    if is_browser && let Err(message) = engine_macos::application::install() {
        eprintln!("paneflow-browser-host: {message}");
        return 1;
    }
    app::use_shared_textures(gpu_support == GpuSupport::Available);
    let mut app = app::host_app();
    let code = execute_process(Some(args.as_main_args()), Some(&mut app), sandbox_info);
    if !is_browser {
        return u8::try_from(code).unwrap_or(1);
    }
    match browser_main(&args, &mut app, gpu_support, gpu, sandbox_info) {
        Ok(()) => 0,
        Err(failure) => {
            eprintln!("paneflow-browser-host: {}", failure.message);
            failure.code
        }
    }
}

struct Failure {
    code: u8,
    message: String,
}

impl Failure {
    fn new(code: u8, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

fn gpu_frames() -> (GpuSupport, Option<Box<dyn gpu::FrameDevice>>) {
    let Some(requested) = option_value(GPU_FRAMES_ARG) else {
        return (GpuSupport::NotRequested, None);
    };
    let unavailable = |reason: String| (GpuSupport::Unavailable { reason }, None);
    let Some(uuid) = requested.to_str().and_then(gpu::parse_uuid) else {
        return unavailable("the window named its GPU with a malformed id".to_string());
    };
    if let Err(reason) = x_display() {
        return unavailable(reason);
    }
    open_gpu(uuid)
}

#[cfg(target_os = "linux")]
fn open_gpu(uuid: [u8; 16]) -> (GpuSupport, Option<Box<dyn gpu::FrameDevice>>) {
    match gpu::Vulkan::open(uuid) {
        Ok(device) => (GpuSupport::Available, Some(Box::new(device))),
        Err(reason) => (GpuSupport::Unavailable { reason }, None),
    }
}

#[cfg(target_os = "macos")]
fn open_gpu(_uuid: [u8; 16]) -> (GpuSupport, Option<Box<dyn gpu::FrameDevice>>) {
    let Some(service) = option_value(paneflow_browser_proto::SURFACE_PORT_ARG) else {
        return (
            GpuSupport::Unavailable {
                reason: "the window named no surface service for GPU frames".to_string(),
            },
            None,
        );
    };
    match gpu::IoSurfaces::open(&service.to_string_lossy()) {
        Ok(device) => (GpuSupport::Available, Some(Box::new(device))),
        Err(reason) => (GpuSupport::Unavailable { reason }, None),
    }
}

#[cfg(windows)]
fn open_gpu(device: [u8; 16]) -> (GpuSupport, Option<Box<dyn gpu::FrameDevice>>) {
    match gpu::D3d11Frames::open(device) {
        Ok(frames) => (GpuSupport::Available, Some(Box::new(frames))),
        Err(reason) => (GpuSupport::Unavailable { reason }, None),
    }
}

#[cfg(target_os = "linux")]
fn x_display() -> Result<(), String> {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixStream};
    let display = std::env::var("DISPLAY").unwrap_or_default();
    let number = display
        .strip_prefix(':')
        .or_else(|| display.strip_prefix("unix:"))
        .and_then(|rest| rest.split('.').next())
        .filter(|number| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()))
        .ok_or_else(|| {
            if display.is_empty() {
                "GPU presentation needs an X display (XWayland), and DISPLAY is not set".to_string()
            } else {
                format!("GPU presentation needs a local X display, and DISPLAY is {display}")
            }
        })?;
    let path = format!("/tmp/.X11-unix/X{number}");
    if UnixStream::connect(&path).is_ok() {
        return Ok(());
    }
    let abstract_reachable = SocketAddr::from_abstract_name(path.as_bytes())
        .and_then(|address| UnixStream::connect_addr(&address))
        .is_ok();
    if abstract_reachable {
        Ok(())
    } else {
        Err(format!(
            "GPU presentation needs an X display (XWayland), and {display} does not answer"
        ))
    }
}

#[cfg(not(target_os = "linux"))]
fn x_display() -> Result<(), String> {
    Ok(())
}

fn browser_main(
    args: &args::Args,
    app: &mut App,
    gpu_support: GpuSupport,
    gpu: Option<Box<dyn gpu::FrameDevice>>,
    sandbox_info: *mut u8,
) -> Result<(), Failure> {
    let options = options().map_err(|message| Failure::new(64, message))?;
    let mut accepted = connection::accept_parent(&options.endpoint)
        .map_err(|message| Failure::new(65, message))?;

    if let Err(refusal) = paneflow_browser_proto::check_version(
        accepted.hello.protocol_version,
        paneflow_browser_proto::PROTOCOL_VERSION,
    ) {
        return Err(refuse(&mut accepted, 66, refusal));
    }

    if let Err(unavailable) = sandbox::preflight() {
        let refusal = Refusal::SandboxUnavailable {
            reason: unavailable.reason,
            remedy: unavailable.remedy,
        };
        return Err(refuse(&mut accepted, 70, refusal));
    }

    let lock = match lock_profiles(&options.profiles) {
        Ok(lock) => lock,
        Err(refusal) => return Err(refuse(&mut accepted, 67, refusal)),
    };

    let settings = settings(&options.profiles);
    let initialized = initialize(
        Some(args.as_main_args()),
        Some(&settings),
        Some(app),
        sandbox_info,
    );
    if initialized != 1 {
        let refusal = Refusal::EngineFailed {
            reason: format!("CefInitialize failed with exit code {}", get_exit_code()),
        };
        return Err(refuse(&mut accepted, 68, refusal));
    }

    let idle_exit = accepted.hello.idle_exit();
    let running = connection::start(accepted, settings.no_sandbox == 0, gpu_support.clone())
        .map_err(|message| Failure::new(69, message))?;
    let mut host = host::Host::with_gpu(
        running.out.clone(),
        options.profiles.clone(),
        idle_exit,
        gpu.unwrap_or_else(|| Box::new(gpu::Unavailable)),
        gpu_support,
    );
    host.schedule_idle();
    ui::install(host);

    run_message_loop();

    running.stop_reading();
    drop(ui::uninstall());
    shutdown();
    running.finish();
    drop(lock);
    Ok(())
}

fn refuse(accepted: &mut Accepted, code: u8, refusal: Refusal) -> Failure {
    let message = refusal.to_string();
    connection::refuse(accepted, refusal);
    Failure::new(code, message)
}

fn lock_profiles(root: &Path) -> Result<std::fs::File, Refusal> {
    let engine_failed = |error: std::io::Error| Refusal::EngineFailed {
        reason: format!(
            "cannot open the profile directory {}: {error}",
            root.display()
        ),
    };
    std::fs::create_dir_all(root).map_err(engine_failed)?;
    restrict_to_owner(root);
    let lock_path = root.join(LOCK_FILE_NAME);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(engine_failed)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(Refusal::ProfileRootLocked {
            root: root.to_path_buf(),
            lock: lock_path,
        }),
        Err(std::fs::TryLockError::Error(error)) => Err(engine_failed(error)),
    }
}

#[cfg(unix)]
fn restrict_to_owner(directory: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700));
}

#[cfg(not(unix))]
fn restrict_to_owner(_directory: &Path) {}

#[cfg(not(target_os = "macos"))]
fn resources_dir() -> PathBuf {
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .filter(|dir| dir.join("icudtl.dat").is_file());
    beside.unwrap_or_else(|| PathBuf::from(env!("PANEFLOW_CEF_SDK_DIR")))
}

fn settings(profiles: &Path) -> Settings {
    let log_file = profiles.parent().unwrap_or(profiles).join(LOG_FILE_NAME);
    Settings {
        windowless_rendering_enabled: 1,
        no_sandbox: 0,
        root_cache_path: profiles.to_string_lossy().as_ref().into(),
        persist_session_cookies: 1,
        log_file: log_file.to_string_lossy().as_ref().into(),
        log_severity: LogSeverity::WARNING,
        remote_debugging_port: 0,
        ..engine_paths()
    }
}

#[cfg(target_os = "macos")]
fn engine_paths() -> Settings {
    Settings::default()
}

#[cfg(not(target_os = "macos"))]
fn engine_paths() -> Settings {
    let resources = resources_dir();
    let subprocess = std::env::current_exe().unwrap_or_default();
    Settings {
        browser_subprocess_path: subprocess.to_string_lossy().as_ref().into(),
        resources_dir_path: resources.to_string_lossy().as_ref().into(),
        locales_dir_path: resources.join("locales").to_string_lossy().as_ref().into(),
        ..Default::default()
    }
}
