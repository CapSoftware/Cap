import { afterEach, describe, expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
	getCandidateAppDataDirs,
	getKnownRecordingsDirs,
	parseCapStoreJson,
	readCapStore,
	resolveEffectiveRecordingMode,
	resolveEffectiveServerUrl,
} from "./store";

const tempDirs: string[] = [];

function makeTempDir(): string {
	const dir = mkdtempSync(join(tmpdir(), "cap-raycast-store-"));
	tempDirs.push(dir);
	return dir;
}

afterEach(() => {
	while (tempDirs.length > 0) {
		const dir = tempDirs.pop();
		if (dir) {
			rmSync(dir, { recursive: true, force: true });
		}
	}
});

describe("Cap Desktop store parsing", () => {
	test("parses general_settings and recording_settings from Cap store JSON", () => {
		const raw = JSON.stringify({
			general_settings: {
				serverUrl: "https://cap.acme.dev/",
				recordingsPath: "/Users/alice/CapRecordings",
				previousRecordingsPaths: [
					"/Users/alice/OldRecordings",
					"/Users/alice/CapRecordings",
				],
				disableAutoOpenLinks: true,
			},
			recording_settings: {
				mode: "studio",
				cameraId: { ModelID: "apple:facetime" },
				micName: "Shure MV7",
				microphoneOff: false,
				systemAudio: true,
			},
		});

		const snapshot = parseCapStoreJson(raw, "/Users/alice/so.cap.desktop");
		expect(snapshot.general).toEqual({
			serverUrl: "https://cap.acme.dev",
			recordingsPath: "/Users/alice/CapRecordings",
			previousRecordingsPaths: [
				"/Users/alice/OldRecordings",
				"/Users/alice/CapRecordings",
			],
			disableAutoOpenLinks: true,
		});
		expect(snapshot.recording).toEqual({
			mode: "studio",
			camera: { ModelID: "apple:facetime" },
			micLabel: "Shure MV7",
			captureSystemAudio: true,
		});

		const dirs = getKnownRecordingsDirs(snapshot);
		expect(dirs).toEqual([
			"/Users/alice/CapRecordings",
			join("/Users/alice/so.cap.desktop", "recordings"),
			"/Users/alice/OldRecordings",
		]);
	});

	test("respects microphoneOff=true even when micName is still populated", () => {
		const raw = JSON.stringify({
			recording_settings: {
				mode: "screenshot",
				micName: "Built-in Microphone",
				microphoneOff: true,
				cameraId: { DeviceID: "cam-1", extra: "invalid" },
				systemAudio: "yes",
			},
		});

		const snapshot = parseCapStoreJson(raw);
		expect(snapshot.recording.mode).toBe("instant");
		expect(snapshot.recording.micLabel).toBeNull();
		expect(snapshot.recording.camera).toBeNull();
		expect(snapshot.recording.captureSystemAudio).toBe(false);
	});

	test("falls back cleanly on missing or malformed store JSON", () => {
		const fallback = parseCapStoreJson("{not valid json");
		expect(fallback.general.serverUrl).toBe("https://cap.so");
		expect(fallback.recording.mode).toBe("instant");
		expect(fallback.recording.camera).toBeNull();
		expect(fallback.recording.micLabel).toBeNull();
	});

	test("reads store from disk and prefers production over dev directory", () => {
		const root = makeTempDir();
		const prodDir = join(root, "so.cap.desktop");
		const devDir = join(root, "so.cap.desktop.dev");
		mkdirSync(prodDir, { recursive: true });
		mkdirSync(devDir, { recursive: true });

		writeFileSync(
			join(devDir, "store"),
			JSON.stringify({
				recording_settings: { mode: "studio" },
			}),
		);
		writeFileSync(
			join(prodDir, "store"),
			JSON.stringify({
				recording_settings: {
					mode: "instant",
					cameraId: { DeviceID: "prod-cam" },
				},
			}),
		);

		const store = readCapStore([prodDir, devDir]);
		expect(store.appDataDir).toBe(prodDir);
		expect(store.recording.mode).toBe("instant");
		expect(store.recording.camera).toEqual({ DeviceID: "prod-cam" });
	});

	test("computes platform-appropriate candidate app data directories", () => {
		const macDirs = getCandidateAppDataDirs("/Users/alice", "darwin");
		expect(macDirs).toEqual([
			join("/Users/alice", "Library", "Application Support", "so.cap.desktop"),
			join(
				"/Users/alice",
				"Library",
				"Application Support",
				"so.cap.desktop.dev",
			),
		]);
	});

	test("applies mode and serverUrl precedence correctly", () => {
		expect(resolveEffectiveRecordingMode("studio", "cap-default")).toBe(
			"studio",
		);
		expect(resolveEffectiveRecordingMode("studio", "instant")).toBe("instant");
		expect(resolveEffectiveRecordingMode("instant", "instant", "studio")).toBe(
			"studio",
		);
		expect(
			resolveEffectiveRecordingMode("studio", "cap-default", "cap-default"),
		).toBe("studio");

		expect(resolveEffectiveServerUrl("https://cap.selfhosted.io", "")).toBe(
			"https://cap.selfhosted.io",
		);
		expect(
			resolveEffectiveServerUrl(
				"https://cap.selfhosted.io",
				"https://override.example.com/",
			),
		).toBe("https://override.example.com");
		expect(
			resolveEffectiveServerUrl(
				"https://cap.selfhosted.io",
				"cap.typo.without.scheme",
			),
		).toBe("https://cap.selfhosted.io");
	});

	test("preserves trailing spaces in recordings paths and microphone names", () => {
		const raw = JSON.stringify({
			general_settings: {
				recordingsPath: "/Users/alice/Recordings ",
				previousRecordingsPaths: ["/Users/alice/Archive "],
			},
			recording_settings: {
				micName: "Aggregate Device ",
				microphoneOff: false,
			},
		});

		const snapshot = parseCapStoreJson(raw, "/Users/alice/so.cap.desktop");
		expect(snapshot.general.recordingsPath).toBe("/Users/alice/Recordings ");
		expect(snapshot.general.previousRecordingsPaths).toEqual([
			"/Users/alice/Archive ",
		]);
		expect(snapshot.recording.micLabel).toBe("Aggregate Device ");
		expect(getKnownRecordingsDirs(snapshot)).toEqual([
			"/Users/alice/Recordings ",
			join("/Users/alice/so.cap.desktop", "recordings"),
			"/Users/alice/Archive ",
		]);
	});
});
