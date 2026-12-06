use std::path::{Path, PathBuf};
use std::process::ExitCode;

use paneflow_scroll::metrics::{Expectation, InputMark, RestRule, Targets, marks_from_trace};
use paneflow_scroll::suite::{full_suite, largest_travel_px, os_momentum_strokes};
use paneflow_scroll::{FrameRecord, InputRecord, read_jsonl, score, write_jsonl};
use serde::Deserialize;
use serde_json::json;

const USAGE: &str = "usage:
  scroll-metrics <frame-log.jsonl> --expect <json | @spec.json>
  scroll-metrics suite list [--json] [--os-momentum]
  scroll-metrics suite write <directory> [--os-momentum]
  scroll-metrics suite travel-px --line-px <px> [--os-momentum]

The spec is an object with `start`, `inputs` ([{t_us, distance}]), `surface`,
`from_us`, `until_us`, `targets` ({m2_max, m6_max}) and `rest` (`nearest` or
`onward`, default `nearest`); or, instead of `inputs`, `trace` (an input trace
path) with `sign`, `multiplier` and `line_px` (default: the quantum of the first
frame) to derive them, where `rest` defaults to `onward` for a touchpad trace.
M2 is the regret: the velocity variation of the painted path minus that of the
smoothest path any model could paint under the same lag.
`--os-momentum` adds the strokes followed by an operating system's momentum
tail (macOS and Windows), which Linux never sends.
Exit status: 0 every target holds, 1 a target fails, 2 the input is invalid.";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Spec {
    #[serde(default)]
    start: f64,
    #[serde(default)]
    inputs: Vec<InputMark>,
    #[serde(default)]
    trace: Option<PathBuf>,
    #[serde(default)]
    line_px: Option<f64>,
    #[serde(default = "plus")]
    sign: f64,
    #[serde(default = "plus")]
    multiplier: f64,
    #[serde(default)]
    surface: Option<String>,
    #[serde(default)]
    from_us: Option<u64>,
    #[serde(default)]
    until_us: Option<u64>,
    #[serde(default)]
    targets: Targets,
    #[serde(default)]
    rest: Option<RestRule>,
}

fn plus() -> f64 {
    1.0
}

fn fail(message: impl std::fmt::Display) -> ExitCode {
    eprintln!("scroll-metrics: {message}");
    ExitCode::from(2)
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

fn expectation(spec: Spec, frames: &[FrameRecord]) -> Result<Expectation, String> {
    let mut inputs = spec.inputs;
    let mut rest = spec.rest.unwrap_or_default();
    if let Some(trace) = &spec.trace {
        let events: Vec<InputRecord> =
            read_jsonl(&read(trace)?).map_err(|error| format!("{}: {error}", trace.display()))?;
        let line_px = spec
            .line_px
            .or_else(|| frames.first().map(|frame| frame.quantum))
            .unwrap_or(1.0);
        inputs.extend(marks_from_trace(
            &events,
            line_px,
            spec.sign,
            spec.multiplier,
        ));
        rest = spec.rest.unwrap_or_else(|| RestRule::for_trace(&events));
    }
    Ok(Expectation {
        start: spec.start,
        inputs,
        surface: spec.surface,
        from_us: spec.from_us,
        until_us: spec.until_us,
        targets: spec.targets,
        rest,
    })
}

fn score_log(log: &Path, raw_spec: &str) -> ExitCode {
    let text = match read(log) {
        Ok(text) => text,
        Err(error) => return fail(error),
    };
    let frames: Vec<FrameRecord> = match read_jsonl(&text) {
        Ok(frames) => frames,
        Err(error) => return fail(format!("{}: {error}", log.display())),
    };
    let spec_text = match raw_spec.strip_prefix('@') {
        Some(path) => match read(Path::new(path)) {
            Ok(text) => text,
            Err(error) => return fail(error),
        },
        None => raw_spec.to_string(),
    };
    let spec: Spec = match serde_json::from_str(&spec_text) {
        Ok(spec) => spec,
        Err(error) => return fail(format!("invalid --expect: {error}")),
    };
    let expectation = match expectation(spec, &frames) {
        Ok(expectation) => expectation,
        Err(error) => return fail(error),
    };
    let verdict = score(&frames, &expectation);
    match serde_json::to_string_pretty(&verdict) {
        Ok(text) => println!("{text}"),
        Err(error) => return fail(error),
    }
    if verdict.pass {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn suite_command(args: &[String]) -> ExitCode {
    let os_momentum = args.iter().any(|arg| arg == "--os-momentum");
    let args: Vec<String> = args
        .iter()
        .filter(|arg| *arg != "--os-momentum")
        .cloned()
        .collect();
    let mut traces = match full_suite() {
        Ok(traces) => traces,
        Err(error) => return fail(error),
    };
    if os_momentum {
        traces.extend(os_momentum_strokes());
    }
    match args.as_slice() {
        [command] if command == "list" => {
            for trace in &traces {
                println!("{}", trace.name);
            }
            ExitCode::SUCCESS
        }
        [command, flag] if command == "list" && flag == "--json" => {
            let listed: Vec<_> = traces
                .iter()
                .map(|trace| {
                    json!({
                        "name": trace.name,
                        "family": trace.family.label(),
                        "events": trace.events.len(),
                        "duration_us": trace.duration_us(),
                    })
                })
                .collect();
            println!("{}", json!(listed));
            ExitCode::SUCCESS
        }
        [command, directory] if command == "write" => {
            let directory = Path::new(directory);
            if let Err(error) = std::fs::create_dir_all(directory) {
                return fail(format!("{}: {error}", directory.display()));
            }
            for trace in &traces {
                let path = directory.join(format!("{}.jsonl", trace.name));
                if let Err(error) = std::fs::write(&path, write_jsonl(&trace.events)) {
                    return fail(format!("{}: {error}", path.display()));
                }
            }
            ExitCode::SUCCESS
        }
        [command, flag, value] if command == "travel-px" && flag == "--line-px" => {
            match value.parse::<f64>() {
                Ok(line_px) if line_px > 0.0 => {
                    println!("{}", largest_travel_px(&traces, line_px).ceil());
                    ExitCode::SUCCESS
                }
                _ => fail(format!("--line-px wants a positive number, got {value}")),
            }
        }
        _ => fail(USAGE),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [first, rest @ ..] if first == "suite" => suite_command(rest),
        [log, flag, spec] if flag == "--expect" => score_log(Path::new(log), spec),
        [flag] if flag == "--help" || flag == "-h" => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        _ => fail(USAGE),
    }
}
