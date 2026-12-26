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
): string {
	const bundlePath = join(parentDir, bundleName);
	mkdirSync(bundlePath, { recursive: true });
	const metaPath = join(bundlePath, "recording-meta.json");
	writeFileSync(metaPath, JSON.stringify(meta));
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
	test("scans .cap bundles across directories, classifies modes, and sorts newest first", () => {
		const dirA = makeTempDir();
		const dirB = makeTempDir();

		createCapBundle(
			dirA,
			"older-instant.cap",
			{
				pretty_name: "Bug Repro",
				sharing: { id: "vid-1", link: "https://cap.link/abc123" },
				fps: 60,
				sample_rate: 48000,
			},
			new Date("2026-12-20T10:00:00Z"),
		);

		createCapBundle(
			dirB,
			"newer-studio.cap",
			{
				pretty_name: "Product Demo",
				segments: [{ display: { path: "content/display.mp4", fps: 60 } }],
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

		// Invalid bundle without valid JSON should be skipped safely.
		const brokenPath = join(dirA, "broken.cap");
		mkdirSync(brokenPath, { recursive: true });
		writeFileSync(join(brokenPath, "recording-meta.json"), "{corrupt");

		const results = scanRecordings([dirA, dirB, join(dirA, "missing")]);
		expect(results).toHaveLength(2);
		expect(results[0]?.title).toBe("Product Demo");
		expect(results[0]?.mode).toBe("studio");
		expect(results[0]?.shareLink).toBe("https://cap.so/s/demo-xyz");
		expect(results[1]?.title).toBe("Bug Repro");
		expect(results[1]?.mode).toBe("instant");
		expect(results[1]?.shareLink).toBe("https://cap.link/abc123");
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

	test("detects newly copied Cap share URL from clipboard after stop", async () => {
		const dir = makeTempDir();
		const before = captureRecordingSnapshot([dir]);
		let clipboardValue = "unrelated text";

		setTimeout(() => {
			clipboardValue = "https://cap.link/copied-by-cap";
		}, 50);

		const link = await waitForFinishedRecordingLink({
			directories: [dir],
			before,
			startedAtMs: Date.now(),
			timeoutMs: 1000,
			pollIntervalMs: 30,
			initialClipboard: "unrelated text",
			readClipboard: async () => clipboardValue,
			isShareUrl: (value) => isCapShareUrl(value, "https://cap.so"),
		});

		expect(link).toBe("https://cap.link/copied-by-cap");
	});

	test("returns null if no share link appears within timeout", async () => {
		const dir = makeTempDir();
		const before = captureRecordingSnapshot([dir]);

		const link = await waitForFinishedRecordingLink({
			directories: [dir],
			before,
			startedAtMs: Date.now(),
			timeoutMs: 80,
			pollIntervalMs: 25,
			initialClipboard: "https://cap.link/old-link",
			readClipboard: async () => "https://cap.link/old-link",
			isShareUrl: (value) => isCapShareUrl(value, "https://cap.so"),
		});

		expect(link).toBeNull();
	});
});
