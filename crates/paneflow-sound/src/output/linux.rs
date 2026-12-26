use std::ffi::{CStr, c_char, c_int, c_long, c_uint, c_ulong, c_void};
use std::sync::OnceLock;

use libloading::Library;

use super::{CHANNELS, FRAME_BYTES};
use crate::SAMPLE_RATE;

const PULSE_PLAYBACK: c_int = 1;
const PULSE_S16_LE: c_int = 3;
const ALSA_PLAYBACK: c_int = 0;
const ALSA_S16_LE: c_int = 2;
const ALSA_INTERLEAVED: c_int = 3;
const ALSA_LATENCY_MICROS: c_uint = 60_000;

const APPLICATION: &CStr = c"Paneflow";
const STREAM: &CStr = c"Notification";

#[repr(C)]
struct PulseSampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}

type PulseNew = unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    c_int,
    *const c_char,
    *const c_char,
    *const PulseSampleSpec,
    *const c_void,
    *const c_void,
    *mut c_int,
) -> *mut c_void;
type PulseWrite = unsafe extern "C" fn(*mut c_void, *const c_void, usize, *mut c_int) -> c_int;
type PulseDrain = unsafe extern "C" fn(*mut c_void, *mut c_int) -> c_int;
type PulseFree = unsafe extern "C" fn(*mut c_void);

type AlsaOpen = unsafe extern "C" fn(*mut *mut c_void, *const c_char, c_int, c_int) -> c_int;
type AlsaSetParams =
    unsafe extern "C" fn(*mut c_void, c_int, c_int, c_uint, c_uint, c_int, c_uint) -> c_int;
type AlsaWrite = unsafe extern "C" fn(*mut c_void, *const c_void, c_ulong) -> c_long;
type AlsaRecover = unsafe extern "C" fn(*mut c_void, c_int, c_int) -> c_int;
type AlsaDrain = unsafe extern "C" fn(*mut c_void) -> c_int;
type AlsaClose = unsafe extern "C" fn(*mut c_void) -> c_int;

struct Pulse {
    new: PulseNew,
    write: PulseWrite,
    drain: PulseDrain,
    free: PulseFree,
}

struct Alsa {
    open: AlsaOpen,
    set_params: AlsaSetParams,
    write: AlsaWrite,
    recover: AlsaRecover,
    drain: AlsaDrain,
    close: AlsaClose,
}

fn library(
    slot: &'static OnceLock<Option<Library>>,
    name: &str,
) -> Result<&'static Library, String> {
    slot.get_or_init(|| unsafe { Library::new(name) }.ok())
        .as_ref()
        .ok_or_else(|| format!("{name} is not installed"))
}

fn symbol<T: Copy>(library: &'static Library, name: &CStr) -> Result<T, String> {
    unsafe { library.get::<T>(name.to_bytes_with_nul()) }
        .map(|symbol| *symbol)
        .map_err(|error| error.to_string())
}

impl Pulse {
    fn load() -> Result<Self, String> {
        static LIBRARY: OnceLock<Option<Library>> = OnceLock::new();
        let library = library(&LIBRARY, "libpulse-simple.so.0")?;
        Ok(Self {
            new: symbol(library, c"pa_simple_new")?,
            write: symbol(library, c"pa_simple_write")?,
            drain: symbol(library, c"pa_simple_drain")?,
            free: symbol(library, c"pa_simple_free")?,
        })
    }

    fn play(&self, samples: &[i16]) -> Result<(), String> {
        let spec = PulseSampleSpec {
            format: PULSE_S16_LE,
            rate: SAMPLE_RATE,
            channels: CHANNELS as u8,
        };
        let mut error = 0;
        let stream = unsafe {
            (self.new)(
                std::ptr::null(),
                APPLICATION.as_ptr(),
                PULSE_PLAYBACK,
                std::ptr::null(),
                STREAM.as_ptr(),
                &spec,
                std::ptr::null(),
                std::ptr::null(),
                &mut error,
            )
        };
        if stream.is_null() {
            return Err(format!("pa_simple_new failed with {error}"));
        }
        let status = unsafe {
            let written = (self.write)(
                stream,
                samples.as_ptr().cast(),
                size_of_val(samples),
                &mut error,
            );
            let drained = if written < 0 {
                written
            } else {
                (self.drain)(stream, &mut error)
            };
            (self.free)(stream);
            drained
        };
        if status < 0 {
            Err(format!("the sound server refused the sound with {error}"))
        } else {
            Ok(())
        }
    }
}

impl Alsa {
    fn load() -> Result<Self, String> {
        static LIBRARY: OnceLock<Option<Library>> = OnceLock::new();
        let library = library(&LIBRARY, "libasound.so.2")?;
        Ok(Self {
            open: symbol(library, c"snd_pcm_open")?,
            set_params: symbol(library, c"snd_pcm_set_params")?,
            write: symbol(library, c"snd_pcm_writei")?,
            recover: symbol(library, c"snd_pcm_recover")?,
            drain: symbol(library, c"snd_pcm_drain")?,
            close: symbol(library, c"snd_pcm_close")?,
        })
    }

    fn play(&self, samples: &[i16]) -> Result<(), String> {
        let mut device = std::ptr::null_mut();
        let opened = unsafe { (self.open)(&mut device, c"default".as_ptr(), ALSA_PLAYBACK, 0) };
        if opened < 0 {
            return Err(format!("snd_pcm_open returned {opened}"));
        }
        let played = self.write_all(device, samples);
        unsafe {
            if played.is_ok() {
                (self.drain)(device);
            }
            (self.close)(device);
        }
        played
    }

    fn write_all(&self, device: *mut c_void, samples: &[i16]) -> Result<(), String> {
        let configured = unsafe {
            (self.set_params)(
                device,
                ALSA_S16_LE,
                ALSA_INTERLEAVED,
                CHANNELS as c_uint,
                SAMPLE_RATE,
                1,
                ALSA_LATENCY_MICROS,
            )
        };
        if configured < 0 {
            return Err(format!("snd_pcm_set_params returned {configured}"));
        }
        let mut rest = samples;
        let mut recovered = false;
        while !rest.is_empty() {
            let frames = size_of_val(rest) / FRAME_BYTES;
            let written = unsafe { (self.write)(device, rest.as_ptr().cast(), frames as c_ulong) };
            match usize::try_from(written) {
                Ok(frames) if frames > 0 => {
                    rest = rest.get(frames * CHANNELS..).unwrap_or_default();
                    recovered = false;
                }
                _ if recovered => return Err(format!("snd_pcm_writei returned {written}")),
                _ => {
                    let status = unsafe { (self.recover)(device, written as c_int, 1) };
                    if status < 0 {
                        return Err(format!("snd_pcm_recover returned {status}"));
                    }
                    recovered = true;
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn play_to_end(samples: &[i16]) -> Result<(), String> {
    let through_server = Pulse::load().and_then(|pulse| pulse.play(samples));
    let Err(server_error) = through_server else {
        return Ok(());
    };
    Alsa::load()
        .and_then(|alsa| alsa.play(samples))
        .map_err(|error| format!("{server_error}; {error}"))
}
