import json
import random
import re
import statistics
import sys
from pathlib import Path

LEGACY_MIN_SAMPLES = 300
LEGACY_BOOTSTRAP_RESAMPLES = 2000
DECILES = (0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9)
STATISTICS = {"median": 0.5, "p95": 0.95, "p99": 0.99}


def percentile(values, q):
    ordered = sorted(values)
    return ordered[min(len(ordered) - 1, int(q * len(ordered)))]


def sorted_percentile(ordered, q):
    return ordered[min(len(ordered) - 1, int(q * len(ordered)))]


def frames(title):
    match = re.search(r"frames=(\d+)", title or "")
    return int(match.group(1)) if match else None


def load_run(path, arm, display_server, container, min_samples):
    report = json.loads(path.read_text())
    samples = report["samples_ms"]
    problems = []
    if report.get("error"):
        problems.append(report["error"])
    if len(samples) < min_samples:
        problems.append(f"{len(samples)} samples, fewer than {min_samples}")
    if report["arm"] != arm:
        problems.append(f"ran arm {report['arm']}, scheduled {arm}")
    if report.get("container", "dock") != container:
        problems.append(f"ran in the {report.get('container', 'dock')}, scheduled in the {container}")
    played = frames(report.get("tab_title"))
    if arm in ("control", "cpu", "gpu") and not played:
        problems.append(f"the video did not play (title {report.get('tab_title')!r})")
    if arm in ("cpu", "gpu") and not report.get("frames_copied"):
        problems.append("the window received no frame")
    if arm in ("cpu", "gpu") and report.get("presentation", arm) != arm:
        problems.append(f"the tab was drawn on {report.get('presentation')!r}, not the {arm} path")
    if arm in ("cpu", "gpu") and display_server == "wayland" and report.get("composition") != "subsurface":
        problems.append(
            f"the tab was composed by {report.get('composition')!r} ({report.get('composition_reason')}), "
            "not in the subsurface of a native Wayland window"
        )
    return {
        "file": path.name,
        "arm": arm,
        "n": len(samples),
        "median_ms": statistics.median(samples) if samples else None,
        "p95_ms": percentile(samples, 0.95) if samples else None,
        "p99_ms": percentile(samples, 0.99) if samples else None,
        "video_frames": played,
        "frames_copied": report.get("frames_copied"),
        "presentation": report.get("presentation"),
        "composition": report.get("composition"),
        "composition_reason": report.get("composition_reason"),
        "root_renders_per_s": report.get("root_renders_per_second")
        or (
            report["root_renders"] / report["recording_seconds"]
            if report.get("recording_seconds")
            else None
        ),
        "page_frames_to_window": report.get("page_frames_to_window"),
        "window": [report.get("window_width"), report.get("window_height"), report.get("scale_factor")],
        "samples": samples,
        "problems": problems,
    }


def hierarchical_resample(runs, rng):
    pooled = []
    for samples in rng.choices(runs, k=len(runs)):
        pooled.extend(rng.choices(samples, k=len(samples)))
    pooled.sort()
    return pooled


def quantile_ratios(treated_runs, control_runs, quantiles, seed, resamples, confidence):
    rng = random.Random(seed)
    draws = {q: [] for q in quantiles}
    for _ in range(resamples):
        treated = hierarchical_resample(treated_runs, rng)
        control = hierarchical_resample(control_runs, rng)
        for q in quantiles:
            draws[q].append(sorted_percentile(treated, q) / sorted_percentile(control, q))
    pooled_treated = sorted(value for run in treated_runs for value in run)
    pooled_control = sorted(value for run in control_runs for value in run)
    tail = 1.0 - confidence
    result = {}
    for q in quantiles:
        ordered = sorted(draws[q])
        result[q] = {
            "ratio": sorted_percentile(pooled_treated, q) / sorted_percentile(pooled_control, q),
            "lower": ordered[int(tail * resamples)],
            "upper": ordered[min(resamples - 1, int(confidence * resamples))],
            "treated_ms": sorted_percentile(pooled_treated, q),
            "control_ms": sorted_percentile(pooled_control, q),
        }
    return result


def bootstrap_median_difference(treated, control, seed):
    rng = random.Random(seed)
    differences = []
    for _ in range(LEGACY_BOOTSTRAP_RESAMPLES):
        a = [rng.choice(treated) for _ in treated]
        b = [rng.choice(control) for _ in control]
        differences.append(statistics.median(a) - statistics.median(b))
    differences.sort()
    low = differences[int(0.025 * len(differences))]
    high = differences[int(0.975 * len(differences)) - 1]
    return statistics.median(treated) - statistics.median(control), low, high


def flag_outliers(runs, arms, outlier_factor):
    for arm in arms:
        medians = [run["median_ms"] for run in runs if run["arm"] == arm and run["median_ms"] is not None]
        if not medians:
            continue
        center = statistics.median(medians)
        for run in runs:
            if run["arm"] == arm and run["median_ms"] is not None and run["median_ms"] > outlier_factor * center:
                run["problems"].append(
                    f"median {run['median_ms']:.3f} ms exceeds {outlier_factor} times its arm's median of medians ({center:.3f} ms)"
                )


def judge_invariants(rule, verdict, control, treated, display_server, path):
    regressed = []
    margin = rule.get("root_render_margin")
    if margin is not None and display_server == "wayland":
        most_frequent = max(run["root_renders_per_s"] or 0.0 for run in control)
        ceiling = most_frequent * (1.0 + margin)
        over_root = [run["file"] for run in treated if (run["root_renders_per_s"] or 0.0) > ceiling]
        verdict["control_most_root_renders_per_s"] = most_frequent
        verdict["root_renders_ceiling_per_s"] = ceiling
        verdict["over_root_renders"] = over_root
        regressed += over_root
    if rule.get("page_frames_to_window") == 0 and display_server == "wayland" and path in ("cpu", "gpu"):
        reached = [run["file"] for run in treated if (run["page_frames_to_window"] or 0) > 0]
        verdict["page_frames_reached_the_window"] = reached
        regressed += reached
    return regressed


def judge_noninferiority(rule, verdict, control, treated):
    plan = rule["noninferiority"]
    margins = {STATISTICS[name]: margin for name, margin in plan["margins"].items()}
    quantiles = sorted(set(DECILES) | set(margins))
    ratios = quantile_ratios(
        [run["samples"] for run in treated],
        [run["samples"] for run in control],
        quantiles,
        rule["seed"],
        plan["resamples"],
        plan["confidence"],
    )
    verdict["noninferiority"] = {
        name: {**ratios[STATISTICS[name]], "margin": margin, "non_inferior": ratios[STATISTICS[name]]["upper"] <= margin}
        for name, margin in plan["margins"].items()
    }
    verdict["shift_function"] = [
        {"quantile": q, **{key: ratios[q][key] for key in ("ratio", "lower", "upper", "treated_ms", "control_ms")}}
        for q in DECILES
    ]
    return [name for name, result in verdict["noninferiority"].items() if not result["non_inferior"]]


def judge_legacy(verdict, control, treated, rule):
    largest_median = max(run["median_ms"] for run in control)
    largest_p99 = max(run["p99_ms"] for run in control)
    over_median = [run["file"] for run in treated if run["median_ms"] > largest_median]
    over_p99 = [run["file"] for run in treated if run["p99_ms"] > largest_p99]
    verdict["control_largest_median_ms"] = largest_median
    verdict["control_largest_p99_ms"] = largest_p99
    verdict["cpu_over_median"] = over_median
    verdict["cpu_over_p99"] = over_p99
    pooled_treated = [value for run in treated for value in run["samples"]]
    pooled_control = [value for run in control for value in run["samples"]]
    estimate, low, high = bootstrap_median_difference(pooled_treated, pooled_control, rule["seed"])
    verdict["informational_median_difference_ms"] = {
        "estimate": estimate,
        "ci95": [low, high],
        "resamples": LEGACY_BOOTSTRAP_RESAMPLES,
    }
    return over_median + over_p99


def judge(out):
    rule = json.loads((out / "rule.json").read_text())
    display_server = rule.get("display_server")
    container = rule.get("container", "dock")
    path = rule.get("path", "cpu")
    min_samples = rule.get("min_samples", LEGACY_MIN_SAMPLES)
    runs = [
        load_run(out / entry["file"], entry["arm"], display_server, container, min_samples)
        for entry in rule["schedule"]
    ]
    if rule.get("outlier_factor"):
        flag_outliers(runs, ("control", path), rule["outlier_factor"])
    invalid = [run for run in runs if run["problems"]]
    control = [run for run in runs if run["arm"] == "control"]
    treated = [run for run in runs if run["arm"] == path]
    verdict = {"rule": rule["rule"], "registered_at": rule["registered_at"], "runs": []}
    for run in runs:
        verdict["runs"].append({key: value for key, value in run.items() if key != "samples"})
    if invalid:
        verdict["decision"] = "invalid"
        verdict["reason"] = "; ".join(f"{run['file']}: {', '.join(run['problems'])}" for run in invalid)
        return verdict
    if "noninferiority" in rule:
        failed = judge_noninferiority(rule, verdict, control, treated)
    else:
        failed = judge_legacy(verdict, control, treated, rule)
    failed += judge_invariants(rule, verdict, control, treated, display_server, path)
    verdict["decision"] = "regression" if failed else "no_regression"
    return verdict


def report(verdict):
    print(f"decision: {verdict['decision']}")
    for run in verdict["runs"]:
        print(
            f"{run['file']}: n={run['n']} median={run['median_ms']} p95={run['p95_ms']} p99={run['p99_ms']} "
            f"video_frames={run['video_frames']} frames_copied={run['frames_copied']} "
            f"composition={run['composition']} root_renders_per_s={run['root_renders_per_s']} "
            f"page_frames_to_window={run['page_frames_to_window']}"
            + (f" PROBLEMS={run['problems']}" if run["problems"] else "")
        )
    if "reason" in verdict:
        print(verdict["reason"])
    for name, result in verdict.get("noninferiority", {}).items():
        print(
            f"{name}: ratio {result['ratio']:.4f}, one-sided upper bound {result['upper']:.4f}, "
            f"margin {result['margin']}: {'non-inferior' if result['non_inferior'] else 'NOT shown non-inferior'}"
        )
    if "over_root_renders" in verdict:
        print(
            f"root renders: ceiling {verdict['root_renders_ceiling_per_s']:.2f} per s, "
            f"over it: {verdict['over_root_renders']}"
        )
    if "page_frames_reached_the_window" in verdict:
        print(f"page frames reached the window in: {verdict['page_frames_reached_the_window']}")
    if "control_largest_median_ms" in verdict:
        diff = verdict["informational_median_difference_ms"]
        print(
            f"control largest median {verdict['control_largest_median_ms']:.3f} ms, "
            f"largest p99 {verdict['control_largest_p99_ms']:.3f} ms; "
            f"cpu over median: {verdict['cpu_over_median']}, over p99: {verdict['cpu_over_p99']}; "
            f"pooled median difference {diff['estimate']:.3f} ms, 95% CI [{diff['ci95'][0]:.3f}, {diff['ci95'][1]:.3f}]"
        )


def main():
    out = Path(sys.argv[1])
    verdict = judge(out)
    (out / "verdict.json").write_text(json.dumps(verdict, indent=2) + "\n")
    report(verdict)
    return 0 if verdict["decision"] != "invalid" else 3


if __name__ == "__main__":
    sys.exit(main())
