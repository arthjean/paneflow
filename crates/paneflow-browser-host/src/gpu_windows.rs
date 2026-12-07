use std::collections::HashMap;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use paneflow_browser_proto::surface::Rect;
use paneflow_browser_proto::{PlaneLayout, TabId};
use windows::Win32::Foundation::{HANDLE, HMODULE};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_QUERY_DESC,
    D3D11_QUERY_EVENT, D3D11_RESOURCE_MISC_SHARED, D3D11_RESOURCE_MISC_SHARED_NTHANDLE,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11Device1, ID3D11DeviceContext, ID3D11Query,
    ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_SHARED_RESOURCE_READ, DXGI_SHARED_RESOURCE_WRITE, IDXGIAdapter1,
    IDXGIFactory1, IDXGIResource1,
};
use windows::core::{Interface, PCWSTR};

use super::{AcceleratedFrame, ExportedPool, FrameDevice, Layer};
use crate::shm::SharedHandle;

pub const DXGI_FORMAT_B8G8R8A8: u32 = DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32;
pub const DXGI_FORMAT_R8G8B8A8: u32 = DXGI_FORMAT_R8G8B8A8_UNORM.0 as u32;
const BYTES_PER_PIXEL: usize = 4;

pub fn adapter_luid(device: &[u8; 16]) -> (u32, i32) {
    let low = u32::from_le_bytes([device[0], device[1], device[2], device[3]]);
    let high = i32::from_le_bytes([device[4], device[5], device[6], device[7]]);
    (low, high)
}

pub fn popup_span(popup: Rect, width: u32, height: u32) -> Option<(u32, u32, u32, u32)> {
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
        u32::try_from(left).ok()?,
        u32::try_from(top).ok()?,
        u32::try_from(right - left).ok()?,
        u32::try_from(bottom - top).ok()?,
    ))
}

struct Capture {
    texture: ID3D11Texture2D,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
}

struct Slot {
    texture: ID3D11Texture2D,
    _shared: OwnedHandle,
}

struct Pool {
    format: DXGI_FORMAT,
    slots: Vec<Slot>,
}

pub struct D3d11Frames {
    device: ID3D11Device,
    device1: ID3D11Device1,
    context: ID3D11DeviceContext,
    done: ID3D11Query,
    captures: HashMap<(TabId, Layer), Capture>,
    pools: HashMap<(TabId, u64), Pool>,
}

fn failed(what: &str, error: windows::core::Error) -> String {
    format!("{what} failed: {error}")
}

impl D3d11Frames {
    pub fn open(device: [u8; 16]) -> Result<Self, String> {
        let (low, high) = adapter_luid(&device);
        let factory: IDXGIFactory1 =
            unsafe { CreateDXGIFactory1() }.map_err(|error| failed("CreateDXGIFactory1", error))?;
        let adapter = (0..)
            .map_while(|index| unsafe { factory.EnumAdapters1(index) }.ok())
            .find(|adapter: &IDXGIAdapter1| {
                unsafe { adapter.GetDesc1() }.is_ok_and(|desc| {
                    desc.AdapterLuid.LowPart == low && desc.AdapterLuid.HighPart == high
                })
            })
            .or_else(|| unsafe { factory.EnumAdapters1(0) }.ok())
            .ok_or_else(|| {
                format!("no graphics adapter is available (the window asked for LUID {high:08x}:{low:08x})")
            })?;
        let mut created: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        unsafe {
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut created),
                None,
                Some(&mut context),
            )
        }
        .map_err(|error| failed("D3D11CreateDevice", error))?;
        let device = created.ok_or("D3D11CreateDevice returned no device")?;
        let context = context.ok_or("D3D11CreateDevice returned no context")?;
        let device1: ID3D11Device1 = device
            .cast()
            .map_err(|error| failed("ID3D11Device1", error))?;
        let mut done: Option<ID3D11Query> = None;
        unsafe {
            device.CreateQuery(
                &D3D11_QUERY_DESC {
                    Query: D3D11_QUERY_EVENT,
                    MiscFlags: 0,
                },
                Some(&mut done),
            )
        }
        .map_err(|error| failed("CreateQuery", error))?;
        Ok(Self {
            device,
            device1,
            context,
            done: done.ok_or("CreateQuery returned no query")?,
            captures: HashMap::new(),
            pools: HashMap::new(),
        })
    }

    fn texture(
        &self,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
        shared: bool,
    ) -> Result<ID3D11Texture2D, String> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: if shared {
                (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0) as u32
            } else {
                0
            },
        };
        let mut texture: Option<ID3D11Texture2D> = None;
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut texture)) }
            .map_err(|error| failed("CreateTexture2D", error))?;
        texture.ok_or_else(|| "CreateTexture2D returned no texture".to_string())
    }

    fn wait_for_gpu(&self) -> Result<(), String> {
        unsafe {
            self.context.End(&self.done);
            self.context.Flush();
        }
        loop {
            let mut finished = 0i32;
            let status = unsafe {
                self.context.GetData(
                    &self.done,
                    Some((&raw mut finished).cast()),
                    u32::try_from(std::mem::size_of::<i32>()).unwrap_or(4),
                    0,
                )
            };
            match status {
                Ok(()) if finished != 0 => return Ok(()),
                Ok(()) => std::thread::yield_now(),
                Err(error) => return Err(failed("waiting for the GPU copy", error)),
            }
        }
    }

    fn copy_region(
        &self,
        destination: &ID3D11Texture2D,
        at: (u32, u32),
        source: &ID3D11Texture2D,
        region: (u32, u32, u32, u32),
    ) {
        let (left, top, width, height) = region;
        let area = D3D11_BOX {
            left,
            top,
            front: 0,
            right: left + width,
            bottom: top + height,
            back: 1,
        };
        unsafe {
            self.context.CopySubresourceRegion(
                destination,
                0,
                at.0,
                at.1,
                0,
                source,
                0,
                Some(&area),
            );
        }
    }
}

impl FrameDevice for D3d11Frames {
    fn capture(
        &mut self,
        tab: TabId,
        layer: Layer,
        frame: &AcceleratedFrame,
    ) -> Result<(), String> {
        if frame.shared_handle == 0 {
            return Err("Chromium painted a frame without its shared texture".to_string());
        }
        let source: ID3D11Texture2D = unsafe {
            self.device1
                .OpenSharedResource1(HANDLE(frame.shared_handle as _))
        }
        .map_err(|error| failed("opening Chromium's shared texture", error))?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { source.GetDesc(&mut desc) };
        let reuse = self.captures.get(&(tab, layer)).is_some_and(|capture| {
            (capture.width, capture.height, capture.format)
                == (desc.Width, desc.Height, desc.Format)
        });
        if !reuse {
            let texture = self.texture(desc.Width, desc.Height, desc.Format, false)?;
            self.captures.insert(
                (tab, layer),
                Capture {
                    texture,
                    width: desc.Width,
                    height: desc.Height,
                    format: desc.Format,
                },
            );
        }
        let capture = self
            .captures
            .get(&(tab, layer))
            .ok_or("the captured frame vanished")?;
        unsafe { self.context.CopyResource(&capture.texture, &source) };
        self.wait_for_gpu()
    }

    fn read_back(&mut self, tab: TabId, layer: Layer) -> Result<Vec<u8>, String> {
        let capture = self
            .captures
            .get(&(tab, layer))
            .ok_or("no frame was captured for this layer")?;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: capture.width,
            Height: capture.height,
            MipLevels: 1,
            ArraySize: 1,
            Format: capture.format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging: Option<ID3D11Texture2D> = None;
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut staging)) }
            .map_err(|error| failed("CreateTexture2D (staging)", error))?;
        let staging = staging.ok_or("CreateTexture2D returned no staging texture")?;
        unsafe { self.context.CopyResource(&staging, &capture.texture) };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            self.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
        }
        .map_err(|error| failed("mapping the captured frame", error))?;
        let row = capture.width as usize * BYTES_PER_PIXEL;
        let mut pixels = Vec::with_capacity(row * capture.height as usize);
        for line in 0..capture.height as usize {
            let start = unsafe {
                mapped
                    .pData
                    .cast::<u8>()
                    .add(line * mapped.RowPitch as usize)
            };
            pixels.extend_from_slice(unsafe { std::slice::from_raw_parts(start, row) });
        }
        unsafe { self.context.Unmap(&staging, 0) };
        if capture.format == DXGI_FORMAT_R8G8B8A8_UNORM {
            for pixel in pixels.as_chunks_mut::<BYTES_PER_PIXEL>().0 {
                pixel.swap(0, 2);
            }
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
        let format = self
            .captures
            .get(&(tab, Layer::View))
            .map_or(DXGI_FORMAT_B8G8R8A8_UNORM, |capture| capture.format);
        let mut pool = Pool {
            format,
            slots: Vec::with_capacity(slots as usize),
        };
        let mut lent = Vec::with_capacity(slots as usize);
        for _ in 0..slots {
            let texture = self.texture(width, height, format, true)?;
            let resource: IDXGIResource1 = texture
                .cast()
                .map_err(|error| failed("IDXGIResource1", error))?;
            let handle = unsafe {
                resource.CreateSharedHandle(
                    None,
                    DXGI_SHARED_RESOURCE_READ.0 | DXGI_SHARED_RESOURCE_WRITE.0,
                    PCWSTR::null(),
                )
            }
            .map_err(|error| failed("sharing a page texture", error))?;
            let shared = unsafe { OwnedHandle::from_raw_handle(handle.0) };
            lent.push(SharedHandle(shared.as_raw_handle() as u64));
            pool.slots.push(Slot {
                texture,
                _shared: shared,
            });
        }
        self.pools.insert((tab, generation), pool);
        Ok(ExportedPool {
            width,
            height,
            fourcc: format.0 as u32,
            modifier: 0,
            planes: vec![PlaneLayout {
                offset: 0,
                stride: width * BYTES_PER_PIXEL as u32,
            }],
            fds: lent,
        })
    }

    fn compose(
        &mut self,
        tab: TabId,
        generation: u64,
        slot: u32,
        popup: Option<Rect>,
    ) -> Result<(), String> {
        let view = self
            .captures
            .get(&(tab, Layer::View))
            .ok_or("no page frame was captured for this tab")?;
        let pool = self
            .pools
            .get(&(tab, generation))
            .ok_or_else(|| format!("the page texture pool {generation} does not exist"))?;
        let destination = pool
            .slots
            .get(slot as usize)
            .ok_or_else(|| format!("the page texture pool has no slot {slot}"))?;
        if view.format != pool.format {
            return Err("the page frame changed its pixel format".to_string());
        }
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { destination.texture.GetDesc(&mut desc) };
        let width = view.width.min(desc.Width);
        let height = view.height.min(desc.Height);
        self.copy_region(
            &destination.texture,
            (0, 0),
            &view.texture,
            (0, 0, width, height),
        );
        let menu = self.captures.get(&(tab, Layer::Popup));
        if let (Some(popup), Some(menu)) = (popup, menu)
            && menu.format == pool.format
        {
            let clipped = Rect {
                width: popup
                    .width
                    .min(i32::try_from(menu.width).unwrap_or(i32::MAX)),
                height: popup
                    .height
                    .min(i32::try_from(menu.height).unwrap_or(i32::MAX)),
                ..popup
            };
            if let Some((left, top, span_width, span_height)) =
                popup_span(clipped, desc.Width, desc.Height)
            {
                let skip_x = u32::try_from(i64::from(left) - i64::from(popup.x)).unwrap_or(0);
                let skip_y = u32::try_from(i64::from(top) - i64::from(popup.y)).unwrap_or(0);
                self.copy_region(
                    &destination.texture,
                    (left, top),
                    &menu.texture,
                    (skip_x, skip_y, span_width, span_height),
                );
            }
        }
        self.wait_for_gpu()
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
    use super::*;

    fn first_adapter() -> Option<[u8; 16]> {
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.ok()?;
        let adapter = unsafe { factory.EnumAdapters1(0) }.ok()?;
        let luid = unsafe { adapter.GetDesc1() }.ok()?.AdapterLuid;
        let mut device = [0u8; 16];
        device[..4].copy_from_slice(&luid.LowPart.to_le_bytes());
        device[4..8].copy_from_slice(&luid.HighPart.to_le_bytes());
        Some(device)
    }

    fn shared_frame(frames: &D3d11Frames, width: u32, height: u32, pixel: [u8; 4]) -> OwnedHandle {
        let texels: Vec<u8> = pixel.repeat((width * height) as usize);
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0)
                as u32,
        };
        let initial = windows::Win32::Graphics::Direct3D11::D3D11_SUBRESOURCE_DATA {
            pSysMem: texels.as_ptr().cast(),
            SysMemPitch: width * 4,
            SysMemSlicePitch: 0,
        };
        let mut texture: Option<ID3D11Texture2D> = None;
        unsafe {
            frames
                .device
                .CreateTexture2D(&desc, Some(&initial), Some(&mut texture))
        }
        .unwrap();
        let resource: IDXGIResource1 = texture.unwrap().cast().unwrap();
        let handle = unsafe {
            resource.CreateSharedHandle(None, DXGI_SHARED_RESOURCE_READ.0, PCWSTR::null())
        }
        .unwrap();
        unsafe { OwnedHandle::from_raw_handle(handle.0) }
    }

    fn frame(handle: &OwnedHandle, width: u32, height: u32) -> AcceleratedFrame {
        AcceleratedFrame {
            width,
            height,
            fourcc: DXGI_FORMAT_B8G8R8A8,
            modifier: 0,
            planes: Vec::new(),
            shared_handle: handle.as_raw_handle() as usize,
        }
    }

    #[test]
    fn the_luid_round_trips_through_the_device_id() {
        let mut device = [0u8; 16];
        device[..4].copy_from_slice(&0x1234_5678u32.to_le_bytes());
        device[4..8].copy_from_slice(&(-2i32).to_le_bytes());
        assert_eq!(adapter_luid(&device), (0x1234_5678, -2));
    }

    #[test]
    fn a_popup_span_is_clipped_to_the_page() {
        let span = popup_span(
            Rect {
                x: -4,
                y: 10,
                width: 20,
                height: 100,
            },
            8,
            30,
        );
        assert_eq!(span, Some((0, 10, 8, 20)));
        assert_eq!(
            popup_span(
                Rect {
                    x: 50,
                    y: 0,
                    width: 4,
                    height: 4
                },
                8,
                8
            ),
            None
        );
    }

    #[test]
    fn a_frame_is_captured_composed_into_a_shared_slot_and_read_back() {
        let Some(device) = first_adapter() else {
            eprintln!("no graphics adapter: skipped");
            return;
        };
        let mut frames = D3d11Frames::open(device).unwrap();
        let view = shared_frame(&frames, 8, 4, [10, 20, 30, 255]);
        let menu = shared_frame(&frames, 2, 2, [200, 100, 50, 255]);
        let tab = TabId(3);
        frames
            .capture(tab, Layer::View, &frame(&view, 8, 4))
            .unwrap();
        frames
            .capture(tab, Layer::Popup, &frame(&menu, 2, 2))
            .unwrap();
        assert_eq!(
            &frames.read_back(tab, Layer::View).unwrap()[..4],
            &[10, 20, 30, 255]
        );
        let pool = frames.export_pool(tab, 1, 8, 4, 3, &[]).unwrap();
        assert_eq!(pool.fds.len(), 3);
        assert_eq!(pool.fourcc, DXGI_FORMAT_B8G8R8A8);
        assert!(pool.fds.iter().all(|handle| handle.0 != 0));
        frames
            .compose(
                tab,
                1,
                2,
                Some(Rect {
                    x: 6,
                    y: 2,
                    width: 2,
                    height: 2,
                }),
            )
            .unwrap();
        let slot = &frames.pools[&(tab, 1)].slots[2].texture;
        frames.captures.insert(
            (TabId(99), Layer::View),
            Capture {
                texture: slot.clone(),
                width: 8,
                height: 4,
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
            },
        );
        let composed = frames.read_back(TabId(99), Layer::View).unwrap();
        let pixel = |x: usize, y: usize| &composed[(y * 8 + x) * 4..(y * 8 + x) * 4 + 4];
        assert_eq!(pixel(0, 0), &[10, 20, 30, 255]);
        assert_eq!(pixel(6, 2), &[200, 100, 50, 255]);
        assert_eq!(pixel(7, 3), &[200, 100, 50, 255]);
        assert_eq!(pixel(5, 2), &[10, 20, 30, 255]);
        frames.forget(tab);
        assert_eq!(frames.pools(), 0);
    }
}
