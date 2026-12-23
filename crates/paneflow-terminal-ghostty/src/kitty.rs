use std::ffi::c_void;
use std::marker::PhantomData;

use paneflow_libghostty_sys as sys;

use crate::batch::{Slot, get_multi};
use crate::engine::DisplayTerminal;
use crate::handles::{OwnedHandle, check, create};
use crate::limits::IMAGE_STORAGE_BYTES;
use crate::{GhosttyError, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageFormat {
    Rgb,
    Rgba,
    Png,
    GrayAlpha,
    Gray,
}

impl ImageFormat {
    fn from_raw(raw: sys::GhosttyKittyImageFormat) -> Result<Self> {
        match raw {
            sys::GhosttyKittyImageFormat_GHOSTTY_KITTY_IMAGE_FORMAT_RGB => Ok(Self::Rgb),
            sys::GhosttyKittyImageFormat_GHOSTTY_KITTY_IMAGE_FORMAT_RGBA => Ok(Self::Rgba),
            sys::GhosttyKittyImageFormat_GHOSTTY_KITTY_IMAGE_FORMAT_PNG => Ok(Self::Png),
            sys::GhosttyKittyImageFormat_GHOSTTY_KITTY_IMAGE_FORMAT_GRAY_ALPHA => {
                Ok(Self::GrayAlpha)
            }
            sys::GhosttyKittyImageFormat_GHOSTTY_KITTY_IMAGE_FORMAT_GRAY => Ok(Self::Gray),
            other => Err(GhosttyError::AbiMismatch(format!(
                "unknown kitty image format {other}"
            ))),
        }
    }

    #[must_use]
    pub fn bytes_per_pixel(self) -> Option<usize> {
        match self {
            Self::Rgb => Some(3),
            Self::Rgba => Some(4),
            Self::GrayAlpha => Some(2),
            Self::Gray => Some(1),
            Self::Png => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageCompression {
    None,
    ZlibDeflate,
}

impl ImageCompression {
    fn from_raw(raw: sys::GhosttyKittyImageCompression) -> Result<Self> {
        match raw {
            sys::GhosttyKittyImageCompression_GHOSTTY_KITTY_IMAGE_COMPRESSION_NONE => Ok(Self::None),
            sys::GhosttyKittyImageCompression_GHOSTTY_KITTY_IMAGE_COMPRESSION_ZLIB_DEFLATE => {
                Ok(Self::ZlibDeflate)
            }
            other => Err(GhosttyError::AbiMismatch(format!(
                "unknown kitty image compression {other}"
            ))),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageInfo {
    pub id: u32,
    pub number: u32,
    pub width: u32,
    pub height: u32,
    pub format: ImageFormat,
    pub compression: ImageCompression,
    pub len: usize,
    pub generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub image_id: u32,
    pub placement_id: u32,
    pub virtual_placement: bool,
    pub x_offset: u32,
    pub y_offset: u32,
    pub source_x: u32,
    pub source_y: u32,
    pub source_width: u32,
    pub source_height: u32,
    pub columns: u32,
    pub rows: u32,
    pub z: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlacementRenderInfo {
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub grid_cols: u32,
    pub grid_rows: u32,
    pub viewport: Option<(i32, i32)>,
    pub source: SourceRect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageLimits {
    pub storage_bytes: u64,
    pub command_bytes: usize,
}

impl ImageLimits {
    pub const NONE: Self = Self {
        storage_bytes: 0,
        command_bytes: 0,
    };
    pub const SHARED: Self = Self {
        storage_bytes: IMAGE_STORAGE_BYTES as u64,
        command_bytes: 8 * 1024 * 1024,
    };
}

impl DisplayTerminal {
    pub fn cell_size(&self) -> (u32, u32) {
        let size = self.callbacks.size();
        (size.cell_width, size.cell_height)
    }

    pub fn set_image_limits(&mut self, limits: ImageLimits) -> Result<()> {
        unsafe {
            self.set_option(
                "terminal_set_kitty_image_storage_limit",
                sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_STORAGE_LIMIT,
                (&raw const limits.storage_bytes).cast::<c_void>(),
            )?;
            self.set_option(
                "terminal_set_apc_max_bytes_kitty",
                sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_APC_MAX_BYTES_KITTY,
                (&raw const limits.command_bytes).cast::<c_void>(),
            )
        }
    }

    unsafe fn set_option(
        &mut self,
        operation: &'static str,
        option: sys::GhosttyTerminalOption,
        value: *const c_void,
    ) -> Result<()> {
        let result = unsafe { sys::ghostty_terminal_set(self.terminal.raw(), option, value) };
        check(operation, result)
    }

    pub fn kitty_graphics(&self) -> Result<Option<KittyGraphics<'_>>> {
        let mut raw: sys::GhosttyKittyGraphics = std::ptr::null_mut();
        let result = unsafe {
            sys::ghostty_terminal_get(
                self.terminal.raw(),
                sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_KITTY_GRAPHICS,
                (&raw mut raw).cast::<c_void>(),
            )
        };
        if result == sys::GhosttyResult_GHOSTTY_NO_VALUE {
            return Ok(None);
        }
        check("terminal_get_kitty_graphics", result)?;
        Ok((!raw.is_null()).then_some(KittyGraphics {
            raw,
            terminal: self,
        }))
    }
}

pub struct KittyGraphics<'terminal> {
    raw: sys::GhosttyKittyGraphics,
    terminal: &'terminal DisplayTerminal,
}

impl<'terminal> KittyGraphics<'terminal> {
    pub fn generation(&self) -> Result<u64> {
        let mut generation = 0u64;
        let result = unsafe {
            sys::ghostty_kitty_graphics_get(
                self.raw,
                sys::GhosttyKittyGraphicsData_GHOSTTY_KITTY_GRAPHICS_DATA_GENERATION,
                (&raw mut generation).cast::<c_void>(),
            )
        };
        check("kitty_graphics_get_generation", result)?;
        Ok(generation)
    }

    #[must_use]
    pub fn image(&self, image_id: u32) -> Option<KittyImage<'terminal>> {
        let raw = unsafe { sys::ghostty_kitty_graphics_image(self.raw, image_id) };
        (!raw.is_null()).then_some(KittyImage {
            raw,
            _terminal: PhantomData,
        })
    }

    pub fn placements(&self) -> Result<PlacementCursor<'terminal>> {
        let iterator = unsafe {
            create(
                "kitty_placement_iterator_new",
                std::ptr::null(),
                sys::ghostty_kitty_graphics_placement_iterator_new,
                sys::ghostty_kitty_graphics_placement_iterator_free,
            )?
        };
        let mut raw_iterator = iterator.raw();
        let result = unsafe {
            sys::ghostty_kitty_graphics_get(
                self.raw,
                sys::GhosttyKittyGraphicsData_GHOSTTY_KITTY_GRAPHICS_DATA_PLACEMENT_ITERATOR,
                (&raw mut raw_iterator).cast::<c_void>(),
            )
        };
        check("kitty_graphics_get_placement_iterator", result)?;
        Ok(PlacementCursor {
            iterator,
            terminal: self.terminal,
        })
    }
}

pub struct KittyImage<'terminal> {
    raw: sys::GhosttyKittyGraphicsImage,
    _terminal: PhantomData<&'terminal DisplayTerminal>,
}

impl<'terminal> KittyImage<'terminal> {
    pub fn info(&self) -> Result<ImageInfo> {
        let mut id = 0u32;
        let mut number = 0u32;
        let mut width = 0u32;
        let mut height = 0u32;
        let mut format = sys::GhosttyKittyImageFormat_GHOSTTY_KITTY_IMAGE_FORMAT_RGBA;
        let mut compression = sys::GhosttyKittyImageCompression_GHOSTTY_KITTY_IMAGE_COMPRESSION_NONE;
        let mut len = 0usize;
        let mut generation = 0u64;
        use sys as s;
        unsafe {
            get_multi(
                "kitty_image_get_multi",
                self.raw,
                sys::ghostty_kitty_graphics_image_get_multi,
                [
                    Slot::new(s::GhosttyKittyGraphicsImageData_GHOSTTY_KITTY_GRAPHICS_IMAGE_DATA_ID, &mut id),
                    Slot::new(
                        s::GhosttyKittyGraphicsImageData_GHOSTTY_KITTY_GRAPHICS_IMAGE_DATA_NUMBER,
                        &mut number,
                    ),
                    Slot::new(
                        s::GhosttyKittyGraphicsImageData_GHOSTTY_KITTY_GRAPHICS_IMAGE_DATA_WIDTH,
                        &mut width,
                    ),
                    Slot::new(
                        s::GhosttyKittyGraphicsImageData_GHOSTTY_KITTY_GRAPHICS_IMAGE_DATA_HEIGHT,
                        &mut height,
                    ),
                    Slot::new(
                        s::GhosttyKittyGraphicsImageData_GHOSTTY_KITTY_GRAPHICS_IMAGE_DATA_FORMAT,
                        &mut format,
                    ),
                    Slot::new(
                        s::GhosttyKittyGraphicsImageData_GHOSTTY_KITTY_GRAPHICS_IMAGE_DATA_COMPRESSION,
                        &mut compression,
                    ),
                    Slot::new(
                        s::GhosttyKittyGraphicsImageData_GHOSTTY_KITTY_GRAPHICS_IMAGE_DATA_EXPECTED_LEN,
                        &mut len,
                    ),
                    Slot::new(
                        s::GhosttyKittyGraphicsImageData_GHOSTTY_KITTY_GRAPHICS_IMAGE_DATA_GENERATION,
                        &mut generation,
                    ),
                ],
            )?;
        }
        Ok(ImageInfo {
            id,
            number,
            width,
            height,
            format: ImageFormat::from_raw(format)?,
            compression: ImageCompression::from_raw(compression)?,
            len,
            generation,
        })
    }

    pub fn pixels(&self) -> Result<Option<&'terminal [u8]>> {
        let mut pixels = sys::GhosttyString {
            ptr: std::ptr::null(),
            len: 0,
        };
        let result = unsafe {
            sys::ghostty_kitty_graphics_image_get(
                self.raw,
                sys::GhosttyKittyGraphicsImageData_GHOSTTY_KITTY_GRAPHICS_IMAGE_DATA_PIXELS,
                (&raw mut pixels).cast::<c_void>(),
            )
        };
        if result == sys::GhosttyResult_GHOSTTY_NO_VALUE {
            return Ok(None);
        }
        check("kitty_image_get_pixels", result)?;
        if pixels.ptr.is_null() {
            return Ok(None);
        }
        Ok(Some(unsafe { std::slice::from_raw_parts(pixels.ptr, pixels.len) }))
    }
}

pub struct PlacementCursor<'terminal> {
    iterator: OwnedHandle<sys::GhosttyKittyGraphicsPlacementIterator>,
    terminal: &'terminal DisplayTerminal,
}

impl PlacementCursor<'_> {
    pub fn advance(&mut self) -> bool {
        unsafe { sys::ghostty_kitty_graphics_placement_next(self.iterator.raw()) }
    }

    pub fn image_id(&self) -> Result<u32> {
        let mut image_id = 0u32;
        let result = unsafe {
            sys::ghostty_kitty_graphics_placement_get(
                self.iterator.raw(),
                sys::GhosttyKittyGraphicsPlacementData_GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_IMAGE_ID,
                (&raw mut image_id).cast::<c_void>(),
            )
        };
        check("kitty_placement_get_image_id", result)?;
        Ok(image_id)
    }

    pub fn read(&self) -> Result<Placement> {
        let mut image_id = 0u32;
        let mut placement_id = 0u32;
        let mut virtual_placement = false;
        let mut x_offset = 0u32;
        let mut y_offset = 0u32;
        let mut source_x = 0u32;
        let mut source_y = 0u32;
        let mut source_width = 0u32;
        let mut source_height = 0u32;
        let mut columns = 0u32;
        let mut rows = 0u32;
        let mut z = 0i32;
        use sys as s;
        type Key = s::GhosttyKittyGraphicsPlacementData;
        const IMAGE_ID: Key =
            s::GhosttyKittyGraphicsPlacementData_GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_IMAGE_ID;
        const PLACEMENT_ID: Key =
            s::GhosttyKittyGraphicsPlacementData_GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_PLACEMENT_ID;
        const IS_VIRTUAL: Key =
            s::GhosttyKittyGraphicsPlacementData_GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_IS_VIRTUAL;
        const X_OFFSET: Key =
            s::GhosttyKittyGraphicsPlacementData_GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_X_OFFSET;
        const Y_OFFSET: Key =
            s::GhosttyKittyGraphicsPlacementData_GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_Y_OFFSET;
        const SOURCE_X: Key =
            s::GhosttyKittyGraphicsPlacementData_GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_SOURCE_X;
        const SOURCE_Y: Key =
            s::GhosttyKittyGraphicsPlacementData_GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_SOURCE_Y;
        const SOURCE_WIDTH: Key =
            s::GhosttyKittyGraphicsPlacementData_GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_SOURCE_WIDTH;
        const SOURCE_HEIGHT: Key =
            s::GhosttyKittyGraphicsPlacementData_GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_SOURCE_HEIGHT;
        const COLUMNS: Key =
            s::GhosttyKittyGraphicsPlacementData_GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_COLUMNS;
        const ROWS: Key =
            s::GhosttyKittyGraphicsPlacementData_GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_ROWS;
        const Z: Key = s::GhosttyKittyGraphicsPlacementData_GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_Z;
        unsafe {
            get_multi(
                "kitty_placement_get_multi",
                self.iterator.raw(),
                sys::ghostty_kitty_graphics_placement_get_multi,
                [
                    Slot::new(IMAGE_ID, &mut image_id),
                    Slot::new(PLACEMENT_ID, &mut placement_id),
                    Slot::new(IS_VIRTUAL, &mut virtual_placement),
                    Slot::new(X_OFFSET, &mut x_offset),
                    Slot::new(Y_OFFSET, &mut y_offset),
                    Slot::new(SOURCE_X, &mut source_x),
                    Slot::new(SOURCE_Y, &mut source_y),
                    Slot::new(SOURCE_WIDTH, &mut source_width),
                    Slot::new(SOURCE_HEIGHT, &mut source_height),
                    Slot::new(COLUMNS, &mut columns),
                    Slot::new(ROWS, &mut rows),
                    Slot::new(Z, &mut z),
                ],
            )?;
        }
        Ok(Placement {
            image_id,
            placement_id,
            virtual_placement,
            x_offset,
            y_offset,
            source_x,
            source_y,
            source_width,
            source_height,
            columns,
            rows,
            z,
        })
    }

    pub fn render_info(&self, image: &KittyImage<'_>) -> Result<PlacementRenderInfo> {
        let mut info = sys::GhosttyKittyGraphicsPlacementRenderInfo {
            size: std::mem::size_of::<sys::GhosttyKittyGraphicsPlacementRenderInfo>(),
            pixel_width: 0,
            pixel_height: 0,
            grid_cols: 0,
            grid_rows: 0,
            viewport_col: 0,
            viewport_row: 0,
            viewport_visible: false,
            source_x: 0,
            source_y: 0,
            source_width: 0,
            source_height: 0,
        };
        let result = unsafe {
            sys::ghostty_kitty_graphics_placement_render_info(
                self.iterator.raw(),
                image.raw,
                self.terminal.terminal.raw(),
                &mut info,
            )
        };
        check("kitty_placement_render_info", result)?;
        Ok(PlacementRenderInfo {
            pixel_width: info.pixel_width,
            pixel_height: info.pixel_height,
            grid_cols: info.grid_cols,
            grid_rows: info.grid_rows,
            viewport: info
                .viewport_visible
                .then_some((info.viewport_col, info.viewport_row)),
            source: SourceRect {
                x: info.source_x,
                y: info.source_y,
                width: info.source_width,
                height: info.source_height,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TerminalAppearance, WindowSize};

    fn image_command(width: u32, height: u32, pixel: &str, extra: &str) -> Vec<u8> {
        let payload = pixel.repeat((width * height) as usize);
        format!("\x1b_Ga=T,f=24,s={width},v={height},q=2{extra};{payload}\x1b\\").into_bytes()
    }

    fn red_image() -> Vec<u8> {
        image_command(16, 32, RED, "")
    }

    const RED: &str = "/wAA";
    const BLUE: &str = "AAD/";

    fn terminal(cols: usize, rows: usize) -> DisplayTerminal {
        let size = WindowSize::new(cols, rows, 8, 16).expect("valid terminal size");
        let mut terminal = DisplayTerminal::new(size, 100, TerminalAppearance::default())
            .expect("terminal must initialize");
        terminal
            .set_image_limits(ImageLimits::SHARED)
            .expect("kitty graphics must enable");
        terminal
    }

    fn only_placement<'a>(
        graphics: &KittyGraphics<'a>,
    ) -> (PlacementCursor<'a>, Placement, ImageInfo, u32) {
        let mut cursor = graphics
            .placements()
            .expect("iterator must populate");
        assert!(cursor.advance(), "the fixture must store one placement");
        let placement = cursor.read().expect("placement fields");
        let image_id = cursor.image_id().expect("single-key image id");
        let info = graphics
            .image(placement.image_id)
            .expect("the placement's image must exist")
            .info()
            .expect("image metadata");
        (cursor, placement, info, image_id)
    }

    #[test]
    fn graphics_are_off_until_the_embedder_opts_in() {
        let size = WindowSize::new(20, 5, 8, 16).expect("valid terminal size");
        let mut plain = DisplayTerminal::new(size, 100, TerminalAppearance::default())
            .expect("terminal must initialize");
        plain.feed(&red_image()).expect("image command must parse");
        let storage = plain
            .kitty_graphics()
            .expect("storage query")
            .expect("the storage object exists even when disabled");
        assert!(
            !storage
                .placements()
                .expect("iterator must populate")
                .advance(),
            "the constructor must leave the protocol disabled"
        );

        let mut enabled = terminal(20, 5);
        enabled.feed(&red_image()).expect("image command must parse");
        let graphics = enabled
            .kitty_graphics()
            .expect("storage query")
            .expect("storage must exist once enabled");
        assert!(graphics.generation().expect("generation") > 0);
    }

    #[test]
    fn a_transmitted_image_is_stored_decoded_and_placed() {
        let mut terminal = terminal(20, 5);
        terminal.feed(&red_image()).expect("image command must parse");
        let graphics = terminal
            .kitty_graphics()
            .expect("storage query")
            .expect("storage must exist");
        let (_cursor, placement, info, image_id) = only_placement(&graphics);

        assert_eq!(image_id, placement.image_id);
        assert!(!placement.virtual_placement);
        assert_eq!(placement.z, 0);
        assert_eq!((info.width, info.height), (16, 32));
        assert_eq!(info.format, ImageFormat::Rgb);
        assert_eq!(info.compression, ImageCompression::None);
        assert_eq!(info.format.bytes_per_pixel(), Some(3));
        assert_eq!(info.len, 16 * 32 * 3);
        assert!(info.generation > 0);
        assert_eq!(info.id, placement.image_id);

        let image = graphics.image(placement.image_id).expect("image handle");
        let pixels = image.pixels().expect("pixel query").expect("stored pixels");
        assert_eq!(pixels, &[0xff, 0x00, 0x00].repeat(16 * 32));
        assert!(graphics.image(placement.image_id + 1000).is_none());
    }

    #[test]
    fn the_render_info_reports_the_placement_geometry() {
        let mut terminal = terminal(20, 5);
        terminal.feed(&red_image()).expect("image command must parse");
        let graphics = terminal
            .kitty_graphics()
            .expect("storage query")
            .expect("storage must exist");
        let (cursor, placement, _info, _) = only_placement(&graphics);
        let image = graphics.image(placement.image_id).expect("image handle");

        let info = cursor.render_info(&image).expect("render info");
        assert_eq!((info.pixel_width, info.pixel_height), (16, 32));
        assert_eq!((info.grid_cols, info.grid_rows), (2, 2));
        assert_eq!(info.viewport, Some((0, 0)));
        assert_eq!((placement.source_width, placement.source_height), (0, 0));
        assert_eq!(
            info.source,
            SourceRect {
                x: 0,
                y: 0,
                width: 16,
                height: 32,
            }
        );
    }

    #[test]
    fn the_placement_iterator_returns_every_layer() {
        let mut terminal = terminal(20, 5);
        terminal
            .feed(&image_command(16, 32, RED, ",i=7,p=1,z=5"))
            .expect("above-text placement must parse");
        terminal
            .feed(b"\x1b_Ga=p,i=7,p=2,z=-5,q=2\x1b\\")
            .expect("below-text placement must parse");
        let graphics = terminal
            .kitty_graphics()
            .expect("storage query")
            .expect("storage must exist");

        let mut cursor = graphics.placements().expect("iterator must populate");
        let mut seen = Vec::new();
        while cursor.advance() {
            seen.push(cursor.read().expect("placement fields").z);
        }
        seen.sort_unstable();
        assert_eq!(seen, [-5, 5]);
    }

    #[test]
    fn the_storage_generation_only_moves_on_content_changes() {
        let mut terminal = terminal(20, 5);
        terminal.feed(&red_image()).expect("image command must parse");
        let first = terminal
            .kitty_graphics()
            .expect("storage query")
            .expect("storage must exist")
            .generation()
            .expect("generation");

        terminal.feed(b"\r\n\r\n\r\n\r\n\r\n\r\n").expect("newlines");
        terminal
            .scroll_to_viewport_row(0)
            .expect("scroll to the top of history");
        let after_scroll = terminal
            .kitty_graphics()
            .expect("storage query")
            .expect("storage must exist")
            .generation()
            .expect("generation");
        assert_eq!(after_scroll, first);

        terminal
            .feed(&image_command(16, 32, BLUE, ""))
            .expect("second image must parse");
        let after_transmit = terminal
            .kitty_graphics()
            .expect("storage query")
            .expect("storage must exist")
            .generation()
            .expect("generation");
        assert!(after_transmit > first);
    }

    #[test]
    fn a_scrolled_out_placement_reports_no_viewport_position() {
        let mut terminal = terminal(20, 3);
        terminal.feed(&red_image()).expect("image command must parse");
        for _ in 0..40 {
            terminal.feed(b"\r\nfiller").expect("filler must parse");
        }

        let graphics = terminal
            .kitty_graphics()
            .expect("storage query")
            .expect("storage must exist");
        let (cursor, placement, _info, _) = only_placement(&graphics);
        let image = graphics.image(placement.image_id).expect("image handle");

        assert_eq!(
            cursor.render_info(&image).expect("render info").viewport,
            None
        );
    }

    fn first_row_has_a_placeholder(terminal: &DisplayTerminal) -> bool {
        let reference = terminal
            .grid_ref(crate::Point::new(0, 0))
            .expect("first cell reference");
        let mut row: sys::GhosttyRow = 0;
        check("grid_ref_row", unsafe {
            sys::ghostty_grid_ref_row(&reference, &mut row)
        })
        .expect("row of the first cell");
        let mut placeholder = false;
        check("row_get_kitty_virtual_placeholder", unsafe {
            sys::ghostty_row_get(
                row,
                sys::GhosttyRowData_GHOSTTY_ROW_DATA_KITTY_VIRTUAL_PLACEHOLDER,
                (&raw mut placeholder).cast(),
            )
        })
        .expect("placeholder flag");
        placeholder
    }

    #[test]
    fn upstream_a573781c6_erasing_the_whole_line_clears_the_placeholder_flag() {
        let mut terminal = terminal(5, 5);
        terminal
            .feed("\u{10EEEE}".as_bytes())
            .expect("placeholder must print");
        assert!(first_row_has_a_placeholder(&terminal));

        terminal.feed(b"\x1b[2K").expect("EL 2 must parse");
        assert!(!first_row_has_a_placeholder(&terminal));
    }
}
