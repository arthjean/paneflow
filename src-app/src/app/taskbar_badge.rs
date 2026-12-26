#[cfg(all(not(test), target_os = "linux"))]
mod linux;
#[cfg(target_os = "windows")]
#[cfg_attr(test, allow(dead_code))]
mod windows;

#[derive(Default)]
pub(crate) struct TaskbarBadge {
    shown: usize,
    #[cfg(target_os = "windows")]
    window: Option<isize>,
}

impl TaskbarBadge {
    pub(crate) fn follow(&mut self, window: &gpui::Window) {
        #[cfg(target_os = "windows")]
        if self.window.is_none() {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(handle) = HasWindowHandle::window_handle(window)
                && let RawWindowHandle::Win32(handle) = handle.as_raw()
            {
                self.window = Some(handle.hwnd.get());
            }
        }
        #[cfg(not(target_os = "windows"))]
        let _ = window;
    }

    pub(crate) fn show(&mut self, count: usize) {
        if self.shown == count {
            return;
        }
        #[cfg(target_os = "windows")]
        if self.window.is_none() {
            return;
        }
        self.shown = count;
        #[cfg(not(test))]
        self.publish(count);
    }

    #[cfg(all(not(test), target_os = "windows"))]
    fn publish(&self, count: usize) {
        if let Some(window) = self.window {
            windows::publish(window, count);
        }
    }

    #[cfg(all(not(test), target_os = "linux"))]
    fn publish(&self, count: usize) {
        linux::publish(count);
    }

    #[cfg(all(not(test), target_os = "macos"))]
    fn publish(&self, count: usize) {
        use objc::runtime::Object;
        use objc::{class, msg_send, sel, sel_impl};

        let label = badge_label(count).and_then(|label| std::ffi::CString::new(label).ok());
        unsafe {
            let app: *mut Object = msg_send![class!(NSApplication), sharedApplication];
            let tile: *mut Object = msg_send![app, dockTile];
            let text: *mut Object = match &label {
                Some(label) => msg_send![class!(NSString), stringWithUTF8String: label.as_ptr()],
                None => std::ptr::null_mut(),
            };
            let _: () = msg_send![tile, setBadgeLabel: text];
        }
    }
}

#[cfg_attr(target_os = "linux", allow(dead_code))]
fn badge_label(count: usize) -> Option<String> {
    match count {
        0 => None,
        1..=9 => Some(count.to_string()),
        _ => Some("9+".to_string()),
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn badge_description(count: usize) -> String {
    if count == 1 {
        "1 tab needs you".to_string()
    } else {
        format!("{count} tabs need you")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_badge_counts_to_nine_then_says_more() {
        assert_eq!(badge_label(0), None);
        assert_eq!(badge_label(9).as_deref(), Some("9"));
        assert_eq!(badge_label(10).as_deref(), Some("9+"));
        assert_eq!(badge_description(1), "1 tab needs you");
        assert_eq!(badge_description(12), "12 tabs need you");
    }
}
