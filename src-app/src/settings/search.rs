use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use gpui::{AnyElement, Div, IntoElement, ParentElement, Styled, div, prelude::*, px};

use crate::SettingsSection;

pub(crate) const TRANSITION_SECONDS: f32 = 0.18;

pub(crate) struct SettingCopy {
    pub title: &'static str,
    pub description: &'static str,
}

pub(crate) const DEFAULT_EDITOR: SettingCopy = SettingCopy {
    title: "Default editor",
    description: "Default application for opening files and folders.",
};
pub(crate) const DEFAULT_SHELL: SettingCopy = SettingCopy {
    title: "New tabs open",
    description: "Choose which shell opens in new terminals. Existing terminals keep their shell \
                  until restarted.",
};
pub(crate) const ON_QUIT: SettingCopy = SettingCopy {
    title: "Keep agents and terminals running after closing the window",
    description: "The server and your sessions keep working in the background after the window closes. Turn this off to end them and stop the server.",
};
pub(crate) const SHOW_TRAY_ICON: SettingCopy = SettingCopy {
    title: if cfg!(target_os = "macos") {
        "Show menu bar icon"
    } else {
        "Show tray icon"
    },
    description: if cfg!(target_os = "windows") {
        "Show Paneflow in the notification area while the server is running."
    } else if cfg!(target_os = "macos") {
        "Show Paneflow in the menu bar while the server is running."
    } else {
        "Show Paneflow in the desktop's status tray while the server is running."
    },
};
pub(crate) const KEEP_TRAY_ICON: SettingCopy = SettingCopy {
    title: if cfg!(target_os = "macos") {
        "Keep menu bar icon after closing the window"
    } else {
        "Keep tray icon after closing the window"
    },
    description: "Keep the icon after the window closes, for as long as the server is running.",
};
pub(crate) const FLOATING_TASKBAR_CORNER: SettingCopy = SettingCopy {
    title: "Floating taskbar corner",
    description: "The corner minimized floating windows line up in. Drag one to move them to another corner.",
};
pub(crate) const ADAPTIVE_COLOR_PALETTE: SettingCopy = SettingCopy {
    title: "Adaptive color palette",
    description: "Adjust terminal palette colors for readability against the theme background.",
};
pub(crate) const THEME_APPEARANCE: SettingCopy = SettingCopy {
    title: "Appearance",
    description: "Follow the system light or dark mode, or force one.",
};
pub(crate) const INTERFACE_STYLE: SettingCopy = SettingCopy {
    title: "Interface style",
    description: "Classic uses an edge-to-edge shell. Rounded uses an inset shell and continuous corners.",
};
pub(crate) const TAB_PLACEMENT: SettingCopy = SettingCopy {
    title: "Tab placement",
    description: "Show tabs in a bar above or below the panes, or in the sidebar on the left or right.",
};
pub(crate) const SIDEBAR_TABS: SettingCopy = SettingCopy {
    title: "Sidebar tabs",
    description: "Use Classic or Rounded tabs in Projects, Agents, and the tab bar, or follow the interface style.",
};
pub(crate) const ACTIVITY_TABS: SettingCopy = SettingCopy {
    title: "Activity tabs",
    description: "Use Classic or Rounded tabs in Show activity, or follow the interface style.",
};
pub(crate) const SIDEBAR_LOADER: SettingCopy = SettingCopy {
    title: "Loader",
    description: "Animation shown in the sidebar while a tab or an agent is working.",
};
pub(crate) const SIDEBAR_LOADER_TINT: SettingCopy = SettingCopy {
    title: "Tint loader",
    description: "Draw the loader in the agent's color instead of the neutral text color.",
};
pub(crate) const GLASS_PANES: SettingCopy = SettingCopy {
    title: "Glass",
    description: "Light the pane edges with either Themed or Blended backgrounds.",
};
pub(crate) const APP_ICON: SettingCopy = SettingCopy {
    title: "App icon",
    description: if cfg!(target_os = "windows") {
        "Icon shown in the title bar, taskbar, Alt+Tab, Start menu, and desktop shortcuts."
    } else if cfg!(target_os = "macos") {
        "Icon of the running app in the Dock. The Dock shows the installed icon again once \
         Paneflow quits."
    } else {
        "Icon of Paneflow in the dock, the app grid and the window switcher, set on its \
         desktop entry so it stays while Paneflow is closed."
    },
};
pub(crate) const BACKGROUND_STYLE: SettingCopy = SettingCopy {
    title: "Background style",
    description: "Themed paints the app in solid theme colors. Blended adds transparency: a \
                  window material that blurs the desktop behind Paneflow, under a veil of theme \
                  color.",
};
pub(crate) const REDUCE_MOTION: SettingCopy = SettingCopy {
    title: "Reduce motion",
    description: "Settle hover transitions and the sidebar slide instantly instead of animating \
                  them.",
};
pub(crate) const CURSOR_SHAPE: SettingCopy = SettingCopy {
    title: "Cursor style",
    description: "Default cursor shape before an application overrides it. Choose Block, Caret, or Underline.",
};
pub(crate) const CURSOR_SHADER: SettingCopy = SettingCopy {
    title: "Cursor shader",
    description: "Play a short effect when the terminal cursor jumps.",
};
pub(crate) const CURSOR_ROUNDED: SettingCopy = SettingCopy {
    title: "Rounded cursor",
    description: "Round the corners of the terminal cursor.",
};
pub(crate) const FONT_FAMILY: SettingCopy = SettingCopy {
    title: "Terminal font family",
    description: "Choose the font used by every terminal. Hot-reloads.",
};
pub(crate) const FONT_SIZE: SettingCopy = SettingCopy {
    title: "Font size",
    description: "Terminal font size in points (1-255). Hot-reloads.",
};
pub(crate) const LINE_HEIGHT: SettingCopy = SettingCopy {
    title: "Line height",
    description: "Terminal line-height multiplier (0.75-2.00). Hot-reloads.",
};
pub(crate) const SHOW_ALL: SettingCopy = SettingCopy {
    title: "Show all fonts",
    description: "Include proportional fonts in the terminal font list.",
};
pub(crate) const FONT_STYLE: SettingCopy = SettingCopy {
    title: "Font style",
    description: "Choose an installed face of the terminal font.",
};
pub(crate) const RENDER_STYLES: SettingCopy = SettingCopy {
    title: "Render bold and italic",
    description: "Draw bold and italic text, only one of them, or neither.",
};
pub(crate) const FORCE_STYLES: SettingCopy = SettingCopy {
    title: "Force bold and italic styles",
    description: "Use synthetic styles when native bold or italic faces are missing.",
};
pub(crate) const FONT_WEIGHT: SettingCopy = SettingCopy {
    title: "Font weight",
    description: "Controls terminal stroke thickness. Hot-reloads.",
};
pub(crate) const INTEGRATED_GLYPHS: SettingCopy = SettingCopy {
    title: "Integrated glyphs",
    description: "Draw block elements with Paneflow's built-in renderer instead of the font glyph.",
};
pub(crate) const COLOR_EMOJI: SettingCopy = SettingCopy {
    title: "Color emoji",
    description: "Render emoji in color when the platform font stack supports it.",
};
pub(crate) const MINIMUM_CONTRAST: SettingCopy = SettingCopy {
    title: "Minimum contrast",
    description: "Raises text contrast against its background. Auto uses 60 on every theme and \
                  never changes the theme's own colors.",
};
pub(crate) const SMOOTH_CURSOR_MOVEMENT: SettingCopy = SettingCopy {
    title: "Smooth movement",
    description: "Glide the terminal cursor between cells.",
};
pub(crate) const SCROLLBAR: SettingCopy = SettingCopy {
    title: "Scrollbar",
    description: "Overlay scrollbar that appears while scrolling or hovering the right edge. \
                  Takes effect on the next new terminal.",
};
pub(crate) const WORKTREE_ROOT: SettingCopy = SettingCopy {
    title: "Worktree root",
    description: "Directory where Paneflow creates managed worktrees, one subdirectory per \
                  repository. Worktrees already created elsewhere stay where they are.",
};
pub(crate) const AUTO_REMOVE_WORKTREES: SettingCopy = SettingCopy {
    title: "Remove old worktrees automatically",
    description: "A managed worktree is removed when its workspace closes, and the oldest ones \
                  are trimmed past the keep limit. Uncommitted changes are saved as a snapshot \
                  first, and the branch is never deleted. Untracked files that Git ignores, \
                  such as a local .env, are deleted without a copy.",
};
pub(crate) const WORKTREE_KEEP_LIMIT: SettingCopy = SettingCopy {
    title: "Keep limit",
    description: "Number of managed worktrees to keep before the oldest unopened ones are \
                  removed.",
};
pub(crate) const USAGE_PLAN_LIMITS: SettingCopy = SettingCopy {
    title: "Plan limits",
    description: "Session and weekly usage quota of each Claude Code and Codex plan, with the \
                  time each limit resets.",
};
pub(crate) const USAGE_SIDEBAR_CLAUDE_CODE: SettingCopy = SettingCopy {
    title: "Claude Code in the sidebar",
    description: "Count Claude Code plan limits in the sidebar gauge and list them in its panel.",
};
pub(crate) const USAGE_SIDEBAR_CODEX: SettingCopy = SettingCopy {
    title: "Codex in the sidebar",
    description: "Count Codex plan limits in the sidebar gauge and list them in its panel.",
};
pub(crate) const CLAUDE_FULL_ACCESS: SettingCopy = SettingCopy {
    title: "Full access for Claude Code",
    description: "Edits any file and runs networked commands without asking. No protection \
                  against prompt injection.",
};
pub(crate) const TERMINAL_BELL: SettingCopy = SettingCopy {
    title: "Terminal Bell",
    description: "Play a bell when a program rings the terminal bell.",
};
pub(crate) const SOUND_VOLUME: SettingCopy = SettingCopy {
    title: "Volume",
    description: "Volume of every sound Paneflow plays.",
};
pub(crate) const MUTE_ALL_SOUNDS: SettingCopy = SettingCopy {
    title: "Mute all sounds",
    description: "Silence every sound Paneflow plays, the terminal bell included. \
                  Notifications and badges still show.",
};
pub(crate) const STATUS_WORKING: SettingCopy = SettingCopy {
    title: "Working",
    description: "Shown when a program is busy or reports progress. Turning this off hides it \
                  in tabs and Activity, and stops its sound.",
};
pub(crate) const STATUS_BLOCKED: SettingCopy = SettingCopy {
    title: "Blocked",
    description: "Shown when a program needs you to respond. Turning this off hides it in tabs \
                  and Activity, and stops its sound and notifications.",
};
pub(crate) const STATUS_ERROR: SettingCopy = SettingCopy {
    title: "Error",
    description: "Shown when a program reports that something went wrong. Turning this off \
                  hides it in tabs and Activity, and stops its sound and notifications.",
};
pub(crate) const STATUS_DONE: SettingCopy = SettingCopy {
    title: "Done",
    description: "Shown when a program finishes a task. Turning this off hides it in tabs and \
                  Activity, and stops its sound and notifications.",
};
pub(crate) const SOUND_WORKING: SettingCopy = SettingCopy {
    title: "Working sound",
    description: "Sound played when a program in a background tab starts working.",
};
pub(crate) const SOUND_BLOCKED: SettingCopy = SettingCopy {
    title: "Blocked sound",
    description: "Sound played when a program in a background tab needs input.",
};
pub(crate) const SOUND_ERROR: SettingCopy = SettingCopy {
    title: "Error sound",
    description: "Sound played when a program in a background tab fails.",
};
pub(crate) const SOUND_DONE: SettingCopy = SettingCopy {
    title: "Done sound",
    description: "Sound played when a program in a background tab finishes.",
};
pub(crate) const TAB_ACTIVITY: SettingCopy = SettingCopy {
    title: "Show activity in tabs",
    description: "Show dots on tabs when a program in them is working, needs attention, fails \
                  or finishes. Turning this off also turns off Activity.",
};
pub(crate) const IDLE_IN_ACTIVITY: SettingCopy = SettingCopy {
    title: "Include idle processes in activity",
    description: "Keep tabs whose programs report that they're idle in Activity, even after \
                  you've seen them.",
};
pub(crate) const ANIMATE_BLOCKED_TABS: SettingCopy = SettingCopy {
    title: "Animate blocked tabs",
    description: "Bounce the icon of a tab that needs you. The badge always shows.",
};
pub(crate) const SYSTEM_NOTIFICATIONS: SettingCopy = SettingCopy {
    title: "Show system notifications",
    description: "Send a notification when a program needs you, fails or finishes while \
                  Paneflow is in the background. Click it to open the tab.",
};
pub(crate) const TASKBAR_BADGE: SettingCopy = SettingCopy {
    title: if cfg!(target_os = "windows") {
        "Badge taskbar icon"
    } else if cfg!(target_os = "macos") {
        "Badge Dock icon"
    } else {
        "Badge app icon"
    },
    description: if cfg!(target_os = "windows") {
        "Show on Paneflow's taskbar button how many tabs have a program that's \
                  blocked, failed or finished that you haven't seen."
    } else if cfg!(target_os = "macos") {
        "Show on Paneflow's Dock icon how many tabs have a program that's blocked, \
                  failed or finished that you haven't seen."
    } else {
        "Show on Paneflow's icon how many tabs have a program that's blocked, failed \
                  or finished that you haven't seen."
    },
};
pub(crate) const TERMINAL_NOTIFICATIONS: SettingCopy = SettingCopy {
    title: "Terminal notifications",
    description: "Programs can send notifications with OSC 9 or OSC 777.",
};
const NOTIFICATIONS_COPIES: &[&SettingCopy] = &[
    &TERMINAL_BELL,
    &SOUND_VOLUME,
    &MUTE_ALL_SOUNDS,
    &STATUS_WORKING,
    &STATUS_BLOCKED,
    &STATUS_ERROR,
    &STATUS_DONE,
    &SOUND_WORKING,
    &SOUND_BLOCKED,
    &SOUND_ERROR,
    &SOUND_DONE,
    &TAB_ACTIVITY,
    &IDLE_IN_ACTIVITY,
    &ANIMATE_BLOCKED_TABS,
    &SYSTEM_NOTIFICATIONS,
    &TASKBAR_BADGE,
    &TERMINAL_NOTIFICATIONS,
];
const NOTIFICATIONS_HEADERS: &[&str] = &["General", "Program Status", "System Notifications"];
const GENERAL_COPIES: &[&SettingCopy] = &[
    &DEFAULT_EDITOR,
    &ON_QUIT,
    &SHOW_TRAY_ICON,
    &KEEP_TRAY_ICON,
    &FLOATING_TASKBAR_CORNER,
    &APP_ICON,
];
const APPEARANCE_COPIES: &[&SettingCopy] = &[&THEME_APPEARANCE, &ADAPTIVE_COLOR_PALETTE];
const INTERFACE_COPIES: &[&SettingCopy] = &[
    &INTERFACE_STYLE,
    &TAB_PLACEMENT,
    &SIDEBAR_TABS,
    &ACTIVITY_TABS,
    &SIDEBAR_LOADER,
    &SIDEBAR_LOADER_TINT,
    &GLASS_PANES,
    &BACKGROUND_STYLE,
    &REDUCE_MOTION,
];
const TERMINAL_COPIES: &[&SettingCopy] = &[
    &CURSOR_SHAPE,
    &CURSOR_SHADER,
    &CURSOR_ROUNDED,
    &FONT_FAMILY,
    &FONT_SIZE,
    &LINE_HEIGHT,
    &SHOW_ALL,
    &FONT_STYLE,
    &RENDER_STYLES,
    &FORCE_STYLES,
    &FONT_WEIGHT,
    &INTEGRATED_GLYPHS,
    &COLOR_EMOJI,
    &SMOOTH_CURSOR_MOVEMENT,
    &SCROLLBAR,
    &MINIMUM_CONTRAST,
];
pub(crate) const SEMANTIC_HIGHLIGHTING: SettingCopy = SettingCopy {
    title: "Semantic highlighting",
    description: "Color code with the semantic tokens of a language server, over the syntax \
                  colors. A server starts for a project only after you allow it once in the \
                  editor, because it can run the project's build scripts.",
};
pub(crate) const LANGUAGE_SERVER_PERMISSIONS: SettingCopy = SettingCopy {
    title: "Language server permissions",
    description: "Projects where you allowed a language server to start. Forgetting them makes \
                  the editor ask again; servers already running keep running until their last \
                  tab closes.",
};
const EDITOR_COPIES: &[&SettingCopy] = &[&SEMANTIC_HIGHLIGHTING, &LANGUAGE_SERVER_PERMISSIONS];
const EDITOR_HEADERS: &[&str] = &["Language servers"];
const WORKTREES_COPIES: &[&SettingCopy] =
    &[&WORKTREE_ROOT, &AUTO_REMOVE_WORKTREES, &WORKTREE_KEEP_LIMIT];
const USAGE_COPIES: &[&SettingCopy] = &[
    &USAGE_PLAN_LIMITS,
    &USAGE_SIDEBAR_CLAUDE_CODE,
    &USAGE_SIDEBAR_CODEX,
];
const AGENTS_COPIES: &[&SettingCopy] = &[&CLAUDE_FULL_ACCESS];

const GENERAL_HEADERS: &[&str] = &["Installation", "Updates", "App", "Defaults"];
const APPEARANCE_HEADERS: &[&str] = &["Theme", "Palettes", "System", "Light", "Dark"];
const TERMINAL_HEADERS: &[&str] = &["Typography", "Cursor", "Rendering"];
const AGENTS_HEADERS: &[&str] = &[
    "Agents",
    "Launch presets",
    "Updates",
    "Hooks",
    "More agents",
    "Other launch presets",
    "Permissions",
];
pub(crate) const RELAY: SettingCopy = SettingCopy {
    title: "Relay address",
    description: "The relay you host, which devices on other networks go through.",
};
pub(crate) const PAIR_DEVICE: SettingCopy = SettingCopy {
    title: "Pair a device",
    description: "Create a link and QR code valid for five minutes.",
};
pub(crate) const PAIR_SERVER: SettingCopy = SettingCopy {
    title: "Pair with a server",
    description: "Paste a pairing link from a server you trust.",
};
pub(crate) const SSH_AGENT: SettingCopy = SettingCopy {
    title: "SSH agent",
    description: "Where ssh finds keys for ssh:// hosts: the system agent, or a custom agent's socket.",
};
pub(crate) const SSH_AGENT_SOCKET: SettingCopy = SettingCopy {
    title: "SSH agent socket",
    description: "The path of a custom agent's socket or named pipe. Used when SSH agent is Custom, from the next connection.",
};
const USAGE_HEADERS: &[&str] = &["Plan limits", "Sidebar"];
const WORKSPACES_HEADERS: &[&str] = &["Workspace templates"];
const SPACES_HEADERS: &[&str] = &["Spaces"];
const WORKTREES_HEADERS: &[&str] = &["Storage and cleanup", "Managed worktrees", "Snapshots"];

fn section_copies(section: SettingsSection) -> &'static [&'static SettingCopy] {
    match section {
        SettingsSection::General => GENERAL_COPIES,
        SettingsSection::Notifications => NOTIFICATIONS_COPIES,
        SettingsSection::Interface => INTERFACE_COPIES,
        SettingsSection::Appearance => APPEARANCE_COPIES,
        SettingsSection::Terminal => TERMINAL_COPIES,
        SettingsSection::Shells => &[&DEFAULT_SHELL],
        SettingsSection::Worktrees => WORKTREES_COPIES,
        SettingsSection::Editor => EDITOR_COPIES,
        SettingsSection::Agents => AGENTS_COPIES,
        SettingsSection::Devices => &[
            &RELAY,
            &PAIR_DEVICE,
            &PAIR_SERVER,
            &SSH_AGENT,
            &SSH_AGENT_SOCKET,
        ],
        SettingsSection::Usage => USAGE_COPIES,
        SettingsSection::Workspaces | SettingsSection::Spaces | SettingsSection::Shortcuts => &[],
    }
}

fn section_headers(section: SettingsSection) -> &'static [&'static str] {
    match section {
        SettingsSection::General => GENERAL_HEADERS,
        SettingsSection::Notifications => NOTIFICATIONS_HEADERS,
        SettingsSection::Interface => &["Style", "Background", "Preferences"],
        SettingsSection::Appearance => APPEARANCE_HEADERS,
        SettingsSection::Terminal => TERMINAL_HEADERS,
        SettingsSection::Shells => &["Startup Command", "Shells"],
        SettingsSection::Agents => AGENTS_HEADERS,
        SettingsSection::Devices => &["Relay", "Pairing", "Paired devices", "SSH"],
        SettingsSection::Usage => USAGE_HEADERS,
        SettingsSection::Workspaces => WORKSPACES_HEADERS,
        SettingsSection::Spaces => SPACES_HEADERS,
        SettingsSection::Worktrees => WORKTREES_HEADERS,
        SettingsSection::Editor => EDITOR_HEADERS,
        SettingsSection::Shortcuts => &[],
    }
}

pub(crate) fn normalize(query: &str) -> String {
    query.trim().to_lowercase()
}

pub(crate) fn text_matches(text: &str, query: &str) -> bool {
    query.is_empty() || text.to_lowercase().contains(query)
}

fn copy_matches(copy: &SettingCopy, query: &str) -> bool {
    text_matches(copy.title, query) || text_matches(copy.description, query)
}

pub(crate) fn section_matches(section: SettingsSection, query: &str) -> bool {
    section_copies(section)
        .iter()
        .any(|copy| copy_matches(copy, query))
        || section_headers(section)
            .iter()
            .any(|header| text_matches(header, query))
}

#[derive(Default)]
pub(crate) struct SearchMotion {
    query: String,
    started: Option<Instant>,
    eased: f32,
    rows: HashMap<String, RowState>,
    heights: HashMap<String, f32>,
}

struct RowState {
    from: f32,
    amount: f32,
}

impl SearchMotion {
    fn begin(&mut self, query: &str, now: Instant) -> bool {
        if self.query != query {
            self.query = query.to_string();
            for row in self.rows.values_mut() {
                row.from = row.amount;
            }
            self.started = (!crate::ui_primitives::reduce_motion()).then_some(now);
        }
        self.eased = match self.started {
            Some(started) => {
                let progress = now.duration_since(started).as_secs_f32() / TRANSITION_SECONDS;
                if progress >= 1. {
                    self.started = None;
                    1.
                } else {
                    crate::ui_primitives::ease_out_cubic(progress)
                }
            }
            None => 1.,
        };
        self.started.is_some()
    }

    fn amount(&mut self, key: &str, visible: bool) -> f32 {
        let to = if visible { 1. } else { 0. };
        let eased = self.eased;
        let row = self.rows.entry(key.to_string()).or_insert(RowState {
            from: to,
            amount: to,
        });
        row.amount = row.from + (to - row.from) * eased;
        row.amount
    }

    pub(crate) fn reset(&mut self) {
        self.rows.clear();
        self.heights.clear();
        self.started = None;
    }
}

struct Frame {
    query: String,
    motion: Rc<RefCell<SearchMotion>>,
}

thread_local! {
    static FRAME: RefCell<Option<Frame>> = const { RefCell::new(None) };
}

pub(crate) fn begin_frame(query: String, motion: Rc<RefCell<SearchMotion>>, now: Instant) -> bool {
    let animating = motion.borrow_mut().begin(&query, now);
    FRAME.with(|frame| *frame.borrow_mut() = Some(Frame { query, motion }));
    animating
}

pub(crate) fn end_frame() {
    FRAME.with(|frame| *frame.borrow_mut() = None);
}

pub(crate) fn active_query() -> String {
    FRAME.with(|frame| {
        frame
            .borrow()
            .as_ref()
            .map(|frame| frame.query.clone())
            .unwrap_or_default()
    })
}

fn active_motion() -> Option<Rc<RefCell<SearchMotion>>> {
    FRAME.with(|frame| frame.borrow().as_ref().map(|frame| frame.motion.clone()))
}

fn amount_for(key: &str, visible: bool) -> f32 {
    active_motion().map_or(1., |motion| motion.borrow_mut().amount(key, visible))
}

fn collapse(key: &str, amount: f32, content: AnyElement) -> AnyElement {
    let Some(motion) = active_motion() else {
        return content;
    };
    let measured = motion.borrow().heights.get(key).copied();
    let measure_key = key.to_string();
    let measure_into = motion.clone();
    let natural = div()
        .relative()
        .flex()
        .flex_col()
        .flex_none()
        .w_full()
        .child(content)
        .child(
            gpui::canvas(
                move |bounds, _, _| {
                    measure_into
                        .borrow_mut()
                        .heights
                        .insert(measure_key, f32::from(bounds.size.height));
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        );
    div()
        .flex()
        .flex_col()
        .flex_none()
        .w_full()
        .overflow_hidden()
        .opacity(amount)
        .when(amount < 1., |wrapper| match measured {
            Some(height) => wrapper.h(px(height * amount)),
            None if amount <= 0. => wrapper.h(px(0.)),
            None => wrapper,
        })
        .child(natural)
        .into_any_element()
}

#[derive(Default)]
pub(crate) struct SearchCard {
    rows: Vec<(f32, AnyElement)>,
    any_match: bool,
    section_match: bool,
}

impl SearchCard {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn in_section(title: &str) -> Self {
        Self {
            section_match: text_matches(title, &active_query()),
            ..Self::default()
        }
    }

    pub(crate) fn row(mut self, copy: &SettingCopy, element: impl IntoElement) -> Self {
        let matched = self.section_match || copy_matches(copy, &active_query());
        let amount = amount_for(copy.title, matched);
        self.any_match |= matched;
        self.rows.push((
            amount,
            collapse(copy.title, amount, element.into_any_element()),
        ));
        self
    }

    pub(crate) fn fixed(mut self, element: impl IntoElement) -> Self {
        self.rows.push((1., element.into_any_element()));
        self
    }

    pub(crate) fn into_rows(self) -> (bool, Vec<(f32, AnyElement)>) {
        (self.any_match, self.rows)
    }
}

pub(crate) struct Block {
    label: &'static str,
    matched: bool,
    inner: Div,
}

impl Block {
    pub(crate) fn new(label: &'static str) -> Self {
        Self {
            label,
            matched: text_matches(label, &active_query()),
            inner: div().flex().flex_col(),
        }
    }

    pub(crate) fn top_gap(mut self, gap: f32) -> Self {
        self.inner = self.inner.mt(px(gap));
        self
    }

    pub(crate) fn gap(mut self, gap: f32) -> Self {
        self.inner = self.inner.gap(px(gap));
        self
    }

    pub(crate) fn child(mut self, element: impl IntoElement) -> Self {
        self.inner = self.inner.child(element);
        self
    }

    pub(crate) fn region(
        mut self,
        key: &'static str,
        texts: &[&str],
        element: impl IntoElement,
    ) -> Self {
        let query = active_query();
        let matched = texts.iter().any(|text| text_matches(text, &query));
        self.matched |= matched;
        let amount = amount_for(key, matched);
        self.inner = self
            .inner
            .child(collapse(key, amount, element.into_any_element()));
        self
    }

    pub(crate) fn found(mut self, matched: bool) -> Self {
        self.matched |= matched;
        self
    }

    pub(crate) fn finish(self) -> AnyElement {
        let key = format!("block:{}", self.label);
        let amount = amount_for(&key, self.matched);
        collapse(&key, amount, self.inner.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn query_matches_setting_copy_across_title_and_description() {
        assert!(section_matches(SettingsSection::General, "opening files"));
        assert!(section_matches(SettingsSection::Terminal, "hot-reloads"));
        assert!(section_matches(SettingsSection::Terminal, "contrast"));
        assert!(section_matches(SettingsSection::Worktrees, "snapshots"));
        assert!(!section_matches(SettingsSection::Usage, "worktree"));
    }

    #[test]
    fn interface_and_theme_controls_are_searchable_on_their_own_pages() {
        for copy in [
            TAB_PLACEMENT,
            SIDEBAR_LOADER,
            SIDEBAR_LOADER_TINT,
            GLASS_PANES,
            BACKGROUND_STYLE,
            REDUCE_MOTION,
        ] {
            let query = normalize(copy.title);
            assert!(
                section_matches(SettingsSection::Interface, &query),
                "{query}"
            );
            assert!(
                !section_matches(SettingsSection::Appearance, &query),
                "{query}"
            );
        }
        for query in ["appearance", "adaptive color palette", "palettes"] {
            assert!(
                section_matches(SettingsSection::Appearance, query),
                "{query}"
            );
            assert!(
                !section_matches(SettingsSection::Interface, query),
                "{query}"
            );
        }
    }

    #[test]
    fn material_transparency_and_blur_find_only_the_background_style_row() {
        let sections = [
            SettingsSection::General,
            SettingsSection::Interface,
            SettingsSection::Appearance,
            SettingsSection::Terminal,
            SettingsSection::Agents,
            SettingsSection::Usage,
            SettingsSection::Workspaces,
            SettingsSection::Spaces,
            SettingsSection::Worktrees,
            SettingsSection::Shortcuts,
        ];
        for query in ["material", "transparency", "blur"] {
            let query = normalize(query);
            let rows: Vec<&str> = sections
                .iter()
                .flat_map(|section| section_copies(*section).iter())
                .filter(|copy| copy_matches(copy, &query))
                .map(|copy| copy.title)
                .collect();
            assert_eq!(rows, [BACKGROUND_STYLE.title], "{query}");
            assert!(section_matches(SettingsSection::Interface, &query));
            assert!(!section_matches(SettingsSection::Appearance, &query));
            assert!(!section_matches(SettingsSection::Terminal, &query));
        }
        for removed in ["Windows", "macOS", "Linux", "Window"] {
            let removed = normalize(removed);
            for section in [
                SettingsSection::Interface,
                SettingsSection::Appearance,
                SettingsSection::Terminal,
            ] {
                assert!(
                    !section_headers(section)
                        .iter()
                        .any(|header| normalize(header) == removed),
                    "{removed}"
                );
            }
        }
    }

    #[test]
    fn the_usage_page_is_found_by_usage_quota_and_limit() {
        for query in ["usage", "quota", "limit"] {
            assert!(section_matches(SettingsSection::Usage, query), "{query}");
        }
        assert!(!section_matches(SettingsSection::Usage, "worktree"));
    }

    #[test]
    fn every_section_matches_the_empty_query() {
        for section in [
            SettingsSection::General,
            SettingsSection::Interface,
            SettingsSection::Appearance,
            SettingsSection::Terminal,
            SettingsSection::Agents,
            SettingsSection::Usage,
            SettingsSection::Workspaces,
            SettingsSection::Spaces,
            SettingsSection::Worktrees,
        ] {
            assert!(section_matches(section, ""), "{section:?}");
        }
    }

    #[test]
    fn search_motion_eases_rows_toward_their_target_and_settles() {
        let mut motion = SearchMotion::default();
        let start = Instant::now();
        assert!(!motion.begin("", start));
        assert_eq!(motion.amount("row", true), 1.);
        assert!(motion.begin("zzz", start));
        assert!(motion.begin("zzz", start + Duration::from_millis(90)));
        let mid = motion.amount("row", false);
        assert!(mid > 0. && mid < 1., "{mid}");
        assert!(!motion.begin("zzz", start + Duration::from_millis(200)));
        assert_eq!(motion.amount("row", false), 0.);
        assert!(motion.begin("", start + Duration::from_millis(210)));
        assert!(motion.begin("", start + Duration::from_millis(300)));
        let rising = motion.amount("row", true);
        assert!(rising > 0. && rising < 1., "{rising}");
    }

    #[test]
    fn search_motion_retargets_from_the_current_amount() {
        let mut motion = SearchMotion::default();
        let start = Instant::now();
        motion.begin("", start);
        motion.amount("row", true);
        motion.begin("a", start);
        motion.begin("a", start + Duration::from_millis(90));
        let partial = motion.amount("row", false);
        assert!(partial > 0. && partial < 1., "{partial}");
        motion.begin("ab", start + Duration::from_millis(90));
        assert_eq!(motion.amount("row", true), partial);
        motion.begin("ab", start + Duration::from_millis(180));
        let rising = motion.amount("row", true);
        assert!(rising > partial && rising < 1., "{rising}");
    }

    #[test]
    fn rows_first_seen_during_a_query_start_at_their_target() {
        let mut motion = SearchMotion::default();
        motion.begin("abc", Instant::now());
        assert_eq!(motion.amount("hidden", false), 0.);
        assert_eq!(motion.amount("shown", true), 1.);
    }
}
