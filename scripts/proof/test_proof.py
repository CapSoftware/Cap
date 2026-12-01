"""Tests for the proof envelope and compare logic. Run: python3 -m unittest discover -s scripts/proof"""

import copy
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
            self.assertLessEqual(row.needs, {"display", "screen-capture", "gpu-counter", "audio-device", "ffmpeg"}, row.id)
            for kind in row.metrics.values():
                self.assertIn(kind, ("lower", "higher", "equal"), row.id)


if __name__ == "__main__":
    unittest.main()
