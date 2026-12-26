mod output;
mod synth;

use std::sync::atomic::{AtomicUsize, Ordering};

pub use synth::{Cue, FINISH_STEPS, SAMPLE_RATE, render};

const MAX_PLAYING: usize = 12;
const TAIL_SILENCE_FRAMES: usize = SAMPLE_RATE as usize / 10;

static PLAYING: AtomicUsize = AtomicUsize::new(0);

struct Slot;

impl Slot {
    fn take() -> Option<Self> {
        PLAYING
            .try_update(Ordering::AcqRel, Ordering::Acquire, |playing| {
                (playing < MAX_PLAYING).then_some(playing + 1)
            })
            .ok()
            .map(|_| Self)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        PLAYING.fetch_sub(1, Ordering::AcqRel);
    }
}

pub fn play(cue: Cue, volume: f32) {
    let volume = audible_volume(volume);
    if volume == 0. {
        return;
    }
    let Some(slot) = Slot::take() else {
        return;
    };
    let spawned = std::thread::Builder::new()
        .name("paneflow-sound".to_string())
        .spawn(move || {
            let _slot = slot;
            if let Err(error) = output::play_to_end(&samples(cue, volume)) {
                log::warn!("cannot play the {cue:?} sound: {error}");
            }
        });
    if let Err(error) = spawned {
        log::warn!("cannot start the sound thread: {error}");
    }
}

fn audible_volume(volume: f32) -> f32 {
    if volume.is_finite() {
        volume.clamp(0., 1.)
    } else {
        0.
    }
}

fn samples(cue: Cue, volume: f32) -> Vec<i16> {
    let gain = f64::from(volume) * f64::from(i16::MAX);
    render(cue)
        .into_iter()
        .flatten()
        .map(|sample| (sample.clamp(-1., 1.) * gain).round_ties_even() as i16)
        .chain(std::iter::repeat_n(0, TAIL_SILENCE_FRAMES * 2))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_stays_between_silence_and_the_designed_level() {
        assert_eq!(audible_volume(2.), 1.);
        assert_eq!(audible_volume(-1.), 0.);
        assert_eq!(audible_volume(f32::NAN), 0.);
        let peak = |volume| {
            samples(Cue::Attention, volume)
                .into_iter()
                .map(i16::unsigned_abs)
                .max()
                .unwrap_or_default()
        };
        assert_eq!(peak(1.), 4513);
        assert_eq!(peak(0.5), 2256);
    }

    #[test]
    fn a_burst_never_holds_more_than_the_playing_limit() {
        let slots: Vec<Slot> = std::iter::from_fn(Slot::take).collect();
        assert_eq!(slots.len(), MAX_PLAYING);
        assert!(Slot::take().is_none());
        drop(slots);
        assert!(Slot::take().is_some());
    }
}
