use std::ffi::c_void;
use std::time::Duration;

use super::{CHANNELS, FRAME_BYTES, duration};
use crate::SAMPLE_RATE;

const LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");
const SIGNED_INTEGER: u32 = 1 << 2;
const PACKED: u32 = 1 << 3;
const START_LATENCY: Duration = Duration::from_millis(300);

type AudioQueue = *mut c_void;
type OutputCallback = extern "C" fn(*mut c_void, AudioQueue, *mut AudioQueueBuffer);

#[repr(C)]
struct AudioStreamBasicDescription {
    sample_rate: f64,
    format_id: u32,
    format_flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels_per_frame: u32,
    bits_per_channel: u32,
    reserved: u32,
}

#[repr(C)]
struct AudioQueueBuffer {
    capacity: u32,
    data: *mut c_void,
    byte_size: u32,
    user_data: *mut c_void,
    packet_description_capacity: u32,
    packet_descriptions: *mut c_void,
    packet_description_count: u32,
}

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioQueueNewOutput(
        format: *const AudioStreamBasicDescription,
        callback: OutputCallback,
        user_data: *mut c_void,
        run_loop: *const c_void,
        run_loop_mode: *const c_void,
        flags: u32,
        queue: *mut AudioQueue,
    ) -> i32;
    fn AudioQueueAllocateBuffer(
        queue: AudioQueue,
        byte_size: u32,
        buffer: *mut *mut AudioQueueBuffer,
    ) -> i32;
    fn AudioQueueEnqueueBuffer(
        queue: AudioQueue,
        buffer: *mut AudioQueueBuffer,
        packet_description_count: u32,
        packet_descriptions: *const c_void,
    ) -> i32;
    fn AudioQueueStart(queue: AudioQueue, start_time: *const c_void) -> i32;
    fn AudioQueueDispose(queue: AudioQueue, immediate: u8) -> i32;
}

struct Queue(AudioQueue);

impl Drop for Queue {
    fn drop(&mut self) {
        unsafe { AudioQueueDispose(self.0, 1) };
    }
}

extern "C" fn buffer_played(_: *mut c_void, _: AudioQueue, _: *mut AudioQueueBuffer) {}

fn check(call: &str, status: i32) -> Result<(), String> {
    if status == 0 {
        Ok(())
    } else {
        Err(format!("{call} returned {status}"))
    }
}

pub(crate) fn play_to_end(samples: &[i16]) -> Result<(), String> {
    let format = AudioStreamBasicDescription {
        sample_rate: f64::from(SAMPLE_RATE),
        format_id: LINEAR_PCM,
        format_flags: SIGNED_INTEGER | PACKED,
        bytes_per_packet: FRAME_BYTES as u32,
        frames_per_packet: 1,
        bytes_per_frame: FRAME_BYTES as u32,
        channels_per_frame: CHANNELS as u32,
        bits_per_channel: i16::BITS,
        reserved: 0,
    };
    let mut queue: AudioQueue = std::ptr::null_mut();
    check("AudioQueueNewOutput", unsafe {
        AudioQueueNewOutput(
            &format,
            buffer_played,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            &mut queue,
        )
    })?;
    let queue = Queue(queue);
    let bytes = u32::try_from(size_of_val(samples)).map_err(|error| error.to_string())?;
    let mut buffer: *mut AudioQueueBuffer = std::ptr::null_mut();
    check("AudioQueueAllocateBuffer", unsafe {
        AudioQueueAllocateBuffer(queue.0, bytes, &mut buffer)
    })?;
    unsafe {
        std::ptr::copy_nonoverlapping(samples.as_ptr(), (*buffer).data.cast(), samples.len());
        (*buffer).byte_size = bytes;
    }
    check("AudioQueueEnqueueBuffer", unsafe {
        AudioQueueEnqueueBuffer(queue.0, buffer, 0, std::ptr::null())
    })?;
    check("AudioQueueStart", unsafe {
        AudioQueueStart(queue.0, std::ptr::null())
    })?;
    std::thread::sleep(duration(samples) + START_LATENCY);
    Ok(())
}
