#![cfg(any(target_os = "linux", target_os = "freebsd", target_os = "illumos"))]
#![doc = include_str!("../README.md")]

cfg_select! {
    all(target_os = "illumos", any(feature = "wayland", feature = "x11")) => {
        compile_error!(
            "GPUI supports only headless apps on illumos: disable the `wayland` and `x11` features"
        );
    }
    _ => {
        mod linux;

        #[cfg(feature = "test-support")]
        pub use linux::visual_test_platform;
        pub use linux::{current_platform, linux_platform};
    }
}
