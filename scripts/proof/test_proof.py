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


class PlaybackMetricsTest(unittest.TestCase):
    def test_distinct_painted_frames_can_regress_while_delivery_holds(self):
        line = ("playback fps=60.0 frames=1800 dropped=0 (rendered=1800 rendered_fps=60.0 "
                "paints=1900 convert_avg=123us over 30.00s painted_frames=537 paint_submitted_fps=17.9)")
        measured = rowlib.playback_metrics(line)
        self.assertEqual(measured, {"fps": 60.0, "dropped": 0, "paint_submitted_fps": 17.9})
        row = rowlib.ROWS["playback.reference"]
        baseline = [dict(measured, paint_submitted_fps=58.0)] * 3
        summary = stats.summarize_row(row.metrics, baseline, baseline)
        self.assertEqual(proof.judge(row, summary, [measured] * 3, [], [], set())[1], ["paint_submitted_fps"])

    def test_older_reports_do_not_borrow_paint_rates_from_other_samples(self):
        log = ("playback fps=59.1 frames=1773 dropped=6 (paints=700)\n"
               "playback fps=60.0 frames=1800 dropped=0 (paint_submitted_fps=58.0)")
        self.assertEqual(rowlib.playback_metrics(log), {"fps": 59.1, "dropped": 6})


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


METRICS = {"exit": "equal", "sha": "equal", "wall_s": "lower"}
ROW = rowlib.Row("fake.row", "", [], METRICS, None)


def reps(wall, sha="s-base", n=4, spread=0.01):
    """Measured reps as a row returns them: wall times spread evenly around `wall`."""
    steps = [-spread, -spread / 3, spread / 3, spread][:n] if n <= 4 else [spread * (2 * i / (n - 1) - 1) for i in range(n)]
    return [{"exit": 0, "sha": sha, "wall_s": wall * (1 + s)} for s in steps]


def stored_baseline(wall=10.0):
    return {"metrics": stats.summarize_row(METRICS, reps(wall), reps(wall))}


class CompareTest(unittest.TestCase):
    def test_same_head_passes_on_the_stored_baseline(self):
        stored = stored_baseline()
        lines, failed, errors = proof.judge(ROW, stored["metrics"], reps(10.0), reps(10.0, n=2), reps(10.0, n=2), set())
        self.assertEqual(failed, [])
        self.assertEqual(errors, [])
        self.assertEqual({line[4] for line in lines}, {"SAME"})

    def test_a_changed_checksum_fails_unless_expected(self):
        stored = stored_baseline()
        head = reps(10.0, sha="s-head")
        self.assertEqual(proof.judge(ROW, stored["metrics"], head, [], reps(10.0), set())[1], ["sha"])
        self.assertEqual(proof.judge(ROW, stored["metrics"], head, [], reps(10.0), {"fake.row.sha"})[1], [])

    def test_slow_head_fails(self):
        stored = stored_baseline()
        failed = proof.judge(ROW, stored["metrics"], reps(13.0), reps(10.0, n=2), reps(10.0, n=2), set())[1]
        self.assertEqual(failed, ["wall_s"])

    def test_a_busier_machine_within_the_envelope_is_not_a_regression(self):
        # Stored main at 10.0; today main and head both run about 9% slower:
        # inside the envelope for main (no drift), outside it for the head
        # against the stored value. The control reps say it is the machine.
        stored = stored_baseline()
        stored["metrics"]["wall_s"]["envelope_pct"] = 9.5
        control = reps(10.85, n=2)
        self.assertEqual(proof.drift_moved(ROW, stored, control), [])
        lines, failed, _ = proof.judge(ROW, stored["metrics"], reps(11.0), control, control, set())
        self.assertNotIn("wall_s", failed)
        self.assertEqual(next(line[4] for line in lines if line[0] == "wall_s"), "WATCH")

    def test_a_broken_base_fails_instead_of_passing(self):
        broken = [{"error": "base crashed"}] * 3
        summary = proof.fresh_summary(ROW, broken, broken, reps(10.0, n=3), None)
        lines, failed, errors = proof.judge(ROW, summary, reps(10.0, n=3), [], broken + broken, set())
        self.assertIn("base", failed)
        self.assertIn("main: base crashed", errors)

    def test_a_metric_the_head_did_not_measure_fails(self):
        stored = stored_baseline()
        head = [{k: v for k, v in r.items() if k != "wall_s"} for r in reps(10.0)]
        lines, failed, _ = proof.judge(ROW, stored["metrics"], head, [], reps(10.0), set())
        self.assertIn("wall_s", failed)
        self.assertTrue(next(line[4] for line in lines if line[0] == "wall_s").startswith("INCOMPLETE"))

    def test_drifted_machine_is_detected_and_judged_on_fresh_reps(self):
        stored = stored_baseline()
        self.assertEqual(proof.drift_moved(ROW, stored, reps(14.0, n=2)), ["wall_s"])
        self.assertEqual(proof.drift_moved(ROW, stored, reps(10.0, n=2, sha="other")), ["sha"])
        summary = proof.fresh_summary(ROW, reps(14.0), [], reps(14.0), stored)
        self.assertEqual(proof.judge(ROW, summary, reps(14.0), [], reps(14.0), set())[1], [])

    def test_no_baseline_widens_the_envelope_to_the_measured_spread(self):
        base, aa, head = reps(10.0, n=5, spread=0.04), reps(10.0, n=5, spread=0.04), reps(10.1, n=5, spread=0.04)
        summary = proof.fresh_summary(ROW, base, aa, head, None)
        self.assertGreaterEqual(summary["wall_s"]["envelope_pct"], 8.0)
        self.assertEqual(proof.judge(ROW, summary, head, [], base + aa, set())[1], [])

    def test_golden_needs_identical_outputs(self):
        stored = stored_baseline()
        self.assertEqual(proof.judge_golden(ROW, stored, reps(99.0, n=1), set())[1], [])
        self.assertEqual(proof.judge_golden(ROW, stored, reps(10.0, n=1, sha="x"), set())[1], ["sha"])

    def test_a_frame_row_without_a_frame_check_is_incomplete(self):
        row = rowlib.Row("export.x", "", [], {"frames_sha": "equal", "wall_s": "lower"}, None,
                         require_any=("frames_sha",))
        summary = stats.summarize_row(row.metrics, [{"frames_sha": "a", "wall_s": 1.0}], [{"frames_sha": "b", "wall_s": 1.0}])
        lines, failed, _ = proof.judge(row, summary, [{"frames_sha": "c", "wall_s": 1.0}] * 3, [], [], set())
        proof.require_incomplete(row, lines, failed)
        self.assertIn("frames", failed)

    def test_psnr_against_main_now_is_a_frame_check(self):
        row = rowlib.Row("export.x", "", [], {"frames_sha": "equal", "wall_s": "lower"}, None,
                         require_any=("frames_sha", "psnr_vs_main_db"))
        summary = stats.summarize_row(row.metrics, [{"frames_sha": "a", "wall_s": 1.0}], [{"frames_sha": "b", "wall_s": 1.0}])
        lines, failed, _ = proof.judge(row, summary, [{"frames_sha": "c", "wall_s": 1.0}] * 3, [], [], set())
        lines.append(("psnr_vs_main_db", ">= 40", "999.0", "encoded file", "SAME"))
        proof.require_incomplete(row, lines, failed)
        self.assertNotIn("frames", failed)
        lines[-1] = ("psnr_vs_main_db", ">= 40", "31.0", "encoded file", "CHANGED")
        failed.append("psnr_vs_main_db")
        proof.require_incomplete(row, lines, failed)
        self.assertIn("psnr_vs_main_db", failed)


class SegmentOrderTest(unittest.TestCase):
    def test_fragments_join_in_recording_order(self):
        names = ["segment_1000.m4s", "segment_999.m4s", "segment_001.m4s", "segment_010.m4s"]
        self.assertEqual([Path(p).name for p in rowlib.segment_order(names)],
                         ["segment_001.m4s", "segment_010.m4s", "segment_999.m4s", "segment_1000.m4s"])


class NotesCheckTest(unittest.TestCase):
    def test_a_case_without_all_pass_failed(self):
        import notes_rows
        with tempfile.TemporaryDirectory() as tmp:
            case = Path(tmp)
            (case / "check.txt").write_text("PASS indicator shown\nSOME_FAILED\n")
            self.assertEqual(notes_rows.read_case(case)["checks_failed"], 1)
            (case / "check.txt").write_text("")
            self.assertEqual(notes_rows.read_case(case)["checks_failed"], 1)
            (case / "check.txt").write_text("PASS indicator shown\nALL_PASS\n")
            self.assertEqual(notes_rows.read_case(case)["checks_failed"], 0)


class BaseKeyTest(unittest.TestCase):
    def test_the_base_build_key_comes_from_its_manifest(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.assertIsNone(proof.base_build_key(tmp))
            (Path(tmp) / "manifest.json").write_text(json.dumps({"key": "abc"}))
            self.assertEqual(proof.base_build_key(tmp), "abc")


class HostedResourceTest(unittest.TestCase):
    def test_resource_use_is_reported_not_gated_on_hosted_runners(self):
        row = rowlib.Row("playback.x", "", [], {"rss_mb_median": "lower", "fps": "higher"}, None)
        summary = {"rss_mb_median": {"kind": "lower", "median": 430.0, "envelope_pct": 8.0},
                   "fps": {"kind": "higher", "median": 60.0, "envelope_pct": 1.0}}
        head = [{"rss_mb_median": 535.0, "fps": 50.0}] * 3
        lines, failed, _ = proof.judge(row, summary, head, [], [], set(), machine="blacksmith-macos-15-nodisplay")
        self.assertEqual(failed, ["fps"])
        self.assertTrue(any(l[0] == "rss_mb_median" and l[4] == "WATCH" for l in lines))
        self.assertEqual(sorted(proof.judge(row, summary, head, [], [], set(), machine="mini-m4-1920x1080-120hz")[1]),
                         ["fps", "rss_mb_median"])

    def test_a_leak_past_the_hosted_drift_still_fails(self):
        row = rowlib.Row("playback.x", "", [], {"rss_mb_median": "lower"}, None)
        summary = {"rss_mb_median": {"kind": "lower", "median": 430.0, "envelope_pct": 8.0}}
        head = [{"rss_mb_median": 860.0}] * 3
        self.assertEqual(proof.judge(row, summary, head, [], [], set(), machine="blacksmith-macos-15")[1],
                         ["rss_mb_median"])
        self.assertFalse(stats.report_only("drain_ms", "meetings-reliability", 120.0))
        self.assertTrue(stats.report_only("drain_ms", "meetings-reliability", 48.0))

    def test_past_the_bound_fails_even_when_noisy(self):
        row = rowlib.Row("playback.x", "", [], {"rss_mb_median": "lower"}, None)
        summary = {"rss_mb_median": {"kind": "lower", "median": 400.0, "envelope_pct": 12.0}}
        head = [{"rss_mb_median": 1200.0}] * 3
        self.assertEqual(proof.judge(row, summary, head, [], [], set(), machine="blacksmith-macos-15")[1],
                         ["rss_mb_median"])

    def test_past_the_bound_against_main_now_fails(self):
        row = rowlib.Row("export.x", "", [], {"cpu_s": "lower"}, None)
        summary = {"cpu_s": {"kind": "lower", "median": 10.0, "envelope_pct": 8.0}}
        head = [{"cpu_s": 16.0}] * 3
        control = [{"cpu_s": 6.2}, {"cpu_s": 6.4}]
        self.assertEqual(proof.judge(row, summary, head, control, control, set(), machine="blacksmith-macos-15")[1],
                         ["cpu_s"])
        within = [{"cpu_s": 9.8}, {"cpu_s": 10.1}]
        self.assertEqual(proof.judge(row, summary, head, within, within, set(), machine="blacksmith-macos-15")[1], [])

    def test_one_slow_main_rep_does_not_widen_the_bound(self):
        row = rowlib.Row("export.x", "", [], {"cpu_s": "lower"}, None)
        summary = {"cpu_s": {"kind": "lower", "median": 10.0, "envelope_pct": 8.0}}
        control = [{"cpu_s": 10.0}, {"cpu_s": 20.0}]
        head = [{"cpu_s": 21.0}] * 3
        self.assertEqual(proof.judge(row, summary, head, control, control, set(), machine="blacksmith-macos-15")[1],
                         ["cpu_s"])

    def test_main_now_is_the_reference_when_the_runner_drifted(self):
        row = rowlib.Row("playback.x", "", [], {"rss_mb_median": "lower"}, None)
        summary = {"rss_mb_median": {"kind": "lower", "median": 400.0, "envelope_pct": 8.0}}
        control = [{"rss_mb_median": 500.0}, {"rss_mb_median": 500.0}]
        head = [{"rss_mb_median": 650.0}] * 3
        self.assertEqual(proof.judge(row, summary, head, control, control, set(), machine="blacksmith-macos-15")[1], [])


class DisagreeTest(unittest.TestCase):
    def test_regression_main_now_does_not_confirm_is_measured_again(self):
        row = type("Row", (), {"metrics": {"wall_s": "lower"}})()
        stored = {"metrics": {"wall_s": {"kind": "lower", "median": 10.0, "envelope_pct": 5.0}}}
        head = [{"wall_s": v} for v in (10.8, 10.8, 10.9)]
        self.assertEqual(proof.disagree(row, stored, [{"wall_s": 10.35}, {"wall_s": 10.35}], head), ["wall_s"])
        self.assertEqual(proof.disagree(row, stored, [{"wall_s": 10.0}, {"wall_s": 10.0}], head), [])
        self.assertEqual(proof.disagree(row, stored, [{"wall_s": 10.35}], [{"wall_s": 10.1}] * 3), [])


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
            (run / "local" / "check.txt").write_text("PASS summary written\nALL_PASS\n")
            self.assertEqual(notes_rows.main(["compare", "--baseline", str(baseline), "--run", str(run),
                                              "--platform", "linux"]), 1)
            (run / "cloud").mkdir()
            (run / "cloud" / "check.txt").write_text("PASS ok\nALL_PASS\n")
            self.assertEqual(notes_rows.main(["compare", "--baseline", str(baseline), "--run", str(run),
                                              "--platform", "linux"]), 0)
            (run / "new").mkdir()
            (run / "new" / "check.txt").write_text("FAIL words lost under 10% 40\nSOME_FAILED\n")
            self.assertEqual(notes_rows.main(["compare", "--baseline", str(baseline), "--run", str(run),
                                              "--platform", "linux"]), 1)

    def test_a_platform_without_main_runs_is_incomplete(self):
        import notes_rows
        with tempfile.TemporaryDirectory() as tmp:
            baseline = Path(tmp) / "baseline.json"
            baseline.write_text(json.dumps({"runs": ["1"], "rows": {"notes.linux.local": {"metrics": {}}}}))
            run = Path(tmp) / "run" / "local"
            run.mkdir(parents=True)
            (run / "check.txt").write_text("PASS ok\nALL_PASS\n")
            self.assertEqual(notes_rows.main(["compare", "--baseline", str(baseline), "--run", str(run.parent),
                                              "--platform", "windows"]), 1)
            (Path(tmp) / "runs").mkdir()
            self.assertEqual(notes_rows.main(["baseline", "--runs", str(Path(tmp) / "runs"),
                                              "--out", str(Path(tmp) / "out.json")]), 1)
            self.assertFalse((Path(tmp) / "out.json").exists())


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
        self.assertTrue(a["captions"]["segments"])
        self.assertTrue(a["captions"]["settings"]["enabled"])
        self.assertTrue(a["captions"]["sourceTimed"])

    def test_every_row_declares_known_needs_and_kinds(self):
        for row in rowlib.ROWS.values():
            self.assertLessEqual(row.needs, {"display", "screen-capture", "gpu-counter", "audio-device", "ffmpeg", "high-refresh"}, row.id)
            for kind in row.metrics.values():
                self.assertIn(kind, ("lower", "higher", "equal"), row.id)


if __name__ == "__main__":
    unittest.main()
