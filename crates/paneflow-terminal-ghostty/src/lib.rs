#![deny(unsafe_op_in_unsafe_fn)]

mod cell_offset;
pub mod corpus;
#[cfg(ghostty_native)]
mod encode;
#[cfg(all(test, ghostty_native))]
mod encode_tests;
mod error;
mod input;
#[cfg(ghostty_native)]
mod input_map;
#[cfg(ghostty_native)]
mod limits;
mod model;
#[cfg(ghostty_native)]
pub mod osc7;
mod program_facts;
pub mod program_status;
mod recent_requests;
mod search;
mod viewport;
mod web_links;

macro_rules! native_modules {
    ($($module:ident),+ $(,)?) => {
        $(
            #[cfg(ghostty_native)]
            mod $module;
        )+
    };
}

native_modules!(
    abi,
    abi_discriminants,
    abi_keys,
    abi_layout,
    batch,
    callback_ffi,
    callbacks,
    clipboard_watch,
    client_pointer,
    color,
    constructor,
    engine,
    formatter,
    grid,
    handles,
    hibernation,
    history_room,
    html_output,
    input_options,
    kitty,
    navigation,
    native_search,
    options,
    paste,
    persistence,
    screen_format,
    png_image,
    selection,
    selection_gesture,
    snapshot,
    snapshot_cell,
    snapshot_codec,
    snapshot_equality,
    snapshot_fit,
    snapshot_room,
    snapshot_ffi,
    snapshot_state,
    style,
    sys,
    terminal_ops,
    text_query,
    unicode,
);

#[cfg(ghostty_native)]
pub use callback_ffi::{MAX_CLIPBOARD_BYTES, MAX_METADATA_BYTES};
pub use cell_offset::CellOffset;
#[cfg(ghostty_native)]
pub use client_pointer::{ClientPointer, PointerOutcome, SelectedText};
#[cfg(ghostty_native)]
pub use color::{PALETTE_LEN, PaletteMask, default_palette, generate_palette};
#[cfg(ghostty_native)]
pub use engine::{FeedStop, HistoryClear, Reached};
pub use error::{GhosttyError, Result};
#[cfg(ghostty_native)]
pub use formatter::{FormatterFormat, FormatterOptions, ScreenExtra, TerminalExtra};
#[cfg(ghostty_native)]
pub use hibernation::{EngineLimits, KeptFacts, SleepRefusal, SleepingState, WakeSettings};
pub use input::{
    FocusEvent, Key, KeyAction, KeyInput, Modifiers, MouseAction, MouseButton, MouseInput,
};
#[cfg(ghostty_native)]
pub use input_options::OptionAsAlt;
#[cfg(ghostty_native)]
pub use kitty::{
    ImageCompression, ImageFormat, ImageInfo, ImageLimits, KittyGraphics, KittyImage, Placement,
    PlacementCursor, PlacementRenderInfo, SourceRect,
};
#[cfg(ghostty_native)]
pub use limits::MAX_SNAPSHOT_BYTES;
pub use model::{
    BackendEvent, Cell, CellAttribute, CellFlags, Color, ColorScheme, Content, Cursor, CursorShape,
    Hyperlink, Modes, MouseShape, OscTerminator, Overscan, OverscanRow, Point, ProgramStatusKind,
    ProgramStatusReport, ProgramStatusState, ProgressReport, ProgressState, PromptKind, RenderHold,
    Rgb, RowId, RowIdentity, Scroll, SearchMatch, SearchResult, SelectionRange, SemanticPromptKind,
    TerminalAppearance, TerminalMemoryUsage, UnderlineStyle, UnknownSequenceKind, WideCell,
    WindowSize,
};
#[cfg(ghostty_native)]
pub use paste::encode_paste;
#[cfg(ghostty_native)]
pub use png_image::{decode_png, install_png_decoder};
pub use program_facts::{ProgramFacts, ProgramProgress, is_executable_path_title};
pub use recent_requests::{
    MAX_RECENT_NOTIFICATIONS, RecentCopy, RecentNotification, RecentRequests,
};
#[cfg(ghostty_native)]
pub use screen_format::{
    AreaError, AreaPosition, FormatArea, GridSpace, MAX_SCREEN_OUTPUT_BYTES, ScreenFormatError,
    TerminalMode,
};
pub use search::{
    InitialSelection, MAX_QUERY_LEN, MAX_SEARCH_CELLS, NativeSearchSnapshot, SEARCH_CHUNK_CELLS,
    SearchChunk, SearchEngine, SearchLine, reveal_viewport_top,
};
#[cfg(ghostty_native)]
pub use selection_gesture::{
    DragOptions, GestureAutoscroll, GestureBehavior, GestureBehaviors, GestureGeometry,
    GestureState, PressOptions,
};
#[cfg(ghostty_native)]
pub use snapshot_codec::{SnapshotDecoder, SnapshotRestore, snapshot_length};
#[cfg(ghostty_native)]
pub use sys::{DecodedImage, PngDecoder, set_png_decoder};
#[cfg(ghostty_native)]
pub use terminal_ops::{ClipboardLocation, CompressionProgress, PasteRepresentation};
#[cfg(ghostty_native)]
pub use text_query::{RowMatches, RowSearch, RowWindow};
#[cfg(ghostty_native)]
pub use unicode::{Grapheme, first_grapheme};
pub use viewport::{Aim, SeenCell, ViewportRows};
pub use web_links::{WebLink, has_openable_scheme, web_links};

#[cfg(ghostty_native)]
pub const GHOSTTY_APP_VERSION: &str = paneflow_libghostty_sys::GHOSTTY_APP_VERSION;

#[cfg(ghostty_native)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuildIdentity {
    pub source_sha: &'static str,
    pub api_version: &'static str,
    pub zig_version: &'static str,
    pub optimization: &'static str,
    pub simd: &'static str,
}

#[cfg(ghostty_native)]
pub fn build_identity() -> BuildIdentity {
    const MANIFEST: &str = include_str!("../../../native/libghostty/manifest.toml");

    fn value(key: &str) -> Option<&'static str> {
        let prefix = format!("{key} = \"");
        MANIFEST
            .lines()
            .find_map(|line| line.strip_prefix(&prefix)?.strip_suffix('"'))
    }

    BuildIdentity {
        source_sha: value("source_sha").unwrap_or("unknown"),
        api_version: paneflow_libghostty_sys::EXPECTED_API_VERSION,
        zig_version: value("zig_version").unwrap_or("unknown"),
        optimization: value("build_mode").unwrap_or("unknown"),
        simd: value("simd_profile").unwrap_or("unknown"),
    }
}

#[cfg(ghostty_native)]
pub use engine::DisplayTerminal;
#[cfg(ghostty_native)]
pub use snapshot::rotate_cells;

#[cfg(all(test, ghostty_native))]
mod identity_tests {
    #[test]
    fn build_identity_is_derived_from_the_pinned_manifest() {
        let identity = super::build_identity();
        assert_eq!(identity.source_sha.len(), 40);
        let api: Vec<u32> = identity
            .api_version
            .split('.')
            .map(|part| part.parse().expect("API version parts are numbers"))
            .collect();
        assert_eq!(api.len(), 3, "{}", identity.api_version);
        assert!(api[0] >= 1, "the pin must carry the stable 1.x ABI");
        assert_eq!(identity.zig_version, "0.17.0");
        assert_eq!(identity.optimization, "ReleaseFast");
        assert_eq!(identity.simd, "upstream-default");
    }
}
