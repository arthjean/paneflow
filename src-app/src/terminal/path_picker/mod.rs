mod folder;
mod fuzzy;
pub(crate) mod project_files;
mod rank;
mod render;
mod word;
pub(in crate::terminal) mod wsl;

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    App, AppContext, Bounds, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyDownEvent,
    Keystroke, Pixels, Point, Subscription, Task, UniformListScrollHandle, Window,
};

use crate::app::diff_dock::code::spawn_blocking_then;
use crate::terminal::types::ShellQuoting;
use crate::ui_primitives::compact_pick::PAGE;
use crate::widgets::text_input::TextInput;
use folder::{Folder, Listing, Places, Row, Status, Typed};
pub(crate) use word::Insertion;
use word::Word;

const LOADING_GRACE: Duration = Duration::from_millis(150);

pub(crate) enum PathPickerEvent {
    Picked(Insertion),
    Refused,
    Dismissed { refocus: bool },
}

pub(crate) struct PathPicker {
    input: Entity<TextInput>,
    places: Option<Places>,
    quoting: ShellQuoting,
    anchor: Bounds<Pixels>,
    word: Word,
    typed: String,
    opened: bool,
    folders: HashMap<PathBuf, Option<Folder>>,
    listing: Listing,
    outdated: bool,
    grace: Option<Task<()>>,
    query: String,
    selected: usize,
    pointer: Option<Point<Pixels>>,
    above: bool,
    reveal_selected: bool,
    scroll: UniformListScrollHandle,
    _opening: Task<()>,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<PathPickerEvent> for PathPicker {}

impl Focusable for PathPicker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.read(cx).focus_handle.clone()
    }
}

impl PathPicker {
    pub(crate) fn new(
        cwd: Option<String>,
        line: &str,
        quoting: ShellQuoting,
        anchor: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            TextInput::new("", "Path", cx)
                .with_accessible_name("Path")
                .with_caret_trail()
        });
        let focus = input.read(cx).focus_handle.clone();
        let subscriptions = [
            cx.observe(&input, |picker, input, cx| {
                let query = input.read(cx).value();
                if query != picker.query {
                    picker.query = query;
                    picker.selected = 0;
                    picker.refresh(cx);
                }
            }),
            cx.on_focus_out(&focus, window, |_, _, _, cx| {
                cx.emit(PathPickerEvent::Dismissed { refocus: false });
            }),
        ];
        let opening = cx.spawn(async move |picker, cx| {
            cx.background_executor().timer(LOADING_GRACE).await;
            let _ = picker.update(cx, |picker, cx| picker.open(cx));
        });
        let mut picker = Self {
            input,
            places: None,
            quoting,
            anchor,
            word: Word::ending(line, quoting),
            typed: String::new(),
            opened: false,
            folders: HashMap::new(),
            listing: Listing::Status(Status::Loading),
            outdated: false,
            grace: None,
            query: String::new(),
            selected: 0,
            pointer: None,
            above: false,
            reveal_selected: false,
            scroll: UniformListScrollHandle::new(),
            _opening: opening,
            _subscriptions: subscriptions,
        };
        if quoting == ShellQuoting::Wsl {
            spawn_blocking_then(cx, wsl::roots, move |picker: &mut Self, roots, cx| {
                let base = cwd.and_then(|cwd| match &roots {
                    Some(roots) if cwd.starts_with('/') => Some(roots.to_windows(&cwd)),
                    _ if cwd.starts_with('/') => None,
                    _ => Some(PathBuf::from(cwd)),
                });
                let home = roots.as_ref().map(|roots| roots.home());
                picker.locate(
                    Places {
                        base,
                        home,
                        wsl: roots,
                    },
                    cx,
                );
            });
        } else {
            picker.locate(
                Places {
                    base: cwd.map(PathBuf::from),
                    home: dirs::home_dir(),
                    wsl: None,
                },
                cx,
            );
        }
        picker
    }

    fn locate(&mut self, places: Places, cx: &mut Context<Self>) {
        let base = places.resolve("");
        self.places = Some(places);
        if let Some(base) = base {
            self.load(base, cx);
        }
        self.settle(cx);
    }

    fn load(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        if self.folders.contains_key(&folder) {
            return;
        }
        self.folders.insert(folder.clone(), None);
        spawn_blocking_then(
            cx,
            move || (folder::read(&folder), folder),
            |picker: &mut Self, (read, folder), cx| {
                picker.folders.insert(folder, Some(read));
                picker.settle(cx);
            },
        );
    }

    fn settle(&mut self, cx: &mut Context<Self>) {
        self.show_placeholder(cx);
        if !self.opened {
            self.adopt_word(cx);
        }
        self.refresh(cx);
    }

    fn show_placeholder(&mut self, cx: &mut Context<Self>) {
        let Some(places) = &self.places else {
            return;
        };
        let readable = places
            .resolve("")
            .is_some_and(|base| matches!(self.folders.get(&base), Some(Some(Ok(_)))));
        if readable && let Some(placeholder) = places.placeholder(self.quoting) {
            self.input
                .update(cx, |input, cx| input.set_placeholder(placeholder, cx));
        }
    }

    fn adopt_word(&mut self, cx: &mut Context<Self>) {
        let Some(places) = &self.places else {
            return;
        };
        let typed = Typed::new(&self.word.plain);
        let Some(folder) = places.resolve(typed.folder) else {
            self.open(cx);
            return;
        };
        let known = match self.folders.get(&folder) {
            None => {
                self.load(folder, cx);
                return;
            }
            Some(None) => return,
            Some(Some(read)) => read
                .as_ref()
                .is_ok_and(|entries| folder::offers(entries, typed.name)),
        };
        let untouched = self.input.read(cx).value().is_empty();
        if known && untouched && !self.word.plain.is_empty() {
            let word = std::mem::take(&mut self.word);
            self.typed = word.raw;
            self.query = word.plain.clone();
            self.input.update(cx, |input, cx| {
                input.set_value(word.plain, cx);
                input.settle_caret_trail();
            });
        }
        self.open(cx);
    }

    fn open(&mut self, cx: &mut Context<Self>) {
        if !self.opened {
            self.opened = true;
            cx.notify();
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(places) = &self.places else {
            return;
        };
        let typed = Typed::new(&self.query);
        let Some(folder) = places.resolve(typed.folder) else {
            self.show(Listing::Status(Status::Unavailable), cx);
            return;
        };
        let listing = match self.folders.get(&folder) {
            Some(Some(Ok(entries))) => folder::list(entries, typed, self.quoting),
            Some(Some(Err(failure))) => Listing::Status(Status::Failed(failure.clone())),
            loading => {
                if loading.is_none() {
                    self.load(folder, cx);
                }
                self.wait_for_the_folder(cx);
                return;
            }
        };
        self.show(listing, cx);
    }

    fn show(&mut self, listing: Listing, cx: &mut Context<Self>) {
        self.listing = listing;
        self.outdated = false;
        self.grace = None;
        self.selected = self.selected.min(self.rows().len().saturating_sub(1));
        self.reveal_selected = true;
        self.suggest(cx);
        cx.notify();
    }

    fn wait_for_the_folder(&mut self, cx: &mut Context<Self>) {
        self.outdated = true;
        if self.grace.is_none() {
            self.grace = Some(cx.spawn(async move |picker, cx| {
                cx.background_executor().timer(LOADING_GRACE).await;
                let _ = picker.update(cx, |picker, cx| {
                    picker.listing = Listing::Status(Status::Loading);
                    picker.suggest(cx);
                    cx.notify();
                });
            }));
        }
        self.reveal_selected = true;
        cx.notify();
    }

    fn suggest(&mut self, cx: &mut Context<Self>) {
        let completion = self
            .rows()
            .get(self.selected)
            .map(|row| row.value.clone().into());
        self.input
            .update(cx, |input, cx| input.set_completion(completion, cx));
    }

    fn rows(&self) -> &[Row] {
        match &self.listing {
            Listing::Rows(rows) => rows,
            Listing::Status(_) => &[],
        }
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        let index = index.min(self.rows().len().saturating_sub(1));
        if index != self.selected {
            self.selected = index;
            self.reveal_selected = true;
            self.suggest(cx);
            cx.notify();
        }
    }

    fn step(&mut self, rows: usize, away_from_field: bool, cx: &mut Context<Self>) {
        let next = if away_from_field {
            self.selected.saturating_add(rows)
        } else {
            self.selected.saturating_sub(rows)
        };
        self.select(next, cx);
    }

    fn point_at(&mut self, index: usize, pointer: Point<Pixels>, cx: &mut Context<Self>) {
        if self.pointer.replace(pointer) != Some(pointer) {
            self.select(index, cx);
        }
    }

    fn current(&self, index: usize) -> Option<&Row> {
        self.rows().get(index).filter(|_| !self.outdated)
    }

    fn complete(&mut self, cx: &mut Context<Self>) {
        if let Some(value) = self.current(self.selected).map(|row| row.value.clone()) {
            self.input
                .update(cx, |input, cx| input.set_value(value, cx));
        }
    }

    fn accept(&mut self, index: usize, cx: &mut Context<Self>) {
        let value = match self.current(index) {
            Some(row) => row.value.as_str(),
            None if !self.query.is_empty() => self.query.as_str(),
            None => return,
        };
        let Some(places) = &self.places else {
            return;
        };
        cx.emit(
            match word::insertion(value, &self.typed, self.quoting, places) {
                Ok(insertion) => PathPickerEvent::Picked(insertion),
                Err(word::HasControlCharacters) => PathPickerEvent::Refused,
            },
        );
    }

    fn handle_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if is_own_shortcut(&event.keystroke, cx) {
            cx.emit(PathPickerEvent::Dismissed { refocus: true });
            cx.stop_propagation();
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" => cx.emit(PathPickerEvent::Dismissed { refocus: true }),
            "enter" => self.accept(self.selected, cx),
            "tab" => self.complete(cx),
            "up" => self.step(1, self.above, cx),
            "down" => self.step(1, !self.above, cx),
            "pageup" => self.step(PAGE, self.above, cx),
            "pagedown" => self.step(PAGE, !self.above, cx),
            _ => return,
        }
        cx.stop_propagation();
    }
}

fn is_own_shortcut(keystroke: &Keystroke, cx: &App) -> bool {
    cx.key_bindings()
        .borrow()
        .bindings_for_action(&crate::InsertPath)
        .any(|binding| binding.match_keystrokes(std::slice::from_ref(keystroke)) == Some(false))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::Path;
    use std::rc::Rc;

    use gpui::{TestAppContext, VisualTestContext, point, px};

    use super::*;

    fn open(
        cx: &mut TestAppContext,
        base: &Path,
        line: &str,
    ) -> (Entity<PathPicker>, VisualTestContext) {
        let cwd = Some(base.to_string_lossy().into_owned());
        let line = line.to_owned();
        let (picker, mut cx) = cx.add_window_view(|window, cx| {
            PathPicker::new(
                cwd,
                &line,
                ShellQuoting::Posix,
                Bounds::default(),
                window,
                cx,
            )
        });
        picker.update_in(&mut cx, |picker, window, cx| {
            let focus = picker.focus_handle(cx);
            window.focus(&focus, cx);
        });
        cx.run_until_parked_with_frame();
        (picker, cx)
    }

    fn insertions(
        picker: &Entity<PathPicker>,
        cx: &mut VisualTestContext,
    ) -> Rc<RefCell<Vec<Insertion>>> {
        let inserted = Rc::new(RefCell::new(Vec::new()));
        let sink = inserted.clone();
        cx.update(|_, cx| {
            cx.subscribe(picker, move |_, event: &PathPickerEvent, _| {
                if let PathPickerEvent::Picked(insertion) = event {
                    sink.borrow_mut().push(insertion.clone());
                }
            })
            .detach();
        });
        inserted
    }

    fn insertion(erased: usize, text: &str) -> Insertion {
        Insertion {
            erased,
            text: text.to_owned(),
        }
    }

    fn values(picker: &Entity<PathPicker>, cx: &mut VisualTestContext) -> Vec<String> {
        picker.read_with(cx, |picker, _| {
            picker.rows().iter().map(|row| row.value.clone()).collect()
        })
    }

    fn project() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("src")).expect("src");
        std::fs::write(dir.path().join("src").join("main.rs"), b"").expect("main.rs");
        std::fs::write(dir.path().join("readme.md"), b"").expect("readme");
        dir
    }

    #[gpui::test]
    fn tab_enters_the_selected_folder_and_enter_inserts_the_path(cx: &mut TestAppContext) {
        let dir = project();
        let (picker, mut cx) = open(cx, dir.path(), "$ cat ");
        let cx = &mut cx;
        let inserted = insertions(&picker, cx);
        assert_eq!(values(&picker, cx), ["readme.md", "src/"]);

        cx.simulate_input("sr");
        cx.run_until_parked_with_frame();
        picker.read_with(cx, |picker, cx| {
            assert_eq!(
                picker.input.read(cx).completion_shown().as_deref(),
                Some("c/")
            );
        });
        cx.simulate_keystrokes("tab");
        cx.run_until_parked_with_frame();
        assert_eq!(values(&picker, cx), ["src/", "src/main.rs"]);

        cx.simulate_keystrokes("down enter");
        cx.run_until_parked_with_frame();
        assert_eq!(*inserted.borrow(), [insertion(0, "src/main.rs")]);
    }

    #[gpui::test]
    fn the_word_before_the_cursor_fills_the_field_and_is_continued(cx: &mut TestAppContext) {
        let dir = project();
        let (picker, mut cx) = open(cx, dir.path(), "$ cat src/ma");
        let cx = &mut cx;
        let inserted = insertions(&picker, cx);
        picker.read_with(cx, |picker, cx| {
            assert_eq!(picker.input.read(cx).value(), "src/ma");
            assert!(picker.opened);
        });
        assert_eq!(values(&picker, cx), ["src/main.rs"]);

        cx.simulate_keystrokes("enter");
        cx.run_until_parked_with_frame();
        assert_eq!(*inserted.borrow(), [insertion(0, "in.rs")]);
    }

    #[gpui::test]
    fn a_replaced_word_is_erased_before_the_path(cx: &mut TestAppContext) {
        let dir = project();
        let (picker, mut cx) = open(cx, dir.path(), "$ cat src/");
        let cx = &mut cx;
        let inserted = insertions(&picker, cx);
        picker.update(cx, |picker, cx| {
            picker
                .input
                .update(cx, |input, cx| input.set_value("read", cx))
        });
        cx.run_until_parked_with_frame();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked_with_frame();
        assert_eq!(*inserted.borrow(), [insertion(4, "readme.md")]);
    }

    #[gpui::test]
    fn a_word_that_names_nothing_leaves_the_field_empty(cx: &mut TestAppContext) {
        let dir = project();
        let (picker, mut cx) = open(cx, dir.path(), "$ zzz");
        let cx = &mut cx;
        let inserted = insertions(&picker, cx);
        picker.read_with(cx, |picker, cx| {
            assert_eq!(picker.input.read(cx).value(), "");
        });
        cx.simulate_input("new.txt");
        cx.run_until_parked_with_frame();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked_with_frame();
        assert_eq!(
            *inserted.borrow(),
            [insertion(0, "new.txt")],
            "a path that matches nothing is inserted as typed"
        );
    }

    #[gpui::test]
    fn arrows_stop_at_the_ends_and_typing_selects_the_first_row(cx: &mut TestAppContext) {
        let dir = project();
        let (picker, mut cx) = open(cx, dir.path(), "");
        let cx = &mut cx;
        let selected =
            |cx: &mut VisualTestContext| picker.read_with(cx, |picker, _| picker.selected);
        cx.simulate_keystrokes("down down down");
        assert_eq!(selected(cx), 1);
        cx.simulate_keystrokes("pageup");
        assert_eq!(selected(cx), 0);
        cx.simulate_keystrokes("pagedown");
        assert_eq!(selected(cx), 1);
        cx.simulate_input("r");
        cx.run_until_parked_with_frame();
        assert_eq!(selected(cx), 0);
    }

    #[gpui::test]
    fn a_still_pointer_does_not_take_the_selection(cx: &mut TestAppContext) {
        let dir = project();
        let (picker, mut cx) = open(cx, dir.path(), "");
        let cx = &mut cx;
        picker.update(cx, |picker, cx| {
            let still = point(px(5.), px(5.));
            picker.point_at(1, still, cx);
            assert_eq!(picker.selected, 1);
            picker.select(0, cx);
            picker.point_at(1, still, cx);
            assert_eq!(picker.selected, 0);
        });
    }

    #[gpui::test]
    fn the_previous_rows_stay_until_a_slow_folder_has_had_its_grace(cx: &mut TestAppContext) {
        let dir = project();
        let (picker, mut cx) = open(cx, dir.path(), "");
        let cx = &mut cx;
        let slow = dir.path().join("src");
        picker.update(cx, |picker, cx| {
            picker.folders.insert(slow, None);
            picker
                .input
                .update(cx, |input, cx| input.set_value("src/", cx));
        });
        cx.run_until_parked_with_frame();
        assert_eq!(values(&picker, cx), ["readme.md", "src/"]);

        cx.advance_clock(LOADING_GRACE);
        cx.run_until_parked_with_frame();
        picker.read_with(cx, |picker, _| {
            assert_eq!(picker.listing, Listing::Status(Status::Loading));
        });
    }
}
