use std::time::{Duration, Instant};

use windows_sys::Win32::Media::Audio::{
    CALLBACK_NULL, HWAVEOUT, WAVE_FORMAT_PCM, WAVE_MAPPER, WAVEFORMATEX, WAVEHDR, WHDR_DONE,
    waveOutClose, waveOutOpen, waveOutPrepareHeader, waveOutReset, waveOutUnprepareHeader,
    waveOutWrite,
};
use windows_sys::Win32::Media::MMSYSERR_NOERROR;

use super::{CHANNELS, FRAME_BYTES, duration};
use crate::SAMPLE_RATE;

const POLL: Duration = Duration::from_millis(20);
const DEVICE_GRACE: Duration = Duration::from_secs(2);

struct Device(HWAVEOUT);

impl Drop for Device {
    fn drop(&mut self) {
        unsafe {
            waveOutReset(self.0);
            waveOutClose(self.0);
        }
    }
}

fn check(call: &str, result: u32) -> Result<(), String> {
    if result == MMSYSERR_NOERROR {
        Ok(())
    } else {
        Err(format!("{call} returned {result}"))
    }
}

pub(crate) fn play_to_end(samples: &[i16]) -> Result<(), String> {
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: CHANNELS as u16,
        nSamplesPerSec: SAMPLE_RATE,
        nAvgBytesPerSec: SAMPLE_RATE * FRAME_BYTES as u32,
        nBlockAlign: FRAME_BYTES as u16,
        wBitsPerSample: i16::BITS as u16,
        cbSize: 0,
    };
    let mut handle: HWAVEOUT = std::ptr::null_mut();
    check("waveOutOpen", unsafe {
        waveOutOpen(&mut handle, WAVE_MAPPER, &format, 0, 0, CALLBACK_NULL)
    })?;
    let device = Device(handle);
    let bytes = u32::try_from(size_of_val(samples)).map_err(|error| error.to_string())?;
    let mut header = Box::new(WAVEHDR {
        lpData: samples.as_ptr().cast_mut().cast(),
        dwBufferLength: bytes,
        dwBytesRecorded: 0,
        dwUser: 0,
        dwFlags: 0,
        dwLoops: 0,
        lpNext: std::ptr::null_mut(),
        reserved: 0,
    });
    let header: *mut WAVEHDR = &raw mut *header;
    let header_size = size_of::<WAVEHDR>() as u32;
    check("waveOutPrepareHeader", unsafe {
        waveOutPrepareHeader(device.0, header, header_size)
    })?;
    let written = check("waveOutWrite", unsafe {
        waveOutWrite(device.0, header, header_size)
    });
    if written.is_ok() {
        let deadline = Instant::now() + duration(samples) + DEVICE_GRACE;
        while unsafe { (&raw const (*header).dwFlags).read_volatile() } & WHDR_DONE == 0
            && Instant::now() < deadline
        {
            std::thread::sleep(POLL);
        }
    }
    unsafe {
        waveOutReset(device.0);
        waveOutUnprepareHeader(device.0, header, header_size);
    }
    written
}
