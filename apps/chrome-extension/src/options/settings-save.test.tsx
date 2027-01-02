// @vitest-environment jsdom

import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { mergeOptionsDraft } from "../shared/options-draft";
import { defaultSettings, SETTINGS_KEY } from "../shared/storage";
import type { ExtensionSettings } from "../shared/types";

vi.mock("react-dom/client", async (importOriginal) => {
	const actual = await importOriginal<{ createRoot: typeof createRoot }>();
	return { createRoot: vi.fn(actual.createRoot) };
});

vi.mock("../shared/page-nav", () => ({ mountPageNav: vi.fn() }));
vi.mock("@cap/recorder-core", () => ({
	listHeldRecordingSpoolLocks: async () => new Set(),
	listRecordingSpoolSessions: async () => [],
	recoverRecordingSpoolSession: vi.fn(),
}));

let stored: Record<string, unknown>;
let rejectWrite: boolean;
let holdWrite: boolean;
let pendingWrites: Array<() => void>;
let messages: Array<{
	type: string;
	settings?: ExtensionSettings;
	optionsBase?: ExtensionSettings;
}>;

const storedSettings = () => stored[SETTINGS_KEY] as ExtensionSettings;

beforeEach(() => {
	vi.resetModules();
	vi.clearAllMocks();
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	rejectWrite = false;
	holdWrite = false;
	pendingWrites = [];
	messages = [];
	stored = { [SETTINGS_KEY]: structuredClone(defaultSettings) };
	vi.stubGlobal("chrome", {
		storage: {
			local: {
				get: (keys: string[], callback: (items: object) => void) =>
					callback(
						Object.fromEntries(
							keys
								.filter((key) => key in stored)
								.map((key) => [key, stored[key]]),
						),
					),
			},
			onChanged: { addListener: vi.fn(), removeListener: vi.fn() },
		},
		runtime: {
			sendMessage: (
				message: {
					type: string;
					settings?: ExtensionSettings;
					optionsBase?: ExtensionSettings;
				},
				callback: (response: object) => void,
			) => {
				messages.push(message);
				if (!message.settings) return callback({ ok: true });
				if (rejectWrite)
					return callback({ ok: false, error: "Storage unavailable" });
				const write = () => {
					try {
						if (!message.settings || !message.optionsBase)
							throw new Error("missing draft");
						const settings = mergeOptionsDraft(
							storedSettings(),
							message.optionsBase,
							message.settings,
						);
						stored[SETTINGS_KEY] = settings;
						callback({ ok: true, settings });
					} catch (err) {
						callback({ ok: false, error: String(err) });
					}
				};
				if (holdWrite) pendingWrites.push(write);
				else write();
			},
		},
	});
	document.body.innerHTML = '<div id="root"></div>';
});

afterEach(async () => {
	const root = vi.mocked(createRoot).mock.results[0]?.value;
	if (root) await act(async () => root.unmount());
	document.body.replaceChildren();
	vi.unstubAllGlobals();
});

const openOptions = async () => {
	await act(async () => {
		await import("./main");
	});
};

const clickButton = async (text: string) => {
	const button = [...document.querySelectorAll("button")].find(
		(item) => item.textContent === text,
	);
	if (!button) throw new Error(`Missing button: ${text}`);
	await act(async () => button.click());
};

const toggleCheckbox = async (label: string) => {
	const checkbox = [...document.querySelectorAll("label")]
		.find((item) => item.textContent?.includes(label))
		?.querySelector("input");
	if (!checkbox) throw new Error(`Missing checkbox: ${label}`);
	await act(async () => checkbox.click());
};

describe("options saves", () => {
	it("preserves recorder changes made while an options draft is open", async () => {
		await openOptions();
		await toggleCheckbox("Show countdown before recording");
		const latest: ExtensionSettings = {
			...storedSettings(),
			capture: { ...defaultSettings.capture, recordingMode: "tab" },
			webcam: {
				...defaultSettings.webcam,
				enabled: true,
				deviceId: "camera-2",
				size: 350,
			},
			microphone: { enabled: false, deviceId: "mic-2" },
			systemAudio: { enabled: false },
			countdown: { enabled: true, seconds: 10 },
		};
		stored[SETTINGS_KEY] = latest;

		await clickButton("Save changes");

		const expected = { ...latest, countdown: { enabled: false, seconds: 10 } };
		expect(storedSettings()).toEqual(expected);
		expect(messages).toContainEqual({
			target: "service-worker",
			type: "settings-updated",
			settings: expect.objectContaining({
				countdown: expect.objectContaining({ enabled: false }),
			}),
			optionsBase: defaultSettings,
		});
	});

	it.each([
		[null, "new-camera", true],
		["old-camera", null, false],
	] as const)(
		"resolves the preview toggle against the saved camera when %s changes to %s",
		async (initial, latest, enabled) => {
			storedSettings().webcam.deviceId = initial;
			await openOptions();
			await toggleCheckbox("Show camera preview by default");
			stored[SETTINGS_KEY] = {
				...storedSettings(),
				webcam: { ...storedSettings().webcam, deviceId: latest },
			};
			await clickButton("Save changes");
			expect(storedSettings().webcam).toMatchObject({
				deviceId: latest,
				enabled,
			});
		},
	);

	it("saves an edited mic toggle without restoring the old device", async () => {
		await openOptions();
		await toggleCheckbox("Enable microphone by default");
		stored[SETTINGS_KEY] = {
			...storedSettings(),
			microphone: { enabled: true, deviceId: "mic-2" },
		};

		await clickButton("Save changes");
		expect(storedSettings().microphone).toEqual({
			enabled: false,
			deviceId: "mic-2",
		});

		stored[SETTINGS_KEY] = {
			...storedSettings(),
			microphone: { enabled: true, deviceId: "mic-3" },
		};
		await clickButton("Save changes");
		expect(storedSettings().microphone).toEqual({
			enabled: true,
			deviceId: "mic-3",
		});
	});

	it("merges a queued write against the latest settings and ignores reverted edits", async () => {
		await openOptions();
		await toggleCheckbox("Enable microphone by default");
		await toggleCheckbox("Enable microphone by default");
		await toggleCheckbox("Show countdown before recording");
		holdWrite = true;
		await clickButton("Save changes");
		stored[SETTINGS_KEY] = {
			...storedSettings(),
			microphone: { enabled: false, deviceId: "changed" },
			webcam: { ...storedSettings().webcam, size: 321 },
		};
		await act(async () => pendingWrites.shift()?.());
		expect(storedSettings()).toMatchObject({
			microphone: { enabled: false, deviceId: "changed" },
			webcam: { size: 321 },
			countdown: { enabled: false },
		});
	});

	it("keeps the preview change unsaved when no camera is selected", async () => {
		await openOptions();
		await toggleCheckbox("Show camera preview by default");
		await clickButton("Save changes");
		expect(document.body.textContent).toContain("Select a camera");
		expect(document.body.textContent).not.toContain("Saved");
		expect(storedSettings().webcam.enabled).toBe(false);
	});

	it("keeps the draft after a failed save so it can be retried", async () => {
		await openOptions();
		await toggleCheckbox("Show countdown before recording");
		rejectWrite = true;
		await clickButton("Save changes");
		expect(document.body.textContent).toContain("Storage unavailable");

		rejectWrite = false;
		await clickButton("Save changes");
		expect(storedSettings().countdown.enabled).toBe(false);
	});

	it("locks the draft while its save is pending", async () => {
		await openOptions();
		await toggleCheckbox("Show countdown before recording");
		holdWrite = true;
		await clickButton("Save changes");

		expect(pendingWrites).toHaveLength(1);
		for (const input of document.querySelectorAll("input, select")) {
			expect(input.hasAttribute("disabled")).toBe(true);
		}
		await clickButton("Save changes");
		expect(pendingWrites).toHaveLength(1);

		await act(async () => pendingWrites.shift()?.());
		expect(storedSettings().countdown.enabled).toBe(false);
		expect(document.body.textContent).toContain("Saved");
		expect(
			document.querySelector('input[type="url"]')?.hasAttribute("disabled"),
		).toBe(false);
	});
});
