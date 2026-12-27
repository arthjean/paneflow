use std::mem::size_of;
use std::sync::Mutex;

use anyhow::{Context, Result};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0,
    D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R32G32B32A32_FLOAT, DXGI_SAMPLE_DESC,
};
use windows::core::s;

use super::ShaderDraw;

const VERTEX_SHADER: &[u8] = include_bytes!("shaders/vertex.dxbc");
const PIXEL_SHADER: &[u8] = include_bytes!("shaders/pixel.dxbc");
const INSTANCE_STRIDE: u32 = size_of::<[[f32; 4]; 6]>() as u32;

static RENDERER: Mutex<Option<Renderer>> = Mutex::new(None);

pub(super) fn prepare() -> Result<()> {
    let mut slot = RENDERER.lock().unwrap_or_else(|error| error.into_inner());
    renderer(&mut slot).map(|_| ())
}

pub(super) fn render(draw: &ShaderDraw) -> Result<Vec<u8>> {
    let mut slot = RENDERER.lock().unwrap_or_else(|error| error.into_inner());
    let result = renderer(&mut slot)?.render(draw);
    if result.is_err() {
        *slot = None;
    }
    result
}

fn renderer(slot: &mut Option<Renderer>) -> Result<&mut Renderer> {
    if slot.is_none() {
        *slot = Some(
            Renderer::new(D3D_DRIVER_TYPE_HARDWARE)
                .or_else(|_| Renderer::new(D3D_DRIVER_TYPE_WARP))?,
        );
    }
    Ok(slot.as_mut().unwrap())
}

struct Renderer {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    instance: ID3D11Buffer,
    viewport: ID3D11Buffer,
    target: Option<Target>,
}

struct Target {
    size: [u32; 2],
    texture: ID3D11Texture2D,
    view: ID3D11RenderTargetView,
    staging: ID3D11Texture2D,
}

impl Renderer {
    fn new(driver: D3D_DRIVER_TYPE) -> Result<Self> {
        let mut device = None;
        let mut context = None;
        unsafe {
            D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
        }
        let device = device.context("missing cursor shader device")?;
        let context = context.context("missing cursor shader device context")?;
        let instance = create_buffer(&device, INSTANCE_STRIDE, D3D11_BIND_VERTEX_BUFFER)?;
        let viewport = create_buffer(&device, 16, D3D11_BIND_CONSTANT_BUFFER)?;
        let mut vertex = None;
        let mut pixel = None;
        let mut input_layout = None;
        let mut rasterizer = None;
        let elements: [D3D11_INPUT_ELEMENT_DESC; 6] =
            std::array::from_fn(|index| D3D11_INPUT_ELEMENT_DESC {
                SemanticName: s!("TEXCOORD"),
                SemanticIndex: index as u32,
                Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
                AlignedByteOffset: index as u32 * 16,
                InputSlotClass: D3D11_INPUT_PER_INSTANCE_DATA,
                InstanceDataStepRate: 1,
                ..Default::default()
            });
        unsafe {
            device.CreateVertexShader(VERTEX_SHADER, None, Some(&mut vertex))?;
            device.CreatePixelShader(PIXEL_SHADER, None, Some(&mut pixel))?;
            device.CreateInputLayout(&elements, VERTEX_SHADER, Some(&mut input_layout))?;
            device.CreateRasterizerState(
                &D3D11_RASTERIZER_DESC {
                    FillMode: D3D11_FILL_SOLID,
                    CullMode: D3D11_CULL_NONE,
                    DepthClipEnable: true.into(),
                    ..Default::default()
                },
                Some(&mut rasterizer),
            )?;
            context.IASetInputLayout(input_layout.as_ref());
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            context.IASetVertexBuffers(
                0,
                1,
                Some(&Some(instance.clone())),
                Some(&INSTANCE_STRIDE),
                Some(&0),
            );
            context.VSSetConstantBuffers(0, Some(&[Some(viewport.clone())]));
            context.VSSetShader(vertex.as_ref(), None);
            context.PSSetShader(pixel.as_ref(), None);
            context.RSSetState(rasterizer.as_ref());
        }
        Ok(Self {
            device,
            context,
            instance,
            viewport,
            target: None,
        })
    }

    fn render(&mut self, draw: &ShaderDraw) -> Result<Vec<u8>> {
        let [width, height] = draw.size;
        if self
            .target
            .as_ref()
            .is_none_or(|target| width > target.size[0] || height > target.size[1])
        {
            let old = self.target.as_ref().map_or([0; 2], |target| target.size);
            self.target = Some(Target::new(
                &self.device,
                [width.max(old[0]), height.max(old[1])],
            )?);
        }
        let target = self.target.as_ref().unwrap();
        let [viewport_width, viewport_height] = draw.viewport;
        let uniforms = [viewport_width, viewport_height, 0., 0.];
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        let row_bytes = width as usize * 4;
        let mut pixels = Vec::with_capacity(row_bytes * height as usize);
        unsafe {
            self.context.UpdateSubresource(
                &self.instance,
                0,
                None,
                draw.instance.as_ptr().cast(),
                0,
                0,
            );
            self.context
                .UpdateSubresource(&self.viewport, 0, None, uniforms.as_ptr().cast(), 0, 0);
            self.context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: -(draw.origin[0] as f32),
                TopLeftY: -(draw.origin[1] as f32),
                Width: viewport_width,
                Height: viewport_height,
                MinDepth: 0.,
                MaxDepth: 1.,
            }]));
            self.context.ClearRenderTargetView(&target.view, &[0.; 4]);
            self.context
                .OMSetRenderTargets(Some(&[Some(target.view.clone())]), None);
            self.context.DrawInstanced(4, 1, 0, 0);
            self.context.OMSetRenderTargets(None, None);
            self.context.CopySubresourceRegion(
                &target.staging,
                0,
                0,
                0,
                0,
                &target.texture,
                0,
                Some(&D3D11_BOX {
                    right: width,
                    bottom: height,
                    back: 1,
                    ..Default::default()
                }),
            );
            self.context
                .Map(&target.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            for row in 0..height as usize {
                let start = mapped
                    .pData
                    .cast::<u8>()
                    .add(row * mapped.RowPitch as usize);
                pixels.extend_from_slice(std::slice::from_raw_parts(start, row_bytes));
            }
            self.context.Unmap(&target.staging, 0);
        }
        Ok(pixels)
    }
}

impl Target {
    fn new(device: &ID3D11Device, size: [u32; 2]) -> Result<Self> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: size[0],
            Height: size[1],
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            ..Default::default()
        };
        let texture = create_texture(device, &desc)?;
        let staging = create_texture(
            device,
            &D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..desc
            },
        )?;
        let mut view = None;
        unsafe {
            device.CreateRenderTargetView(&texture, None, Some(&mut view))?;
        }
        Ok(Self {
            size,
            texture,
            view: view.context("missing cursor shader texture view")?,
            staging,
        })
    }
}

fn create_texture(device: &ID3D11Device, desc: &D3D11_TEXTURE2D_DESC) -> Result<ID3D11Texture2D> {
    let mut texture = None;
    unsafe {
        device.CreateTexture2D(desc, None, Some(&mut texture))?;
    }
    texture.context("missing cursor shader texture")
}

fn create_buffer(device: &ID3D11Device, size: u32, bind: D3D11_BIND_FLAG) -> Result<ID3D11Buffer> {
    let mut buffer = None;
    unsafe {
        device.CreateBuffer(
            &D3D11_BUFFER_DESC {
                ByteWidth: size,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: bind.0 as u32,
                ..Default::default()
            },
            None,
            Some(&mut buffer),
        )?;
    }
    buffer.context("missing cursor shader buffer")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_shader_bytecode_draws_all_nine_modes_and_matches_portable_execution() {
        let mut renderer = Renderer::new(D3D_DRIVER_TYPE_WARP).unwrap();
        for (mode, duration) in [0., 0.20, 0.20, 0.32, 0.30, 0.30, 0.30, 0.50, 0.25, 0.30]
            .into_iter()
            .enumerate()
        {
            let draw = ShaderDraw {
                instance: [
                    [64., 84., 136., 132.],
                    [112., 100., 8., 16.],
                    [80., 100., 8., 16.],
                    [0.72, 0.82, 0.9, 1.],
                    [mode as f32, duration * 0.25, duration, 3.],
                    [0.432, 0.492, 0.54, 1.],
                ],
                viewport: [800., 600.],
                origin: [64, 84],
                size: [72, 48],
            };
            let native = renderer.render(&draw).unwrap();
            let emulated = super::super::software::render(&draw).unwrap();
            assert_eq!(native.len(), emulated.len());
            let (native, native_tail) = native.as_chunks::<4>();
            let (emulated, emulated_tail) = emulated.as_chunks::<4>();
            assert!(native_tail.is_empty() && emulated_tail.is_empty());
            let painted = native.iter().any(|pixel| pixel[3] > 4);
            assert_eq!(painted, mode != 0, "native shader mode {mode}");
            for (native, emulated) in native.iter().zip(emulated) {
                assert!(
                    native[3].abs_diff(emulated[3]) <= 3,
                    "alpha mismatch in mode {mode}: {native:?} versus {emulated:?}"
                );
                if native[3] > 4 && emulated[3] > 4 {
                    for lane in 0..3 {
                        assert!(
                            native[lane].abs_diff(emulated[lane]) <= 3,
                            "color mismatch in mode {mode}: {native:?} versus {emulated:?}"
                        );
                    }
                }
            }
        }
    }
}
