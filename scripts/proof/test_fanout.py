"""Tests for the fan-out planner. Run: python3 -m unittest discover -s scripts/proof"""

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import fanout  # noqa: E402
import kit  # noqa: E402


class OwnRunTest(unittest.TestCase):
    def test_only_the_run_with_this_marker_is_followed(self):
        runs = [
            {"name": "Proof kit", "display_title": "Proof kit #12 fanout-aaaa", "created_at": "2026-12-01T10:00:01Z"},
            {"name": "Proof kit", "display_title": "Proof kit #34 fanout-bbbb", "created_at": "2026-12-01T10:00:00Z"},
            {"name": "Prebuilt binaries", "display_title": "x fanout-aaaa", "created_at": "2026-12-01T09:59:00Z"},
        ]
        self.assertEqual(fanout.own_run(runs, "fanout-aaaa")["display_title"], "Proof kit #12 fanout-aaaa")
        self.assertIsNone(fanout.own_run(runs, "fanout-cccc"))
        self.assertIsNone(fanout.own_run(runs, "aaaa"))


class SharesTest(unittest.TestCase):
    def test_rows_spread_over_the_minis_and_follow_the_area(self):
        plan = {"rows": {"kit": [{"id": "recording.mini", "area": "recording"},
                                 {"id": "playback.gpu-mini", "area": "playback"}]}}
        shares = fanout.mini_shares(plan, 3)
        self.assertEqual(len(shares), 3)
        self.assertEqual(sorted(r for s in shares for r in s), sorted(
            fanout.MINI_ROWS["recording.mini"] + fanout.MINI_ROWS["playback.gpu-mini"]))
        self.assertEqual(fanout.mini_shares(plan, 3, "playback"), [["playback.reference"], ["playback.zoom"]])
        self.assertEqual(fanout.mini_shares(plan, 0), [])



class SelectRowsTest(unittest.TestCase):
    def test_auto_runs_the_rows_the_map_chose(self):
        import impact
        plan = impact.ImpactMap.load().plan(["apps/desktop-gpui/src/store.rs"])
        self.assertEqual(kit.select_rows(plan, plan["areas"]), ["playback.reference"])
        self.assertEqual(kit.select_rows(None, ["playback"]), ["playback.reference", "playback.zoom"])


class OwnRunsTest(unittest.TestCase):
    def test_a_forks_run_is_not_evidence(self):
        runs = {"workflow_runs": [
            {"id": 1, "repository": {"id": 7}, "head_repository": {"id": 7}},
            {"id": 2, "repository": {"id": 7}, "head_repository": {"id": 9}},
            {"id": 3, "repository": {"id": 7}},
        ]}
        self.assertEqual([r["id"] for r in kit.own_runs(runs)], [1])
        self.assertEqual(kit.own_runs(None), [])


class KeepMeasuredTest(unittest.TestCase):
    def test_measured_rows_join_the_cache_only_with_the_same_definitions(self):
        import json
        import tempfile
        with tempfile.TemporaryDirectory() as tmp:
            local, fresh = Path(tmp) / "cache" / "k-m.json", Path(tmp) / "fresh.json"
            fresh.write_text(json.dumps({"definitions": "d1", "rows": {"export.reference": {"m": 1}}}))
            kit.keep_measured(local, fresh, "d1")
            self.assertEqual(set(json.loads(local.read_text())["rows"]), {"export.reference"})
            fresh.write_text(json.dumps({"definitions": "d1", "rows": {"playback.zoom": {"m": 2}}}))
            kit.keep_measured(local, fresh, "d1")
            self.assertEqual(set(json.loads(local.read_text())["rows"]), {"export.reference", "playback.zoom"})
            local.write_text(json.dumps({"definitions": "old", "rows": {"stale.row": {}}}))
            kit.keep_measured(local, fresh, "d1")
            self.assertEqual(set(json.loads(local.read_text())["rows"]), {"playback.zoom"})


class ColdBaseTest(unittest.TestCase):
    def test_rows_this_machine_cannot_run_are_reported_not_crashed(self):
        import json
        import tempfile
        import types
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            reference = tmp / "fixtures" / kit.fixtures.REFERENCE
            reference.mkdir(parents=True)
            (reference / "project-config.json").write_text(json.dumps(
                {"timeline": {"segments": [{"start": 0.0, "end": 10.0, "timescale": 1.0, "recordingSegment": 0}]}}))
            for bins in ("base", "head"):
                (tmp / bins / "bin").mkdir(parents=True)
            args = types.SimpleNamespace(fixtures=str(tmp / "fixtures"), machine="test-box", reps=1, have="",
                                         work=str(tmp / "work"), cache=str(tmp / "cache"), control=1,
                                         expect_change="", timing_rows="", no_golden=False, fixed_reps=True)
            code, table = kit.prove_machine_rows(args, ["recording.studio"], str(tmp / "base"), str(tmp / "head"),
                                                 "key", "0" * 40, tmp / "out" / "rows")
            self.assertNotEqual(code, 0)
            self.assertIn("NOT RUN", table)
            self.assertFalse((tmp / "out" / "measured-baseline").exists())


if __name__ == "__main__":
    unittest.main()
