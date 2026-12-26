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
let completedSpools: string[];
let deferFailedLookup: boolean;
let pendingFailedLookup: ((items: unknown) => void) | undefined;
let sendMessage: ReturnType<typeof vi.fn>;
let storageReadFailures: number;
let localReads: number;
let runtimeError: { lastError?: { message: string } };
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
	completedSpools = [];
	deferFailedLookup = false;
	pendingFailedLookup = undefined;
	storageReadFailures = 0;
	localReads = 0;
	runtimeError = {};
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
		runtime: Object.assign(runtimeError, {
			onMessage: {
				addListener: (fn: MessageListener) => {
					listener = fn;
				},
			},
			sendMessage,
		}),
		storage: {
			onChanged: {
				addListener: (fn: StorageListener) => {
					storageListener = fn;
				},
			},
			local: {
				get: (_keys: unknown, callback: (items: unknown) => void) => {
					localReads += 1;
					if (storageReadFailures > 0) {
						storageReadFailures -= 1;
						runtimeError.lastError = {
							message: "Storage temporarily unavailable",
						};
						try {
							callback({});
						} finally {
							delete runtimeError.lastError;
						}
						return;
					}
					if (deferFailedLookup) pendingFailedLookup = callback;
					else
						callback({
							"cap-extension-failed-recordings": entries,
							"cap-extension-completed-spools": completedSpools,
						});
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

const uncertain = {
	...entry,
	shareUrl: "https://cap.test/s/video-a",
	completionUncertain: true,
	message:
		"Upload confirmation was interrupted. Open the video to verify it processed before retrying.",
};

const recoveryChanged = async (next: FailedRecording[]) => {
	entries = next;
	storageListener(
		{ "cap-extension-failed-recordings": { newValue: entries } },
		"local",
	);
	await vi.advanceTimersByTimeAsync(0);
};

it.each([
	["before", true],
	["after", true],
	["before", false],
	["after", false],
])(
	"keeps the Settings download instructions when partial recovery changes %s the retry response (uncertainty=%s)",
	async (order, wasUncertain) => {
		polledStatus = { phase: "idle" };
		const original = wasUncertain
			? uncertain
			: { ...entry, shareUrl: uncertain.shareUrl, completionUncertain: false };
		entries = [original];
		await mountPage();
		const message =
			"Only part of this recording is available. Download it in Settings.";
		const retry = document.getElementById("retry-upload") as HTMLButtonElement;
		const actions = document.getElementById("error-actions");
		let respond: ((response: unknown) => void) | undefined;
		sendMessage.mockImplementation(
			(request: { type: string }, callback: (response: unknown) => void) => {
				if (request.type === "retry-upload") respond = callback;
				else callback({ ok: true, status: polledStatus });
			},
		);
		retry.click();
		const partial = [
			{
				...original,
				videoId: videoA,
				partial: true,
				message,
			},
		];
		if (order === "before") await recoveryChanged(partial);
		expect(respond).toBeDefined();
		respond?.({ ok: false, error: message });
		await vi.advanceTimersByTimeAsync(0);
		expect(retry.hidden).toBe(true);
		expect(actions?.hidden).toBe(true);
		const link = document.getElementById("share-link");
		expect(link?.hidden).toBe(!wasUncertain);
		if (wasUncertain)
			expect(link?.getAttribute("href")).toBe(uncertain.shareUrl);
		if (order === "after") await recoveryChanged(partial);
		await vi.advanceTimersByTimeAsync(2000);
		expect(document.getElementById("upload-detail")?.textContent).toContain(
			message,
		);
		if (wasUncertain)
			expect(document.getElementById("upload-detail")?.textContent).toContain(
				"original upload",
			);
		expect(link?.hidden).toBe(!wasUncertain);
		expect(retry.hidden).toBe(true);
		expect(actions?.hidden).toBe(true);
		retry.click();
		expect(
			sendMessage.mock.calls.filter(
				([request]) => request.type === "retry-upload",
			),
		).toHaveLength(1);
		broadcast({
			phase: "uploading",
			videoId: videoA,
			startedAt: 0,
			updatedAt: 1,
			durationMs: 1,
		});
		expect(document.getElementById("upload-title")?.textContent).toBe(
			"Uploading your Cap",
		);
	},
);

it("restores only Settings instructions and verification after reloading a partial retry", async () => {
	polledStatus = { phase: "idle" };
	entries = [
		{
			...uncertain,
			partial: true,
			message:
				"Only part of this recording is available. Download it in Settings.",
		},
	];
	await mountPage();
	expect(document.getElementById("upload-detail")?.textContent).toContain(
		"Download it in Settings.",
	);
	expect(document.getElementById("upload-detail")?.textContent).toContain(
		"original upload",
	);
	expect(document.getElementById("error-actions")?.hidden).toBe(true);
	expect(document.getElementById("retry-upload")?.hidden).toBe(true);
	const link = document.getElementById("share-link");
	expect(link?.hidden).toBe(false);
	expect(link?.getAttribute("href")).toBe(uncertain.shareUrl);
	await recoveryChanged([]);
	expect(link?.hidden).toBe(true);
});

it("clears stale retry actions after an ordinary failure removes the recovered session", async () => {
	polledStatus = { phase: "idle" };
	await mountPage();
	sendMessage.mockImplementation(
		(request: { type: string }, callback: (response: unknown) => void) =>
			callback(
				request.type === "retry-upload"
					? { ok: false, error: "The recorded data is no longer available." }
					: { ok: true, status: polledStatus },
			),
	);
	document.getElementById("retry-upload")?.click();
	await vi.advanceTimersByTimeAsync(0);
	await recoveryChanged([]);
	expect(document.getElementById("upload-detail")?.textContent).toContain(
		"no longer available",
	);
	expect(document.getElementById("error-actions")?.hidden).toBe(true);
});

it("restores the saved verification link for an uncertain completion", async () => {
	polledStatus = { phase: "idle" };
	entries = [uncertain];
	await mountPage();
	expect(document.getElementById("upload-detail")?.textContent).toBe(
		uncertain.message,
	);
	const link = document.getElementById("share-link");
	expect(link?.hidden).toBe(false);
	expect(link?.getAttribute("href")).toBe(uncertain.shareUrl);
	expect(document.getElementById("error-actions")?.hidden).toBe(false);
});

it("restores the remaining session and its verification link when an ambiguous recovery becomes unique", async () => {
	polledStatus = { phase: "idle" };
	const otherSession = {
		...uncertain,
		sessionId: "session-other",
		shareUrl: "https://cap.test/s/other",
	};
	entries = [otherSession, uncertain];
	await mountPage();
	const link = document.getElementById("share-link");
	expect(link?.hidden).toBe(true);
	expect(link?.getAttribute("href")).toBeNull();
	expect(document.getElementById("error-actions")?.hidden).toBe(true);
	await recoveryChanged([uncertain]);
	expect(document.getElementById("upload-detail")?.textContent).toBe(
		uncertain.message,
	);
	expect(link?.hidden).toBe(false);
	expect(link?.getAttribute("href")).toBe(uncertain.shareUrl);
	expect(document.getElementById("error-actions")?.hidden).toBe(false);
	document.getElementById("retry-upload")?.click();
	await vi.advanceTimersByTimeAsync(0);
	expect(sendMessage).toHaveBeenCalledWith(
		{
			target: "service-worker",
			type: "retry-upload",
			videoId: videoA,
			sessionId: uncertain.sessionId,
		},
		expect.any(Function),
	);
});

it("clears the recovered actions and link when the saved session is deleted, and restores a replacement", async () => {
	polledStatus = { phase: "idle" };
	entries = [uncertain];
	await mountPage();
	const link = document.getElementById("share-link");
	expect(document.getElementById("error-actions")?.hidden).toBe(false);
	await recoveryChanged([]);
	expect(document.getElementById("error-actions")?.hidden).toBe(true);
	expect(link?.hidden).toBe(true);
	expect(link?.getAttribute("href")).toBeNull();
	expect(document.getElementById("upload-detail")?.textContent).toContain(
		"no longer available",
	);
	const replacement = {
		...uncertain,
		sessionId: "session-new",
		shareUrl: "https://cap.test/s/replacement",
	};
	await recoveryChanged([replacement]);
	expect(document.getElementById("error-actions")?.hidden).toBe(false);
	expect(link?.getAttribute("href")).toBe(replacement.shareUrl);
	document.getElementById("retry-upload")?.click();
	await vi.advanceTimersByTimeAsync(0);
	expect(sendMessage).toHaveBeenCalledWith(
		{
			target: "service-worker",
			type: "retry-upload",
			videoId: videoA,
			sessionId: replacement.sessionId,
		},
		expect.any(Function),
	);
});

it("hides both actions and the previously restored link when a second matching session appears", async () => {
	polledStatus = { phase: "idle" };
	entries = [uncertain];
	await mountPage();
	await recoveryChanged([
		uncertain,
		{ ...uncertain, sessionId: "session-other" },
	]);
	expect(document.getElementById("upload-detail")?.textContent).toContain(
		"Settings",
	);
	expect(document.getElementById("error-actions")?.hidden).toBe(true);
	const link = document.getElementById("share-link");
	expect(link?.hidden).toBe(true);
	expect(link?.getAttribute("href")).toBeNull();
});

it("does not overwrite matching live progress when a restored recovery refresh returns late", async () => {
	polledStatus = { phase: "idle" };
	entries = [uncertain];
	await mountPage();
	deferFailedLookup = true;
	await recoveryChanged([uncertain]);
	expect(pendingFailedLookup).toBeDefined();
	broadcast({
		phase: "uploading",
		videoId: videoA,
		startedAt: 0,
		updatedAt: 1,
		durationMs: 1,
	});
	pendingFailedLookup?.({ "cap-extension-failed-recordings": [uncertain] });
	await vi.advanceTimersByTimeAsync(0);
	expect(document.getElementById("upload-title")?.textContent).toBe(
		"Uploading your Cap",
	);
	expect(document.getElementById("error-actions")?.hidden).toBe(true);
	expect(document.getElementById("share-link")?.hidden).toBe(true);
});

it("withdraws restored recovery actions if the matching spool is marked completed", async () => {
	polledStatus = { phase: "idle" };
	entries = [uncertain];
	await mountPage();
	expect(document.getElementById("error-actions")?.hidden).toBe(false);
	completedSpools = [entry.sessionId];
	storageListener(
		{ "cap-extension-completed-spools": { newValue: completedSpools } },
		"local",
	);
	await vi.advanceTimersByTimeAsync(0);
	expect(document.getElementById("error-actions")?.hidden).toBe(true);
	expect(document.getElementById("share-link")?.hidden).toBe(true);
	expect(
		document.getElementById("share-link")?.getAttribute("href"),
	).toBeNull();
});

it("keeps a matching live error and its verification link over later recovery updates", async () => {
	polledStatus = { phase: "idle" };
	entries = [uncertain];
	await mountPage();
	const live = {
		...failed,
		message: "Current upload failed",
		shareUrl: "https://cap.test/s/live-a",
	};
	broadcast(live);
	await vi.advanceTimersByTimeAsync(0);
	await recoveryChanged([{ ...uncertain, message: "Old saved failure" }]);
	expect(document.getElementById("upload-detail")?.textContent).toBe(
		live.message,
	);
	expect(document.getElementById("share-link")?.getAttribute("href")).toBe(
		live.shareUrl,
	);
});

it.each(["download-recording", "share-link"])(
	"keeps a focused %s visible while unrelated recovery metadata is refreshed",
	async (id) => {
		polledStatus = { phase: "idle" };
		entries = [uncertain];
		await mountPage();
		const focused = document.getElementById(id);
		focused?.focus();
		expect(document.activeElement).toBe(focused);
		deferFailedLookup = true;
		await recoveryChanged([
			uncertain,
			{ ...entry, sessionId: "session-b", videoId: videoB },
		]);
		expect(pendingFailedLookup).toBeDefined();
		expect(document.getElementById("error-actions")?.hidden).toBe(false);
		expect(document.getElementById("share-link")?.hidden).toBe(false);
		expect(document.activeElement).toBe(focused);
		pendingFailedLookup?.({ "cap-extension-failed-recordings": entries });
		await vi.advanceTimersByTimeAsync(0);
		expect(document.activeElement).toBe(focused);
		expect(document.getElementById("share-link")?.getAttribute("href")).toBe(
			uncertain.shareUrl,
		);
	},
);

it.each([false, undefined])(
	"does not offer a verification link for an ordinary saved failure with completionUncertain=%s",
	async (completionUncertain) => {
		polledStatus = { phase: "idle" };
		const ordinary = {
			...entry,
			shareUrl: "https://cap.test/s/video-a",
			completionUncertain,
		};
		entries = [ordinary];
		await mountPage();
		expect(document.getElementById("error-actions")?.hidden).toBe(false);
		expect(document.getElementById("share-link")?.hidden).toBe(true);
		expect(
			document.getElementById("share-link")?.getAttribute("href"),
		).toBeNull();
	},
);

it("retains the verification link for legacy entries using the exact confirmation-lost message", async () => {
	polledStatus = { phase: "idle" };
	entries = [{ ...uncertain, completionUncertain: undefined }];
	await mountPage();
	expect(document.getElementById("share-link")?.hidden).toBe(false);
	expect(document.getElementById("share-link")?.getAttribute("href")).toBe(
		uncertain.shareUrl,
	);
});

it("does not infer uncertainty from text when the newer marker is explicitly false", async () => {
	polledStatus = { phase: "idle" };
	entries = [{ ...uncertain, completionUncertain: false }];
	await mountPage();
	expect(document.getElementById("share-link")?.hidden).toBe(true);
});

it("retries an initial recovery lookup after a transient local storage read failure", async () => {
	polledStatus = { phase: "idle" };
	entries = [uncertain];
	storageReadFailures = 1;
	await mountPage();
	expect(document.getElementById("error-actions")?.hidden).toBe(true);
	await vi.advanceTimersByTimeAsync(2000);
	expect(document.getElementById("error-actions")?.hidden).toBe(false);
	expect(document.getElementById("share-link")?.getAttribute("href")).toBe(
		uncertain.shareUrl,
	);
});

it("retains the last good controls through a read error, then refreshes without polling the worker", async () => {
	polledStatus = { phase: "idle" };
	entries = [uncertain];
	await mountPage();
	const priorRequests = sendMessage.mock.calls.length;
	const previousReads = localReads;
	storageReadFailures = 1;
	await recoveryChanged([]);
	expect(document.getElementById("error-actions")?.hidden).toBe(false);
	expect(document.getElementById("share-link")?.getAttribute("href")).toBe(
		uncertain.shareUrl,
	);
	expect(document.getElementById("upload-detail")?.textContent).toBe(
		uncertain.message,
	);
	await vi.advanceTimersByTimeAsync(2000);
	expect(localReads).toBeGreaterThan(previousReads + 1);
	expect(sendMessage).toHaveBeenCalledTimes(priorRequests);
	expect(document.getElementById("error-actions")?.hidden).toBe(true);
	expect(document.getElementById("share-link")?.hidden).toBe(true);
	expect(document.getElementById("upload-detail")?.textContent).toContain(
		"no longer available",
	);
});

it("does not retry a failed storage lookup once matching live progress arrives", async () => {
	polledStatus = { phase: "idle" };
	entries = [uncertain];
	storageReadFailures = 1;
	await mountPage();
	const reads = localReads;
	const live = {
		phase: "uploading",
		videoId: videoA,
		startedAt: 0,
		updatedAt: 1,
		durationMs: 1,
	} satisfies RecordingStatus;
	polledStatus = live;
	broadcast(live);
	await vi.advanceTimersByTimeAsync(2000);
	expect(localReads).toBe(reads);
	expect(document.getElementById("upload-title")?.textContent).toBe(
		"Uploading your Cap",
	);
	expect(document.getElementById("error-actions")?.hidden).toBe(true);
});

it("retries the live error's failed recovery read without replacing its message or polling the worker", async () => {
	storageReadFailures = 1;
	await mountPage();
	const requests = sendMessage.mock.calls.length;
	expect(document.getElementById("upload-detail")?.textContent).toBe(
		failed.message,
	);
	expect(document.getElementById("error-actions")?.hidden).toBe(true);
	await vi.advanceTimersByTimeAsync(2000);
	expect(sendMessage).toHaveBeenCalledTimes(requests);
	expect(document.getElementById("upload-detail")?.textContent).toBe(
		failed.message,
	);
	expect(document.getElementById("error-actions")?.hidden).toBe(false);
});

const partialEntry = {
	...uncertain,
	partial: true,
	message: "Only part of this recording is available. Download it in Settings.",
};

it.each(["delete", "second session", "completed"] as const)(
	"reconciles a partial retry with %s in Settings, ignoring the stale live error",
	async (change) => {
		polledStatus = {
			...failed,
			shareUrl: uncertain.shareUrl,
			message: uncertain.message,
		};
		entries = [uncertain];
		await mountPage();
		sendMessage.mockImplementation(
			(request: { type: string }, callback: (response: unknown) => void) => {
				if (request.type === "retry-upload") {
					entries = [partialEntry];
					callback({ ok: false, error: partialEntry.message });
				} else callback({ ok: true, status: polledStatus });
			},
		);
		document.getElementById("retry-upload")?.click();
		await vi.advanceTimersByTimeAsync(0);
		expect(document.getElementById("share-link")?.getAttribute("href")).toBe(
			uncertain.shareUrl,
		);
		if (change === "completed") {
			completedSpools = [entry.sessionId];
			storageListener(
				{ "cap-extension-completed-spools": { newValue: completedSpools } },
				"local",
			);
			await vi.advanceTimersByTimeAsync(0);
		} else {
			await recoveryChanged(
				change === "delete"
					? []
					: [
							partialEntry,
							{
								...uncertain,
								sessionId: "other-session",
								shareUrl: "https://cap.test/s/other",
							},
						],
			);
		}
		broadcast(polledStatus);
		await vi.advanceTimersByTimeAsync(0);
		expect(document.getElementById("share-link")?.hidden).toBe(
			change !== "second session",
		);
		expect(document.getElementById("share-link")?.getAttribute("href")).toBe(
			change === "second session" ? uncertain.shareUrl : null,
		);
		expect(document.getElementById("error-actions")?.hidden).toBe(true);
		expect(document.getElementById("upload-detail")?.textContent).toContain(
			change === "second session"
				? "Choose the recording"
				: "no longer available",
		);
	},
);

it.each([true, false])(
	"restores the Settings-only partial state when the initial poll returns the matching old error (uncertainty=%s)",
	async (wasUncertain) => {
		polledStatus = {
			...failed,
			message: wasUncertain ? uncertain.message : failed.message,
			shareUrl: wasUncertain ? uncertain.shareUrl : undefined,
		};
		entries = [{ ...partialEntry, completionUncertain: wasUncertain }];
		await mountPage();
		expect(document.getElementById("upload-detail")?.textContent).toContain(
			"Download it in Settings.",
		);
		expect(document.getElementById("error-actions")?.hidden).toBe(true);
		expect(document.getElementById("retry-upload")?.hidden).toBe(true);
		expect(document.getElementById("share-link")?.hidden).toBe(!wasUncertain);
		broadcast(polledStatus);
		await vi.advanceTimersByTimeAsync(0);
		expect(document.getElementById("upload-detail")?.textContent).toContain(
			"Download it in Settings.",
		);
		expect(document.getElementById("error-actions")?.hidden).toBe(true);
	},
);

it("reconciles a live partial recovery after transient read failure and never overwrites fresh progress", async () => {
	polledStatus = {
		...failed,
		message: uncertain.message,
		shareUrl: uncertain.shareUrl,
	};
	entries = [partialEntry];
	storageReadFailures = 1;
	await mountPage();
	await vi.advanceTimersByTimeAsync(2000);
	expect(document.getElementById("upload-detail")?.textContent).toContain(
		"Download it in Settings.",
	);
	expect(document.getElementById("error-actions")?.hidden).toBe(true);
	deferFailedLookup = true;
	await recoveryChanged([]);
	const pending = pendingFailedLookup;
	expect(pending).toBeDefined();
	broadcast({
		phase: "uploading",
		videoId: videoA,
		startedAt: 0,
		durationMs: 1,
		updatedAt: 1,
	});
	pending?.({ "cap-extension-failed-recordings": [partialEntry] });
	await vi.advanceTimersByTimeAsync(0);
	expect(document.getElementById("upload-title")?.textContent).toBe(
		"Uploading your Cap",
	);
	expect(document.getElementById("share-link")?.hidden).toBe(true);
});

it.each([true, false])(
	"restores A’s partial recovery after reloading while B records (uncertainty=%s)",
	async (wasUncertain) => {
		polledStatus = {
			phase: "recording",
			videoId: videoB,
			startedAt: 1,
			updatedAt: 1,
			durationMs: 0,
		};
		entries = [
			{
				...partialEntry,
				completionUncertain: wasUncertain,
				shareUrl: wasUncertain ? uncertain.shareUrl : null,
			},
		];
		await mountPage();
		expect(document.getElementById("upload-detail")?.textContent).toContain(
			"Download it in Settings.",
		);
		expect(document.getElementById("error-actions")?.hidden).toBe(true);
		const link = document.getElementById("share-link");
		expect(link?.hidden).toBe(!wasUncertain);
		expect(link?.getAttribute("href")).toBe(
			wasUncertain ? uncertain.shareUrl : null,
		);
	},
);

it("preserves a live verification link while local recovery is ambiguous", async () => {
	polledStatus = {
		...failed,
		message: uncertain.message,
		shareUrl: uncertain.shareUrl,
	};
	entries = [uncertain, { ...entry, sessionId: "session-other" }];
	await mountPage();
	expect(document.getElementById("upload-detail")?.textContent).toContain(
		uncertain.message,
	);
	expect(document.getElementById("upload-detail")?.textContent).toContain(
		"Settings",
	);
	expect(document.getElementById("share-link")?.getAttribute("href")).toBe(
		uncertain.shareUrl,
	);
	expect(document.getElementById("share-link")?.hidden).toBe(false);
	expect(document.getElementById("error-actions")?.hidden).toBe(true);
});

it.each(["before", "after"])(
	"keeps a terminal retry failure over the stale live error when storage changes %s the response",
	async (order) => {
		await mountPage();
		let respond: ((response: unknown) => void) | undefined;
		sendMessage.mockImplementation(
			(request: { type: string }, callback: (response: unknown) => void) => {
				if (request.type === "retry-upload") respond = callback;
				else callback({ ok: true, status: polledStatus });
			},
		);
		document.getElementById("retry-upload")?.click();
		if (order === "before") await recoveryChanged([]);
		expect(respond).toBeDefined();
		respond?.({
			ok: false,
			error: "The recorded data is no longer available.",
		});
		await vi.advanceTimersByTimeAsync(0);
		expect(document.getElementById("error-actions")?.hidden).toBe(true);
		if (order === "after") await recoveryChanged([]);
		broadcast(failed);
		await vi.advanceTimersByTimeAsync(0);
		expect(document.getElementById("upload-detail")?.textContent).toBe(
			"The recorded data is no longer available.",
		);
		expect(document.getElementById("error-actions")?.hidden).toBe(true);
		broadcast({
			phase: "uploading",
			videoId: videoA,
			startedAt: 1,
			updatedAt: 2,
			durationMs: 1,
		});
		expect(document.getElementById("upload-title")?.textContent).toBe(
			"Uploading your Cap",
		);
	},
);

it.each(["delete", "completed"])(
	"does not rebind a live recovery to another saved session after %s",
	async (change) => {
		polledStatus = {
			...failed,
			message: uncertain.message,
			shareUrl: uncertain.shareUrl,
		};
		entries = [uncertain];
		await mountPage();
		expect(document.getElementById("error-actions")?.hidden).toBe(false);
		const replacement = {
			...entry,
			sessionId: "session-other",
			shareUrl: "https://cap.test/s/other",
		};
		if (change === "completed") {
			entries = [uncertain, replacement];
			completedSpools = [uncertain.sessionId];
			storageListener(
				{ "cap-extension-completed-spools": { newValue: completedSpools } },
				"local",
			);
			await vi.advanceTimersByTimeAsync(0);
		} else await recoveryChanged([replacement]);
		broadcast(polledStatus);
		await vi.advanceTimersByTimeAsync(0);
		expect(document.getElementById("error-actions")?.hidden).toBe(true);
		expect(document.getElementById("share-link")?.getAttribute("href")).toBe(
			uncertain.shareUrl,
		);
		document.getElementById("retry-upload")?.click();
		expect(
			sendMessage.mock.calls.filter(
				([request]) => request.type === "retry-upload",
			),
		).toHaveLength(0);
	},
);

it("shows Settings for a second match without rebinding the original live recovery", async () => {
	polledStatus = {
		...failed,
		message: uncertain.message,
		shareUrl: uncertain.shareUrl,
	};
	entries = [uncertain];
	await mountPage();
	const other = { ...entry, sessionId: "other" };
	expect(document.getElementById("error-actions")?.hidden).toBe(false);
	await recoveryChanged([uncertain, other]);
	expect(document.getElementById("upload-detail")?.textContent).toContain(
		"Settings",
	);
	expect(document.getElementById("error-actions")?.hidden).toBe(true);
	expect(document.getElementById("share-link")?.getAttribute("href")).toBe(
		uncertain.shareUrl,
	);
	await recoveryChanged([other]);
	expect(document.getElementById("error-actions")?.hidden).toBe(true);
	await recoveryChanged([uncertain]);
	expect(document.getElementById("error-actions")?.hidden).toBe(false);
	document.getElementById("retry-upload")?.click();
	await vi.advanceTimersByTimeAsync(0);
	expect(sendMessage).toHaveBeenCalledWith(
		{
			target: "service-worker",
			type: "retry-upload",
			videoId: videoA,
			sessionId: uncertain.sessionId,
		},
		expect.any(Function),
	);
});

it.each(["stall", "failure"])(
	"renders a genuinely changed live error immediately despite a storage %s",
	async (condition) => {
		polledStatus = {
			...failed,
			recoverable: false,
			shareUrl: uncertain.shareUrl,
		};
		await mountPage();
		if (condition === "stall") deferFailedLookup = true;
		else storageReadFailures = 1;
		const changed = {
			...failed,
			message: "The recorder saved its local copy",
			shareUrl: "https://cap.test/s/new",
		};
		broadcast(changed);
		expect(document.getElementById("upload-detail")?.textContent).toBe(
			changed.message,
		);
		expect(document.getElementById("share-link")?.getAttribute("href")).toBe(
			changed.shareUrl,
		);
		expect(document.getElementById("error-actions")?.hidden).toBe(true);
		await vi.advanceTimersByTimeAsync(0);
		if (condition === "stall") {
			const firstLookup = pendingFailedLookup;
			expect(firstLookup).toBeDefined();
			const newer = { ...changed, message: "New error", shareUrl: undefined };
			broadcast(newer);
			expect(document.getElementById("upload-detail")?.textContent).toBe(
				newer.message,
			);
			expect(
				document.getElementById("share-link")?.getAttribute("href"),
			).toBeNull();
			pendingFailedLookup?.({ "cap-extension-failed-recordings": [] });
			await vi.advanceTimersByTimeAsync(0);
			firstLookup?.({ "cap-extension-failed-recordings": [entry] });
			await vi.advanceTimersByTimeAsync(0);
			expect(document.getElementById("upload-detail")?.textContent).toBe(
				newer.message,
			);
			expect(document.getElementById("error-actions")?.hidden).toBe(true);
		} else {
			await vi.advanceTimersByTimeAsync(2000);
			expect(document.getElementById("upload-detail")?.textContent).toBe(
				changed.message,
			);
			expect(document.getElementById("error-actions")?.hidden).toBe(false);
		}
	},
);

it("retains the terminal retry result over duplicate live errors while storage is unresolved", async () => {
	await mountPage();
	deferFailedLookup = true;
	sendMessage.mockImplementation(
		(request: { type: string }, callback: (response: unknown) => void) => {
			if (request.type === "retry-upload")
				callback({
					ok: false,
					error: "The recorded data is no longer available.",
				});
			else callback({ ok: true, status: polledStatus });
		},
	);
	document.getElementById("retry-upload")?.click();
	await vi.advanceTimersByTimeAsync(0);
	broadcast({ ...failed });
	expect(document.getElementById("upload-detail")?.textContent).toBe(
		"The recorded data is no longer available.",
	);
	expect(document.getElementById("error-actions")?.hidden).toBe(true);
	pendingFailedLookup?.({ "cap-extension-failed-recordings": [entry] });
	await vi.advanceTimersByTimeAsync(0);
	expect(document.getElementById("upload-detail")?.textContent).toBe(
		"The recorded data is no longer available.",
	);
	expect(document.getElementById("error-actions")?.hidden).toBe(true);
});

it.each([
	[true, "delete"],
	[false, "delete"],
	[true, "completed"],
	[false, "completed"],
] as const)(
	"tracks the selected partial lifecycle despite ambiguity (verification=%s, end=%s)",
	async (wasUncertain, end) => {
		polledStatus = {
			...failed,
			message: wasUncertain ? uncertain.message : failed.message,
			shareUrl: wasUncertain ? uncertain.shareUrl : undefined,
		};
		const selected = {
			...uncertain,
			completionUncertain: wasUncertain,
			shareUrl: wasUncertain ? uncertain.shareUrl : null,
		};
		const partial = {
			...selected,
			partial: true,
			message: partialEntry.message,
		};
		const other = { ...entry, sessionId: "other" };
		const third = { ...entry, sessionId: "third" };
		entries = [selected];
		await mountPage();
		await recoveryChanged([selected, other]);
		expect(document.getElementById("error-actions")?.hidden).toBe(true);
		expect(document.getElementById("upload-detail")?.textContent).toContain(
			"Choose the recording",
		);
		await recoveryChanged([partial, other]);
		const detail = document.getElementById("upload-detail");
		const link = document.getElementById("share-link");
		expect(detail?.textContent).toContain("Download it in Settings.");
		expect(detail?.textContent).toContain("Choose the recording");
		expect(document.getElementById("error-actions")?.hidden).toBe(true);
		expect(link?.hidden).toBe(!wasUncertain);
		expect(link?.getAttribute("href")).toBe(
			wasUncertain ? uncertain.shareUrl : null,
		);
		await recoveryChanged([partial]);
		expect(detail?.textContent).toContain("Download it in Settings.");
		expect(link?.hidden).toBe(!wasUncertain);
		expect(link?.getAttribute("href")).toBe(
			wasUncertain ? uncertain.shareUrl : null,
		);
		await recoveryChanged([partial, other, third]);
		expect(link?.hidden).toBe(!wasUncertain);
		if (end === "completed") {
			completedSpools = [selected.sessionId];
			storageListener(
				{ "cap-extension-completed-spools": { newValue: completedSpools } },
				"local",
			);
			await vi.advanceTimersByTimeAsync(0);
		} else await recoveryChanged([other, third]);
		broadcast(polledStatus);
		await vi.advanceTimersByTimeAsync(0);
		expect(detail?.textContent).toContain("no longer available");
		expect(detail?.textContent).not.toContain("Download it in Settings.");
		expect(detail?.textContent).toContain("Choose the recording");
		expect(link?.hidden).toBe(true);
		expect(link?.getAttribute("href")).toBeNull();
		expect(document.getElementById("error-actions")?.hidden).toBe(true);
		await recoveryChanged([other]);
		expect(detail?.textContent).toContain("no longer available");
		expect(detail?.textContent).not.toContain("Choose the recording");
		expect(document.getElementById("error-actions")?.hidden).toBe(true);
	},
);

it("reports a missing pinned local copy independently from other candidates and the live verification link", async () => {
	polledStatus = {
		...failed,
		message: uncertain.message,
		shareUrl: uncertain.shareUrl,
	};
	entries = [uncertain];
	await mountPage();
	const other = { ...entry, sessionId: "other" };
	const third = { ...entry, sessionId: "third" };
	await recoveryChanged([uncertain, other, third]);
	await recoveryChanged([other, third]);
	expect(document.getElementById("upload-detail")?.textContent).toContain(
		"no longer available",
	);
	expect(document.getElementById("upload-detail")?.textContent).toContain(
		"Choose the recording",
	);
	expect(document.getElementById("upload-detail")?.textContent).toContain(
		uncertain.message,
	);
	expect(document.getElementById("share-link")?.getAttribute("href")).toBe(
		uncertain.shareUrl,
	);
	expect(document.getElementById("error-actions")?.hidden).toBe(true);
});

it("does not restore a deleted partial session from a late ambiguous read", async () => {
	entries = [uncertain];
	await mountPage();
	const other = { ...entry, sessionId: "other" };
	await recoveryChanged([partialEntry, other]);
	expect(document.getElementById("upload-detail")?.textContent).toContain(
		"Download it in Settings.",
	);
	deferFailedLookup = true;
	await recoveryChanged([partialEntry, other]);
	const earlier = pendingFailedLookup;
	expect(earlier).toBeDefined();
	deferFailedLookup = false;
	await recoveryChanged([other]);
	earlier?.({ "cap-extension-failed-recordings": [partialEntry, other] });
	await vi.advanceTimersByTimeAsync(0);
	expect(document.getElementById("upload-detail")?.textContent).toContain(
		"no longer available",
	);
	expect(
		document.getElementById("share-link")?.getAttribute("href"),
	).toBeNull();
	expect(document.getElementById("error-actions")?.hidden).toBe(true);
});

it("shows a changed live status during a failed partial lookup, then reconciles the selected copy", async () => {
	entries = [uncertain];
	await mountPage();
	const other = { ...entry, sessionId: "other" };
	await recoveryChanged([uncertain, other]);
	storageReadFailures = 2;
	await recoveryChanged([partialEntry, other]);
	const changed = {
		...failed,
		message: "A different live error",
		shareUrl: uncertain.shareUrl,
	};
	broadcast(changed);
	expect(document.getElementById("upload-detail")?.textContent).toContain(
		changed.message,
	);
	expect(document.getElementById("share-link")?.getAttribute("href")).toBe(
		uncertain.shareUrl,
	);
	await vi.advanceTimersByTimeAsync(2000);
	expect(document.getElementById("upload-detail")?.textContent).toContain(
		"Download it in Settings.",
	);
	expect(document.getElementById("share-link")?.getAttribute("href")).toBe(
		uncertain.shareUrl,
	);
	expect(document.getElementById("error-actions")?.hidden).toBe(true);
	broadcast({
		phase: "uploading",
		videoId: videoA,
		startedAt: 1,
		updatedAt: 2,
		durationMs: 1,
	});
	expect(document.getElementById("upload-title")?.textContent).toBe(
		"Uploading your Cap",
	);
});

it.each([true, false])(
	"keeps only a selected copy's legitimate verification source through candidate changes (live=%s)",
	async (live) => {
		const remoteUrl = "https://cap.test/s/remote";
		const savedUrl = "https://cap.test/s/saved";
		const otherUrl = "https://cap.test/s/other";
		const selected = { ...uncertain, shareUrl: savedUrl };
		const partial = {
			...selected,
			partial: true,
			message: partialEntry.message,
		};
		const other = { ...uncertain, sessionId: "other", shareUrl: otherUrl };
		polledStatus = live
			? { ...failed, message: uncertain.message, shareUrl: remoteUrl }
			: { phase: "idle" };
		entries = live ? [selected] : [partial];
		await mountPage();
		const link = document.getElementById("share-link");
		const detail = document.getElementById("upload-detail");
		await recoveryChanged([partial, other]);
		expect(link?.getAttribute("href")).toBe(live ? remoteUrl : null);
		expect(detail?.textContent).toContain("Choose the recording");
		expect(detail?.textContent).toContain("Download it in Settings.");
		expect(document.getElementById("error-actions")?.hidden).toBe(true);
		await recoveryChanged([partial]);
		expect(link?.getAttribute("href")).toBe(live ? remoteUrl : savedUrl);
		await recoveryChanged([other, { ...other, sessionId: "third" }]);
		expect(detail?.textContent).toContain("no longer available");
		expect(detail?.textContent).toContain("Choose the recording");
		expect(link?.getAttribute("href")).toBeNull();
		expect(document.getElementById("error-actions")?.hidden).toBe(true);
		await recoveryChanged([other]);
		expect(detail?.textContent).not.toContain("Choose the recording");
		expect(link?.getAttribute("href")).toBeNull();
		expect(document.getElementById("retry-upload")?.hidden).toBe(true);
	},
);

it.each([
	["settled", "broadcast", false],
	["stalled", "session", true],
	["failed", "broadcast", true],
	["stalled", "broadcast", false],
] as const)(
	"disables local recovery after a %s lookup and %s error (verification=%s)",
	async (condition, source, verify) => {
		entries = [uncertain];
		polledStatus = { ...failed, shareUrl: uncertain.shareUrl };
		await mountPage();
		const other = { ...entry, sessionId: "other" };
		const candidates = [uncertain, other];
		await recoveryChanged(candidates);
		const detail = document.getElementById("upload-detail");
		const link = document.getElementById("share-link");
		expect(detail?.textContent).toContain("Choose the recording");
		if (condition === "stalled") deferFailedLookup = true;
		if (condition === "failed") storageReadFailures = 1;
		await recoveryChanged(candidates);
		const earlier = pendingFailedLookup;
		if (condition === "stalled") expect(earlier).toBeDefined();
		const disabled = {
			...failed,
			message: "Local recovery disabled",
			recoverable: false,
			shareUrl: verify ? "https://cap.test/s/updated" : undefined,
		};
		polledStatus = disabled;
		if (source === "session") {
			storageListener(
				{ "cap-extension-recording-state": { newValue: { status: disabled } } },
				"session",
			);
			await vi.advanceTimersByTimeAsync(0);
		} else broadcast(disabled);
		expect(detail?.textContent).toBe(disabled.message);
		expect(link?.getAttribute("href")).toBe(disabled.shareUrl ?? null);
		expect(document.getElementById("error-actions")?.hidden).toBe(true);
		expect(document.getElementById("retry-upload")?.hidden).toBe(true);
		deferFailedLookup = false;
		const reads = localReads;
		earlier?.({ "cap-extension-failed-recordings": candidates });
		await recoveryChanged(candidates);
		await vi.advanceTimersByTimeAsync(2000);
		expect(localReads).toBe(reads);
		expect(detail?.textContent).toBe(disabled.message);
		expect(link?.getAttribute("href")).toBe(disabled.shareUrl ?? null);
		await recoveryChanged([other]);
		broadcast({ ...failed, message: "Local recovery available again" });
		await vi.advanceTimersByTimeAsync(0);
		expect(detail?.textContent).toContain("no longer available");
		expect(detail?.textContent).not.toContain("Choose the recording");
		expect(document.getElementById("error-actions")?.hidden).toBe(true);
		await recoveryChanged([uncertain]);
		expect(document.getElementById("error-actions")?.hidden).toBe(false);
	},
);

it("does not restore local guidance for a disabled live error after a terminal retry result", async () => {
	await mountPage();
	sendMessage.mockImplementation(
		(request: { type: string }, callback: (response: unknown) => void) =>
			callback(
				request.type === "retry-upload"
					? { ok: false, error: "The recorded data is no longer available." }
					: { ok: true, status: polledStatus },
			),
	);
	document.getElementById("retry-upload")?.click();
	await vi.advanceTimersByTimeAsync(0);
	const other = { ...entry, sessionId: "other" };
	await recoveryChanged([entry, other]);
	const detail = document.getElementById("upload-detail");
	expect(detail?.textContent).toContain("Choose the recording");
	broadcast({ ...failed, recoverable: false });
	const reads = localReads;
	await recoveryChanged([partialEntry, other]);
	await vi.advanceTimersByTimeAsync(2000);
	expect(detail?.textContent).toBe("The recorded data is no longer available.");
	expect(document.getElementById("error-actions")?.hidden).toBe(true);
	expect(localReads).toBe(reads);
});
