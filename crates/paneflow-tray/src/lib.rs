use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "windows.rs"]
mod platform;

pub use platform::copy_text;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Glyph {
    Running,
    Stopped,
    Attention,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Bar {
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pixels {
    pub side: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    Separator,
    Text(String),
    Choice { label: String, id: u32 },
}

impl Entry {
    pub fn text(label: impl Into<String>) -> Self {
        Self::Text(label.into())
    }

    pub fn choice(label: impl Into<String>, id: u32) -> Self {
        Self::Choice {
            label: label.into(),
            id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    pub glyph: Glyph,
    pub tooltip: String,
    pub entries: Vec<Entry>,
}

pub type Paint = fn(Glyph, Bar, u32) -> Option<Pixels>;

pub struct Tray {
    pub id: String,
    pub view: View,
    pub primary: u32,
    pub paint: Paint,
    pub choose: Arc<dyn Fn(u32) + Send + Sync>,
}

impl Tray {
    pub fn run(self, work: impl FnOnce(Updates) + Send + 'static) -> io::Result<()> {
        platform::run(self, Box::new(work))
    }
}

struct Shared {
    view: Mutex<View>,
    leaving: AtomicBool,
}

impl Shared {
    fn new(view: View) -> Arc<Self> {
        Arc::new(Self {
            view: Mutex::new(view),
            leaving: AtomicBool::new(false),
        })
    }

    fn view(&self) -> View {
        self.view
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn is_leaving(&self) -> bool {
        self.leaving.load(Ordering::Acquire)
    }
}

pub struct Updates {
    shared: Arc<Shared>,
    wake: Box<dyn Fn() + Send>,
}

impl Updates {
    pub fn show(&self, view: View) {
        {
            let mut shown = self
                .shared
                .view
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if *shown == view {
                return;
            }
            *shown = view;
        }
        (self.wake)();
    }

    pub fn leave(&self) {
        self.shared.leaving.store(true, Ordering::Release);
        (self.wake)();
    }
}

impl Drop for Updates {
    fn drop(&mut self) {
        self.leave();
    }
}

type Work = Box<dyn FnOnce(Updates) + Send>;

fn start_work(work: Work, updates: Updates) -> io::Result<()> {
    std::thread::Builder::new()
        .name("paneflow-tray-work".into())
        .spawn(move || work(updates))
        .map(drop)
}

fn choose_aside(choose: &Arc<dyn Fn(u32) + Send + Sync>, id: u32) {
    let choose = Arc::clone(choose);
    let _ = std::thread::Builder::new()
        .name("paneflow-tray-choice".into())
        .spawn(move || choose(id));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn view(tooltip: &str) -> View {
        View {
            glyph: Glyph::Running,
            tooltip: tooltip.into(),
            entries: vec![
                Entry::text("one"),
                Entry::Separator,
                Entry::choice("two", 2),
            ],
        }
    }

    #[test]
    fn only_a_changed_view_wakes_the_icon_and_a_finished_worker_removes_it() {
        let shared = Shared::new(view("first"));
        let woken = Arc::new(AtomicUsize::new(0));
        let updates = Updates {
            shared: Arc::clone(&shared),
            wake: {
                let woken = Arc::clone(&woken);
                Box::new(move || {
                    woken.fetch_add(1, Ordering::SeqCst);
                })
            },
        };
        updates.show(view("first"));
        assert_eq!(woken.load(Ordering::SeqCst), 0);
        updates.show(view("second"));
        assert_eq!(woken.load(Ordering::SeqCst), 1);
        assert_eq!(shared.view().tooltip, "second");
        assert!(!shared.is_leaving());
        drop(updates);
        assert!(shared.is_leaving());
        assert_eq!(woken.load(Ordering::SeqCst), 2);
    }
}
