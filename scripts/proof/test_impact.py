"""Tests for the impact map. Run: python3 -m unittest discover -s scripts/proof

The week-prs.json cases are real pull requests from the 0.6.4 week; the
expectations are the rows their proofs actually needed (and the rows that ran
on them without being able to see the change)."""

import json
import sys
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import impact  # noqa: E402

WEEK = json.loads((HERE / "testdata" / "week-prs.json").read_text())


def kit_and_box(plan):
    return {r["id"] for r in plan["rows"]["kit"]} | {r["id"] for r in plan["rows"]["box"]}


class MapTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.map = impact.ImpactMap.load()

    def plan(self, files):
        return self.map.plan(files)

    def test_every_rule_names_known_rows(self):
        for rule, _ in self.map.rules:
            for row in rule["rows"]:
                self.assertIn(row, self.map.rows, rule["paths"])
        for row in self.map.fallback["rows"]:
            self.assertIn(row, self.map.rows)
        for row_id, spec in self.map.rows.items():
            self.assertIn(spec["how"], ("kit", "ci", "box"), row_id)
            if spec["how"] == "kit":
                self.assertIn(spec["area"], ("export", "playback", "recording", "notes", "render"), row_id)

    def test_globs(self):
        r = impact.glob_regex("apps/desktop-gpui/src/editor*.rs")
        self.assertTrue(r.match("apps/desktop-gpui/src/editor_window.rs"))
        self.assertFalse(r.match("apps/desktop-gpui/src/editor_window/mod.rs"))
        self.assertTrue(impact.glob_regex("crates/**").match("crates/a/b/c.rs"))
        self.assertTrue(impact.glob_regex("**/*.md").match("README.md"))
        self.assertTrue(impact.glob_regex("**/*.md").match("crates/a/README.md"))

    def test_rendering_needs_export_frames_and_playback_gpu(self):
        rows = kit_and_box(self.plan(["crates/rendering/src/composite_frame.rs"]))
        self.assertTrue({"export.reference", "export.zoom", "playback.gpu-mini", "box.no-gpu"} <= rows)
        self.assertNotIn("notes.scripted", rows)
        self.assertNotIn("recording.studio", rows)

    def test_notes_needs_notes_rows_only(self):
        plan = self.plan(["apps/desktop-gpui/src/meetings/engine.rs"])
        self.assertEqual(plan["areas"], ["notes"])

    def test_recording_needs_stop_rows(self):
        plan = self.plan(["crates/recording/src/studio_recording.rs"])
        self.assertIn("recording", plan["areas"])
        self.assertIn("box.windows-gpu", kit_and_box(plan))
        self.assertNotIn("notes", plan["areas"])

    def test_ui_only_needs_screenshots_and_tests(self):
        plan = self.plan(["apps/desktop-gpui/src/ui/menu.rs", "apps/desktop-gpui/locales/en.toml"])
        self.assertEqual(plan["areas"], [])
        self.assertEqual({r["id"] for r in plan["rows"]["box"]}, {"ui.screenshots"})
        self.assertEqual({r["id"] for r in plan["rows"]["ci"]}, {"ci.tests"})

    def test_web_and_docs_need_no_desktop_rows(self):
        plan = self.plan(["apps/web/app/page.tsx", "docs/x.md", ".github/workflows/ci.yml"])
        self.assertEqual(plan["areas"], [])
        self.assertEqual(plan["rows"]["kit"], [])

    def test_unmapped_desktop_file_gets_the_fallback(self):
        plan = self.plan(["crates/some-new-crate/src/lib.rs"])
        self.assertEqual(plan["unmapped"], ["crates/some-new-crate/src/lib.rs"])
        self.assertTrue({"export", "playback", "recording"} <= set(plan["areas"]))

    def test_week_4711_decode_fallback(self):
        plan = self.plan(WEEK["4711"]["files"])
        self.assertEqual(plan["unmapped"], [])
        self.assertIn("export", plan["areas"])
        self.assertNotIn("notes", plan["areas"])
        self.assertNotIn("recording", plan["areas"])

    def test_week_4717_backup_mic(self):
        plan = self.plan(WEEK["4717"]["files"])
        self.assertEqual(plan["unmapped"], [])
        self.assertEqual(plan["areas"], ["notes"])
        self.assertIn("box.notes-devices", kit_and_box(plan))

    def test_week_4572_project_config(self):
        plan = self.plan(WEEK["4572"]["files"])
        self.assertEqual(set(plan["areas"]), {"export", "playback", "render"})
        # A project-config change cannot change speed: golden outputs only.
        self.assertEqual(plan["timing_areas"], [])

    def test_rendering_change_keeps_timing(self):
        plan = self.plan(["crates/rendering/src/composite_frame.rs"])
        self.assertIn("export", plan["timing_areas"])

    def test_week_4666_nvenc(self):
        plan = self.plan(WEEK["4666"]["files"])
        self.assertIn("recording", plan["areas"])
        self.assertIn("box.windows-gpu", kit_and_box(plan))
        self.assertNotIn("notes", plan["areas"])

    def test_week_prs_print(self):
        for number, pr in sorted(WEEK.items()):
            plan = self.plan(pr["files"])
            print("#{} {}: areas {} box {} unmapped {}".format(
                number, pr["title"][:50], plan["areas"], sorted(r["id"] for r in plan["rows"]["box"]), plan["unmapped"][:3]))


if __name__ == "__main__":
    unittest.main()
