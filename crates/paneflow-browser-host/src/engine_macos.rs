use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

pub const FRAMEWORK: &str = "Chromium Embedded Framework.framework";
pub const FRAMEWORK_BINARY: &str = "Chromium Embedded Framework";
pub const SANDBOX_LIBRARY: &str = "Libraries/libcef_sandbox.dylib";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Browser,
    Helper,
}

pub fn framework_dir(executable: &Path, role: Role) -> Option<PathBuf> {
    let contents = executable.parent()?.parent()?;
    let frameworks = match role {
        Role::Browser => contents.join("Frameworks"),
        Role::Helper => contents.parent()?.parent()?.to_path_buf(),
    };
    Some(frameworks.join(FRAMEWORK))
}

fn current_framework(role: Role) -> Result<PathBuf, String> {
    let executable = std::env::current_exe()
        .map_err(|error| format!("cannot locate the browser host executable: {error}"))?;
    let framework = framework_dir(&executable, role).ok_or_else(|| {
        format!(
            "{} does not sit inside an application bundle",
            executable.display()
        )
    })?;
    framework.canonicalize().map_err(|error| {
        format!(
            "the browser engine framework {} is missing: {error}",
            framework.display()
        )
    })
}

fn c_path(path: &Path) -> Result<CString, String> {
    CString::new(path.as_os_str().as_bytes())
        .map_err(|_| format!("{} contains a NUL byte", path.display()))
}

fn dl_error() -> String {
    let message = unsafe { libc::dlerror() };
    if message.is_null() {
        "unknown dynamic loader error".to_string()
    } else {
        unsafe { CStr::from_ptr(message) }
            .to_string_lossy()
            .into_owned()
    }
}

type SandboxInitialize = unsafe extern "C" fn(c_int, *mut *mut c_char) -> *mut c_void;
type SandboxDestroy = unsafe extern "C" fn(*mut c_void);

pub struct Sandbox {
    library: *mut c_void,
    context: *mut c_void,
}

impl Sandbox {
    pub fn enter() -> Result<Self, String> {
        let framework = current_framework(Role::Helper)?;
        let library_path = c_path(&framework.join(SANDBOX_LIBRARY))?;
        let library =
            unsafe { libc::dlopen(library_path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if library.is_null() {
            return Err(format!(
                "cannot load the CEF sandbox library: {}",
                dl_error()
            ));
        }
        let symbol = unsafe { libc::dlsym(library, c"cef_sandbox_initialize".as_ptr()) };
        if symbol.is_null() {
            unsafe { libc::dlclose(library) };
            return Err(format!(
                "the CEF sandbox library has no cef_sandbox_initialize: {}",
                dl_error()
            ));
        }
        let initialize: SandboxInitialize = unsafe { std::mem::transmute(symbol) };
        let (argc, argv) = unsafe { (*libc::_NSGetArgc(), *libc::_NSGetArgv()) };
        let context = unsafe { initialize(argc, argv) };
        if context.is_null() {
            unsafe { libc::dlclose(library) };
            return Err("the Chromium sandbox refused to initialise this helper".to_string());
        }
        Ok(Self { library, context })
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let symbol = unsafe { libc::dlsym(self.library, c"cef_sandbox_destroy".as_ptr()) };
        if !symbol.is_null() {
            let destroy: SandboxDestroy = unsafe { std::mem::transmute(symbol) };
            unsafe { destroy(self.context) };
        }
    }
}

pub struct Engine {
    _private: (),
}

impl Engine {
    pub fn load(role: Role) -> Result<Self, String> {
        let framework = current_framework(role)?;
        let binary = framework.join(FRAMEWORK_BINARY);
        let path = c_path(&binary)?;
        let loaded = unsafe { cef::load_library(Some(&*path.as_ptr())) };
        if loaded != 1 {
            return Err(format!(
                "cannot load the browser engine from {}",
                binary.display()
            ));
        }
        Ok(Self { _private: () })
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = cef::unload_library();
    }
}

pub mod application {
    use std::ffi::CStr;

    use objc2::runtime::{AnyClass, AnyObject, AnyProtocol, Bool, ClassBuilder, Sel};
    use objc2::{msg_send, sel};

    const CLASS_NAME: &CStr = c"PaneflowBrowserHostApplication";
    const HANDLING_IVAR: &CStr = c"paneflowHandlingSendEvent";
    const PROTOCOLS: [&CStr; 3] = [c"CrAppProtocol", c"CrAppControlProtocol", c"CefAppProtocol"];
    const ACTIVATION_POLICY_PROHIBITED: isize = 2;

    #[link(name = "AppKit", kind = "framework")]
    unsafe extern "C" {}

    fn application_class() -> Option<&'static AnyClass> {
        AnyClass::get(c"NSApplication")
    }

    fn handling_flag(this: &AnyObject) -> Option<*mut Bool> {
        let ivar = this.class().instance_variable(HANDLING_IVAR)?;
        Some(unsafe { ivar.load_ptr::<Bool>(this) })
    }

    extern "C-unwind" fn is_handling_send_event(this: &AnyObject, _: Sel) -> Bool {
        handling_flag(this).map_or(Bool::NO, |flag| unsafe { *flag })
    }

    extern "C-unwind" fn set_handling_send_event(this: &AnyObject, _: Sel, handling: Bool) {
        if let Some(flag) = handling_flag(this) {
            unsafe { *flag = handling };
        }
    }

    extern "C-unwind" fn send_event(this: &AnyObject, _: Sel, event: *mut AnyObject) {
        let Some(superclass) = application_class() else {
            return;
        };
        let previous = is_handling_send_event(this, sel!(isHandlingSendEvent));
        set_handling_send_event(this, sel!(setHandlingSendEvent:), Bool::YES);
        let _: () = unsafe { msg_send![super(this, superclass), sendEvent: event] };
        set_handling_send_event(this, sel!(setHandlingSendEvent:), previous);
    }

    pub fn install() -> Result<(), String> {
        let superclass = application_class().ok_or("AppKit has no NSApplication class")?;
        let class = match AnyClass::get(CLASS_NAME) {
            Some(class) => class,
            None => {
                let mut builder = ClassBuilder::new(CLASS_NAME, superclass)
                    .ok_or("cannot declare the browser host's application class")?;
                builder.add_ivar::<Bool>(HANDLING_IVAR);
                unsafe {
                    builder.add_method(
                        sel!(isHandlingSendEvent),
                        is_handling_send_event as extern "C-unwind" fn(_, _) -> _,
                    );
                    builder.add_method(
                        sel!(setHandlingSendEvent:),
                        set_handling_send_event as extern "C-unwind" fn(_, _, _),
                    );
                    builder.add_method(
                        sel!(sendEvent:),
                        send_event as extern "C-unwind" fn(_, _, _),
                    );
                }
                for name in PROTOCOLS {
                    if let Some(protocol) = AnyProtocol::get(name) {
                        builder.add_protocol(protocol);
                    }
                }
                builder.register()
            }
        };
        let application: *mut AnyObject = unsafe { msg_send![class, sharedApplication] };
        if application.is_null() {
            return Err("AppKit returned no shared application".to_string());
        }
        let application = unsafe { &*application };
        if !application.class().responds_to(sel!(isHandlingSendEvent)) {
            return Err(
                "the shared application was created before the browser host could declare its class"
                    .to_string(),
            );
        }
        let _: Bool =
            unsafe { msg_send![application, setActivationPolicy: ACTIVATION_POLICY_PROHIBITED] };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_browser_finds_the_framework_in_its_own_bundle() {
        let executable =
            Path::new("/r/paneflow-browser-host.app/Contents/MacOS/paneflow-browser-host");
        assert_eq!(
            framework_dir(executable, Role::Browser).unwrap(),
            Path::new("/r/paneflow-browser-host.app/Contents/Frameworks").join(FRAMEWORK)
        );
    }

    #[test]
    fn a_helper_finds_the_framework_beside_its_own_bundle() {
        let executable = Path::new(
            "/r/paneflow-browser-host.app/Contents/Frameworks/paneflow-browser-host Helper (Renderer).app/Contents/MacOS/paneflow-browser-host Helper (Renderer)",
        );
        assert_eq!(
            framework_dir(executable, Role::Helper).unwrap(),
            Path::new("/r/paneflow-browser-host.app/Contents/Frameworks").join(FRAMEWORK)
        );
    }

    #[test]
    fn a_bare_executable_has_no_framework() {
        assert_eq!(
            framework_dir(Path::new("paneflow-browser-host"), Role::Browser),
            None
        );
    }
}
