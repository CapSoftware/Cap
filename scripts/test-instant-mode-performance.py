import csv
import importlib.util
import os
import subprocess
import tempfile
import threading
import unittest
from pathlib import Path
from unittest.mock import patch


SPEC = importlib.util.spec_from_file_location(
	"instant_performance", Path(__file__).with_name("instant-mode-performance-macos.py")
)
PERF = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(PERF)


class RecordingConfirmationTests(unittest.TestCase):
	def test_unconfirmed_start_never_returns_an_owned_project(self):
		for output in [
			"no confirmation shown", "ambiguous: copies", "permission: denied", "",
			'{"confirmation":"confirmed","project":"new.cap"}',
			'{"confirmation":"unknown","project":"new.cap","receipt":"token"}',
		]:
			with self.subTest(output=output), self.assertRaises((RuntimeError, ValueError)):
				PERF.finish_link_confirmation("start", self.result(output))

	def test_only_the_owned_start_returns_a_stop_receipt(self):
		result = self.result('{"confirmation":"confirmed","project":"new.cap","receipt":"token"}')
		self.assertEqual(PERF.finish_link_confirmation("start", result), (Path("new.cap"), "token"))
		PERF.finish_link_confirmation("stop", self.result("confirmed\n"))
		with self.assertRaises(RuntimeError):
			PERF.finish_link_confirmation("stop", self.result("confirmed\nextra\n"))

	def test_only_a_single_discovered_process_is_selected(self):
		self.assertEqual(PERF.select_app_pid("1234\n"), 1234)
		with self.assertRaisesRegex(RuntimeError, "not running"):
			PERF.select_app_pid("")
		with self.assertRaisesRegex(RuntimeError, "Specify --app-pid"):
			PERF.select_app_pid("1234\n5678\n")
		self.assertEqual(PERF.find_app_pid(os.getpid()), os.getpid())

	def test_missing_confirmation_helper_refuses_ownership(self):
		with tempfile.TemporaryDirectory() as directory:
			root = Path(directory)
			confirmation = {}
			PERF.send_recording_action(os.getpid(), root / "missing", root, "start", {}, confirmation)
			with self.assertRaisesRegex(RuntimeError, "confirmation helper failed"):
				PERF.finish_link_confirmation("start", confirmation)
			self.assertIsInstance(confirmation["error"], FileNotFoundError)

	def result(self, output):
		confirmation = {}
		thread = threading.Thread(target=confirmation.update, kwargs={"result": output})
		confirmation["thread"] = thread
		thread.start()
		return confirmation


class ProcessMetricsTests(unittest.TestCase):
	def summarize(self, samples, expected_pids=None):
		with tempfile.TemporaryDirectory() as directory:
			path = Path(directory) / "processes.csv"
			with path.open("w", newline="") as handle:
				writer = csv.DictWriter(handle, fieldnames=[
					"sample", "elapsed_s", "pid", "name", "cpu_pct", *sorted(PERF.NUMERIC_COLUMNS)
				])
				writer.writeheader()
				for sample, elapsed, pid, cpu in samples:
					writer.writerow({
						**dict.fromkeys(PERF.NUMERIC_COLUMNS, 0),
						"sample": sample,
						"elapsed_s": elapsed,
						"pid": pid,
						"name": f"process-{pid}",
						"cpu_pct": cpu,
						"user_ns": int(elapsed * cpu * 10_000_000),
						"disk_write_bytes": int(elapsed * 200),
					})
			return PERF.summarize_process_csv(path, 10, expected_pids)

	def test_cpu_includes_the_first_measured_interval(self):
		result = self.summarize([(1, 1, 10, 100), (2, 2, 10, 100)])
		self.assertEqual(result["cpu_average_pct"], 100)
		self.assertEqual(result["cpu_time_seconds"], 2)
		self.assertEqual(result["process_breakdown"][0]["cpu_average_pct"], 100)
		self.assertEqual(result["disk_write_bytes_per_second"], 200)
		self.assertEqual(result["counter_elapsed_seconds"], 1)
		self.assertTrue(result["complete_samples"])

	def test_cpu_weights_unequal_intervals_and_sums_processes(self):
		result = self.summarize([
			(1, 1, 10, 100), (1, 1, 11, 50),
			(2, 3, 10, 25), (2, 3, 11, 50),
		])
		self.assertEqual(result["cpu_average_pct"], 100)
		self.assertEqual(result["cpu_time_seconds"], 3)

	def test_single_sample_has_cpu_but_no_counter_rate(self):
		result = self.summarize([(1, 1, 10, 75)])
		self.assertEqual(result["cpu_average_pct"], 75)
		self.assertIsNone(result["disk_write_bytes_per_second"])

	def test_missing_process_or_sample_cannot_be_complete(self):
		for samples, expected in [
			([(1, 1, 10, 10), (2, 2, 10, 10)], [10, 11]),
			([(1, 1, 10, 10), (3, 3, 10, 10)], [10]),
			([(1, 1, 10, 10), (1, 1, 10, 10)], [10]),
		]:
			with self.subTest(samples=samples):
				self.assertFalse(self.summarize(samples, expected)["complete_samples"])

	def test_incomplete_phases_do_not_enter_comparison_aggregates(self):
		result = PERF.aggregate_runs([{"phases": [
			{"name": "recording", "valid_for_comparison": False,
				"process_metrics": {"cpu_average_pct": 1}, "network": {}},
			{"name": "recording", "valid_for_comparison": True,
				"process_metrics": {"cpu_average_pct": 50}, "network": {}},
		]}])
		self.assertEqual(result["recording"]["cpu_average_pct"]["median"], 50)

	def test_encoder_descendants_are_counted_once(self):
		apps = '\n'.join([
			'1) "cap-desktop" ASN:0x1:', '    pid = 10',
			'2) "cap-desktop Graphics and Media" ASN:0x2:',
			'    bundleID="com.apple.WebKit.GPU"', '    pid = 11',
			'3) "Other App" ASN:0x3:', '    pid = 99',
		])
		processes = '10 1 cap-desktop\n11 10 WebKit\n12 10 cap-muxer\n13 12 helper\n99 1 Other App\n'
		with patch.object(PERF, "run", side_effect=[
			subprocess.CompletedProcess([], 0, stdout=apps),
			subprocess.CompletedProcess([], 0, stdout=processes),
		]):
			pids, roles = PERF.associated_pids(10)
		self.assertEqual(pids, [10, 11, 12, 13])
		self.assertEqual([role["role"] for role in roles], ["app", "webkit-gpu", "child", "child"])


if __name__ == "__main__":
	unittest.main()
