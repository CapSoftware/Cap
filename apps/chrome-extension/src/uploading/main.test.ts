import { readFileSync } from "node:fs";
import type { VideoId } from "@cap/recorder-core";
import { JSDOM } from "jsdom";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { FailedRecording } from "../shared/storage";
import type { RecordingStatus } from "../shared/types";

type MessageListener = Parameters<
	typeof chrome.runtime.onMessage.addListener
>[0];
type StorageListener = Parameters<
	typeof chrome.storage.onChanged.addListener
>[0];
let listener: MessageListener;
let storageListener: StorageListener;
let dom: JSDOM;
let polledStatus: RecordingStatus;
let entries: FailedRecording[];
let deferFailedLookup: boolean;
let pendingFailedLookup: ((items: unknown) => void) | undefined;
let sendMessage: ReturnType<typeof vi.fn>;
const videoA = "video-a" as VideoId;
const videoB = "video-b" as VideoId;
const failed = {
	phase: "error",
	videoId: videoA,
	message: "Upload failed for A",
	recoverable: true,
} satisfies RecordingStatus;
const entry: FailedRecording = {
	sessionId: "session-a",
	videoId: videoA,
	userId: "user-a",
	apiOrigin: "https://cap.test",
	mimeType: "video/webm",
	totalBytes: 100,
	createdAt: 1,
	shareUrl: null,
	subpath: "raw-upload.webm",
	durationMs: 1000,
	width: 320,
	height: 180,
	fps: 30,
	message: failed.message,
};

beforeEach(async () => {
	vi.resetModules();
	vi.useFakeTimers();
	polledStatus = failed;
	entries = [entry];
	deferFailedLookup = false;
	pendingFailedLookup = undefined;
	sendMessage = vi.fn(
		(_message: unknown, callback: (response: unknown) => void) =>
			callback({ ok: true, status: polledStatus }),
	);
	dom = new JSDOM(
		readFileSync(new URL("../../uploading.html", import.meta.url), "utf8"),
		{ url: "https://extension.test/uploading.html?videoId=video-a" },
	);
	vi.stubGlobal("window", dom.window);
	vi.stubGlobal("document", dom.window.document);
	dom.window.requestAnimationFrame = vi.fn(() => 1);
	vi.stubGlobal("chrome", {
		runtime: {
			onMessage: {
				addListener: (fn: MessageListener) => {
					listener = fn;
				},
			},
			sendMessage,
		},
		storage: {
			onChanged: {
				addListener: (fn: StorageListener) => {
					storageListener = fn;
				},
			},
			local: {
				get: (_keys: unknown, callback: (items: unknown) => void) => {
					if (deferFailedLookup) pendingFailedLookup = callback;
					else callback({ "cap-extension-failed-recordings": entries });
				},
			},
			session: {
				get: (_keys: unknown, callback: (items: unknown) => void) =>
					callback({
						"cap-extension-recording-state": {
							status: polledStatus,
							plan: null,
							updatedAt: 1,
						},
					}),
			},
		},
	});
});

const mountPage = async () => {
	await import("./main");
	await vi.advanceTimersByTimeAsync(0);
};
afterEach(() => {
	dom.window.close();
	vi.clearAllTimers();
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

const broadcast = (status: RecordingStatus) =>
	listener(
		{ target: "recording-status", type: "recording-status-changed", status },
		{},
		() => undefined,
	);

it("uses Enter for a visible retry prompt without taking over other controls", async () => {
	await mountPage();
	const retry = document.getElementById("retry-upload") as HTMLButtonElement;
	const download = document.getElementById(
		"download-recording",
	) as HTMLButtonElement;
	const click = vi.spyOn(retry, "click").mockImplementation(() => {});
	const enter = (target: HTMLElement, options?: KeyboardEventInit) =>
		target.dispatchEvent(
			new dom.window.KeyboardEvent("keydown", {
				bubbles: true,
				key: "Enter",
				...options,
			}),
		);
	enter(download);
	enter(document.body, { repeat: true });
	enter(document.body, { ctrlKey: true });
	retry.disabled = true;
	enter(document.body);
	retry.disabled = false;
	retry.hidden = true;
	enter(document.body);
	expect(click).not.toHaveBeenCalled();
	retry.hidden = false;
	enter(document.body);
	expect(click).toHaveBeenCalledOnce();
});

it.each(["broadcast", "storage"])(
	"preserves A's retry and download through B's lifecycle via %s",
	async (source) => {
		await mountPage();
		expect(document.getElementById("error-actions")?.hidden).toBe(false);
		const statuses: RecordingStatus[] = [
			{ phase: "creating" },
			{
				phase: "recording",
				videoId: videoB,
				startedAt: 0,
				durationMs: 0,
				updatedAt: 0,
			},
			{
				phase: "error",
				videoId: videoB,
				message: "B upload failed",
				recoverable: true,
			},
			{
				phase: "completed",
				videoId: videoB,
				shareUrl: "https://cap.test/s/video-b",
			},
		];
		for (const status of statuses) {
			polledStatus = status;
			if (source === "broadcast") broadcast(status);
			if (source === "storage") {
				storageListener(
					{ "cap-extension-recording-state": { newValue: { status } } },
					"session",
				);
				await vi.advanceTimersByTimeAsync(0);
			}
			expect(document.getElementById("upload-detail")?.textContent).toBe(
				"Upload failed for A",
			);
			expect(document.getElementById("error-actions")?.hidden).toBe(false);
			expect(
				document.getElementById("share-link")?.getAttribute("href"),
			).not.toBe("https://cap.test/s/video-b");
		}
	},
);

it("still updates and completes the matching recording", async () => {
	await mountPage();
	broadcast({
		phase: "uploading",
		videoId: videoA,
		startedAt: 0,
		durationMs: 1000,
		updatedAt: 0,
	});
	expect(document.getElementById("upload-title")?.textContent).toBe(
		"Uploading your Cap",
	);
	broadcast({
		phase: "completed",
		videoId: videoA,
		shareUrl: "https://cap.test/s/video-a",
	});
	expect(document.getElementById("upload-title")?.textContent).toBe(
		"Your Cap is ready",
	);
	expect(document.getElementById("share-link")?.getAttribute("href")).toBe(
		"https://cap.test/s/video-a",
	);
});

it("ignores a poll for B while the page is tracking A", async () => {
	await mountPage();
	broadcast({
		phase: "uploading",
		videoId: videoA,
		startedAt: 0,
		durationMs: 1000,
		updatedAt: 0,
	});
	polledStatus = {
		phase: "recording",
		videoId: videoB,
		startedAt: 1,
		durationMs: 0,
		updatedAt: 1,
	};
	await vi.advanceTimersByTimeAsync(2000);
	expect(document.getElementById("upload-title")?.textContent).toBe(
		"Uploading your Cap",
	);
});

it("asks for a choice in Settings when two saved sessions share a video id", async () => {
	await mountPage();
	broadcast({
		phase: "uploading",
		videoId: videoA,
		startedAt: 1,
		updatedAt: 2,
		durationMs: 1,
	});
	entries = [{ ...entry, sessionId: "session-other" }, entry];
	broadcast(failed);
	await vi.advanceTimersByTimeAsync(0);
	expect(document.getElementById("error-actions")?.hidden).toBe(true);
	expect(document.getElementById("upload-detail")?.textContent).toContain(
		"Settings",
	);
});

it("reports when a recording is no longer available to download", async () => {
	await mountPage();
	entries = [];
	document.getElementById("download-recording")?.click();
	await vi.advanceTimersByTimeAsync(0);
	expect(document.getElementById("upload-detail")?.textContent).toBe(
		"The recorded data is no longer available.",
	);
});

it.each<RecordingStatus>([
	{ phase: "idle" },
	{
		phase: "recording",
		videoId: videoB,
		startedAt: 1,
		updatedAt: 1,
		durationMs: 0,
	},
	{
		phase: "completed",
		videoId: videoB,
		shareUrl: "https://cap.test/s/video-b",
	},
])(
	"restores A's local recovery after reloading while the current status is $phase",
	async (status) => {
		polledStatus = status;
		await mountPage();
		expect(document.getElementById("upload-title")?.textContent).toBe(
			"Upload needs attention",
		);
		expect(document.getElementById("upload-detail")?.textContent).toBe(
			failed.message,
		);
		expect(document.getElementById("error-actions")?.hidden).toBe(false);
		expect(document.getElementById("share-link")?.hidden).toBe(true);
	},
);

it("does not restore a saved recording with a different video ID", async () => {
	polledStatus = { phase: "idle" };
	entries = [{ ...entry, videoId: videoB }];
	await mountPage();
	expect(document.getElementById("upload-title")?.textContent).toBe(
		"Connecting to your recording",
	);
	expect(document.getElementById("error-actions")?.hidden).toBe(true);
});

it("keeps matching active progress when local recovery lookup returns late", async () => {
	polledStatus = { phase: "idle" };
	deferFailedLookup = true;
	await mountPage();
	expect(pendingFailedLookup).toBeDefined();
	broadcast({
		phase: "uploading",
		videoId: videoA,
		startedAt: 0,
		updatedAt: 1,
		durationMs: 1,
	});
	pendingFailedLookup?.({ "cap-extension-failed-recordings": entries });
	await vi.advanceTimersByTimeAsync(0);
	expect(document.getElementById("upload-title")?.textContent).toBe(
		"Uploading your Cap",
	);
	expect(document.getElementById("error-actions")?.hidden).toBe(true);
});

it("restores local recovery that becomes available after the page loads", async () => {
	polledStatus = { phase: "idle" };
	entries = [];
	await mountPage();
	expect(document.getElementById("upload-title")?.textContent).toBe(
		"Connecting to your recording",
	);
	entries = [entry];
	storageListener(
		{ "cap-extension-failed-recordings": { newValue: entries } },
		"local",
	);
	await vi.advanceTimersByTimeAsync(0);
	expect(document.getElementById("upload-title")?.textContent).toBe(
		"Upload needs attention",
	);
	expect(document.getElementById("error-actions")?.hidden).toBe(false);
});

it("asks the user to choose in Settings when a reloaded page finds ambiguous recovery entries", async () => {
	polledStatus = { phase: "idle" };
	entries = [{ ...entry, sessionId: "session-other" }, entry];
	await mountPage();
	expect(document.getElementById("upload-title")?.textContent).toBe(
		"Upload needs attention",
	);
	expect(document.getElementById("upload-detail")?.textContent).toContain(
		"Settings",
	);
	expect(document.getElementById("error-actions")?.hidden).toBe(true);
});

it("retries only the stored session associated with the reloaded page", async () => {
	polledStatus = { phase: "idle" };
	entries = [entry, { ...entry, sessionId: "session-b", videoId: videoB }];
	await mountPage();
	document.getElementById("retry-upload")?.click();
	await vi.advanceTimersByTimeAsync(0);
	expect(sendMessage).toHaveBeenCalledWith(
		{
			target: "service-worker",
			type: "retry-upload",
			videoId: videoA,
			sessionId: entry.sessionId,
		},
		expect.any(Function),
	);
});

it("ignores an older recovery lookup when newer local storage has removed the entry", async () => {
	polledStatus = { phase: "idle" };
	deferFailedLookup = true;
	await mountPage();
	const olderLookup = pendingFailedLookup;
	expect(olderLookup).toBeDefined();
	deferFailedLookup = false;
	entries = [];
	storageListener(
		{ "cap-extension-failed-recordings": { newValue: entries } },
		"local",
	);
	await vi.advanceTimersByTimeAsync(0);
	olderLookup?.({ "cap-extension-failed-recordings": [entry] });
	await vi.advanceTimersByTimeAsync(0);
	expect(document.getElementById("upload-title")?.textContent).toBe(
		"Connecting to your recording",
	);
	expect(document.getElementById("error-actions")?.hidden).toBe(true);
});

it.each([{ partial: true }, { userId: undefined }, { apiOrigin: undefined }])(
	"keeps download-only recovered sessions downloadable without offering retry (%j)",
	async (overrides) => {
		polledStatus = { phase: "idle" };
		entries = [{ ...entry, ...overrides }];
		await mountPage();
		expect(document.getElementById("error-actions")?.hidden).toBe(false);
		const retry = document.getElementById("retry-upload");
		expect(retry?.hidden).toBe(true);
		expect(document.getElementById("download-recording")?.hidden).toBe(false);
		retry?.click();
		await vi.advanceTimersByTimeAsync(0);
		expect(sendMessage).not.toHaveBeenCalledWith(
			expect.objectContaining({ type: "retry-upload" }),
			expect.any(Function),
		);
	},
);
