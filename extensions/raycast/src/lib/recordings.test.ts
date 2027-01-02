import { afterEach, describe, expect, test } from "bun:test";
import {
	mkdirSync,
	mkdtempSync,
	rmSync,
	utimesSync,
	writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { isCapShareUrl } from "./macos";
import {
	captureRecordingSnapshot,
	scanRecordings,
	waitForFinishedRecordingLink,
	waitForStopOutcome,
} from "./recordings";

const tempDirs: string[] = [];

function makeTempDir(): string {
	const dir = mkdtempSync(join(tmpdir(), "cap-raycast-recs-"));
	tempDirs.push(dir);
	return dir;
}

function createCapBundle(
	parentDir: string,
	bundleName: string,
	meta: Record<string, unknown>,
	mtimeDate?: Date,
	withOutputVideo = false,
): string {
	const bundlePath = join(parentDir, bundleName);
	mkdirSync(bundlePath, { recursive: true });
	const metaPath = join(bundlePath, "recording-meta.json");
	writeFileSync(metaPath, JSON.stringify(meta));
	if (withOutputVideo) {
		const contentDir = join(bundlePath, "content");
		mkdirSync(contentDir, { recursive: true });
		writeFileSync(join(contentDir, "output.mp4"), "video");
	}
	if (mtimeDate) {
		utimesSync(metaPath, mtimeDate, mtimeDate);
	}
	return bundlePath;
}

afterEach(() => {
	while (tempDirs.length > 0) {
		const dir = tempDirs.pop();
		if (dir) {
			rmSync(dir, { recursive: true, force: true });
		}
	}
});

describe("recordings discovery and post-stop share link detection", () => {
	test("scans .cap bundles across directories, classifies modes, and skips pre-created upload links", () => {
		const dirA = makeTempDir();
		const dirB = makeTempDir();

		createCapBundle(
			dirA,
			"instant-complete.cap",
			{
				pretty_name: "Bug Repro",
				sharing: { id: "vid-1", link: "https://cap.link/abc123" },
				fps: 60,
				sample_rate: 48000,
			},
			new Date("2026-12-20T10:00:00Z"),
			true,
		);

		createCapBundle(
			dirB,
			"studio-single.cap",
			{
				pretty_name: "Single Segment Studio",
				display: { path: "content/display.mp4", fps: 60 },
				sharing: { id: "vid-single", link: "https://cap.so/s/single-1" },
			},
			new Date("2026-12-25T10:00:00Z"),
		);

		createCapBundle(
			dirB,
			"studio-live.cap",
			{
				pretty_name: "Live Studio",
				segments: [{ display: { path: "content/display.mp4", fps: 60 } }],
				status: { status: "InProgress" },
				upload: {
					state: "MultipartUpload",
					pre_created_video: {
						id: "vid-2",
						link: "https://cap.so/s/demo-xyz",
					},
				},
			},
			new Date("2026-12-26T18:00:00Z"),
		);

		const brokenPath = join(dirA, "broken.cap");
		mkdirSync(brokenPath, { recursive: true });
		writeFileSync(join(brokenPath, "recording-meta.json"), "{corrupt");

		const results = scanRecordings([dirA, dirB, join(dirA, "missing")]);
		expect(results).toHaveLength(3);

		const byId = new Map(results.map((r) => [r.id, r]));
		expect(byId.get("instant-complete")?.mode).toBe("instant");
		expect(byId.get("instant-complete")?.shareLink).toBe(
			"https://cap.link/abc123",
		);
		expect(byId.get("instant-complete")?.hasOutputVideo).toBe(true);

		expect(byId.get("studio-single")?.mode).toBe("studio");
		expect(byId.get("studio-single")?.inProgress).toBe(false);
		expect(byId.get("studio-single")?.shareLink).toBe(
			"https://cap.so/s/single-1",
		);

		expect(byId.get("studio-live")?.mode).toBe("studio");
		expect(byId.get("studio-live")?.inProgress).toBe(true);
		expect(byId.get("studio-live")?.shareLink).toBeNull();
	});

	test("does not report live instant recording as shared from pre_created_video", () => {
		const dir = makeTempDir();
		createCapBundle(dir, "live-instant.cap", {
			pretty_name: "Live Instant",
			recording: true,
			sharing: null,
			upload: {
				state: "SegmentUpload",
				pre_created_video: {
					id: "vid-pre",
					link: "https://cap.link/precreated",
				},
			},
		});

		const results = scanRecordings([dir]);
		expect(results).toHaveLength(1);
		expect(results[0]?.inProgress).toBe(true);
		expect(results[0]?.shareLink).toBeNull();
	});

	test("detects newly populated share link written to recording-meta.json after stop", async () => {
		const dir = makeTempDir();
		const bundlePath = createCapBundle(
			dir,
			"active-recording.cap",
			{
				pretty_name: "Live Capture",
				recording: true,
			},
			new Date(Date.now() - 5000),
		);

		const before = captureRecordingSnapshot([dir]);
		const startedAtMs = Date.now();

		setTimeout(() => {
			writeFileSync(
				join(bundlePath, "recording-meta.json"),
				JSON.stringify({
					pretty_name: "Live Capture",
					fps: 60,
					sharing: {
						id: "share-99",
						link: "https://cap.link/fresh-video",
					},
				}),
			);
		}, 60);

		const link = await waitForFinishedRecordingLink({
			directories: [dir],
			before,
			startedAtMs,
			timeoutMs: 1000,
			pollIntervalMs: 30,
		});

		expect(link).toBe("https://cap.link/fresh-video");
	});

	test("does not copy an unrelated older recording link when its metadata mtime changes", async () => {
		const dir = makeTempDir();
		const oldBundle = createCapBundle(
			dir,
			"old-shared.cap",
			{
				pretty_name: "Old Video",
				fps: 60,
				sharing: { id: "old-1", link: "https://cap.link/old-video" },
			},
			new Date(Date.now() - 10_000),
		);

		const before = captureRecordingSnapshot([dir]);
		const startedAtMs = Date.now();

		setTimeout(() => {
			writeFileSync(
				join(oldBundle, "recording-meta.json"),
				JSON.stringify({
					pretty_name: "Old Video Renamed",
					fps: 60,
					sharing: { id: "old-1", link: "https://cap.link/old-video" },
				}),
			);
		}, 30);

		const outcome = await waitForStopOutcome({
			directories: [dir],
			before,
			startedAtMs,
			timeoutMs: 120,
			pollIntervalMs: 25,
		});

		expect(outcome).toEqual({ status: "requested" });
	});

	test("ignores unrelated clipboard Cap links unless a recording finished and initialClipboard succeeded", async () => {
		const dir = makeTempDir();
		const bundlePath = createCapBundle(
			dir,
			"live-studio.cap",
			{
				pretty_name: "Studio Capture",
				segments: [{ display: { path: "content/display.mp4", fps: 60 } }],
				status: { status: "InProgress" },
			},
			new Date(Date.now() - 5000),
		);
		const before = captureRecordingSnapshot([dir]);

		const withoutBaseline = await waitForStopOutcome({
			directories: [dir],
			before,
			startedAtMs: Date.now(),
			timeoutMs: 80,
			pollIntervalMs: 25,
			initialClipboard: undefined,
			readClipboard: async () => "https://cap.link/preexisting",
			isShareUrl: (value) => isCapShareUrl(value, "https://cap.so"),
		});
		expect(withoutBaseline).toEqual({ status: "requested" });

		const whileStillRecording = await waitForStopOutcome({
			directories: [dir],
			before,
			startedAtMs: Date.now(),
			timeoutMs: 80,
			pollIntervalMs: 25,
			initialClipboard: "unrelated",
			readClipboard: async () => "https://cap.link/copied-by-user",
			isShareUrl: (value) => isCapShareUrl(value, "https://cap.so"),
		});
		expect(whileStillRecording).toEqual({ status: "requested" });

		let clipboardValue = "unrelated";
		setTimeout(() => {
			writeFileSync(
				join(bundlePath, "recording-meta.json"),
				JSON.stringify({
					pretty_name: "Studio Capture",
					segments: [{ display: { path: "content/display.mp4", fps: 60 } }],
					status: { status: "Complete" },
				}),
			);
			clipboardValue = "https://cap.link/copied-after-stop";
		}, 40);

		const afterStop = await waitForStopOutcome({
			directories: [dir],
			before,
			startedAtMs: Date.now(),
			timeoutMs: 500,
			pollIntervalMs: 25,
			initialClipboard: "unrelated",
			readClipboard: async () => clipboardValue,
			isShareUrl: (value) => isCapShareUrl(value, "https://cap.so"),
		});
		expect(afterStop).toEqual({
			status: "copied",
			shareLink: "https://cap.link/copied-after-stop",
		});
	});

	test("reports stopped without link when an in-progress Studio recording finishes locally", async () => {
		const dir = makeTempDir();
		const bundlePath = createCapBundle(
			dir,
			"studio-local.cap",
			{
				pretty_name: "Local Studio",
				segments: [{ display: { path: "content/display.mp4", fps: 60 } }],
				status: { status: "InProgress" },
			},
			new Date(Date.now() - 5000),
		);
		const before = captureRecordingSnapshot([dir]);

		setTimeout(() => {
			writeFileSync(
				join(bundlePath, "recording-meta.json"),
				JSON.stringify({
					pretty_name: "Local Studio",
					segments: [{ display: { path: "content/display.mp4", fps: 60 } }],
					status: { status: "Complete" },
				}),
			);
		}, 30);

		const outcome = await waitForStopOutcome({
			directories: [dir],
			before,
			startedAtMs: Date.now(),
			timeoutMs: 1000,
			pollIntervalMs: 25,
		});

		expect(outcome).toEqual({ status: "stopped" });
	});
});
