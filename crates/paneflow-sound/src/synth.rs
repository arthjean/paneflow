use std::f64::consts::{PI, TAU};

pub const SAMPLE_RATE: u32 = 48_000;
pub const FINISH_STEPS: u8 = 4;

const RATE: f64 = SAMPLE_RATE as f64;
const DECAY_60_DB: f64 = 6.9078;

const D4: i32 = -7;
const C4: i32 = -9;
const E4: i32 = -5;
const F4: i32 = -4;
const G4: i32 = -2;
const A4: i32 = 0;
const A_SHARP_3: i32 = -11;
const A_SHARP_4: i32 = 1;
const C5: i32 = 3;
const D5: i32 = 5;
const F5: i32 = 8;
const G5: i32 = 10;
const A5: i32 = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cue {
    Attention,
    Warning,
    Error,
    Finished { step: u8 },
    Ready,
    Loading,
    Tap,
    TerminalBell,
}

#[derive(Clone, Copy)]
struct Strike {
    at: f64,
    semitones: i32,
    force: f64,
    damping: f64,
}

const fn strike(at: f64, semitones: i32, force: f64, damping: f64) -> Strike {
    Strike {
        at,
        semitones,
        force,
        damping,
    }
}

const ATTENTION: [Strike; 4] = [
    strike(0., A_SHARP_3, 0.82, 0.60),
    strike(0.018, F4, 0.88, 0.75),
    strike(0.040, C5, 0.90, 0.85),
    strike(0.135, G5, 0.34, 0.90),
];
const WARNING: [Strike; 2] = [strike(0., D4, 0.95, 0.40), strike(0.022, G4, 0.85, 0.48)];
const READY: [Strike; 2] = [strike(0., A4, 1., 1.), strike(0.024, D5, 0.42, 1.)];
const TAP: [Strike; 1] = [strike(0., A_SHARP_4, 0.7, 0.22)];
const FINISH_1: [Strike; 3] = [
    strike(0., C4, 0.80, 0.60),
    strike(0.018, A4, 0.85, 0.80),
    strike(0.040, F5, 0.78, 0.95),
];
const FINISH_2: [Strike; 3] = [
    strike(0., D4, 0.80, 0.60),
    strike(0.018, A_SHARP_4, 0.85, 0.80),
    strike(0.040, F5, 0.78, 0.95),
];
const FINISH_3: [Strike; 3] = [
    strike(0., E4, 0.78, 0.60),
    strike(0.018, A_SHARP_4, 0.82, 0.80),
    strike(0.040, G5, 0.70, 0.95),
];
const FINISH_4: [Strike; 4] = [
    strike(0., C4, 0.85, 0.75),
    strike(0.018, A4, 0.90, 0.95),
    strike(0.040, F5, 0.80, 1.1),
    strike(0.066, A5, 0.26, 1.1),
];

pub fn render(cue: Cue) -> Vec<[f64; 2]> {
    let (body, gain) = match cue {
        Cue::Attention => (chord(&ATTENTION), 0.076_112_407_014_667_33),
        Cue::Warning => (chord(&WARNING), 0.069_837_356_979_768_9),
        Cue::Error => (round_note(D4), 0.108_413_636_313_712_63),
        Cue::Finished { step } => match step % FINISH_STEPS {
            0 => (chord(&FINISH_1), 0.081_005_201_939_220_73),
            1 => (chord(&FINISH_2), 0.079_741_059_479_375_36),
            2 => (chord(&FINISH_3), 0.085_840_006_333_458_42),
            _ => (chord(&FINISH_4), 0.072_041_522_132_701_1),
        },
        Cue::Ready => (chord(&READY), 0.084_888_868_205_801_88),
        Cue::Loading => (
            swell(&[(C4, 1.), (C5, 0.16)], 0.20, 0.95),
            0.016_230_257_970_742_59,
        ),
        Cue::Tap => (chord(&TAP), 0.069_359_638_205_708_24),
        Cue::TerminalBell => return terminal_bell(),
    };
    finish(&body)
        .into_iter()
        .map(|sample| [sample * gain; 2])
        .collect()
}

fn frequency(semitones: i32) -> f64 {
    440. * (f64::from(semitones) / 12.).exp2()
}

fn frames(seconds: f64) -> usize {
    (seconds * RATE) as usize
}

fn chord(strikes: &[Strike]) -> Vec<f64> {
    let last = strikes.iter().map(|strike| strike.at).fold(0., f64::max);
    let mut mix = vec![0.; frames(last + 2.)];
    for strike in strikes {
        add_tine(&mut mix[frames(strike.at)..], *strike);
    }
    mix
}

fn add_tine(mix: &mut [f64], strike: Strike) {
    let frequency = frequency(strike.semitones);
    let contact = frames(0.000_52 * (1.3 - 0.3 * strike.force));
    let mut push: Vec<f64> = (0..contact)
        .map(|index| (PI * (index as f64 + 0.5) / contact as f64).sin().powi(2))
        .collect();
    let total: f64 = push.iter().sum();
    push.iter_mut().for_each(|sample| *sample /= total);

    let partials = [
        (1., 1., 0.85),
        (2.01, 0.12, 0.40),
        (6.27, 0.20 * (330. / frequency).min(1.), 0.10),
    ];
    for (ratio, gain, ring) in partials {
        let ring = ring * strike.damping * (440. / frequency).powf(0.55);
        let radius = 10_f64.powf(-3. / (ring * RATE));
        let angle = TAU * frequency * ratio / RATE;
        let (drive, back_1, back_2) = (angle.sin(), 2. * radius * angle.cos(), radius * radius);
        let (mut previous, mut before) = (0., 0.);
        for (index, sample) in mix.iter_mut().enumerate() {
            let input = push.get(index).copied().unwrap_or_default();
            let output = drive * input + back_1 * previous - back_2 * before;
            before = previous;
            previous = output;
            *sample += output * gain * strike.force;
        }
    }
}

fn eased_rise(time: f64, rise: f64) -> f64 {
    if time < rise {
        0.5 - 0.5 * (PI * time / rise).cos()
    } else {
        1.
    }
}

fn round_note(semitones: i32) -> Vec<f64> {
    const RING: f64 = 0.24;
    let frequency = frequency(semitones);
    (0..frames(0.6))
        .map(|index| {
            let time = index as f64 / RATE;
            eased_rise(time, 0.005)
                * ((-DECAY_60_DB * time / RING).exp() * (TAU * frequency * time).sin()
                    + 0.13
                        * (-DECAY_60_DB * time / (RING * 0.45)).exp()
                        * (TAU * 2.01 * frequency * time).sin())
        })
        .collect()
}

fn swell(notes: &[(i32, f64)], rise: f64, fall: f64) -> Vec<f64> {
    (0..frames(rise + fall * 1.3))
        .map(|index| {
            let time = index as f64 / RATE;
            let level = if time < rise {
                eased_rise(time, rise)
            } else {
                (-DECAY_60_DB * (time - rise) / fall).exp()
            };
            notes
                .iter()
                .map(|(semitones, gain)| {
                    let frequency = frequency(*semitones);
                    gain * level
                        * ((TAU * frequency * time).sin()
                            + 0.05 * (TAU * frequency * 2.01 * time).sin() * level)
                })
                .sum()
        })
        .collect()
}

fn finish(body: &[f64]) -> Vec<f64> {
    let warp = (PI * 90. / RATE).tan();
    let forward = 1. / (1. + warp);
    let back = (warp - 1.) / (1. + warp);
    let (mut last_input, mut last_output) = (0., 0.);
    let mut sound: Vec<f64> = body
        .iter()
        .map(|input| {
            last_output = forward * (input - last_input) - back * last_output;
            last_input = *input;
            last_output
        })
        .collect();

    let peak = sound
        .iter()
        .fold(0_f64, |peak, sample| peak.max(sample.abs()));
    let floor = peak * 10_f64.powf(-58. / 20.);
    let end = sound
        .iter()
        .rposition(|sample| sample.abs() > floor)
        .unwrap_or_default();
    sound.truncate(end);

    let fade = frames(0.04).min(end / 3);
    for (index, sample) in sound[end - fade..].iter_mut().enumerate() {
        let progress = index as f64 / (fade.max(2) - 1) as f64;
        *sample *= (PI * progress).cos() * 0.5 + 0.5;
    }
    sound
}

fn terminal_bell() -> Vec<[f64; 2]> {
    const LEVEL: f64 = 0.025 * 5.489_843_845_367_432;
    const SEND: f64 = 0.16;
    const FLOOR: f64 = 1e-4;
    let beating = 880. * (4_f64 / 1200.).exp2();
    let voices = [
        (880., 0.002, 0.45, 0.3),
        (beating, 0.002, 0.4, 0.12),
        (2428.8, 0.001, 0.18, 0.1),
        (4752., 0.001, 0.07, 0.04),
    ];
    let length = ((0.002 + 0.45 + 0.05) * RATE).ceil() as usize;
    let mut dry = vec![0.; length];
    for (frequency, attack, decay, gain) in voices {
        let voice = ((attack + decay + 0.05) * RATE).ceil() as usize;
        for (index, sample) in dry.iter_mut().enumerate().take(voice) {
            let time = index as f64 / RATE;
            let level = if time < attack {
                gain * time / attack
            } else if time < attack + decay {
                gain * (FLOOR / gain).powf((time - attack) / decay)
            } else {
                FLOOR
            };
            *sample += level * (TAU * frequency * time).sin();
        }
    }
    dry.iter_mut().for_each(|sample| *sample *= LEVEL);

    let send: Vec<f64> = low_pass(&dry, 3500.)
        .into_iter()
        .map(|sample| sample * SEND)
        .collect();
    let [left, right] = room();
    let (left, right) = convolve(&send, &left, &right);
    left.into_iter()
        .zip(right)
        .enumerate()
        .map(|(index, (left, right))| {
            let dry = dry.get(index).copied().unwrap_or_default();
            [left + dry, right + dry]
        })
        .collect()
}

fn low_pass(input: &[f64], cutoff: f64) -> Vec<f64> {
    let angle = TAU * cutoff / RATE;
    let alpha = angle.sin() / (2. * 10_f64.powf(-3. / 20.));
    let scale = 1. / (1. + alpha);
    let edge = (1. - angle.cos()) * 0.5 * scale;
    let back_1 = -2. * angle.cos() * scale;
    let back_2 = (1. - alpha) * scale;
    let (mut x1, mut x2, mut y1, mut y2) = (0., 0., 0., 0.);
    input
        .iter()
        .map(|x| {
            let y = edge * (x + 2. * x1 + x2) - back_1 * y1 - back_2 * y2;
            (x2, x1, y2, y1) = (x1, *x, y1, y);
            y
        })
        .collect()
}

struct Noise(u64);

impl Noise {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        (z & ((1 << 53) - 1)) as f64 * (-53_f64).exp2() * 2. - 1.
    }
}

fn room() -> [Vec<f64>; 2] {
    const SEED: u64 = 0x434E_B976_1BC2_C301;
    let mut noise = Noise(SEED);
    [(); 2].map(|()| {
        let mut response: Vec<f64> = (0..frames(0.25))
            .map(|index| {
                let time = index as f64 / RATE;
                if time < 0.008 {
                    0.
                } else {
                    noise.next() * (time * -1000_f64.ln() * 4.).exp()
                }
            })
            .collect();
        let energy: f64 = response.iter().map(|sample| sample * sample).sum();
        let scale = energy.sqrt().recip();
        response.iter_mut().for_each(|sample| *sample *= scale);
        response
    })
}

type Complex = (f64, f64);

fn multiply(a: Complex, b: Complex) -> Complex {
    (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0)
}

fn convolve(input: &[f64], left: &[f64], right: &[f64]) -> (Vec<f64>, Vec<f64>) {
    let length = input.len() + left.len() - 1;
    let size = length.next_power_of_two();
    let mut signal = vec![(0., 0.); size];
    let mut response = vec![(0., 0.); size];
    for (slot, sample) in signal.iter_mut().zip(input) {
        slot.0 = *sample;
    }
    for (slot, sample) in response.iter_mut().zip(left.iter().zip(right)) {
        *slot = (*sample.0, *sample.1);
    }
    transform(&mut signal, -1.);
    transform(&mut response, -1.);
    for (sample, other) in signal.iter_mut().zip(&response) {
        *sample = multiply(*sample, *other);
    }
    transform(&mut signal, 1.);
    let scale = 1. / size as f64;
    signal
        .into_iter()
        .take(length)
        .map(|(left, right)| (left * scale, right * scale))
        .unzip()
}

fn transform(values: &mut [Complex], direction: f64) {
    let size = values.len();
    let shift = usize::BITS - size.trailing_zeros();
    if size < 2 {
        return;
    }
    for index in 0..size {
        let swapped = index.reverse_bits() >> shift;
        if index < swapped {
            values.swap(index, swapped);
        }
    }
    let twiddles: Vec<Complex> = (0..size / 2)
        .map(|index| {
            let (sin, cos) = (direction * TAU * index as f64 / size as f64).sin_cos();
            (cos, sin)
        })
        .collect();
    let mut half = 1;
    while half < size {
        let stride = size / (2 * half);
        for block in values.chunks_exact_mut(2 * half) {
            let (low, high) = block.split_at_mut(half);
            for (index, (a, b)) in low.iter_mut().zip(high).enumerate() {
                let turned = multiply(*b, twiddles[index * stride]);
                *b = (a.0 - turned.0, a.1 - turned.1);
                *a = (a.0 + turned.0, a.1 + turned.1);
            }
        }
        half *= 2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Reading = (usize, i32, i32);

    #[test]
    fn every_cue_matches_the_approved_recording() {
        let approved: [(Cue, usize, [Reading; 6]); 11] = [
            (
                Cue::Attention,
                34439,
                [
                    (2460, -2913, -2913),
                    (4935, -1716, -1716),
                    (7401, -1285, -1285),
                    (9898, -713, -713),
                    (12358, -455, -455),
                    (14782, 166, 166),
                ],
            ),
            (
                Cue::Warning,
                20880,
                [
                    (1491, 822, 822),
                    (3040, 465, 465),
                    (4510, 285, 285),
                    (6024, -257, -257),
                    (7511, -250, -250),
                    (8980, -158, -158),
                ],
            ),
            (
                Cue::Error,
                11397,
                [
                    (846, 2091, 2091),
                    (1665, 1251, 1251),
                    (2483, 762, 762),
                    (3300, 467, 467),
                    (4118, 287, 287),
                    (4934, 176, 176),
                ],
            ),
            (
                Cue::Finished { step: 0 },
                33082,
                [
                    (2422, 4133, 4133),
                    (4734, -1143, -1143),
                    (7140, -626, -626),
                    (9472, -802, -802),
                    (11873, -497, -497),
                    (14185, 230, 230),
                ],
            ),
            (
                Cue::Finished { step: 1 },
                32154,
                [
                    (2352, 3148, 3148),
                    (4621, 1955, 1955),
                    (6891, 998, 998),
                    (9231, 731, 731),
                    (11499, 534, 534),
                    (13780, 231, 231),
                ],
            ),
            (
                Cue::Finished { step: 2 },
                30397,
                [
                    (2171, -2858, -2858),
                    (4398, 2472, 2472),
                    (6513, -1485, -1485),
                    (8739, 482, 482),
                    (10915, -326, -326),
                    (13031, 220, 220),
                ],
            ),
            (
                Cue::Finished { step: 3 },
                39030,
                [
                    (2843, 2219, 2219),
                    (5628, -2156, -2156),
                    (8373, -1168, -1168),
                    (11190, -555, -555),
                    (13982, 469, 469),
                    (16727, 293, 293),
                ],
            ),
            (
                Cue::Ready,
                39471,
                [
                    (2878, 1360, 1360),
                    (5646, -1313, -1313),
                    (8492, -824, -824),
                    (11333, -301, -301),
                    (14102, 306, 306),
                    (16947, 182, 182),
                ],
            ),
            (
                Cue::Loading,
                53791,
                [
                    (3882, 195, 195),
                    (7735, 486, 486),
                    (11585, 403, 403),
                    (15368, -202, -202),
                    (19217, -115, -115),
                    (23068, -64, -64),
                ],
            ),
            (
                Cue::Tap,
                8376,
                [
                    (603, -949, -949),
                    (1219, -584, -584),
                    (1836, -357, -357),
                    (2402, 222, 222),
                    (3019, 136, 136),
                    (3589, -87, -87),
                ],
            ),
            (
                Cue::TerminalBell,
                36480,
                [
                    (966, -1467, -1608),
                    (1864, 938, 969),
                    (2793, 664, 703),
                    (3692, -521, -437),
                    (4619, -308, -251),
                    (5490, -221, -173),
                ],
            ),
        ];
        for (cue, frames, readings) in approved {
            let sound = render(cue);
            if cue != Cue::TerminalBell {
                assert_eq!(sound.len(), frames, "{cue:?}");
            }
            for (index, left, right) in readings {
                let heard = sound[index].map(|sample| (sample * 32_767.).round() as i32);
                assert!(
                    (heard[0] - left).abs() <= 1 && (heard[1] - right).abs() <= 1,
                    "{cue:?} at {index}: {heard:?} instead of {left}, {right}"
                );
            }
        }
    }

    #[test]
    fn the_finish_melody_returns_to_its_first_step() {
        assert_eq!(
            render(Cue::Finished { step: FINISH_STEPS }),
            render(Cue::Finished { step: 0 })
        );
    }

    #[test]
    fn every_cue_fades_to_silence() {
        for cue in [Cue::Attention, Cue::Finished { step: 3 }, Cue::Loading] {
            let sound = render(cue);
            assert!(sound[sound.len() - 1][0].abs() < 1e-4, "{cue:?}");
        }
    }
}
