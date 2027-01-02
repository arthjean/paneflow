# gpui_renderer_wgpu

This renderer draws [GPUI](https://gpui.rs) scenes with [wgpu](https://wgpu.rs/).
The Linux and browser backends use it to render windows and canvases.
The `headless-renderer` feature also supports drawing to an offscreen texture
on native targets.

Applications normally use [gpui_platform](https://crates.io/crates/gpui_platform)
to select a backend rather than constructing the renderer directly.

[API reference](https://docs.rs/gpui_renderer_wgpu)
