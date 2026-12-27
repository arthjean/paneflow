use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use std::time::Duration;

use paneflow_api::methods::surface_type::{SurfaceApi, SurfaceMethod, SurfaceType, SurfaceVariant};
use paneflow_home::held::Folder;
use paneflow_host::drawn::{Screen, ScreenHandle, ScreenSize};
use paneflow_serve::canvas::{
    self, Drawing, Event, Flow, Input, Key, Modifiers, MouseButton, Page, Pointer, PointerAction,
};
use paneflow_serve::registry::ServeError;
use paneflow_serve::surface_states::NotSaved;
use paneflow_serve::surface_types::{RunningSurface, Starting, SurfaceDriver};
use ratatui_core::layout::Rect;
use ratatui_core::style::{Color, Style};
use ratatui_core::text::Line;
use ratatui_widgets::list::{List, ListItem, ListState};
use serde_json::{Map, Value, json};

const HEAD: u16 = 2;
const ANNOUNCED: &[u8] =
    b"\x1b]52;c;QWRh\x07\x1b]777;notify;Roster;Ada is here\x07\x1b]9;4;1;40\x07";
const BELL: &[u8] = b"\x07";

#[derive(Default)]
pub struct Gate {
    shut: Mutex<bool>,
    moved: Condvar,
    waiting: Mutex<usize>,
}

impl Gate {
    pub fn shut(&self) {
        *self.shut.lock().unwrap() = true;
    }

    pub fn open(&self) {
        *self.shut.lock().unwrap() = false;
        self.moved.notify_all();
    }

    pub fn pass(&self) {
        *self.waiting.lock().unwrap() += 1;
        let mut shut = self.shut.lock().unwrap();
        while *shut {
            shut = self.moved.wait(shut).unwrap();
        }
        drop(shut);
        *self.waiting.lock().unwrap() -= 1;
    }

    pub fn holds(&self) -> usize {
        if *self.shut.lock().unwrap() {
            *self.waiting.lock().unwrap()
        } else {
            0
        }
    }
}

#[derive(Clone, Default)]
pub struct Gates {
    pub start: Arc<Gate>,
    pub draw: Arc<Gate>,
    pub stop: Arc<Gate>,
}

#[derive(Clone)]
pub struct Roster {
    pub name: &'static str,
    pub gates: Gates,
    pub starts: Arc<AtomicUsize>,
    pub refuses: Arc<AtomicBool>,
    pub ends_early: Arc<AtomicBool>,
    pub deadline: Duration,
}

impl Roster {
    pub fn named(name: &'static str) -> Self {
        Self {
            name,
            gates: Gates::default(),
            starts: Arc::default(),
            refuses: Arc::default(),
            ends_early: Arc::default(),
            deadline: Duration::from_secs(30),
        }
    }
}

struct Names {
    names: Arc<Mutex<Vec<String>>>,
    screen: Mutex<Option<ScreenHandle>>,
    gates: Gates,
    ends_early: Arc<AtomicBool>,
    leaving: Arc<AtomicBool>,
    returned: Gate,
}

struct Returning<'a>(&'a Gate);

impl Drop for Returning<'_> {
    fn drop(&mut self) {
        self.0.open();
    }
}

impl SurfaceDriver for Roster {
    fn describe(&self) -> SurfaceType {
        SurfaceType {
            name: self.name.into(),
            title: "Roster".into(),
            description: "A list of names.".into(),
            variants: vec![SurfaceVariant {
                name: "plain".into(),
                variant: format!("{}.plain", self.name),
                title: "Roster".into(),
                options_schema: Some(json!({
                    "type": "object",
                    "properties": {"names": {"type": "array", "items": {"type": "string"}}},
                    "additionalProperties": false
                })),
                ui: vec!["terminal".into()],
                ..SurfaceVariant::default()
            }],
            api: SurfaceApi {
                methods: [(
                    "add".to_string(),
                    SurfaceMethod {
                        description: "Add a name.".into(),
                        input_schema: json!({"type": "object", "required": ["name"],
                            "properties": {"name": {"type": "string"}}}),
                        output_schema: json!({"type": "integer"}),
                        actions: Vec::new(),
                    },
                )]
                .into(),
                ..SurfaceApi::default()
            },
            ..SurfaceType::default()
        }
    }

    fn deadline(&self) -> Duration {
        self.deadline
    }

    fn start(&self, starting: Starting) -> Result<Arc<dyn RunningSurface>, ServeError> {
        self.starts.fetch_add(1, Ordering::AcqRel);
        self.gates.start.pass();
        if self.refuses.load(Ordering::Acquire) {
            return Err(ServeError::invalid_params("the names cannot be read"));
        }
        let names = starting
            .definition
            .options
            .as_ref()
            .and_then(|options| options["names"].as_array())
            .map(|names| {
                names
                    .iter()
                    .filter_map(|name| name.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_else(|| vec!["Ada".into(), "Grace".into(), "Linus".into()]);
        Ok(Arc::new(Names {
            names: Arc::new(Mutex::new(names)),
            screen: Mutex::default(),
            gates: self.gates.clone(),
            ends_early: Arc::clone(&self.ends_early),
            leaving: Arc::default(),
            returned: Gate::default(),
        }))
    }
}

impl RunningSurface for Names {
    fn call(&self, _: &str, args: Map<String, Value>) -> Result<Value, ServeError> {
        let mut names = self.names.lock().unwrap_or_else(PoisonError::into_inner);
        names.push(args["name"].as_str().unwrap_or_default().to_string());
        let count = names.len();
        drop(names);
        let screen = self.screen.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(screen) = &*screen {
            screen.wake();
        }
        Ok(json!(count))
    }

    fn draw(&self, screen: Screen) -> Result<(), String> {
        self.returned.shut();
        let _returning = Returning(&self.returned);
        *self.screen.lock().unwrap_or_else(PoisonError::into_inner) = Some(screen.handle());
        let mut view = View {
            names: Arc::clone(&self.names),
            chosen: 0,
            size: screen.size(),
            background: "none".into(),
            tint: Color::Reset,
            said: "nothing".into(),
            draw: Arc::clone(&self.gates.draw),
            fails: false,
            announces: None,
            leaving: Arc::clone(&self.leaving),
        };
        canvas::run(&screen, &mut view)?;
        while let Some(announced) = view.announces.take() {
            if screen.write(announced).is_err() {
                return Ok(());
            }
            canvas::run(&screen, &mut view)?;
        }
        if view.fails {
            return Err("the names\u{1b}[31m are gone".into());
        }
        Ok(())
    }

    fn save(&self, _: &Folder) -> Result<bool, NotSaved> {
        if self.ends_early.load(Ordering::Acquire) {
            self.leaving.store(true, Ordering::Release);
            if let Ok(screen) = self.screen.lock()
                && let Some(screen) = &*screen
            {
                screen.wake();
            }
            self.returned.pass();
            std::thread::sleep(Duration::from_millis(200));
        }
        Ok(false)
    }

    fn stop(&self) {
        self.gates.stop.pass();
    }
}

struct View {
    names: Arc<Mutex<Vec<String>>>,
    chosen: usize,
    size: ScreenSize,
    background: String,
    tint: Color,
    said: String,
    draw: Arc<Gate>,
    fails: bool,
    announces: Option<&'static [u8]>,
    leaving: Arc<AtomicBool>,
}

impl View {
    fn count(&self) -> usize {
        self.names.lock().unwrap().len()
    }

    fn choose(&mut self, chosen: usize) -> Flow {
        self.chosen = chosen.min(self.count().saturating_sub(1));
        Flow::Draw
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) -> Flow {
        match key {
            Key::Down => self.choose(self.chosen + 1),
            Key::Up => self.choose(self.chosen.saturating_sub(1)),
            Key::Character('q') => Flow::End,
            Key::Character('*') => {
                self.announces = Some(ANNOUNCED);
                self.said = "the news".into();
                Flow::End
            }
            Key::Character('&') => {
                self.announces = Some(BELL);
                Flow::End
            }
            Key::Character('!') => {
                self.fails = true;
                Flow::End
            }
            Key::Character('p') if modifiers.contains(Modifiers::CONTROL) => {
                panic!("the roster fell over")
            }
            Key::Character(typed) => {
                self.said = format!("{typed}");
                Flow::Draw
            }
            _ => Flow::Ignore,
        }
    }
}

impl Drawing for View {
    fn title(&self) -> String {
        format!("Roster of {}", self.count())
    }

    fn draw(&mut self, page: &mut Page<'_>) {
        self.draw.pass();
        let area = page.area();
        let row = |row| Rect::new(0, row, area.width, 1);
        page.render(
            Line::raw(format!(
                "{}x{} on {}",
                self.size.cols, self.size.rows, self.background
            )),
            row(0),
        );
        page.render(Line::raw(format!("said {}", self.said)), row(1));
        let names = self.names.lock().unwrap().clone();
        let list = List::new(names.into_iter().map(ListItem::new))
            .highlight_symbol("> ")
            .highlight_style(Style::new().fg(self.tint));
        let mut state = ListState::default().with_selected(Some(self.chosen));
        let body = Rect::new(0, HEAD, area.width, area.height.saturating_sub(HEAD));
        page.render_stateful(list, body, &mut state);
    }

    fn event(&mut self, event: Event) -> Flow {
        match event {
            Event::Input(Input::Key(key, modifiers)) => self.key(key, modifiers),
            Event::Input(Input::Paste(text)) => {
                self.said = text;
                Flow::Draw
            }
            Event::Input(Input::Pointer(Pointer { action, row, .. })) => match action {
                PointerAction::Press(MouseButton::Left) if row >= HEAD => {
                    self.choose(usize::from(row - HEAD))
                }
                PointerAction::Wheel { lines, .. } => {
                    self.choose(self.chosen.saturating_add_signed(isize::from(lines)))
                }
                _ => Flow::Ignore,
            },
            Event::Input(Input::Focus(_)) | Event::Elapsed => Flow::Ignore,
            Event::Resized(size) => {
                self.size = size;
                Flow::Draw
            }
            Event::Recolored(look) => {
                let [r, g, b] = look.background;
                self.background = format!("#{r:02x}{g:02x}{b:02x}");
                let [r, g, b] = look.foreground;
                self.tint = Color::Rgb(r, g, b);
                Flow::Draw
            }
            Event::Woken if self.leaving.load(Ordering::Acquire) => Flow::End,
            Event::Woken => Flow::Draw,
        }
    }
}
