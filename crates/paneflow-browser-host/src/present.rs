use paneflow_browser_proto::surface::{BYTES_PER_PIXEL, FRAME_SLOTS, Rect, View, frame_bytes};
use paneflow_browser_proto::{Event, FrameDescriptor, PixelFormat, TabId};

use crate::gpu::{self, AcceleratedFrame, FrameDevice};
use crate::shm::{Layer, Slots};

pub const SOFTWARE_PAINT: &str = "Chromium painted this page in software";

struct GpuSlots {
    generation: u64,
    width: u32,
    height: u32,
    modifier: u64,
    busy: Vec<bool>,
}

pub enum Out {
    Event(Event),
    Surface(Event, Vec<crate::shm::SharedHandle>),
}

#[derive(Default)]
struct PopupLayer {
    shown: bool,
    requested: Rect,
    pixels: Vec<u8>,
    width: u32,
    height: u32,
}

pub struct Presentation {
    tab: TabId,
    view: View,
    displayed: bool,
    slots: Option<Slots>,
    next_generation: u64,
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    popup: PopupLayer,
    stale: bool,
    superseded: Option<(u32, u32)>,
    failed: Option<(u32, u32)>,
    frames_sent: u64,
    gpu_wanted: bool,
    gpu_broken: Option<String>,
    gpu_slots: Option<GpuSlots>,
    gpu_view: bool,
    gpu_popup: bool,
    preferred_modifiers: Vec<u64>,
}

impl Presentation {
    pub fn new(tab: TabId) -> Self {
        Self {
            tab,
            view: View::default(),
            displayed: false,
            slots: None,
            next_generation: 1,
            pixels: Vec::new(),
            width: 0,
            height: 0,
            popup: PopupLayer::default(),
            stale: false,
            superseded: None,
            failed: None,
            frames_sent: 0,
            gpu_wanted: false,
            gpu_broken: None,
            gpu_slots: None,
            gpu_view: false,
            gpu_popup: false,
            preferred_modifiers: Vec::new(),
        }
    }

    pub fn prefer_modifiers(&mut self, device: &mut dyn FrameDevice, modifiers: Vec<u64>) {
        if modifiers == self.preferred_modifiers {
            return;
        }
        let stale = !modifiers.is_empty()
            && self
                .gpu_slots
                .as_ref()
                .is_some_and(|slots| !modifiers.contains(&slots.modifier));
        self.preferred_modifiers = modifiers;
        if stale {
            self.drop_gpu_slots(device);
        }
    }

    pub fn gpu_active(&self) -> bool {
        self.gpu_wanted && self.gpu_broken.is_none()
    }

    #[cfg(test)]
    pub fn gpu_broken(&self) -> Option<&str> {
        self.gpu_broken.as_deref()
    }

    fn drop_gpu_slots(&mut self, device: &mut dyn FrameDevice) {
        if let Some(slots) = self.gpu_slots.take() {
            device.drop_pool(self.tab, slots.generation);
        }
    }

    pub fn fail_gpu(&mut self, device: &mut dyn FrameDevice, reason: &str) -> Vec<Out> {
        if !self.gpu_active() {
            return Vec::new();
        }
        self.gpu_broken = Some(reason.to_string());
        self.drop_gpu_slots(device);
        self.read_back_popup(device);
        self.stale = false;
        let mut out = vec![Out::Event(Event::PresentationFallback {
            tab: self.tab,
            reason: reason.to_string(),
        })];
        if self.gpu_view {
            out.extend(self.read_back_view(device));
        }
        out
    }

    fn read_back_popup(&mut self, device: &mut dyn FrameDevice) {
        if !self.gpu_popup {
            return;
        }
        self.gpu_popup = false;
        match device.read_back(self.tab, gpu::Layer::Popup) {
            Ok(pixels) => self.popup.pixels = pixels,
            Err(_) => {
                self.popup.pixels.clear();
                self.popup.width = 0;
                self.popup.height = 0;
            }
        }
    }

    fn read_back_view(&mut self, device: &mut dyn FrameDevice) -> Vec<Out> {
        match device.read_back(self.tab, gpu::Layer::View) {
            Ok(pixels) => {
                self.pixels = pixels;
                self.compose_cpu()
            }
            Err(reason) => vec![self.presentation_failed(reason)],
        }
    }

    fn presentation_failed(&mut self, reason: String) -> Out {
        self.failed = Some((self.width, self.height));
        Out::Event(Event::PresentationFailed {
            tab: self.tab,
            reason,
        })
    }

    pub fn accelerated(
        &mut self,
        device: &mut dyn FrameDevice,
        popup: bool,
        frame: &AcceleratedFrame,
    ) -> Vec<Out> {
        if !self.displayed {
            return Vec::new();
        }
        if !popup {
            if self.superseded == Some((frame.width, frame.height)) {
                return Vec::new();
            }
            self.superseded = None;
        }
        if let Err(reason) = device.capture(self.tab, layer_of(popup), frame) {
            let mut out = self.fail_gpu(device, &reason);
            if !popup {
                out.push(self.presentation_failed(reason));
            }
            return out;
        }
        if popup {
            self.gpu_popup = true;
            self.popup.width = frame.width;
            self.popup.height = frame.height;
        } else {
            self.gpu_view = true;
            self.width = frame.width;
            self.height = frame.height;
        }
        if self.gpu_active() {
            return self.compose_gpu(device);
        }
        let read = device.read_back(self.tab, layer_of(popup));
        match (read, popup) {
            (Ok(pixels), true) => {
                self.popup.pixels = pixels;
                self.compose_cpu()
            }
            (Ok(pixels), false) => {
                self.pixels = pixels;
                self.compose_cpu()
            }
            (Err(reason), _) => vec![self.presentation_failed(reason)],
        }
    }

    fn compose_gpu(&mut self, device: &mut dyn FrameDevice) -> Vec<Out> {
        if !self.displayed
            || !self.gpu_view
            || self.width == 0
            || self.height == 0
            || self.failed == Some((self.width, self.height))
        {
            return Vec::new();
        }
        let mut out = Vec::new();
        let current = self
            .gpu_slots
            .as_ref()
            .is_some_and(|slots| slots.width == self.width && slots.height == self.height);
        if !current {
            self.drop_gpu_slots(device);
            let generation = self.next_generation;
            self.next_generation += 1;
            match device.export_pool(
                self.tab,
                generation,
                self.width,
                self.height,
                FRAME_SLOTS,
                &self.preferred_modifiers,
            ) {
                Ok(pool) => {
                    let modifier = pool.modifier;
                    out.push(Out::Surface(
                        Event::GpuSurface {
                            tab: self.tab,
                            generation,
                            width: pool.width,
                            height: pool.height,
                            fourcc: pool.fourcc,
                            modifier: pool.modifier,
                            planes: pool.planes,
                            slots: FRAME_SLOTS,
                        },
                        pool.fds,
                    ));
                    self.gpu_slots = Some(GpuSlots {
                        generation,
                        width: self.width,
                        height: self.height,
                        modifier,
                        busy: vec![false; FRAME_SLOTS as usize],
                    });
                }
                Err(reason) => {
                    out.extend(self.fail_gpu(device, &reason));
                    return out;
                }
            }
        }
        let popup_rect = self.popup_rect_in_pixels().filter(|_| self.gpu_popup);
        let Some(slots) = self.gpu_slots.as_mut() else {
            return out;
        };
        let Some(slot) = slots.busy.iter().position(|busy| !busy) else {
            self.stale = true;
            return out;
        };
        let generation = slots.generation;
        let (width, height) = (slots.width, slots.height);
        let slot = u32::try_from(slot).unwrap_or(0);
        if let Err(reason) = device.compose(self.tab, generation, slot, popup_rect) {
            out.extend(self.fail_gpu(device, &reason));
            return out;
        }
        if let Some(busy) = self
            .gpu_slots
            .as_mut()
            .and_then(|slots| slots.busy.get_mut(slot as usize))
        {
            *busy = true;
        }
        self.stale = false;
        self.frames_sent += 1;
        out.push(Out::Event(Event::Frame(FrameDescriptor::GpuTexture {
            tab: self.tab,
            slot,
            generation,
            width,
            height,
            format: PixelFormat::Bgra8,
            modifier: 0,
        })));
        out
    }

    fn compose(&mut self, device: &mut dyn FrameDevice) -> Vec<Out> {
        if self.gpu_active() && self.gpu_view {
            self.compose_gpu(device)
        } else {
            self.compose_cpu()
        }
    }

    #[cfg(test)]
    pub fn frames_sent(&self) -> u64 {
        self.frames_sent
    }

    pub fn present(
        &mut self,
        device: &mut dyn FrameDevice,
        view: Option<View>,
        gpu: bool,
    ) -> (bool, Vec<Out>) {
        let leaving_gpu = self.gpu_active() && !gpu;
        let switched = self.gpu_wanted != gpu;
        if leaving_gpu {
            self.drop_gpu_slots(device);
            self.read_back_popup(device);
        }
        self.gpu_wanted = gpu;
        if leaving_gpu
            && self.gpu_view
            && view.is_some()
            && let Ok(pixels) = device.read_back(self.tab, gpu::Layer::View)
        {
            self.pixels = pixels;
        }
        let (resize, out) = self.present_view(device, view);
        (resize || (switched && self.displayed), out)
    }

    pub fn refuse_gpu(&mut self, reason: &str) -> Vec<Out> {
        if self.gpu_broken.is_some() {
            return Vec::new();
        }
        self.gpu_broken = Some(reason.to_string());
        vec![Out::Event(Event::PresentationFallback {
            tab: self.tab,
            reason: reason.to_string(),
        })]
    }

    fn present_view(
        &mut self,
        device: &mut dyn FrameDevice,
        view: Option<View>,
    ) -> (bool, Vec<Out>) {
        match view {
            Some(view) => {
                let resized = view != self.view;
                if resized && differs(view.pixel_size(), self.view.pixel_size()) {
                    self.superseded = Some(self.view.pixel_size());
                }
                self.view = view;
                let shown = !self.displayed;
                self.displayed = true;
                self.failed = None;
                let mut out = Vec::new();
                if !resized && self.width > 0 {
                    out.extend(self.compose(device));
                }
                (resized || shown, out)
            }
            None => {
                self.displayed = false;
                self.slots = None;
                self.drop_gpu_slots(device);
                device.forget(self.tab);
                self.gpu_view = false;
                self.gpu_popup = false;
                self.stale = false;
                (false, Vec::new())
            }
        }
    }

    pub fn paint_view(
        &mut self,
        device: &mut dyn FrameDevice,
        buffer: &[u8],
        width: u32,
        height: u32,
    ) -> Vec<Out> {
        let mut fallback = if self.displayed {
            self.fail_gpu(device, SOFTWARE_PAINT)
        } else {
            Vec::new()
        };
        self.gpu_view = false;
        fallback.extend(self.paint_software_view(buffer, width, height));
        fallback
    }

    fn paint_software_view(&mut self, buffer: &[u8], width: u32, height: u32) -> Vec<Out> {
        let Some(len) = frame_bytes(width, height) else {
            return Vec::new();
        };
        if buffer.len() < len {
            return Vec::new();
        }
        if self.superseded == Some((width, height)) {
            return Vec::new();
        }
        self.superseded = None;
        self.pixels.clear();
        self.pixels.extend_from_slice(&buffer[..len]);
        self.width = width;
        self.height = height;
        self.compose_cpu()
    }

    pub fn paint_popup(&mut self, buffer: &[u8], width: u32, height: u32) -> Vec<Out> {
        let Some(len) = frame_bytes(width, height) else {
            return Vec::new();
        };
        if buffer.len() < len {
            return Vec::new();
        }
        self.popup.pixels.clear();
        self.popup.pixels.extend_from_slice(&buffer[..len]);
        self.popup.width = width;
        self.popup.height = height;
        self.gpu_popup = false;
        self.compose_cpu()
    }

    pub fn popup_shown(&mut self, device: &mut dyn FrameDevice, shown: bool) -> Vec<Out> {
        self.popup.shown = shown;
        if !shown {
            self.popup.pixels.clear();
            self.popup.width = 0;
            self.popup.height = 0;
            self.gpu_popup = false;
        }
        self.compose(device)
    }

    pub fn popup_moved(&mut self, rect: Rect) {
        self.popup.requested = rect;
    }

    fn popup_rect_in_pixels(&self) -> Option<Rect> {
        if !self.popup.shown || self.popup.width == 0 || self.popup.height == 0 {
            return None;
        }
        let scale = self.view.scale;
        let scaled = |value: i32| (value as f32 * scale).round() as i32;
        let requested = Rect {
            x: scaled(self.popup.requested.x),
            y: scaled(self.popup.requested.y),
            width: self.popup.width as i32,
            height: self.popup.height as i32,
        };
        Some(requested.clamped_into(self.width as i32, self.height as i32))
    }

    pub fn popup_offset(&self) -> Option<(Rect, i32, i32)> {
        if !self.popup.shown {
            return None;
        }
        let requested = self.popup.requested;
        let placed = requested.clamped_into(self.view.width as i32, self.view.height as i32);
        Some((placed, requested.x - placed.x, requested.y - placed.y))
    }

    pub fn release(
        &mut self,
        device: &mut dyn FrameDevice,
        generation: u64,
        slot: u32,
    ) -> Vec<Out> {
        if let Some(slots) = self
            .gpu_slots
            .as_mut()
            .filter(|slots| slots.generation == generation)
        {
            if let Some(busy) = slots.busy.get_mut(slot as usize) {
                *busy = false;
            }
            return if self.stale {
                self.compose(device)
            } else {
                Vec::new()
            };
        }
        let Some(slots) = self.slots.as_mut() else {
            return Vec::new();
        };
        if slots.generation != generation {
            return Vec::new();
        }
        slots.release(slot);
        if self.stale {
            self.compose(device)
        } else {
            Vec::new()
        }
    }

    fn compose_cpu(&mut self) -> Vec<Out> {
        if !self.displayed
            || self.width == 0
            || self.height == 0
            || self.failed == Some((self.width, self.height))
        {
            return Vec::new();
        }
        let mut out = Vec::new();
        let current = self
            .slots
            .as_ref()
            .is_some_and(|slots| slots.width == self.width && slots.height == self.height);
        if !current {
            self.slots = None;
            let generation = self.next_generation;
            self.next_generation += 1;
            let created = Slots::create(generation, self.width, self.height).and_then(|slots| {
                let fds = slots
                    .fds()
                    .map_err(|error| format!("cannot share the frame slots: {error}"))?;
                Ok((slots, fds))
            });
            match created {
                Ok((slots, fds)) => {
                    out.push(Out::Surface(
                        Event::Surface {
                            tab: self.tab,
                            generation,
                            width: slots.width,
                            height: slots.height,
                            stride: slots.stride,
                            slots: slots.slot_count(),
                        },
                        fds,
                    ));
                    self.slots = Some(slots);
                }
                Err(reason) => {
                    self.failed = Some((self.width, self.height));
                    out.push(Out::Event(Event::PresentationFailed {
                        tab: self.tab,
                        reason,
                    }));
                    return out;
                }
            }
        }
        let popup_rect = self.popup_rect_in_pixels();
        let Some(slots) = self.slots.as_mut() else {
            return out;
        };
        let Some(slot) = slots.free_slot() else {
            self.stale = true;
            return out;
        };
        let popup = popup_rect.map(|at| Layer {
            pixels: &self.popup.pixels,
            width: self.popup.width,
            height: self.popup.height,
            at,
        });
        if !slots.write(slot, &self.pixels, popup) {
            return out;
        }
        self.stale = false;
        self.frames_sent += 1;
        out.push(Out::Event(Event::Frame(FrameDescriptor::SharedMemory {
            tab: self.tab,
            slot,
            generation: slots.generation,
            width: slots.width,
            height: slots.height,
            stride: slots.width * BYTES_PER_PIXEL,
            format: PixelFormat::Bgra8,
        })));
        out
    }
}

fn layer_of(popup: bool) -> gpu::Layer {
    if popup {
        gpu::Layer::Popup
    } else {
        gpu::Layer::View
    }
}

fn differs(a: (u32, u32), b: (u32, u32)) -> bool {
    a.0.abs_diff(b.0) > 1 || a.1.abs_diff(b.1) > 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::Unavailable;

    fn frames(out: &[Out]) -> Vec<(u64, u32)> {
        out.iter()
            .filter_map(|out| match out {
                Out::Event(Event::Frame(FrameDescriptor::SharedMemory {
                    generation,
                    slot,
                    ..
                })) => Some((*generation, *slot)),
                _ => None,
            })
            .collect()
    }

    fn surfaces(out: &[Out]) -> Vec<(u64, u32, u32)> {
        out.iter()
            .filter_map(|out| match out {
                Out::Surface(
                    Event::Surface {
                        generation,
                        width,
                        height,
                        ..
                    },
                    fds,
                ) => {
                    assert_eq!(fds.len(), 3);
                    Some((*generation, *width, *height))
                }
                _ => None,
            })
            .collect()
    }

    fn paint(presentation: &mut Presentation, width: u32, height: u32) -> Vec<Out> {
        presentation.paint_view(
            &mut Unavailable,
            &vec![1u8; (width * height * 4) as usize],
            width,
            height,
        )
    }

    #[test]
    fn a_tab_that_is_not_displayed_sends_no_frame() {
        let mut presentation = Presentation::new(TabId(1));
        assert!(paint(&mut presentation, 4, 4).is_empty());
        assert_eq!(presentation.frames_sent(), 0);
        presentation.present(&mut Unavailable, Some(View::new(4, 4, 1.0)), false);
        assert_eq!(frames(&paint(&mut presentation, 4, 4)), [(1, 0)]);
        presentation.present(&mut Unavailable, None, false);
        assert!(paint(&mut presentation, 4, 4).is_empty());
        assert_eq!(presentation.frames_sent(), 1);
    }

    #[test]
    fn a_resize_opens_a_new_generation_at_the_new_size() {
        let mut presentation = Presentation::new(TabId(1));
        presentation.present(&mut Unavailable, Some(View::new(4, 4, 1.0)), false);
        let first = paint(&mut presentation, 4, 4);
        assert_eq!(surfaces(&first), [(1, 4, 4)]);
        let (resized, _) =
            presentation.present(&mut Unavailable, Some(View::new(8, 2, 1.0)), false);
        assert!(resized);
        let second = paint(&mut presentation, 8, 2);
        assert_eq!(surfaces(&second), [(2, 8, 2)]);
        assert_eq!(frames(&second), [(2, 0)]);
    }

    #[test]
    fn a_paint_at_the_size_before_a_resize_is_dropped_until_the_new_size_arrives() {
        let mut presentation = Presentation::new(TabId(1));
        presentation.present(&mut Unavailable, Some(View::new(320, 240, 1.0)), false);
        assert!(paint(&mut presentation, 1280, 800).is_empty());
        assert_eq!(presentation.frames_sent(), 0);
        assert_eq!(
            surfaces(&paint(&mut presentation, 320, 240)),
            [(1, 320, 240)]
        );
        presentation.present(&mut Unavailable, Some(View::new(160, 120, 2.0)), false);
        assert_eq!(frames(&paint(&mut presentation, 320, 240)), [(1, 1)]);
        presentation.present(&mut Unavailable, Some(View::new(100, 50, 1.0)), false);
        assert!(paint(&mut presentation, 320, 240).is_empty());
        assert_eq!(surfaces(&paint(&mut presentation, 100, 50)), [(2, 100, 50)]);
        assert_eq!(frames(&paint(&mut presentation, 320, 240)), [(3, 0)]);
    }

    #[test]
    fn with_every_slot_held_only_the_latest_frame_is_sent_on_release() {
        let mut presentation = Presentation::new(TabId(1));
        presentation.present(&mut Unavailable, Some(View::new(2, 2, 1.0)), false);
        for _ in 0..3 {
            assert_eq!(frames(&paint(&mut presentation, 2, 2)).len(), 1);
        }
        for _ in 0..5 {
            assert!(frames(&paint(&mut presentation, 2, 2)).is_empty());
        }
        assert_eq!(
            frames(&presentation.release(&mut Unavailable, 1, 1)),
            [(1, 1)]
        );
        assert!(presentation.release(&mut Unavailable, 1, 0).is_empty());
        assert!(presentation.release(&mut Unavailable, 99, 2).is_empty());
        assert_eq!(presentation.frames_sent(), 4);
    }

    #[test]
    fn a_failed_segment_is_reported_once_per_size_and_retried_at_another_size_or_present() {
        let mut presentation = Presentation::new(TabId(1));
        presentation.present(&mut Unavailable, Some(View::new(8192, 8192, 4.0)), false);
        let failed = presentation.paint_view(&mut Unavailable, &[], 0, 0);
        assert!(failed.is_empty());
        presentation.width = 32_768;
        presentation.height = 32_768;
        let out = presentation.compose_cpu();
        assert!(matches!(
            out.as_slice(),
            [Out::Event(Event::PresentationFailed { .. })]
        ));
        assert!(presentation.compose_cpu().is_empty());
        assert_eq!(frames(&paint(&mut presentation, 4, 4)), [(2, 0)]);
        presentation.width = 32_768;
        presentation.height = 32_768;
        let (_, retried) =
            presentation.present(&mut Unavailable, Some(View::new(8192, 8192, 4.0)), false);
        assert!(matches!(
            retried.as_slice(),
            [Out::Event(Event::PresentationFailed { .. })]
        ));
    }

    #[test]
    fn a_popup_near_the_bottom_is_placed_inside_and_its_offset_is_kept() {
        let mut presentation = Presentation::new(TabId(1));
        presentation.present(&mut Unavailable, Some(View::new(100, 100, 1.0)), false);
        presentation.popup_moved(Rect {
            x: 10,
            y: 90,
            width: 50,
            height: 40,
        });
        presentation.popup_shown(&mut Unavailable, true);
        let (placed, dx, dy) = presentation.popup_offset().unwrap();
        assert_eq!((placed.y, dx, dy), (60, 0, 30));
        presentation.popup_shown(&mut Unavailable, false);
        assert!(presentation.popup_offset().is_none());
    }

    mod gpu_path {
        use std::collections::HashMap;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        use super::*;
        use crate::gpu::{ExportedPool, FramePlane};
        use paneflow_browser_proto::PlaneLayout;

        #[derive(Default)]
        pub struct FakeDevice {
            pub captured: HashMap<gpu::Layer, (u32, u32)>,
            pub pools: HashMap<u64, u32>,
            pub composes: Vec<(u64, u32, Option<Rect>)>,
            pub fail_export: Option<String>,
            pub fail_capture: Option<String>,
            pub read_backs: u32,
            pub modifiers: Vec<u64>,
            pub _dropped: Option<DropFlag>,
        }

        pub struct DropFlag(Arc<AtomicBool>);

        impl Drop for DropFlag {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        impl FrameDevice for FakeDevice {
            fn capture(
                &mut self,
                _tab: TabId,
                layer: gpu::Layer,
                frame: &AcceleratedFrame,
            ) -> Result<(), String> {
                if let Some(reason) = &self.fail_capture {
                    return Err(reason.clone());
                }
                self.captured.insert(layer, (frame.width, frame.height));
                Ok(())
            }

            fn read_back(&mut self, _tab: TabId, layer: gpu::Layer) -> Result<Vec<u8>, String> {
                self.read_backs += 1;
                let (width, height) = self
                    .captured
                    .get(&layer)
                    .copied()
                    .ok_or("nothing captured")?;
                Ok(vec![9u8; (width * height * 4) as usize])
            }

            fn export_pool(
                &mut self,
                _tab: TabId,
                generation: u64,
                width: u32,
                height: u32,
                slots: u32,
                preferred: &[u64],
            ) -> Result<ExportedPool, String> {
                if let Some(reason) = &self.fail_export {
                    return Err(reason.clone());
                }
                let modifier = gpu::prefer(self.modifiers.clone(), preferred)
                    .first()
                    .copied()
                    .unwrap_or(0x0300_0000_0060_6014);
                self.pools.insert(generation, slots);
                let fds = (0..slots)
                    .map(|_| crate::shm::placeholder_handle())
                    .collect();
                Ok(ExportedPool {
                    width,
                    height,
                    fourcc: gpu::DRM_FORMAT_ARGB8888,
                    modifier,
                    planes: vec![PlaneLayout {
                        offset: 0,
                        stride: width * 4,
                    }],
                    fds,
                })
            }

            fn compose(
                &mut self,
                _tab: TabId,
                generation: u64,
                slot: u32,
                popup: Option<Rect>,
            ) -> Result<(), String> {
                if !self.pools.contains_key(&generation) {
                    return Err("no such pool".to_string());
                }
                self.composes.push((generation, slot, popup));
                Ok(())
            }

            fn drop_pool(&mut self, _tab: TabId, generation: u64) {
                self.pools.remove(&generation);
            }

            fn forget(&mut self, _tab: TabId) {
                self.pools.clear();
                self.captured.clear();
            }

            #[cfg(test)]
            fn pools(&self) -> usize {
                self.pools.len()
            }
        }

        fn frame(width: u32, height: u32) -> AcceleratedFrame {
            AcceleratedFrame {
                width,
                height,
                fourcc: gpu::DRM_FORMAT_ARGB8888,
                modifier: 0x0300_0000_0060_6014,
                planes: vec![FramePlane {
                    fd: -1,
                    offset: 0,
                    stride: width * 4,
                }],
                #[cfg(target_os = "macos")]
                io_surface: 0,
                #[cfg(windows)]
                shared_handle: 0,
            }
        }

        fn gpu_frames(out: &[Out]) -> Vec<(u64, u32)> {
            out.iter()
                .filter_map(|out| match out {
                    Out::Event(Event::Frame(FrameDescriptor::GpuTexture {
                        generation,
                        slot,
                        ..
                    })) => Some((*generation, *slot)),
                    _ => None,
                })
                .collect()
        }

        fn gpu_pools(out: &[Out]) -> Vec<(u64, u32, u32, usize)> {
            out.iter()
                .filter_map(|out| match out {
                    Out::Surface(
                        Event::GpuSurface {
                            generation,
                            width,
                            height,
                            modifier,
                            planes,
                            ..
                        },
                        fds,
                    ) => {
                        assert_eq!(*modifier, 0x0300_0000_0060_6014);
                        assert_eq!(planes.len(), 1);
                        Some((*generation, *width, *height, fds.len()))
                    }
                    _ => None,
                })
                .collect()
        }

        fn pool_modifiers(out: &[Out]) -> Vec<(u64, u64)> {
            out.iter()
                .filter_map(|out| match out {
                    Out::Surface(
                        Event::GpuSurface {
                            generation,
                            modifier,
                            ..
                        },
                        _,
                    ) => Some((*generation, *modifier)),
                    _ => None,
                })
                .collect()
        }

        #[test]
        fn a_pool_is_exported_again_with_a_modifier_the_window_asks_for_when_the_device_has_it() {
            const LINEAR: u64 = 0;
            const TILED: u64 = 0x0300_0000_0060_6014;
            let mut device = FakeDevice {
                modifiers: vec![TILED, LINEAR],
                ..FakeDevice::default()
            };
            let mut presentation = on_gpu(&mut device);
            let first = presentation.accelerated(&mut device, false, &frame(4, 4));
            assert_eq!(pool_modifiers(&first), [(1, TILED)]);

            presentation.prefer_modifiers(&mut device, vec![LINEAR]);
            assert!(!device.pools.contains_key(&1), "the refused pool was kept");
            let second = presentation.accelerated(&mut device, false, &frame(4, 4));
            assert_eq!(pool_modifiers(&second), [(2, LINEAR)]);

            presentation.prefer_modifiers(&mut device, vec![LINEAR]);
            let same = presentation.accelerated(&mut device, false, &frame(4, 4));
            assert!(pool_modifiers(&same).is_empty());

            presentation.prefer_modifiers(&mut device, vec![0x00ff]);
            let own = presentation.accelerated(&mut device, false, &frame(4, 4));
            assert_eq!(pool_modifiers(&own), [(3, TILED)]);
        }

        fn fallbacks(out: &[Out]) -> Vec<String> {
            out.iter()
                .filter_map(|out| match out {
                    Out::Event(Event::PresentationFallback { reason, .. }) => Some(reason.clone()),
                    _ => None,
                })
                .collect()
        }

        fn on_gpu(device: &mut FakeDevice) -> Presentation {
            let mut presentation = Presentation::new(TabId(1));
            presentation.present(device, Some(View::new(4, 4, 1.0)), true);
            presentation
        }

        #[test]
        fn a_gpu_frame_is_copied_into_an_owned_pool_whose_descriptors_and_layout_are_sent() {
            let mut device = FakeDevice::default();
            let mut presentation = on_gpu(&mut device);
            let out = presentation.accelerated(&mut device, false, &frame(4, 4));
            assert_eq!(gpu_pools(&out), [(1, 4, 4, 3)]);
            assert_eq!(gpu_frames(&out), [(1, 0)]);
            assert_eq!(device.composes, [(1, 0, None)]);
            assert_eq!(device.read_backs, 0);
            assert!(fallbacks(&out).is_empty());
        }

        #[test]
        fn a_slot_the_window_holds_is_never_written_until_it_is_released() {
            let mut device = FakeDevice::default();
            let mut presentation = on_gpu(&mut device);
            for expected in 0..3 {
                let out = presentation.accelerated(&mut device, false, &frame(4, 4));
                assert_eq!(gpu_frames(&out), [(1, expected)]);
            }
            for _ in 0..4 {
                assert!(
                    gpu_frames(&presentation.accelerated(&mut device, false, &frame(4, 4)))
                        .is_empty()
                );
            }
            assert_eq!(device.composes.len(), 3);
            assert_eq!(
                gpu_frames(&presentation.release(&mut device, 1, 1)),
                [(1, 1)]
            );
            assert!(presentation.release(&mut device, 1, 0).is_empty());
            assert_eq!(
                device
                    .composes
                    .iter()
                    .map(|(_, slot, _)| *slot)
                    .collect::<Vec<_>>(),
                [0, 1, 2, 1]
            );
            assert!(presentation.release(&mut device, 7, 2).is_empty());
        }

        #[test]
        fn a_resize_exports_a_new_pool_and_drops_the_old_one() {
            let mut device = FakeDevice::default();
            let mut presentation = on_gpu(&mut device);
            presentation.accelerated(&mut device, false, &frame(4, 4));
            presentation.present(&mut device, Some(View::new(8, 2, 1.0)), true);
            assert!(
                presentation
                    .accelerated(&mut device, false, &frame(4, 4))
                    .is_empty()
            );
            let out = presentation.accelerated(&mut device, false, &frame(8, 2));
            assert_eq!(gpu_pools(&out), [(2, 8, 2, 3)]);
            assert_eq!(device.pools.keys().copied().collect::<Vec<_>>(), [2]);
        }

        #[test]
        fn a_software_paint_moves_a_gpu_tab_to_the_cpu_path_and_reports_why() {
            let mut device = FakeDevice::default();
            let mut presentation = on_gpu(&mut device);
            presentation.accelerated(&mut device, false, &frame(4, 4));
            let out = presentation.paint_view(&mut device, &[1u8; 64], 4, 4);
            assert_eq!(fallbacks(&out), [SOFTWARE_PAINT]);
            assert_eq!(presentation.gpu_broken(), Some(SOFTWARE_PAINT));
            assert!(device.pools.is_empty());
            assert_eq!(surfaces(&out).len(), 1);
            assert!(!frames(&out).is_empty());
            let again = presentation.paint_view(&mut device, &[1u8; 64], 4, 4);
            assert!(fallbacks(&again).is_empty());
        }

        #[test]
        fn leaving_the_gpu_path_keeps_an_open_popup_by_reading_it_back_too() {
            for fail in [true, false] {
                let mut device = FakeDevice::default();
                let mut presentation = on_gpu(&mut device);
                presentation.accelerated(&mut device, false, &frame(4, 4));
                presentation.popup_moved(Rect {
                    x: 0,
                    y: 0,
                    width: 2,
                    height: 2,
                });
                presentation.popup_shown(&mut device, true);
                presentation.accelerated(&mut device, true, &frame(2, 2));
                let reads = device.read_backs;
                if fail {
                    device.fail_export = Some("no modifier can be shared".to_string());
                    let out = presentation.fail_gpu(&mut device, "no modifier can be shared");
                    assert_eq!(frames(&out).len(), 1);
                } else {
                    presentation.present(&mut device, Some(View::new(4, 4, 1.0)), false);
                }
                assert_eq!(device.read_backs, reads + 2, "the popup was not read back");
                assert_eq!(presentation.popup.pixels.len(), 2 * 2 * 4);
                assert!(presentation.popup_rect_in_pixels().is_some());
            }
        }

        #[test]
        fn a_pool_the_gpu_cannot_export_falls_back_to_reading_the_capture_back() {
            let mut device = FakeDevice {
                fail_export: Some("no modifier can be shared".to_string()),
                ..FakeDevice::default()
            };
            let mut presentation = on_gpu(&mut device);
            let out = presentation.accelerated(&mut device, false, &frame(4, 4));
            assert_eq!(fallbacks(&out), ["no modifier can be shared"]);
            assert_eq!(device.read_backs, 1);
            assert_eq!(frames(&out), [(2, 0)]);
            let next = presentation.accelerated(&mut device, false, &frame(4, 4));
            assert!(gpu_frames(&next).is_empty());
            assert_eq!(frames(&next), [(2, 1)]);
        }

        #[test]
        fn leaving_the_gpu_path_drops_the_pool_and_shows_the_last_capture_through_shared_memory() {
            let mut device = FakeDevice::default();
            let mut presentation = on_gpu(&mut device);
            presentation.accelerated(&mut device, false, &frame(4, 4));
            let (resize, out) =
                presentation.present(&mut device, Some(View::new(4, 4, 1.0)), false);
            assert!(resize);
            assert!(device.pools.is_empty());
            assert_eq!(frames(&out).len(), 1);
            assert!(fallbacks(&out).is_empty());
        }

        #[test]
        fn a_cpu_tab_with_shared_textures_reads_every_frame_back_into_shared_memory() {
            let mut device = FakeDevice::default();
            let mut presentation = Presentation::new(TabId(1));
            presentation.present(&mut device, Some(View::new(4, 4, 1.0)), false);
            let out = presentation.accelerated(&mut device, false, &frame(4, 4));
            assert_eq!(frames(&out), [(1, 0)]);
            assert!(gpu_frames(&out).is_empty());
            assert_eq!(device.read_backs, 1);
        }

        #[test]
        fn a_popup_is_composed_over_the_page_at_its_place() {
            let mut device = FakeDevice::default();
            let mut presentation = on_gpu(&mut device);
            presentation.present(&mut device, Some(View::new(100, 100, 1.0)), true);
            presentation.accelerated(&mut device, false, &frame(100, 100));
            presentation.popup_moved(Rect {
                x: 10,
                y: 20,
                width: 30,
                height: 40,
            });
            presentation.popup_shown(&mut device, true);
            presentation.release(&mut device, 1, 0);
            presentation.accelerated(&mut device, true, &frame(30, 40));
            assert_eq!(
                device.composes.last().map(|(_, _, popup)| *popup),
                Some(Some(Rect {
                    x: 10,
                    y: 20,
                    width: 30,
                    height: 40
                }))
            );
        }

        #[test]
        fn a_tab_that_is_not_displayed_composes_nothing_and_forgets_its_textures() {
            let mut device = FakeDevice::default();
            let mut presentation = on_gpu(&mut device);
            presentation.accelerated(&mut device, false, &frame(4, 4));
            presentation.present(&mut device, None, true);
            assert!(device.pools.is_empty());
            assert!(device.captured.is_empty());
            assert!(
                presentation
                    .accelerated(&mut device, false, &frame(4, 4))
                    .is_empty()
            );
        }

        #[test]
        fn a_host_without_gpu_presentation_reports_the_reason_once_and_presents_on_the_cpu() {
            let mut presentation = Presentation::new(TabId(1));
            let out = presentation.refuse_gpu("DISPLAY is not set");
            assert_eq!(fallbacks(&out), ["DISPLAY is not set"]);
            assert!(presentation.refuse_gpu("DISPLAY is not set").is_empty());
            presentation.present(&mut Unavailable, Some(View::new(4, 4, 1.0)), false);
            let painted = presentation.paint_view(&mut Unavailable, &[1u8; 64], 4, 4);
            assert!(fallbacks(&painted).is_empty());
            assert_eq!(frames(&painted).len(), 1);
        }

        #[test]
        fn a_capture_failure_reports_the_fallback_and_the_page_failure() {
            let mut device = FakeDevice {
                fail_capture: Some("no GPU of the browser host can read the frame".to_string()),
                ..FakeDevice::default()
            };
            let mut presentation = on_gpu(&mut device);
            let out = presentation.accelerated(&mut device, false, &frame(4, 4));
            assert_eq!(
                fallbacks(&out),
                ["no GPU of the browser host can read the frame"]
            );
            assert!(
                out.iter()
                    .any(|out| matches!(out, Out::Event(Event::PresentationFailed { .. })))
            );
        }

        #[test]
        fn the_window_going_away_releases_every_pooled_texture() {
            let dropped = Arc::new(AtomicBool::new(false));
            let mut device = FakeDevice {
                _dropped: Some(DropFlag(Arc::clone(&dropped))),
                ..FakeDevice::default()
            };
            let mut presentation = on_gpu(&mut device);
            presentation.accelerated(&mut device, false, &frame(4, 4));
            assert_eq!(device.pools(), 1);
            let (out, _received) = std::sync::mpsc::channel();
            let mut host = crate::host::Host::with_gpu(
                out,
                std::env::temp_dir(),
                std::time::Duration::from_secs(300),
                Box::new(device),
                paneflow_browser_proto::GpuSupport::Available,
            );
            assert_eq!(host.gpu_pools(), 1);
            host.begin_quit(paneflow_browser_proto::ExitReason::WindowGone);
            assert!(dropped.load(Ordering::SeqCst));
            assert_eq!(host.gpu_pools(), 0);
        }
    }
}
