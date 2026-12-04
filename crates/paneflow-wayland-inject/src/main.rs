#[cfg(target_os = "linux")]
mod inject;

use std::process::ExitCode;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Gesture {
    Finger {
        frames: u32,
        step: f64,
        interval_ms: u64,
    },
    Wheel {
        notches: u32,
        direction: i32,
        interval_ms: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plan {
    pub at: (u32, u32),
    pub extent: (u32, u32),
    pub gesture: Gesture,
}

const USAGE: &str = "usage: paneflow-wayland-inject <finger|wheel> --at X,Y --extent W,H [--frames N] [--step PX] [--notches N] [--direction -1|1] [--interval-ms MS]

Sends one gesture to the compositor of WAYLAND_DISPLAY through
zwlr_virtual_pointer_v1, after moving the virtual pointer to X,Y of a W by H
output layout.
  finger  axis_source finger, N frames of one vertical axis value of PX each
          (default 10 frames of -6 px every 12 ms), then axis_stop and a frame
  wheel   axis_source wheel, N vertical axis_discrete notches (default 3, direction -1,
          every 250 ms), each in its own frame
The protocol has no axis_value120 request, so a compositor derives value120 from
axis_discrete. Exit status: 0 sent, 1 the compositor refused or lacks the protocol,
2 a usage error or a platform without Wayland.";

fn pair(value: &str) -> Option<(u32, u32)> {
    let (a, b) = value.split_once(',')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

pub fn parse(args: &[String]) -> Result<Plan, String> {
    let (kind, rest) = args.split_first().ok_or("missing gesture")?;
    let mut at = None;
    let mut extent = None;
    let mut frames = 10u32;
    let mut step = -6.0f64;
    let mut notches = 3u32;
    let mut direction = -1i32;
    let mut interval_ms = None;
    let mut rest = rest.iter();
    while let Some(flag) = rest.next() {
        let value = rest.next().ok_or_else(|| format!("{flag} needs a value"))?;
        let invalid = || format!("{flag} {value} is not valid");
        match flag.as_str() {
            "--at" => at = Some(pair(value).ok_or_else(invalid)?),
            "--extent" => extent = Some(pair(value).ok_or_else(invalid)?),
            "--frames" => frames = value.parse().map_err(|_| invalid())?,
            "--step" => step = value.parse().map_err(|_| invalid())?,
            "--notches" => notches = value.parse().map_err(|_| invalid())?,
            "--direction" => {
                direction = match value.as_str() {
                    "-1" => -1,
                    "1" => 1,
                    _ => return Err(invalid()),
                }
            }
            "--interval-ms" => interval_ms = Some(value.parse().map_err(|_| invalid())?),
            _ => return Err(format!("unknown flag {flag}")),
        }
    }
    let at = at.ok_or("--at is required")?;
    let extent = extent.ok_or("--extent is required")?;
    if extent.0 == 0 || extent.1 == 0 || at.0 >= extent.0 || at.1 >= extent.1 {
        return Err("--at must lie inside --extent".into());
    }
    let gesture = match kind.as_str() {
        "finger" if frames > 0 => Gesture::Finger {
            frames,
            step,
            interval_ms: interval_ms.unwrap_or(12),
        },
        "wheel" if notches > 0 => Gesture::Wheel {
            notches,
            direction,
            interval_ms: interval_ms.unwrap_or(250),
        },
        "finger" | "wheel" => return Err("a gesture needs at least one frame".into()),
        other => return Err(format!("unknown gesture {other}")),
    };
    Ok(Plan {
        at,
        extent,
        gesture,
    })
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let plan = match parse(&args) {
        Ok(plan) => plan,
        Err(message) => {
            eprintln!("paneflow-wayland-inject: {message}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    run(plan)
}

#[cfg(target_os = "linux")]
fn run(plan: Plan) -> ExitCode {
    match inject::send(plan) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("paneflow-wayland-inject: {error:#}");
            ExitCode::from(1)
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn run(plan: Plan) -> ExitCode {
    let _ = plan;
    eprintln!(
        "paneflow-wayland-inject: zwlr_virtual_pointer_v1 is a Wayland protocol; this build is a stub off Linux"
    );
    ExitCode::from(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn finger_defaults_to_ten_frames_toward_history() {
        assert_eq!(
            parse(&args("finger --at 10,20 --extent 100,200")),
            Ok(Plan {
                at: (10, 20),
                extent: (100, 200),
                gesture: Gesture::Finger {
                    frames: 10,
                    step: -6.0,
                    interval_ms: 12
                },
            })
        );
    }

    #[test]
    fn wheel_takes_its_notch_count_direction_and_interval() {
        assert_eq!(
            parse(&args(
                "wheel --at 1,1 --extent 2,2 --notches 5 --direction 1 --interval-ms 40"
            ))
            .map(|plan| plan.gesture),
            Ok(Gesture::Wheel {
                notches: 5,
                direction: 1,
                interval_ms: 40
            })
        );
    }

    #[test]
    fn invalid_plans_are_refused() {
        for line in [
            "",
            "pinch --at 1,1 --extent 2,2",
            "finger --extent 2,2",
            "finger --at 2,1 --extent 2,2",
            "finger --at 1,1 --extent 2,2 --frames 0",
            "wheel --at 1,1 --extent 2,2 --direction 2",
            "wheel --at 1,1 --extent 2,2 --notches",
        ] {
            assert!(parse(&args(line)).is_err(), "{line}");
        }
    }
}
