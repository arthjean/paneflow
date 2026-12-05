use std::collections::HashMap;
use std::ffi::c_void;

use paneflow_browser_proto::surface::Rect;
use paneflow_browser_proto::surface_port::{Sender, release_port};
use paneflow_browser_proto::{PlaneLayout, TabId};

use super::{AcceleratedFrame, ExportedPool, FrameDevice, Layer};

pub const FOURCC_NV12_FULL_RANGE: u32 = u32::from_be_bytes(*b"420f");
const FOURCC_BGRA: u32 = u32::from_be_bytes(*b"BGRA");
const BYTES_PER_PIXEL: usize = 4;
const NUMBER_SINT32: isize = 3;
const ATTACHMENT_SHOULD_PROPAGATE: u32 = 1;

type CFTypeRef = *const c_void;
type CVPixelBufferRef = *mut c_void;
type IOSurfaceRef = *mut c_void;
type VTPixelTransferSessionRef = *mut c_void;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFDictionaryCreateMutable(
        allocator: CFTypeRef,
        capacity: isize,
        keys: *const c_void,
        values: *const c_void,
    ) -> *mut c_void;
    fn CFDictionarySetValue(dictionary: *mut c_void, key: CFTypeRef, value: CFTypeRef);
    fn CFNumberCreate(allocator: CFTypeRef, kind: isize, value: *const c_void) -> CFTypeRef;
    fn CFRelease(object: CFTypeRef);
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    static kCVPixelBufferIOSurfacePropertiesKey: CFTypeRef;
    static kCVPixelBufferPixelFormatTypeKey: CFTypeRef;
    static kCVImageBufferYCbCrMatrixKey: CFTypeRef;
    static kCVImageBufferYCbCrMatrix_ITU_R_601_4: CFTypeRef;
    fn CVPixelBufferCreate(
        allocator: CFTypeRef,
        width: usize,
        height: usize,
        format: u32,
        attributes: CFTypeRef,
        out: *mut CVPixelBufferRef,
    ) -> i32;
    fn CVPixelBufferCreateWithIOSurface(
        allocator: CFTypeRef,
        surface: IOSurfaceRef,
        attributes: CFTypeRef,
        out: *mut CVPixelBufferRef,
    ) -> i32;
    fn CVPixelBufferGetIOSurface(buffer: CVPixelBufferRef) -> IOSurfaceRef;
    fn CVPixelBufferGetWidth(buffer: CVPixelBufferRef) -> usize;
    fn CVPixelBufferGetHeight(buffer: CVPixelBufferRef) -> usize;
    fn CVPixelBufferGetBytesPerRow(buffer: CVPixelBufferRef) -> usize;
    fn CVPixelBufferGetBytesPerRowOfPlane(buffer: CVPixelBufferRef, plane: usize) -> usize;
    fn CVPixelBufferGetBaseAddress(buffer: CVPixelBufferRef) -> *mut u8;
    fn CVPixelBufferLockBaseAddress(buffer: CVPixelBufferRef, flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(buffer: CVPixelBufferRef, flags: u64) -> i32;
    fn CVBufferSetAttachment(buffer: CVPixelBufferRef, key: CFTypeRef, value: CFTypeRef, mode: u32);
}

#[link(name = "IOSurface", kind = "framework")]
unsafe extern "C" {
    fn IOSurfaceCreateMachPort(surface: IOSurfaceRef) -> u32;
}

#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {
    fn VTPixelTransferSessionCreate(
        allocator: CFTypeRef,
        out: *mut VTPixelTransferSessionRef,
    ) -> i32;
    fn VTPixelTransferSessionTransferImage(
        session: VTPixelTransferSessionRef,
        source: CVPixelBufferRef,
        destination: CVPixelBufferRef,
    ) -> i32;
    fn VTPixelTransferSessionInvalidate(session: VTPixelTransferSessionRef);
    static kVTPixelTransferPropertyKey_DestinationYCbCrMatrix: CFTypeRef;
    fn VTSessionSetProperty(
        session: VTPixelTransferSessionRef,
        key: CFTypeRef,
        value: CFTypeRef,
    ) -> i32;
}

struct Owned(*mut c_void);

impl Owned {
    fn new(pointer: *mut c_void, what: &str) -> Result<Self, String> {
        if pointer.is_null() {
            Err(format!("macOS returned no {what}"))
        } else {
            Ok(Self(pointer))
        }
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) };
    }
}

fn surface_attributes(format: u32) -> Result<Owned, String> {
    let callbacks = (
        std::ptr::addr_of!(kCFTypeDictionaryKeyCallBacks),
        std::ptr::addr_of!(kCFTypeDictionaryValueCallBacks),
    );
    let attributes = Owned::new(
        unsafe { CFDictionaryCreateMutable(std::ptr::null(), 0, callbacks.0, callbacks.1) },
        "pixel buffer attributes",
    )?;
    let surface = Owned::new(
        unsafe { CFDictionaryCreateMutable(std::ptr::null(), 0, callbacks.0, callbacks.1) },
        "IOSurface properties",
    )?;
    let code = i32::from_ne_bytes(format.to_ne_bytes());
    let number = Owned::new(
        unsafe {
            CFNumberCreate(
                std::ptr::null(),
                NUMBER_SINT32,
                std::ptr::addr_of!(code).cast(),
            )
            .cast_mut()
        },
        "pixel format number",
    )?;
    unsafe {
        CFDictionarySetValue(
            attributes.0,
            kCVPixelBufferIOSurfacePropertiesKey,
            surface.0,
        );
        CFDictionarySetValue(attributes.0, kCVPixelBufferPixelFormatTypeKey, number.0);
    }
    Ok(attributes)
}

fn pixel_buffer(width: u32, height: u32, format: u32) -> Result<Owned, String> {
    let attributes = surface_attributes(format)?;
    let mut buffer: CVPixelBufferRef = std::ptr::null_mut();
    let status = unsafe {
        CVPixelBufferCreate(
            std::ptr::null(),
            width as usize,
            height as usize,
            format,
            attributes.0,
            &mut buffer,
        )
    };
    if status != 0 {
        return Err(format!(
            "cannot allocate a {width} x {height} shared page surface (CoreVideo error {status})"
        ));
    }
    let buffer = Owned::new(buffer, "pixel buffer")?;
    if format == FOURCC_NV12_FULL_RANGE {
        unsafe {
            CVBufferSetAttachment(
                buffer.0,
                kCVImageBufferYCbCrMatrixKey,
                kCVImageBufferYCbCrMatrix_ITU_R_601_4,
                ATTACHMENT_SHOULD_PROPAGATE,
            );
        }
    }
    Ok(buffer)
}

fn size_of(buffer: &Owned) -> (u32, u32) {
    let width = unsafe { CVPixelBufferGetWidth(buffer.0) };
    let height = unsafe { CVPixelBufferGetHeight(buffer.0) };
    (
        u32::try_from(width).unwrap_or(0),
        u32::try_from(height).unwrap_or(0),
    )
}

struct Locked<'a> {
    buffer: &'a Owned,
    flags: u64,
}

impl<'a> Locked<'a> {
    fn new(buffer: &'a Owned, read_only: bool) -> Result<Self, String> {
        let flags = u64::from(read_only);
        let status = unsafe { CVPixelBufferLockBaseAddress(buffer.0, flags) };
        if status != 0 {
            return Err(format!(
                "cannot read a page surface (CoreVideo error {status})"
            ));
        }
        Ok(Self { buffer, flags })
    }

    fn rows(&self) -> (*mut u8, usize) {
        unsafe {
            (
                CVPixelBufferGetBaseAddress(self.buffer.0),
                CVPixelBufferGetBytesPerRow(self.buffer.0),
            )
        }
    }
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        unsafe { CVPixelBufferUnlockBaseAddress(self.buffer.0, self.flags) };
    }
}

pub fn popup_span(popup: Rect, width: u32, height: u32) -> Option<(usize, usize, usize, usize)> {
    let left = popup.x.max(0);
    let top = popup.y.max(0);
    let right = popup
        .x
        .saturating_add(popup.width)
        .min(i32::try_from(width).ok()?);
    let bottom = popup
        .y
        .saturating_add(popup.height)
        .min(i32::try_from(height).ok()?);
    if right <= left || bottom <= top {
        return None;
    }
    Some((
        usize::try_from(left).ok()?,
        usize::try_from(top).ok()?,
        usize::try_from(right - left).ok()?,
        usize::try_from(bottom - top).ok()?,
    ))
}

pub struct IoSurfaces {
    sender: Sender,
    session: VTPixelTransferSessionRef,
    captures: HashMap<(TabId, Layer), Owned>,
    pools: HashMap<(TabId, u64), Vec<Owned>>,
    scratch: Option<Owned>,
}

impl IoSurfaces {
    pub fn open(service: &str) -> Result<Self, String> {
        let sender = Sender::look_up(service)?;
        let mut session: VTPixelTransferSessionRef = std::ptr::null_mut();
        let status = unsafe { VTPixelTransferSessionCreate(std::ptr::null(), &mut session) };
        if status != 0 || session.is_null() {
            return Err(format!(
                "cannot start the GPU pixel transfer session (VideoToolbox error {status})"
            ));
        }
        let matrix = unsafe {
            VTSessionSetProperty(
                session,
                kVTPixelTransferPropertyKey_DestinationYCbCrMatrix,
                kCVImageBufferYCbCrMatrix_ITU_R_601_4,
            )
        };
        if matrix != 0 {
            unsafe {
                VTPixelTransferSessionInvalidate(session);
                CFRelease(session);
            }
            return Err(format!(
                "cannot set the BT.601 matrix GPUI decodes surfaces with (VideoToolbox error {matrix})"
            ));
        }
        Ok(Self {
            sender,
            session,
            captures: HashMap::new(),
            pools: HashMap::new(),
            scratch: None,
        })
    }

    fn transfer(&self, source: &Owned, destination: &Owned) -> Result<(), String> {
        let status =
            unsafe { VTPixelTransferSessionTransferImage(self.session, source.0, destination.0) };
        if status == 0 {
            Ok(())
        } else {
            Err(format!(
                "the GPU could not copy a page frame (VideoToolbox error {status})"
            ))
        }
    }

    fn compose_popup(&mut self, tab: TabId, popup: Rect) -> Result<(), String> {
        let view = self
            .captures
            .get(&(tab, Layer::View))
            .ok_or("no page frame was captured for this tab")?;
        let (width, height) = size_of(view);
        let reuse = self
            .scratch
            .as_ref()
            .is_some_and(|scratch| size_of(scratch) == (width, height));
        if !reuse {
            self.scratch = Some(pixel_buffer(width, height, FOURCC_BGRA)?);
        }
        let scratch = self.scratch.as_ref().ok_or("no composition surface")?;
        self.transfer(view, scratch)?;
        let Some(menu) = self.captures.get(&(tab, Layer::Popup)) else {
            return Ok(());
        };
        let (menu_width, menu_height) = size_of(menu);
        let clipped = Rect {
            width: popup
                .width
                .min(i32::try_from(menu_width).unwrap_or(i32::MAX)),
            height: popup
                .height
                .min(i32::try_from(menu_height).unwrap_or(i32::MAX)),
            ..popup
        };
        let Some((left, top, span_width, span_height)) = popup_span(clipped, width, height) else {
            return Ok(());
        };
        let skip_x = usize::try_from(left as i64 - i64::from(popup.x)).unwrap_or(0);
        let skip_y = usize::try_from(top as i64 - i64::from(popup.y)).unwrap_or(0);
        let target = Locked::new(scratch, false)?;
        let source = Locked::new(menu, true)?;
        let (target_base, target_stride) = target.rows();
        let (source_base, source_stride) = source.rows();
        if target_base.is_null() || source_base.is_null() {
            return Err("a page surface has no memory to compose into".to_string());
        }
        let bytes = span_width * BYTES_PER_PIXEL;
        for row in 0..span_height {
            unsafe {
                let from =
                    source_base.add((skip_y + row) * source_stride + skip_x * BYTES_PER_PIXEL);
                let to = target_base.add((top + row) * target_stride + left * BYTES_PER_PIXEL);
                std::ptr::copy_nonoverlapping(from, to, bytes);
            }
        }
        Ok(())
    }
}

impl Drop for IoSurfaces {
    fn drop(&mut self) {
        unsafe {
            VTPixelTransferSessionInvalidate(self.session);
            CFRelease(self.session);
        }
    }
}

impl FrameDevice for IoSurfaces {
    fn capture(
        &mut self,
        tab: TabId,
        layer: Layer,
        frame: &AcceleratedFrame,
    ) -> Result<(), String> {
        let surface = frame.io_surface as IOSurfaceRef;
        if surface.is_null() {
            return Err("Chromium painted a frame without its IOSurface".to_string());
        }
        let mut wrapped: CVPixelBufferRef = std::ptr::null_mut();
        let status = unsafe {
            CVPixelBufferCreateWithIOSurface(
                std::ptr::null(),
                surface,
                std::ptr::null(),
                &mut wrapped,
            )
        };
        if status != 0 {
            return Err(format!(
                "cannot read Chromium's frame surface (CoreVideo error {status})"
            ));
        }
        let source = Owned::new(wrapped, "frame surface")?;
        let reuse = self
            .captures
            .get(&(tab, layer))
            .is_some_and(|capture| size_of(capture) == (frame.width, frame.height));
        if !reuse {
            let capture = pixel_buffer(frame.width, frame.height, FOURCC_BGRA)?;
            self.captures.insert((tab, layer), capture);
        }
        let capture = self
            .captures
            .get(&(tab, layer))
            .ok_or("the captured frame vanished")?;
        self.transfer(&source, capture)
    }

    fn read_back(&mut self, tab: TabId, layer: Layer) -> Result<Vec<u8>, String> {
        let capture = self
            .captures
            .get(&(tab, layer))
            .ok_or("no frame was captured for this layer")?;
        let (width, height) = size_of(capture);
        let locked = Locked::new(capture, true)?;
        let (base, stride) = locked.rows();
        if base.is_null() {
            return Err("the captured frame has no memory".to_string());
        }
        let row = width as usize * BYTES_PER_PIXEL;
        let mut pixels = Vec::with_capacity(row * height as usize);
        for line in 0..height as usize {
            let start = unsafe { base.add(line * stride) };
            pixels.extend_from_slice(unsafe { std::slice::from_raw_parts(start, row) });
        }
        Ok(pixels)
    }

    fn export_pool(
        &mut self,
        tab: TabId,
        generation: u64,
        width: u32,
        height: u32,
        slots: u32,
        _preferred: &[u64],
    ) -> Result<ExportedPool, String> {
        let buffers = (0..slots)
            .map(|_| pixel_buffer(width, height, FOURCC_NV12_FULL_RANGE))
            .collect::<Result<Vec<_>, _>>()?;
        let ports: Vec<u32> = buffers
            .iter()
            .map(|buffer| unsafe { IOSurfaceCreateMachPort(CVPixelBufferGetIOSurface(buffer.0)) })
            .collect();
        let sent = if ports.contains(&0) {
            Err("macOS could not share a page surface with the window".to_string())
        } else {
            self.sender.send(tab, generation, &ports)
        };
        ports.into_iter().for_each(release_port);
        sent?;
        let stride = buffers
            .first()
            .map(|buffer| unsafe { CVPixelBufferGetBytesPerRowOfPlane(buffer.0, 0) })
            .unwrap_or(0);
        self.pools.insert((tab, generation), buffers);
        Ok(ExportedPool {
            width,
            height,
            fourcc: FOURCC_NV12_FULL_RANGE,
            modifier: 0,
            planes: vec![PlaneLayout {
                offset: 0,
                stride: u32::try_from(stride).unwrap_or(0),
            }],
            fds: Vec::new(),
        })
    }

    fn compose(
        &mut self,
        tab: TabId,
        generation: u64,
        slot: u32,
        popup: Option<Rect>,
    ) -> Result<(), String> {
        if let Some(popup) = popup {
            self.compose_popup(tab, popup)?;
        }
        let source = match popup {
            Some(_) => self.scratch.as_ref(),
            None => self.captures.get(&(tab, Layer::View)),
        }
        .ok_or("no page frame was captured for this tab")?;
        let destination = self
            .pools
            .get(&(tab, generation))
            .and_then(|pool| pool.get(slot as usize))
            .ok_or_else(|| format!("the page surface pool has no slot {slot}"))?;
        self.transfer(source, destination)
    }

    fn drop_pool(&mut self, tab: TabId, generation: u64) {
        self.pools.remove(&(tab, generation));
    }

    fn forget(&mut self, tab: TabId) {
        self.captures.retain(|(owner, _), _| *owner != tab);
        self.pools.retain(|(owner, _), _| *owner != tab);
    }

    #[cfg(test)]
    fn pools(&self) -> usize {
        self.pools.len()
    }
}

#[cfg(test)]
mod tests {
    use paneflow_browser_proto::surface_port::{Receiver, service_name};

    use super::*;

    #[link(name = "CoreVideo", kind = "framework")]
    unsafe extern "C" {
        fn CVPixelBufferGetBaseAddressOfPlane(buffer: CVPixelBufferRef, plane: usize) -> *mut u8;
    }

    fn frame_surface(width: u32, height: u32, pixel: [u8; 4]) -> Owned {
        let buffer = pixel_buffer(width, height, FOURCC_BGRA).unwrap();
        {
            let locked = Locked::new(&buffer, false).unwrap();
            let (base, stride) = locked.rows();
            for row in 0..height as usize {
                for column in 0..width as usize {
                    let at = unsafe { base.add(row * stride + column * BYTES_PER_PIXEL) };
                    unsafe { std::ptr::copy_nonoverlapping(pixel.as_ptr(), at, BYTES_PER_PIXEL) };
                }
            }
        }
        buffer
    }

    fn accelerated(buffer: &Owned) -> AcceleratedFrame {
        let (width, height) = size_of(buffer);
        AcceleratedFrame {
            width,
            height,
            fourcc: 0,
            modifier: 0,
            planes: Vec::new(),
            io_surface: unsafe { CVPixelBufferGetIOSurface(buffer.0) } as usize,
        }
    }

    const BT601_GREEN_LUMA: i32 = 124;

    #[test]
    fn a_popup_span_is_clipped_to_the_page() {
        let popup = Rect {
            x: -4,
            y: 6,
            width: 20,
            height: 100,
        };
        assert_eq!(popup_span(popup, 10, 50), Some((0, 6, 10, 44)));
        assert_eq!(
            popup_span(
                Rect {
                    x: 40,
                    y: 0,
                    width: 5,
                    height: 5
                },
                10,
                10
            ),
            None
        );
    }

    #[test]
    fn a_frame_is_captured_read_back_and_its_pool_reaches_the_window() {
        let name = service_name(std::process::id(), 0x5eed);
        let receiver = Receiver::check_in(&name).unwrap();
        let mut device = IoSurfaces::open(&name).unwrap();
        let tab = TabId(3);
        let page = frame_surface(8, 6, [10, 20, 30, 255]);
        device
            .capture(tab, Layer::View, &accelerated(&page))
            .unwrap();
        let pixels = device.read_back(tab, Layer::View).unwrap();
        assert_eq!(pixels.len(), 8 * 6 * 4);
        assert!(pixels.chunks(4).all(|pixel| pixel == [10, 20, 30, 255]));

        let pool = device.export_pool(tab, 1, 8, 6, 3, &[]).unwrap();
        assert_eq!(pool.fourcc, FOURCC_NV12_FULL_RANGE);
        assert!(pool.fds.is_empty());
        let received = receiver.receive(5_000).unwrap().unwrap();
        assert_eq!((received.tab, received.generation), (tab, 1));
        assert_eq!(received.ports.len(), 3);
        received.ports.into_iter().for_each(release_port);
        device.compose(tab, 1, 2, None).unwrap();
        let green = frame_surface(8, 6, [30, 200, 10, 255]);
        device
            .capture(tab, Layer::View, &accelerated(&green))
            .unwrap();
        device.compose(tab, 1, 1, None).unwrap();
        {
            let slot = &device.pools[&(tab, 1)][1];
            let _locked = Locked::new(slot, true).unwrap();
            let luma = unsafe { *CVPixelBufferGetBaseAddressOfPlane(slot.0, 0) };
            assert!(
                (i32::from(luma) - BT601_GREEN_LUMA).abs() <= 2,
                "GPUI decodes BT.601 full range, and the surface holds luma {luma}"
            );
        }
        device
            .capture(tab, Layer::View, &accelerated(&page))
            .unwrap();
        assert!(device.compose(tab, 1, 3, None).is_err());

        let menu = frame_surface(4, 2, [200, 100, 50, 255]);
        device
            .capture(tab, Layer::Popup, &accelerated(&menu))
            .unwrap();
        device
            .compose(
                tab,
                1,
                0,
                Some(Rect {
                    x: 6,
                    y: 5,
                    width: 4,
                    height: 2,
                }),
            )
            .unwrap();
        let scratch = device.scratch.as_ref().unwrap();
        let locked = Locked::new(scratch, true).unwrap();
        let (base, stride) = locked.rows();
        let corner = unsafe { std::slice::from_raw_parts(base.add(5 * stride + 7 * 4), 4) };
        assert_eq!(corner, [200, 100, 50, 255]);
        let page_pixel = unsafe { std::slice::from_raw_parts(base.add(4 * stride), 4) };
        assert_eq!(page_pixel, [10, 20, 30, 255]);
        drop(locked);

        device.forget(tab);
        assert_eq!(device.pools(), 0);
    }
}
