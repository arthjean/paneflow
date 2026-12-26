#[cfg(target_os = "linux")]
#[path = "output/linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "output/macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "output/windows.rs"]
mod platform;

pub(crate) use platform::play_to_end;

const CHANNELS: usize = 2;
const FRAME_BYTES: usize = CHANNELS * size_of::<i16>();

#[cfg(any(windows, target_os = "macos"))]
fn duration(samples: &[i16]) -> std::time::Duration {
    std::time::Duration::from_secs_f64(
        (samples.len() / CHANNELS) as f64 / f64::from(crate::SAMPLE_RATE),
    )
}
