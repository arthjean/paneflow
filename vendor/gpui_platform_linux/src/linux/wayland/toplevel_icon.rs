//! Window icons through `xdg-toplevel-icon-v1`.

use std::{
    fs::File,
    io::{self, Write as _},
    os::fd::{AsFd as _, FromRawFd as _},
};

use anyhow::Context as _;
use gpui::BgraImage;
use wayland_client::protocol::wl_shm;
use wayland_protocols::xdg::{
    shell::client::xdg_toplevel::XdgToplevel,
    toplevel_icon::v1::client::xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1,
};

use crate::linux::Globals;

/// Sets `image` as the icon of `toplevel`, applied with the surface's next commit.
pub(super) fn set_toplevel_icon(
    globals: &Globals,
    manager: &XdgToplevelIconManagerV1,
    toplevel: &XdgToplevel,
    image: &BgraImage,
) -> anyhow::Result<()> {
    let (side, pixels) = argb8888(image)?;
    let len = pixels.len().try_into()?;
    let mut file = create_memfd().context("creating shared memory")?;
    file.write_all(&pixels).context("writing shared memory")?;

    let pool = globals.shm.create_pool(file.as_fd(), len, &globals.qh, ());
    let buffer = pool.create_buffer(
        0,
        side,
        side,
        side * 4,
        wl_shm::Format::Argb8888,
        &globals.qh,
        (),
    );
    let icon = manager.create_icon(&globals.qh, ());
    icon.add_buffer(&buffer, 1);
    manager.set_icon(toplevel, Some(&icon));

    // The toplevel keeps its icon after the icon object is gone. The buffer only has to outlive
    // that object, so it is destroyed after it.
    icon.destroy();
    buffer.destroy();
    pool.destroy();
    Ok(())
}

fn create_memfd() -> io::Result<File> {
    // SAFETY: The name is a NUL-terminated string.
    let fd = unsafe { libc::memfd_create(c"gpui-window-icon".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` was just opened and nothing else owns it.
    Ok(unsafe { File::from_raw_fd(fd) })
}

/// Returns the side length of `image` and its pixels for a `wl_shm` `Argb8888` buffer.
///
/// The protocol takes only square buffers, so any other image is refused. `wl_shm` expects
/// premultiplied alpha.
fn argb8888(image: &BgraImage) -> anyhow::Result<(i32, Vec<u8>)> {
    let size = image.size();
    anyhow::ensure!(
        size.width == size.height,
        "window icon not set: Wayland needs a square image, not {}x{}",
        size.width.0,
        size.height.0
    );
    let mut pixels = image.as_bytes().to_vec();
    for pixel in pixels.as_chunks_mut().0 {
        gpui::premultiply(pixel);
    }
    Ok((size.width.0, pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premultiplies_color_by_alpha() {
        let opaque = [10, 20, 30, 255];
        // A channel of 1 at half alpha is 128/255, which has to round up.
        let half = [200, 100, 1, 128];
        let clear = [255, 255, 255, 0];
        let faint = [255, 255, 255, 1];
        let image = BgraImage::from_bgra(2, 2, [opaque, half, clear, faint].concat()).unwrap();

        let (side, pixels) = argb8888(&image).unwrap();

        assert_eq!(side, 2);
        assert_eq!(
            pixels.as_chunks::<4>().0,
            [opaque, [100, 50, 1, 128], [0; 4], [1, 1, 1, 1]]
        );
    }

    #[test]
    fn refuses_an_image_that_is_not_square() {
        for (width, height) in [(2, 1), (1, 2)] {
            let image = BgraImage::from_bgra(width, height, vec![255; 8]).unwrap();

            assert!(argb8888(&image).is_err(), "{width}x{height}");
        }
    }
}
