"""Tests for the proof envelope and compare logic. Run: python3 -m unittest discover -s scripts/proof"""

import copy
import json
import random
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import fixtures  # noqa: E402
import proof  # noqa: E402
import rows as rowlib  # noqa: E402
import stats  # noqa: E402


class StatsTest(unittest.TestCase):
    def test_envelope_takes_the_widest_noise(self):
        s = stats.summarize_perf([10.0, 10.2, 9.9], [10.6, 10.5, 10.7])
        self.assertGreater(s["envelope_pct"], 4.0)
        self.assertEqual(stats.summarize_perf([5.0] * 3, [5.0] * 3)["envelope_pct"], stats.FLOOR_PCT)

    def test_regression_needs_the_median_outside_and_most_reps_worse(self):
        self.assertEqual(stats.verdict_perf("lower", 10.0, [12.0, 12.1, 11.9], 5.0)[0], "REGRESSION")
        self.assertEqual(stats.verdict_perf("lower", 10.0, [10.2, 10.1, 9.9], 5.0)[0], "SAME")
        self.assertEqual(stats.verdict_perf("higher", 60.0, [50.0, 51.0, 49.0], 2.0)[0], "REGRESSION")
        self.assertEqual(stats.verdict_perf("lower", 10.0, [8.0, 8.1, 7.9], 5.0)[0], "IMPROVED")

    def test_exact_metrics(self):
        base = stats.summarize_exact(["abc", "abc"], ["abc"])
        self.assertTrue(base["deterministic"])
        self.assertEqual(stats.verdict_exact(base, ["abc", "abc"]), "SAME")
        self.assertEqual(stats.verdict_exact(base, ["abd"]), "CHANGED")
        noisy = stats.summarize_exact(["a"], ["b"])
        self.assertFalse(noisy["deterministic"])
        self.assertEqual(stats.verdict_exact(noisy, ["c"]), "SAME (nondeterministic here)")

    def test_noisy_metrics_do_not_gate(self):
        self.assertTrue(stats.precise({"kind": "lower", "envelope_pct": 2.0}))
        self.assertFalse(stats.precise({"kind": "lower", "envelope_pct": 30.0}))
        self.assertFalse(stats.precise({"kind": "equal"}))

    def test_drift(self):
        base = stats.summarize_perf([10.0, 10.1], [10.0, 9.9])
        self.assertFalse(stats.drifted([10.05], base))
        self.assertTrue(stats.drifted([13.0, 13.2], base))


def fake_row(speed):
    """A row whose wall time is speed[bins] with a little noise, and a fixed checksum."""
    rng = random.Random(1)

    def run(ctx, bins, rep_dir):
        name = Path(bins).name
        # proof.py's own A/A copy of the base ("bins-aa") runs at the base's speed.
        wall = speed.get(name, speed["base"])
        return {"exit": 0, "sha": "s-" + ("base" if name == "bins-aa" else name.split("-")[0]),
                "wall_s": wall * rng.uniform(0.99, 1.01)}
    return rowlib.Row("fake.row", "fake", [], {"exit": "equal", "sha": "equal", "wall_s": "lower"}, run)


class CompareTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.ctx = proof.Context({}, self.tmp.name)
        self.base = str(Path(self.tmp.name) / "base")
        self.base_aa = str(Path(self.tmp.name) / "base-aa")
        for name in ("base", "base-aa", "base2", "head"):
            (Path(self.tmp.name) / name).mkdir()

    def tearDown(self):
        self.tmp.cleanup()

    def stored(self, row):
        res = proof.interleave(self.ctx, row, {"A": self.base, "B": self.base_aa}, 4, "s")
        return {"metrics": stats.summarize_row(row.metrics, res["A"], res["B"])}

    def test_same_head_passes_on_the_stored_baseline(self):
        row = fake_row({"base": 10.0, "base-aa": 10.0, "head": 10.0})
        result = proof.compare_row(self.ctx, row, self.base, str(Path(self.tmp.name) / "head"), self.stored(row), 4, 2, set())
        self.assertEqual(result["mode"], "stored")
        self.assertEqual(result["failed"], ["sha"])  # head's checksum is "s-head"

    def test_slow_head_fails(self):
        head = str(Path(self.tmp.name) / "base2")
        row = fake_row({"base": 10.0, "base-aa": 10.0, "base2": 13.0})
        result = proof.compare_row(self.ctx, row, self.base, head, self.stored(row), 4, 2, {"fake.row.sha"})
        self.assertEqual(result["mode"], "stored")
        self.assertEqual(result["failed"], ["wall_s"])

    def test_a_busier_machine_within_the_envelope_is_not_a_regression(self):
        # Stored main at 10.0; today main and head both run about 9% slower:
        # inside the envelope for main (no drift), outside it for the head
        # against the stored value. The control reps say it is the machine.
        speed = {"base": 10.0, "base-aa": 10.0, "head": 10.0}
        row = fake_row(speed)
        stored = self.stored(row)
        stored["metrics"]["wall_s"]["envelope_pct"] = 9.5
        speed["base"] = 10.85
        speed["head"] = 11.0
        result = proof.compare_row(self.ctx, row, self.base, str(Path(self.tmp.name) / "head"), stored, 4, 2, {"fake.row.sha"})
        self.assertEqual(result["mode"], "stored")
        self.assertNotIn("wall_s", result["failed"])

    def test_a_broken_base_fails_instead_of_passing(self):
        def run(ctx, bins, rep_dir):
            if Path(bins).name in ("base", "bins-aa"):
                raise RuntimeError("base crashed")
            return {"exit": 0, "wall_s": 10.0}
        row = rowlib.Row("broken.base", "", [], {"exit": "equal", "wall_s": "lower"}, run)
        result = proof.compare_row(self.ctx, row, self.base, str(Path(self.tmp.name) / "head"), None, 3, 2, set())
        self.assertIn("base", result["failed"])

    def test_a_metric_the_head_did_not_measure_fails(self):
        speed = {"base": 10.0, "base-aa": 10.0, "head": 10.0}
        row = fake_row(speed)
        stored = self.stored(row)

        def run(ctx, bins, rep_dir):
            values = {"exit": 0, "sha": "s-base", "wall_s": 10.0}
            if Path(bins).name == "head":
                values.pop("wall_s")
            return values
        row.run = run
        result = proof.compare_row(self.ctx, row, self.base, str(Path(self.tmp.name) / "head"), stored, 4, 2, set())
        self.assertIn("wall_s", result["failed"])

    def test_drifted_machine_remeasures_the_base(self):
        speed = {"base": 10.0, "base-aa": 10.0, "head": 10.0}
        row = fake_row(speed)
        stored = self.stored(row)
        speed["base"] = speed["head"] = 14.0  # the machine got slower for both
        result = proof.compare_row(self.ctx, row, self.base, str(Path(self.tmp.name) / "head"), stored, 4, 2, {"fake.row.sha"})
        self.assertTrue(result["mode"].startswith("drifted"))
        self.assertEqual(result["failed"], [])

    def test_no_baseline_measures_both(self):
        row = fake_row({"base": 10.0, "head": 10.0})
        result = proof.compare_row(self.ctx, row, self.base, str(Path(self.tmp.name) / "head"), None, 5, 2, {"fake.row.sha"})
        self.assertEqual(result["mode"], "no baseline")
        self.assertEqual(result["failed"], [])


class SequentialTest(unittest.TestCase):
    """At this week's noise (per-rep CV about 2%, envelopes 3-6% on hosted
    Macs), early stopping must keep false alarms rare and catch clear
    regressions, with fewer reps than the fixed 8."""

    def simulate(self, true_change_pct, cv_pct=2.0, envelope=4.0, trials=400, seed=7):
        rng = random.Random(seed)
        reps, verdicts = [], []
        for _ in range(trials):
            values = []
            verdict = None
            while verdict is None:
                values.append(10.0 * (1 + true_change_pct / 100) * (1 + rng.gauss(0, cv_pct / 100)))
                verdict, _ = stats.sequential_decision("lower", 10.0, values, envelope, max_reps=8)
            reps.append(len(values))
            verdicts.append(verdict)
        return sum(reps) / len(reps), verdicts

    def test_no_change_stops_early_and_rarely_alarms(self):
        mean, verdicts = self.simulate(0.0)
        print("no change: mean reps {:.2f} of 8, false alarms {}".format(mean, verdicts.count("REGRESSION")))
        self.assertLess(mean, 5.0)
        self.assertLessEqual(verdicts.count("REGRESSION"), 4)  # at most 1% of 400

    def test_clear_regression_is_caught_fast(self):
        mean, verdicts = self.simulate(20.0)
        print("+20%: mean reps {:.2f}, caught {}/400".format(mean, verdicts.count("REGRESSION")))
        self.assertEqual(verdicts.count("REGRESSION"), 400)
        self.assertLess(mean, 4.0)

    def test_close_cases_take_more_reps(self):
        mean_close, _ = self.simulate(4.0)
        mean_none, _ = self.simulate(0.0)
        print("+4% (at the envelope): mean reps {:.2f}".format(mean_close))
        self.assertGreater(mean_close, mean_none)


class NotesCompareTest(unittest.TestCase):
    def test_missing_cases_and_failed_checks_fail(self):
        import notes_rows
        with tempfile.TemporaryDirectory() as tmp:
            baseline = Path(tmp) / "baseline.json"
            baseline.write_text(json.dumps({"runs": ["1"], "rows": {
                "notes.linux.local": {"metrics": {}}, "notes.linux.cloud": {"metrics": {}}}}))
            run = Path(tmp) / "run"
            (run / "local").mkdir(parents=True)
            (run / "local" / "check.txt").write_text("PASS summary written\n")
            self.assertEqual(notes_rows.main(["compare", "--baseline", str(baseline), "--run", str(run),
                                              "--platform", "linux"]), 1)
            (run / "cloud").mkdir()
            (run / "cloud" / "check.txt").write_text("PASS ok\n")
            self.assertEqual(notes_rows.main(["compare", "--baseline", str(baseline), "--run", str(run),
                                              "--platform", "linux"]), 0)
            (run / "new").mkdir()
            (run / "new" / "check.txt").write_text("FAIL words lost under 10% 40\n")
            self.assertEqual(notes_rows.main(["compare", "--baseline", str(baseline), "--run", str(run),
                                              "--platform", "linux"]), 1)


class ScreenFramesTest(unittest.TestCase):
    def test_breakdown_and_plain_count(self):
        event = {"screenFrames": {"written": 594, "lostInCapture": 3, "displayed": 597}}
        self.assertEqual(rowlib.screen_frames(event), (594, 3))
        self.assertEqual(rowlib.screen_frames({"screenFrames": 600}), (600, None))
        self.assertEqual(rowlib.screen_frames(None), (None, None))


class DisplayTagTest(unittest.TestCase):
    def test_modes_parse_with_and_without_refresh(self):
        import measure
        m = measure.DISPLAY_RE.search("1920 x 1080 @ 120.00Hz")
        self.assertEqual((m.group(1), m.group(2), m.group(3)), ("1920", "1080", "120.00"))
        m = measure.DISPLAY_RE.search("3840 x 2160 (2160p/4K UHD 1 - Ultra High Definition)")
        self.assertEqual((m.group(1), m.group(2), m.group(3)), ("3840", "2160", None))


class FixturesTest(unittest.TestCase):
    def test_presets_are_deterministic(self):
        config = {"timeline": {"segments": [{"recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 16.6}]}}
        a = fixtures.apply_preset(copy.deepcopy(config), "edited", random.Random(fixtures.SEED))
        b = fixtures.apply_preset(copy.deepcopy(config), "edited", random.Random(fixtures.SEED))
        self.assertEqual(a, b)
        self.assertTrue(a["timeline"]["zoomSegments"])
        self.assertTrue(a["timeline"]["captionSegments"])

    def test_every_row_declares_known_needs_and_kinds(self):
        for row in rowlib.ROWS.values():
            self.assertLessEqual(row.needs, {"display", "screen-capture", "gpu-counter", "audio-device", "ffmpeg", "high-refresh"}, row.id)
            for kind in row.metrics.values():
                self.assertIn(kind, ("lower", "higher", "equal"), row.id)


if __name__ == "__main__":
    unittest.main()
