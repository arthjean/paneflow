import json
import random
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import verdict

MARGINS = {"median": 1.10, "p95": 1.10, "p99": 1.20}


def latencies(rng, runs, samples, scale=1.0, tail=1.0):
    result = []
    for _ in range(runs):
        level = rng.gauss(1.0, 0.02)
        run = []
        for _ in range(samples):
            value = rng.lognormvariate(1.25, 0.18) * level * scale
            if rng.random() < 0.02:
                value *= 1.6 * tail
            run.append(value)
        result.append(run)
    return result


def campaign(
    root,
    name,
    path="gpu",
    display="wayland",
    scale=1.0,
    tail=1.0,
    root_renders=45.0,
    page_frames=0,
    samples=1000,
    composition="subsurface",
    legacy=False,
):
    rng = random.Random(name)
    out = Path(root) / name
    out.mkdir()
    controls = latencies(rng, 9, samples)
    treated = latencies(rng, 9, samples, scale=scale, tail=tail)
    schedule = []
    for index in range(18):
        arm = "control" if index % 2 == 0 else path
        source = controls if arm == "control" else treated
        file = f"run-{index + 1:02d}-{arm}.json"
        schedule.append({"file": file, "arm": arm})
        report = {
            "arm": arm,
            "container": "dock",
            "samples_ms": source[index // 2],
            "tab_title": "frames=1500",
            "frames_copied": 1500 if arm != "control" else None,
            "presentation": arm if arm != "control" else None,
            "composition": composition if arm != "control" else None,
            "root_renders_per_second": root_renders if arm != "control" else 44.0 + (index % 4) * 0.25,
            "page_frames_to_window": page_frames if arm != "control" else 0,
        }
        (out / file).write_text(json.dumps(report))
    rule = {
        "rule": "synthetic",
        "registered_at": "2026-11-26T00:00:00+00:00",
        "seed": 7,
        "display_server": display,
        "path": path,
        "container": "dock",
        "outlier_factor": 1.5,
        "root_render_margin": 0.05,
        "schedule": schedule,
    }
    if not legacy:
        rule["min_samples"] = 1000
        rule["noninferiority"] = {"margins": MARGINS, "confidence": 0.95, "resamples": 400}
        rule["page_frames_to_window"] = 0
    (out / "rule.json").write_text(json.dumps(rule))
    return verdict.judge(out)


class Verdict(unittest.TestCase):
    def setUp(self):
        self.root = tempfile.mkdtemp()

    def test_a_path_drawn_from_the_control_distribution_is_shown_non_inferior(self):
        result = campaign(self.root, "same")
        self.assertEqual(result["decision"], "no_regression", result.get("noninferiority"))
        self.assertTrue(all(entry["non_inferior"] for entry in result["noninferiority"].values()))
        self.assertEqual(len(result["shift_function"]), 9)

    def test_a_path_fifteen_percent_slower_is_not_shown_non_inferior_on_the_median(self):
        result = campaign(self.root, "slower", scale=1.15)
        self.assertEqual(result["decision"], "regression")
        self.assertFalse(result["noninferiority"]["median"]["non_inferior"])

    def test_a_heavier_tail_alone_fails_the_ninety_ninth_percentile(self):
        result = campaign(self.root, "tail", tail=1.6)
        self.assertEqual(result["decision"], "regression")
        self.assertTrue(result["noninferiority"]["median"]["non_inferior"])
        self.assertFalse(result["noninferiority"]["p99"]["non_inferior"])

    def test_a_page_frame_reaching_a_wayland_window_is_a_regression(self):
        result = campaign(self.root, "frames", page_frames=3)
        self.assertEqual(result["decision"], "regression")
        self.assertEqual(len(result["page_frames_reached_the_window"]), 9)

    def test_page_frames_are_not_judged_on_an_x11_window(self):
        result = campaign(self.root, "x11", display="x11", page_frames=900, root_renders=48.0, composition="window")
        self.assertEqual(result["decision"], "no_regression")
        self.assertNotIn("page_frames_reached_the_window", result)
        self.assertNotIn("over_root_renders", result)

    def test_root_renders_above_the_ceiling_are_a_regression_on_wayland(self):
        result = campaign(self.root, "renders", root_renders=47.0)
        self.assertEqual(result["decision"], "regression")
        self.assertEqual(len(result["over_root_renders"]), 9)

    def test_a_run_short_of_samples_invalidates_the_campaign(self):
        result = campaign(self.root, "short", samples=400)
        self.assertEqual(result["decision"], "invalid")

    def test_a_cpu_run_left_in_the_window_on_wayland_invalidates_the_campaign(self):
        result = campaign(self.root, "window", path="cpu", composition="window")
        self.assertEqual(result["decision"], "invalid")

    def test_a_rule_registered_before_non_inferiority_is_judged_by_its_own_rule(self):
        result = campaign(self.root, "legacy", legacy=True, samples=400)
        self.assertIn(result["decision"], ("regression", "no_regression"))
        self.assertIn("control_largest_median_ms", result)
        self.assertNotIn("noninferiority", result)


if __name__ == "__main__":
    unittest.main()
