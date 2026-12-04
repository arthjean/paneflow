use std::process::ExitCode;

use paneflow_scroll::evaluate::{Row, Variant, evaluate};
use paneflow_scroll::{NotchTuning, PreciseTuning};

const USAGE: &str = "usage: scroll-pareto [--seeds <n>]

Replays every notch train and touchpad stroke of the suite under <n> seeds
(default 100) at 60, 120 and 144 Hz for each built-in variant of the scroll
model, compares each run with the smoothest path any model could draw under
the same lag (the taut string), and prints one CSV row per variant, family
and jitter level.";

fn variants() -> Vec<Variant> {
    let mut variants = vec![Variant::default()];
    for delay_gaps in [0.8, 1.0, 1.1, 1.3, 1.5, 2.0] {
        for tail_share in [0.0, 0.3, 0.6] {
            variants.push(Variant {
                name: format!("notch-k{delay_gaps}-tail{tail_share}"),
                notch: NotchTuning {
                    delay_gaps,
                    tail_share,
                    ..NotchTuning::default()
                },
                precise: PreciseTuning::default(),
            });
        }
    }
    for delay_intervals in [0.8, 1.1, 1.5, 2.0] {
        for delay_max_us in [20_000.0, 30_000.0] {
            variants.push(Variant {
                name: format!("touch-k{delay_intervals}-max{}ms", delay_max_us / 1_000.0),
                notch: NotchTuning::default(),
                precise: PreciseTuning {
                    delay_intervals,
                    delay_max_us,
                    ..PreciseTuning::default()
                },
            });
        }
    }
    variants
}

fn main() -> ExitCode {
    let mut seeds = 100;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match (arg.as_str(), args.next()) {
            ("--seeds", Some(value)) => match value.parse() {
                Ok(value) => seeds = value,
                Err(_) => {
                    eprintln!("{USAGE}");
                    return ExitCode::from(2);
                }
            },
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    println!("{}", Row::HEADER);
    for variant in variants() {
        for row in evaluate(&variant, 0..seeds) {
            println!("{}", row.csv());
        }
    }
    ExitCode::SUCCESS
}
