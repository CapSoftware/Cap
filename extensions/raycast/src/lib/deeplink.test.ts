import { describe, expect, test } from "bun:test";
import {
	buildDashboardUrl,
	buildOpenEditorUrl,
	buildOpenSettingsUrl,
	buildScreenshotUrl,
	buildStartRecordingUrl,
	buildStopRecordingUrl,
	normalizeServerUrl,
	SCREENSHOT_SLOTS,
	SETTINGS_PAGES,
} from "./deeplink";

describe("deeplink URL builders", () => {
	test("builds start_recording URL matching Cap Desktop DeepLinkAction schema", () => {
		const url = buildStartRecordingUrl({
			captureMode: { screen: "Built-in Retina Display" },
			camera: { DeviceID: "cam-01" },
			micLabel: "MacBook Pro Microphone",
			captureSystemAudio: true,
			mode: "studio",
		});

		const parsed = new URL(url);
		expect(parsed.protocol).toBe("cap-desktop:");
		expect(parsed.hostname).toBe("action");

		const rawValue = parsed.searchParams.get("value");
		expect(rawValue).not.toBeNull();
		expect(JSON.parse(rawValue as string)).toEqual({
			start_recording: {
				capture_mode: { screen: "Built-in Retina Display" },
				camera: { DeviceID: "cam-01" },
				mic_label: "MacBook Pro Microphone",
				capture_system_audio: true,
				mode: "studio",
			},
		});
	});

	test("defaults optional start_recording fields to null/false/instant", () => {
		const url = buildStartRecordingUrl({
			captureMode: { window: "Xcode" },
		});

		const parsed = new URL(url);
		const payload = JSON.parse(parsed.searchParams.get("value") as string);
		expect(payload).toEqual({
			start_recording: {
				capture_mode: { window: "Xcode" },
				camera: null,
				mic_label: null,
				capture_system_audio: false,
				mode: "instant",
			},
		});
	});

	test("supports ModelID camera references and preserves trailing micLabel spaces", () => {
		const url = buildStartRecordingUrl({
			captureMode: { screen: "  Studio Display  " },
			camera: { ModelID: "vendor:product" },
			micLabel: "Aggregate Mic ",
		});

		const parsed = new URL(url);
		const payload = JSON.parse(parsed.searchParams.get("value") as string);
		expect(payload.start_recording.capture_mode).toEqual({
			screen: "Studio Display",
		});
		expect(payload.start_recording.camera).toEqual({
			ModelID: "vendor:product",
		});
		expect(payload.start_recording.mic_label).toBe("Aggregate Mic ");

		const blankMicUrl = buildStartRecordingUrl({
			captureMode: { screen: "Studio Display" },
			micLabel: "   ",
		});
		const blankPayload = JSON.parse(
			new URL(blankMicUrl).searchParams.get("value") as string,
		);
		expect(blankPayload.start_recording.mic_label).toBeNull();
	});

	test("rejects empty capture target names", () => {
		expect(() =>
			buildStartRecordingUrl({ captureMode: { screen: "   " } }),
		).toThrow();
		expect(() =>
			buildStartRecordingUrl({ captureMode: { window: "" } }),
		).toThrow();
	});

	test("builds exact stop_recording URL", () => {
		const url = buildStopRecordingUrl();
		expect(url).toBe("cap-desktop://action?value=%22stop_recording%22");
		const parsed = new URL(url);
		expect(JSON.parse(parsed.searchParams.get("value") as string)).toBe(
			"stop_recording",
		);
	});

	test("builds exact open_editor URL and preserves trailing spaces in paths", () => {
		const url = buildOpenEditorUrl("/tmp/x.cap");
		expect(url).toBe(
			"cap-desktop://action?value=%7B%22open_editor%22%3A%7B%22project_path%22%3A%22%2Ftmp%2Fx.cap%22%7D%7D",
		);
		const spacedUrl = buildOpenEditorUrl("/tmp/Folder /x.cap");
		const parsed = JSON.parse(
			new URL(spacedUrl).searchParams.get("value") as string,
		);
		expect(parsed.open_editor.project_path).toBe("/tmp/Folder /x.cap");
	});

	test("rejects empty open_editor project path", () => {
		expect(() => buildOpenEditorUrl("   ")).toThrow();
	});

	test("builds every valid screenshot slot URL and rejects unknown slots", () => {
		for (const slot of SCREENSHOT_SLOTS) {
			expect(buildScreenshotUrl(slot)).toBe(`cap-desktop://screenshot/${slot}`);
		}
		expect(() =>
			buildScreenshotUrl("unknown" as (typeof SCREENSHOT_SLOTS)[number]),
		).toThrow();
	});

	test("builds settings URLs including hotkeys slug and bare settings URL", () => {
		expect(buildOpenSettingsUrl()).toBe("cap-desktop://settings");
		expect(buildOpenSettingsUrl("   ")).toBe("cap-desktop://settings");
		expect(buildOpenSettingsUrl("hotkeys")).toBe(
			"cap-desktop://settings/hotkeys",
		);
		for (const page of SETTINGS_PAGES) {
			expect(buildOpenSettingsUrl(page)).toBe(`cap-desktop://settings/${page}`);
		}
		expect(() => buildOpenSettingsUrl("shortcuts")).toThrow();
	});

	test("normalizes server URLs stripping query/hash and builds dashboard URLs", () => {
		expect(normalizeServerUrl()).toBe("https://cap.so");
		expect(normalizeServerUrl("")).toBe("https://cap.so");
		expect(normalizeServerUrl("https://cap.example.com///")).toBe(
			"https://cap.example.com",
		);
		expect(normalizeServerUrl("https://cap.example.com/?ref=bookmark")).toBe(
			"https://cap.example.com",
		);
		expect(
			normalizeServerUrl("https://cap.example.com/sub/?a=1#frag"),
		).toBe("https://cap.example.com/sub");
		expect(normalizeServerUrl("javascript:alert(1)")).toBe("https://cap.so");
		expect(normalizeServerUrl("not a url")).toBe("https://cap.so");

		expect(buildDashboardUrl()).toBe("https://cap.so/dashboard");
		expect(buildDashboardUrl("https://cap.internal.company/")).toBe(
			"https://cap.internal.company/dashboard",
		);
		expect(buildDashboardUrl("https://cap.example.com/?ref=bookmark#top")).toBe(
			"https://cap.example.com/dashboard",
		);
	});
});
