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


def pull_request_paths(workflow_text):
    lines = workflow_text.splitlines()
    out, inside, in_paths = [], False, False
    for line in lines:
        stripped = line.strip()
        if line.startswith("  pull_request:"):
            inside = True
            continue
        if inside and line.startswith("  ") and not line.startswith("    "):
            break
        if inside and stripped == "paths:":
            in_paths = True
            continue
        if in_paths:
            if stripped.startswith("- "):
                out.append(stripped[2:].strip().strip('"').strip("'"))
            elif stripped:
                in_paths = False
    return out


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

    def test_ci_rows_only_where_their_workflow_starts(self):
        """A rule may name a CI row only for paths that row's workflow is
        filtered to, or the plan would tell reviewers to read a run that never
        happened."""
        workflows = HERE.parents[1] / ".github" / "workflows"
        if not workflows.is_dir():
            self.skipTest("workflows not checked out")
        filtered = {"ci.meetings": ["meetings-reliability.yml"], "ci.draw-bench": ["gpui-bench.yml", "gpui-app-bench.yml"],
                    "ci.windows-encoder": ["windows-recording-encoder.yml"], "ci.av-sync": ["sync-tests.yml"],
                    "ci.instant": ["instant-reliability.yml"], "ci.linux-desktop": ["linux-desktop-reliability.yml"]}
        for row_id, files in filtered.items():
            patterns = []
            for name in files:
                patterns += pull_request_paths((workflows / name).read_text())
            regexes = [impact.glob_regex(p) for p in patterns]
            for rule, _ in self.map.rules:
                if row_id not in rule["rows"]:
                    continue
                for path in rule["paths"]:
                    sample = path.replace("**", "x/y.rs").replace("*", "z")
                    self.assertTrue(any(r.match(sample) for r in regexes),
                                    "{} lists {} but {} does not start it".format(path, row_id, files))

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

    def test_ui_only_needs_no_timing(self):
        plan = self.plan(["apps/desktop-gpui/src/ui/menu.rs"])
        self.assertEqual(plan["timing_areas"], [])

    def test_renames_count_both_paths(self):
        plan = self.plan(["apps/desktop-gpui/src/meetings/capture.rs", "apps/desktop-gpui/src/meetings/recorder.rs"])
        self.assertIn("box.notes-devices", kit_and_box(plan))

    def test_audio_changes_reach_playback_and_export(self):
        plan = self.plan(["crates/audio/src/lib.rs"])
        self.assertTrue({"export", "playback", "recording"} <= set(plan["areas"]))

    def test_ui_only_needs_screenshots_and_tests(self):
        plan = self.plan(["apps/desktop-gpui/src/ui/menu.rs", "apps/desktop-gpui/locales/en.toml"])
        self.assertEqual(plan["areas"], [])
        self.assertEqual({r["id"] for r in plan["rows"]["box"]}, {"ui.screenshots"})
        self.assertEqual({r["id"] for r in plan["rows"]["ci"]}, {"ci.tests"})

    def test_app_shell_runs_the_app_without_cli_rows(self):
        plan = self.plan(["apps/desktop-gpui/src/store.rs", "apps/desktop-gpui/src/tray/menu.rs",
                          "apps/desktop-gpui/src/automation.rs"])
        self.assertEqual(plan["unmapped"], [])
        self.assertEqual({r["id"] for r in plan["rows"]["kit"]}, {"playback.reference"})
        self.assertEqual(plan["timing_areas"], [])

    def test_camera_effects_render_in_playback_and_export(self):
        rows = kit_and_box(self.plan(["crates/camera-effects/src/blur_pipeline.rs"]))
        self.assertTrue({"export.reference", "playback.reference", "golden.frames"} <= rows)

    def test_media_info_keeps_the_engine_rows(self):
        rows = kit_and_box(self.plan(["crates/media-info/src/lib.rs"]))
        self.assertTrue({"export.reference", "playback.reference", "recording.studio", "golden.frames"} <= rows)

    def test_gpu_adapter_choice_needs_both_windows_boxes(self):
        rows = kit_and_box(self.plan(["crates/d3d-adapter/src/lib.rs"]))
        self.assertTrue({"box.windows-gpu", "box.no-gpu"} <= rows)

    def test_system_audio_needs_recording_and_notes(self):
        rows = kit_and_box(self.plan(["crates/scap-cpal/src/lib.rs"]))
        self.assertTrue({"recording.studio", "notes.scripted", "box.device-unplug"} <= rows)

    def test_windows_encoder_ci_only_where_it_runs(self):
        plan = self.plan(["crates/scap-direct3d/src/lib.rs"])
        self.assertNotIn("ci.windows-encoder", {r["id"] for r in plan["rows"]["ci"]})
        self.assertIn("box.windows-gpu", {r["id"] for r in plan["rows"]["box"]})

    def test_mic_recovery_needs_the_device_rows(self):
        plan = self.plan(["apps/desktop-gpui/src/meetings/mic_watch.rs"])
        self.assertIn("box.notes-devices", {r["id"] for r in plan["rows"]["box"]})

    def test_draw_cadence_code_times_playback(self):
        plan = self.plan(["apps/desktop-gpui/src/platform/macos_occlusion.rs"])
        self.assertEqual({r["id"] for r in plan["rows"]["kit"]}, {"playback.reference"})
        self.assertEqual(plan["timing_areas"], ["playback"])

    def test_capture_overlays_need_no_kit_rows(self):
        plan = self.plan(["apps/desktop-gpui/src/target_overlay.rs", "apps/desktop-gpui/src/screenshot_editor.rs",
                          "apps/desktop-gpui/src/picker_ui_benchmark.rs"])
        self.assertEqual(plan["unmapped"], [])
        self.assertEqual(plan["rows"]["kit"], [])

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
        # Project code runs inside the render loop (frame mapping), so speed is checked too.
        self.assertIn("export", plan["timing_areas"])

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
