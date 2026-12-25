use paneflow_libghostty_sys as sys;

use crate::batch::{Slot, get_multi};
use crate::handles::check;
use crate::{
    GhosttyError, MouseShape, Overscan, Result, Rgb, RowId, RowIdentity, UnderlineStyle, WideCell,
};

const MAX_GRAPHEME_CODEPOINTS: usize = 1024;
const INLINE_GRAPHEME_CODEPOINTS: usize = 16;

mod sealed {
    pub trait Sealed {}
}

pub(crate) trait TerminalField: sealed::Sealed {
    type Value: Default;
    const DATA: sys::GhosttyTerminalData;
}

pub(crate) trait RenderField: sealed::Sealed {
    type Value: Default;
    const DATA: sys::GhosttyRenderStateData;
}

macro_rules! terminal_fields {
    ($($field:ident: $value:ty = $data:expr),+ $(,)?) => {
        $(
            pub(crate) struct $field;
            impl sealed::Sealed for $field {}
            impl TerminalField for $field {
                type Value = $value;
                const DATA: sys::GhosttyTerminalData = $data;
            }
        )+
    };
}

macro_rules! render_fields {
    ($($field:ident: $value:ty = $data:expr),+ $(,)?) => {
        $(
            pub(crate) struct $field;
            impl sealed::Sealed for $field {}
            impl RenderField for $field {
                type Value = $value;
                const DATA: sys::GhosttyRenderStateData = $data;
            }
        )+
    };
}

terminal_fields! {
    TerminalKittyKeyboardFlags: u8 = sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_KITTY_KEYBOARD_FLAGS,
    TerminalCols: u16 = sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_COLS,
    TerminalRows: u16 = sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_ROWS,
    TerminalCursorAtPrompt: bool = sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_CURSOR_AT_PROMPT,
    TerminalCursorX: u16 = sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_CURSOR_X,
    TerminalCursorY: u16 = sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_CURSOR_Y,
    TerminalCursorPendingWrap: bool = sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_CURSOR_PENDING_WRAP,
    TerminalScrollbackRows: usize = sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_SCROLLBACK_ROWS,
    TerminalMouseShape: sys::GhosttyMouseShape = sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_MOUSE_SHAPE,
}

pub(crate) fn mouse_shape(raw: sys::GhosttyMouseShape) -> MouseShape {
    use sys as s;
    match raw {
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_DEFAULT => MouseShape::Default,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_CONTEXT_MENU => MouseShape::ContextMenu,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_HELP => MouseShape::Help,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_POINTER => MouseShape::Pointer,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_PROGRESS => MouseShape::Progress,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_WAIT => MouseShape::Wait,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_CELL => MouseShape::Cell,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_CROSSHAIR => MouseShape::Crosshair,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_VERTICAL_TEXT => MouseShape::VerticalText,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_ALIAS => MouseShape::Alias,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_COPY => MouseShape::Copy,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_MOVE => MouseShape::Move,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_NO_DROP => MouseShape::NoDrop,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_NOT_ALLOWED => MouseShape::NotAllowed,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_GRAB => MouseShape::Grab,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_GRABBING => MouseShape::Grabbing,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_ALL_SCROLL => MouseShape::AllScroll,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_COL_RESIZE => MouseShape::ColResize,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_ROW_RESIZE => MouseShape::RowResize,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_N_RESIZE => MouseShape::NResize,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_E_RESIZE => MouseShape::EResize,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_S_RESIZE => MouseShape::SResize,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_W_RESIZE => MouseShape::WResize,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_NE_RESIZE => MouseShape::NeResize,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_NW_RESIZE => MouseShape::NwResize,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_SE_RESIZE => MouseShape::SeResize,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_SW_RESIZE => MouseShape::SwResize,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_EW_RESIZE => MouseShape::EwResize,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_NS_RESIZE => MouseShape::NsResize,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_NESW_RESIZE => MouseShape::NeswResize,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_NWSE_RESIZE => MouseShape::NwseResize,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_ZOOM_IN => MouseShape::ZoomIn,
        s::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_ZOOM_OUT => MouseShape::ZoomOut,
        _ => MouseShape::Text,
    }
}

render_fields! {
    RenderDirty: sys::GhosttyRenderStateDirty = sys::GhosttyRenderStateData_GHOSTTY_RENDER_STATE_DATA_DIRTY,
    RenderCursorVisible: bool = sys::GhosttyRenderStateData_GHOSTTY_RENDER_STATE_DATA_CURSOR_VISIBLE,
    RenderCursorBlinking: bool = sys::GhosttyRenderStateData_GHOSTTY_RENDER_STATE_DATA_CURSOR_BLINKING,
    RenderCursorViewportHasValue: bool = sys::GhosttyRenderStateData_GHOSTTY_RENDER_STATE_DATA_CURSOR_VIEWPORT_HAS_VALUE,
    RenderCursorVisualStyle: sys::GhosttyCursorStyle = sys::GhosttyRenderStateData_GHOSTTY_RENDER_STATE_DATA_CURSOR_VISUAL_STYLE,
    RenderCursorViewportX: u16 = sys::GhosttyRenderStateData_GHOSTTY_RENDER_STATE_DATA_CURSOR_VIEWPORT_X,
    RenderCursorViewportY: u16 = sys::GhosttyRenderStateData_GHOSTTY_RENDER_STATE_DATA_CURSOR_VIEWPORT_Y,
    RenderCursorViewportWideTail: bool = sys::GhosttyRenderStateData_GHOSTTY_RENDER_STATE_DATA_CURSOR_VIEWPORT_WIDE_TAIL,
}

pub(crate) struct RenderRowData {
    pub(crate) dirty: bool,
    pub(crate) wraps: bool,
    pub(crate) identity: RowIdentity,
    pub(crate) cells: sys::GhosttyRenderStateRowCells,
    pub(crate) selection: Option<sys::GhosttyRenderStateRowSelection>,
}

pub(crate) struct RenderCellData {
    pub(crate) raw: sys::GhosttyCell,
    pub(crate) style: sys::GhosttyStyle,
}

pub(crate) struct RawCellData {
    pub(crate) codepoint: u32,
    pub(crate) wide: sys::GhosttyCellWide,
    pub(crate) has_hyperlink: bool,
    pub(crate) content_tag: sys::GhosttyCellContentTag,
}

pub(crate) fn ghostty_point(
    tag: sys::GhosttyPointTag,
    row: usize,
    column: usize,
) -> Result<sys::GhosttyPoint> {
    let x = u16::try_from(column).map_err(|_| GhosttyError::InvalidDimensions {
        cols: column,
        rows: row,
        max: u16::MAX,
    })?;
    let y = u32::try_from(row).map_err(|_| GhosttyError::LimitExceeded {
        resource: "grid row",
        limit: u32::MAX as usize,
    })?;
    Ok(sys::GhosttyPoint {
        tag,
        value: sys::GhosttyPointValue {
            coordinate: sys::GhosttyPointCoordinate { x, y },
        },
    })
}

pub(crate) fn copy_buffer(
    resource: &'static str,
    cap: usize,
    mut read: impl FnMut(*mut u8, usize, *mut usize) -> sys::GhosttyResult,
) -> Result<Option<Vec<u8>>> {
    let mut required = 0usize;
    let result = read(std::ptr::null_mut(), 0, &mut required);
    if result == sys::GhosttyResult_GHOSTTY_SUCCESS && required == 0 {
        return Ok(None);
    }
    if result != sys::GhosttyResult_GHOSTTY_OUT_OF_SPACE {
        check("buffer_size_query", result)?;
    }
    if required > cap {
        return Err(GhosttyError::LimitExceeded {
            resource,
            limit: cap,
        });
    }
    let mut output = vec![0u8; required];
    let result = read(output.as_mut_ptr(), output.len(), &mut required);
    check("buffer_copy", result)?;
    if required > output.len() {
        return Err(GhosttyError::AbiMismatch(format!(
            "{resource} reported {required} bytes after receiving a {}-byte buffer",
            output.len()
        )));
    }
    output.truncate(required);
    Ok(Some(output))
}

fn read_graphemes(
    cells: sys::GhosttyRenderStateRowCells,
    codepoints: &mut [u32],
) -> (sys::GhosttyResult, usize) {
    let mut buffer = sys::GhosttyCodepointBuffer {
        ptr: codepoints.as_mut_ptr(),
        cap: codepoints.len(),
        len: 0,
    };
    let result = unsafe {
        sys::ghostty_render_state_row_cells_get(
            cells,
            sys::GhosttyRenderStateRowCellsData_GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_GRAPHEMES_BUF,
            (&raw mut buffer).cast(),
        )
    };
    (result, buffer.len)
}

pub(crate) fn cell_grapheme(
    cells: sys::GhosttyRenderStateRowCells,
) -> Result<(char, Option<Box<[char]>>)> {
    let mut inline = [0u32; INLINE_GRAPHEME_CODEPOINTS];
    let mut heap = Vec::new();
    let (result, len) = read_graphemes(cells, &mut inline);
    let codepoints = if result == sys::GhosttyResult_GHOSTTY_OUT_OF_SPACE {
        if len > MAX_GRAPHEME_CODEPOINTS {
            return Err(GhosttyError::LimitExceeded {
                resource: "cell grapheme",
                limit: MAX_GRAPHEME_CODEPOINTS,
            });
        }
        heap.resize(len, 0);
        let (result, written) = read_graphemes(cells, &mut heap);
        check("render_state_row_cells_get_graphemes", result)?;
        &heap[..written.min(heap.len())]
    } else {
        check("render_state_row_cells_get_graphemes", result)?;
        &inline[..len.min(inline.len())]
    };
    if codepoints.is_empty() {
        return Ok((' ', None));
    }
    let len = codepoints.len();
    let mut characters = codepoints
        .iter()
        .copied()
        .map(|value| char::from_u32(value).unwrap_or(char::REPLACEMENT_CHARACTER));
    let character = characters.next().unwrap_or(' ');
    let zerowidth = (len > 1).then(|| characters.collect::<Vec<_>>().into_boxed_slice());
    Ok((character, zerowidth))
}

pub(crate) fn terminal_get<F: TerminalField>(terminal: sys::GhosttyTerminal) -> Result<F::Value> {
    let mut value = F::Value::default();
    let result = unsafe {
        sys::ghostty_terminal_get(terminal, F::DATA, (&mut value as *mut F::Value).cast())
    };
    check("terminal_get", result)?;
    Ok(value)
}

pub(crate) fn terminal_scrollbar(
    terminal: sys::GhosttyTerminal,
) -> Result<sys::GhosttyTerminalScrollbar> {
    let mut value: sys::GhosttyTerminalScrollbar = unsafe { std::mem::zeroed() };
    let result = unsafe {
        sys::ghostty_terminal_get(
            terminal,
            sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_SCROLLBAR,
            (&mut value as *mut sys::GhosttyTerminalScrollbar).cast(),
        )
    };
    check("terminal_get_scrollbar", result)?;
    Ok(value)
}

pub(crate) fn terminal_selection_rectangle(terminal: sys::GhosttyTerminal) -> Result<Option<bool>> {
    let mut selection: sys::GhosttySelection = unsafe { std::mem::zeroed() };
    let result = unsafe {
        sys::ghostty_terminal_get(
            terminal,
            sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_SELECTION,
            (&mut selection as *mut sys::GhosttySelection).cast(),
        )
    };
    if result == sys::GhosttyResult_GHOSTTY_NO_VALUE {
        Ok(None)
    } else {
        check("terminal_get_selection", result)?;
        Ok(Some(selection.rectangle))
    }
}

pub(crate) fn render_get<F: RenderField>(state: sys::GhosttyRenderState) -> Result<F::Value> {
    let mut value = F::Value::default();
    let result = unsafe {
        sys::ghostty_render_state_get(state, F::DATA, (&mut value as *mut F::Value).cast())
    };
    check("render_state_get", result)?;
    Ok(value)
}

pub(crate) fn render_row_iterator(
    state: sys::GhosttyRenderState,
    mut iterator: sys::GhosttyRenderStateRowIterator,
) -> Result<sys::GhosttyRenderStateRowIterator> {
    let result = unsafe {
        sys::ghostty_render_state_get(
            state,
            sys::GhosttyRenderStateData_GHOSTTY_RENDER_STATE_DATA_ROW_ITERATOR,
            (&mut iterator as *mut sys::GhosttyRenderStateRowIterator).cast(),
        )
    };
    check("render_state_get_row_iterator", result)?;
    Ok(iterator)
}

pub(crate) fn render_row_data(
    iterator: sys::GhosttyRenderStateRowIterator,
    cells: sys::GhosttyRenderStateRowCells,
) -> Result<RenderRowData> {
    let mut dirty = false;
    let mut wraps = false;
    let mut raw: sys::GhosttyRow = 0;
    let mut cells = cells;
    let mut viewport_y = 0i32;
    let mut id = sys::GhosttyRenderStateRowId { bits: [0; 2] };
    unsafe {
        get_multi(
            "render_state_row_get_multi",
            iterator,
            sys::ghostty_render_state_row_get_multi,
            [
                Slot::new(
                    sys::GhosttyRenderStateRowData_GHOSTTY_RENDER_STATE_ROW_DATA_DIRTY,
                    &mut dirty,
                ),
                Slot::new(
                    sys::GhosttyRenderStateRowData_GHOSTTY_RENDER_STATE_ROW_DATA_RAW,
                    &mut raw,
                ),
                Slot::new(
                    sys::GhosttyRenderStateRowData_GHOSTTY_RENDER_STATE_ROW_DATA_CELLS,
                    &mut cells,
                ),
                Slot::new(
                    sys::GhosttyRenderStateRowData_GHOSTTY_RENDER_STATE_ROW_DATA_VIEWPORT_Y,
                    &mut viewport_y,
                ),
                Slot::new(
                    sys::GhosttyRenderStateRowData_GHOSTTY_RENDER_STATE_ROW_DATA_ID,
                    &mut id,
                ),
            ],
        )?;
        check(
            "row_get_wrap",
            sys::ghostty_row_get(
                raw,
                sys::GhosttyRowData_GHOSTTY_ROW_DATA_WRAP,
                (&mut wraps as *mut bool).cast(),
            ),
        )?;
    }

    let mut selection: sys::GhosttyRenderStateRowSelection = unsafe { std::mem::zeroed() };
    selection.size = std::mem::size_of::<sys::GhosttyRenderStateRowSelection>();
    let result = unsafe {
        sys::ghostty_render_state_row_get(
            iterator,
            sys::GhosttyRenderStateRowData_GHOSTTY_RENDER_STATE_ROW_DATA_SELECTION,
            (&mut selection as *mut sys::GhosttyRenderStateRowSelection).cast(),
        )
    };
    let selection = if result == sys::GhosttyResult_GHOSTTY_NO_VALUE {
        None
    } else {
        check("render_state_row_get_selection", result)?;
        Some(selection)
    };
    Ok(RenderRowData {
        dirty,
        wraps,
        identity: RowIdentity {
            viewport_y,
            id: RowId::from_bits(id.bits),
        },
        cells,
        selection,
    })
}

pub(crate) fn render_row_identity(
    iterator: sys::GhosttyRenderStateRowIterator,
) -> Result<RowIdentity> {
    let mut viewport_y = 0i32;
    let mut id = sys::GhosttyRenderStateRowId { bits: [0; 2] };
    unsafe {
        get_multi(
            "render_state_row_get_multi",
            iterator,
            sys::ghostty_render_state_row_get_multi,
            [
                Slot::new(
                    sys::GhosttyRenderStateRowData_GHOSTTY_RENDER_STATE_ROW_DATA_VIEWPORT_Y,
                    &mut viewport_y,
                ),
                Slot::new(
                    sys::GhosttyRenderStateRowData_GHOSTTY_RENDER_STATE_ROW_DATA_ID,
                    &mut id,
                ),
            ],
        )?;
    }
    Ok(RowIdentity {
        viewport_y,
        id: RowId::from_bits(id.bits),
    })
}

pub(crate) fn render_row_raw_cells<'a>(
    iterator: sys::GhosttyRenderStateRowIterator,
) -> Result<&'a [sys::GhosttyCell]> {
    let mut view = sys::GhosttyCellsView {
        ptr: std::ptr::null(),
        len: 0,
    };
    let result = unsafe {
        sys::ghostty_render_state_row_get(
            iterator,
            sys::GhosttyRenderStateRowData_GHOSTTY_RENDER_STATE_ROW_DATA_CELLS_RAW,
            (&mut view as *mut sys::GhosttyCellsView).cast(),
        )
    };
    check("render_state_row_get_cells_raw", result)?;
    if view.len == 0 {
        return Ok(&[]);
    }
    if view.ptr.is_null() {
        return Err(GhosttyError::AbiMismatch(
            "render row returned a null raw cell view".into(),
        ));
    }
    Ok(unsafe { std::slice::from_raw_parts(view.ptr, view.len) })
}

pub(crate) fn select_row_cell(cells: sys::GhosttyRenderStateRowCells, column: usize) -> Result<()> {
    let column = u16::try_from(column)
        .map_err(|_| GhosttyError::AbiMismatch("render cell column overflow".into()))?;
    let result = unsafe { sys::ghostty_render_state_row_cells_select(cells, column) };
    check("render_state_row_cells_select", result)
}

pub(crate) fn render_overscan(
    render_state: sys::GhosttyRenderState,
    data: sys::GhosttyRenderStateData,
) -> Result<Overscan> {
    let mut value = sys::GhosttyRenderStateOverscan { above: 0, below: 0 };
    let result = unsafe {
        sys::ghostty_render_state_get(
            render_state,
            data,
            (&mut value as *mut sys::GhosttyRenderStateOverscan).cast(),
        )
    };
    check("render_state_get_overscan", result)?;
    Ok(Overscan {
        above: value.above,
        below: value.below,
    })
}

pub(crate) fn set_render_overscan(
    render_state: sys::GhosttyRenderState,
    overscan: Overscan,
) -> Result<()> {
    let request = sys::GhosttyRenderStateOverscan {
        above: overscan.above,
        below: overscan.below,
    };
    let result = unsafe {
        sys::ghostty_render_state_set(
            render_state,
            sys::GhosttyRenderStateOption_GHOSTTY_RENDER_STATE_OPT_OVERSCAN,
            (&raw const request).cast(),
        )
    };
    check("render_state_set_overscan", result)
}

pub(crate) fn render_cell_data(cells: sys::GhosttyRenderStateRowCells) -> Result<RenderCellData> {
    let mut style: sys::GhosttyStyle = unsafe { std::mem::zeroed() };
    let mut raw: sys::GhosttyCell = 0;
    unsafe {
        get_multi(
            "render_state_row_cells_get_multi",
            cells,
            sys::ghostty_render_state_row_cells_get_multi,
            [
                Slot::new(
                    sys::GhosttyRenderStateRowCellsData_GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_RAW,
                    &mut raw,
                ),
                Slot::new(
                    sys::GhosttyRenderStateRowCellsData_GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_STYLE,
                    &mut style,
                ),
            ],
        )?;
    }
    Ok(RenderCellData { raw, style })
}

pub(crate) fn raw_cell_data(cell: sys::GhosttyCell) -> Result<RawCellData> {
    let mut codepoint = 0u32;
    let mut wide = sys::GhosttyCellWide_GHOSTTY_CELL_WIDE_NARROW;
    let mut has_hyperlink = false;
    let mut content_tag = sys::GhosttyCellContentTag_GHOSTTY_CELL_CONTENT_CODEPOINT;
    unsafe {
        get_multi(
            "cell_get_multi",
            cell,
            sys::ghostty_cell_get_multi,
            [
                Slot::new(
                    sys::GhosttyCellData_GHOSTTY_CELL_DATA_CODEPOINT,
                    &mut codepoint,
                ),
                Slot::new(sys::GhosttyCellData_GHOSTTY_CELL_DATA_WIDE, &mut wide),
                Slot::new(
                    sys::GhosttyCellData_GHOSTTY_CELL_DATA_HAS_HYPERLINK,
                    &mut has_hyperlink,
                ),
                Slot::new(
                    sys::GhosttyCellData_GHOSTTY_CELL_DATA_CONTENT_TAG,
                    &mut content_tag,
                ),
            ],
        )?;
    }
    Ok(RawCellData {
        codepoint,
        wide,
        has_hyperlink,
        content_tag,
    })
}

pub(crate) fn raw_cell_wide(cell: sys::GhosttyCell) -> Result<sys::GhosttyCellWide> {
    let mut value = sys::GhosttyCellWide_GHOSTTY_CELL_WIDE_NARROW;
    let result = unsafe {
        sys::ghostty_cell_get(
            cell,
            sys::GhosttyCellData_GHOSTTY_CELL_DATA_WIDE,
            (&mut value as *mut sys::GhosttyCellWide).cast(),
        )
    };
    check("cell_get_wide", result)?;
    Ok(value)
}

pub(crate) fn raw_cell_palette(cell: sys::GhosttyCell) -> Result<u8> {
    let mut value = 0u8;
    let result = unsafe {
        sys::ghostty_cell_get(
            cell,
            sys::GhosttyCellData_GHOSTTY_CELL_DATA_COLOR_PALETTE,
            (&mut value as *mut u8).cast(),
        )
    };
    check("cell_get_palette", result)?;
    Ok(value)
}

pub(crate) fn raw_cell_rgb(cell: sys::GhosttyCell) -> Result<sys::GhosttyColorRgb> {
    let mut value = sys::GhosttyColorRgb { r: 0, g: 0, b: 0 };
    let result = unsafe {
        sys::ghostty_cell_get(
            cell,
            sys::GhosttyCellData_GHOSTTY_CELL_DATA_COLOR_RGB,
            (&mut value as *mut sys::GhosttyColorRgb).cast(),
        )
    };
    check("cell_get", result)?;
    Ok(value)
}

impl From<sys::GhosttyColorRgb> for Rgb {
    fn from(value: sys::GhosttyColorRgb) -> Self {
        let (mut r, mut g, mut b) = (0u8, 0u8, 0u8);
        unsafe { sys::ghostty_color_rgb_get(&raw const value, &mut r, &mut g, &mut b) };
        Self { r, g, b }
    }
}

pub(crate) fn wide_cell(value: sys::GhosttyCellWide) -> Result<WideCell> {
    match value {
        sys::GhosttyCellWide_GHOSTTY_CELL_WIDE_NARROW => Ok(WideCell::Narrow),
        sys::GhosttyCellWide_GHOSTTY_CELL_WIDE_WIDE => Ok(WideCell::Wide),
        sys::GhosttyCellWide_GHOSTTY_CELL_WIDE_SPACER_TAIL => Ok(WideCell::SpacerTail),
        sys::GhosttyCellWide_GHOSTTY_CELL_WIDE_SPACER_HEAD => Ok(WideCell::SpacerHead),
        _ => Err(GhosttyError::AbiMismatch(format!(
            "unknown Ghostty cell width discriminant {value}"
        ))),
    }
}

pub(crate) fn underline(value: sys::GhosttySgrUnderline) -> Result<UnderlineStyle> {
    match value {
        sys::GhosttySgrUnderline_GHOSTTY_SGR_UNDERLINE_NONE => Ok(UnderlineStyle::None),
        sys::GhosttySgrUnderline_GHOSTTY_SGR_UNDERLINE_SINGLE => Ok(UnderlineStyle::Single),
        sys::GhosttySgrUnderline_GHOSTTY_SGR_UNDERLINE_DOUBLE => Ok(UnderlineStyle::Double),
        sys::GhosttySgrUnderline_GHOSTTY_SGR_UNDERLINE_CURLY => Ok(UnderlineStyle::Curly),
        sys::GhosttySgrUnderline_GHOSTTY_SGR_UNDERLINE_DOTTED => Ok(UnderlineStyle::Dotted),
        sys::GhosttySgrUnderline_GHOSTTY_SGR_UNDERLINE_DASHED => Ok(UnderlineStyle::Dashed),
        _ => Err(GhosttyError::AbiMismatch(format!(
            "unknown Ghostty underline discriminant {value}"
        ))),
    }
}

pub(crate) fn cursor_shape(
    value: sys::GhosttyCursorStyle,
) -> Result<crate::CursorShape> {
    match value {
        sys::GhosttyCursorStyle_GHOSTTY_CURSOR_STYLE_BAR => {
            Ok(crate::CursorShape::Bar)
        }
        sys::GhosttyCursorStyle_GHOSTTY_CURSOR_STYLE_BLOCK => {
            Ok(crate::CursorShape::Block)
        }
        sys::GhosttyCursorStyle_GHOSTTY_CURSOR_STYLE_UNDERLINE => {
            Ok(crate::CursorShape::Underline)
        }
        sys::GhosttyCursorStyle_GHOSTTY_CURSOR_STYLE_BLOCK_HOLLOW => {
            Ok(crate::CursorShape::HollowBlock)
        }
        _ => Err(GhosttyError::AbiMismatch(format!(
            "unknown Ghostty cursor shape discriminant {value}"
        ))),
    }
}

#[cfg(test)]
mod discriminant_tests {
    use super::*;

    #[test]
    fn unknown_native_discriminants_are_rejected() {
        assert!(wide_cell(i32::MAX).is_err());
        assert!(underline(i32::MAX).is_err());
        assert!(cursor_shape(i32::MAX).is_err());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mouse_shape_from_a_future_library_falls_back_to_text() {
        assert_eq!(
            mouse_shape(sys::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_ZOOM_OUT + 1),
            MouseShape::Text
        );
        assert_eq!(mouse_shape(-1), MouseShape::Text);
        assert_eq!(
            mouse_shape(sys::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_MAX_VALUE),
            MouseShape::Text
        );
    }

    #[test]
    fn every_upstream_mouse_shape_has_its_own_variant() {
        let shapes = (sys::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_DEFAULT
            ..=sys::GhosttyMouseShape_GHOSTTY_MOUSE_SHAPE_ZOOM_OUT)
            .map(mouse_shape)
            .collect::<Vec<_>>();
        assert_eq!(shapes.len(), 34);
        for (index, shape) in shapes.iter().enumerate() {
            assert!(
                !shapes[..index].contains(shape),
                "{shape:?} is mapped twice"
            );
        }
    }
}
