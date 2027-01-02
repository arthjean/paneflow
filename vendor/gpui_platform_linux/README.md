# gpui_platform_linux

The Linux and FreeBSD backend for [GPUI](https://gpui.rs) creates windows,
handles input and draws through [gpui_renderer_wgpu](https://crates.io/crates/gpui_renderer_wgpu).

For applications, enable `wayland`, `x11` or both on
[gpui_platform](https://crates.io/crates/gpui_platform) rather than depending
on this crate directly.

The backend also runs headless apps on illumos, without `wayland` or `x11`.

[Getting started](https://gpui.rs/get-started) · [API reference](https://docs.rs/gpui_platform_linux)
