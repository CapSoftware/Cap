import type { VideoId } from "@cap/recorder-core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
	AUTH_KEY,
	defaultSettings,
	SETTINGS_KEY,
	WEBCAM_PREVIEW_DISMISSED_KEY,
} from "../shared/storage";
import { RECORDING_STATE_KEY } from "../shared/storage-keys";
import type {
	BootstrapData,
	ExtensionAuth,
	OffscreenResponse,
	RecordingStatus,
	ServiceWorkerResponse,
} from "../shared/types";

type MessageListener = Parameters<
	typeof chrome.runtime.onMessage.addListener
>[0];

let onMessage: MessageListener;
let stored: Record<string, unknown>;
type OffscreenReply = (response?: OffscreenResponse) => void;
const sendRuntimeMessage =
	vi.fn<(_message: unknown, reply: OffscreenReply) => void>();
const cacheKey = "cap-extension-bootstrap-cache";
let cacheSaved: ReturnType<typeof deferred<void>>;
let tabOpened: ReturnType<typeof deferred<void>>;
let offscreenPresent: boolean;
let closeOffscreenDocument: ReturnType<typeof vi.fn>;
let onActionClicked: (tab: chrome.tabs.Tab) => void;
let tabsApi: Record<string, ReturnType<typeof vi.fn>>;
let sessionSet: ReturnType<typeof vi.fn>;
let openTabs: Array<{ id: number; url: string }>;

const liveStatus: RecordingStatus = {
	phase: "recording",
	startedAt: 1,
	durationMs: 1000,
	updatedAt: 1001,
};

beforeEach(async () => {
	vi.resetModules();
	stored = {};
	sendRuntimeMessage.mockReset();
	cacheSaved = deferred<void>();
	tabOpened = deferred<void>();
	offscreenPresent = false;
	openTabs = [];
	const storage = {
		get: (_keys: string[], callback: (items: object) => void) =>
			callback({ ...stored }),
		set: (items: object, callback: () => void) => {
			Object.assign(stored, items);
			callback();
			if (cacheKey in items) cacheSaved.resolve();
		},
		remove: (keys: string | string[], callback: () => void) => {
			for (const key of typeof keys === "string" ? [keys] : keys) {
				delete stored[key];
			}
			callback();
		},
		setAccessLevel: vi.fn(),
	};
	sessionSet = vi.fn((items: object, callback: () => void) => {
		Object.assign(stored, items);
		callback();
	});
	const sessionStorage = {
		...storage,
		set: sessionSet,
	};
	tabsApi = {
		update: vi.fn((tabId, properties, callback) => {
			callback({ id: tabId, windowId: 1, ...properties });
			tabOpened.resolve();
		}),
		create: vi.fn((properties, callback) => {
			callback({ id: 99, ...properties });
			tabOpened.resolve();
		}),
		get: vi.fn((tabId: number, callback: (tab: object) => void) =>
			callback({ id: tabId, windowId: 1 }),
		),
		query: vi.fn((_query: object, callback: (tabs: object[]) => void) =>
			callback([...openTabs]),
		),
		sendMessage: vi.fn(
			(
				_tabId: number,
				_message: unknown,
				callback?: (response?: unknown) => void,
			) => callback?.({ ok: true }),
		),
	};
	closeOffscreenDocument = vi.fn((callback: () => void) => callback());
	vi.stubGlobal("chrome", {
		storage: { local: storage, session: sessionStorage },
		offscreen: { closeDocument: closeOffscreenDocument },
		runtime: {
			getURL: (path: string) => `chrome-extension://test/${path}`,
			ContextType: { OFFSCREEN_DOCUMENT: "OFFSCREEN_DOCUMENT" },
			getContexts: vi.fn((_filter, callback) => {
				callback(
					offscreenPresent
						? [{ documentUrl: chrome.runtime.getURL("offscreen.html") }]
						: [],
				);
			}),
			sendMessage: sendRuntimeMessage,
			onMessage: {
				addListener: (listener: MessageListener) => {
					onMessage = listener;
				},
			},
			onInstalled: { addListener: vi.fn() },
		},
		action: {
			setPopup: vi.fn((_options, callback) => callback()),
			setBadgeText: vi.fn((_options, callback) => callback()),
			setTitle: vi.fn((_options, callback) => callback()),
			onClicked: {
				addListener: (listener: (tab: chrome.tabs.Tab) => void) => {
					onActionClicked = listener;
				},
			},
		},
		identity: {
			getRedirectURL: () => "https://test.chromiumapp.org/",
			launchWebAuthFlow: vi.fn(),
		},
		tabs: {
			...tabsApi,
			onActivated: { addListener: vi.fn() },
			onUpdated: { addListener: vi.fn() },
			onRemoved: { addListener: vi.fn() },
		},
		windows: {
			onFocusChanged: { addListener: vi.fn() },
			getLastFocused: vi.fn((callback) => callback({ id: 1 })),
			update: vi.fn((_windowId, _properties, callback) => callback()),
			create: vi.fn(),
		},
	});
	await import("./service-worker");
});

const deferred = <T>() => {
	let resolve!: (value: T) => void;
	const promise = new Promise<T>((done) => {
		resolve = done;
	});
	return { promise, resolve };
};

const nextOffscreenRequest = () => {
	const request = deferred<OffscreenReply>();
	sendRuntimeMessage.mockImplementationOnce((_message, reply) =>
		request.resolve(reply),
	);
	return request.promise;
};

describe("signed-in requests", () => {
	const oldAuth: ExtensionAuth = {
		authApiKey: "old-fixture-key",
		userId: "old-account",
	};
	const oldBootstrap: BootstrapData = {
		user: {
			id: "old-account" as BootstrapData["user"]["id"],
			email: "old@example.invalid",
		},
		organization: {
			id: "old-organization" as BootstrapData["organization"]["id"],
			name: "Old organization",
		},
		plan: { isPro: false, maxRecordingSeconds: 300 },
	};
	let requests: ReturnType<typeof vi.fn<typeof fetch>>;

	const send = (type: "bootstrap" | "auth-start" | "auth-revoke") =>
		new Promise<ServiceWorkerResponse>((resolve) => {
			onMessage({ target: "service-worker", type }, {}, resolve);
		});

	const signIn = async (auth: ExtensionAuth) => {
		expect(await send("auth-start")).toMatchObject({ ok: true });
		const call = vi.mocked(chrome.identity.launchWebAuthFlow).mock.calls[0];
		if (!call?.[1]) throw new Error("No pending sign-in");
		const state = new URL(call[0].url).searchParams.get("state");
		const fragment = new URLSearchParams({
			state: state ?? "",
			...auth,
		});
		call[1](`https://test.chromiumapp.org/#${fragment}`);
	};

	beforeEach(() => {
		stored[AUTH_KEY] = oldAuth;
		stored[cacheKey] = { bootstrap: oldBootstrap, cachedAt: Date.now() };
		requests = vi.fn<typeof fetch>();
		requests.mockImplementation(async () => Response.json({ success: true }));
		vi.stubGlobal("fetch", requests);
	});

	it("asks before recording when the selected microphone cannot be opened", async () => {
		requests.mockImplementation(async () => Response.json(oldBootstrap));
		offscreenPresent = true;
		const probe = nextOffscreenRequest();
		const confirmation = deferred<string>();
		const sendMessage = vi.fn(
			(_id: number, message: { requestId: string }, callback: () => void) => {
				callback();
				confirmation.resolve(message.requestId);
			},
		);
		Object.assign(chrome.tabs, { sendMessage });
		const started = new Promise<ServiceWorkerResponse>((resolve) => {
			onMessage(
				{
					target: "service-worker",
					type: "start-recording",
					mode: "fullscreen",
				},
				{ tab: { id: 7, url: "https://example.test/" } as chrome.tabs.Tab },
				resolve,
			);
		});
		const reply = await probe;
		expect(sendRuntimeMessage).toHaveBeenCalledTimes(1);
		offscreenPresent = false;
		reply({
			ok: true,
			micProbe: { available: false, hasSound: false },
		});
		const requestId = await confirmation.promise;
		expect(sendMessage).toHaveBeenCalledWith(
			7,
			expect.objectContaining({
				type: "overlay-confirm",
				variant: "unavailable",
			}),
			expect.any(Function),
		);
		onMessage(
			{
				target: "service-worker",
				type: "confirm-result",
				requestId,
				confirmed: false,
			},
			{},
			vi.fn(),
		);
		expect(await started).toMatchObject({ ok: false, canceled: true });
		expect(chrome.runtime.sendMessage).not.toHaveBeenCalledWith(
			expect.objectContaining({ type: "start-recording" }),
			expect.any(Function),
		);
	});

	it("does not restore a signed-out account when a background refresh finishes", async () => {
		const stale = deferred<Response>();
		requests.mockImplementation(async (url) =>
			String(url).endsWith("/bootstrap")
				? stale.promise
				: Response.json({ success: true }),
		);
		expect(await send("bootstrap")).toMatchObject({
			ok: true,
			bootstrap: oldBootstrap,
		});
		expect(await send("auth-revoke")).toMatchObject({ ok: true, auth: null });

		stale.resolve(Response.json(oldBootstrap));
		await new Promise<void>((resolve) => setImmediate(resolve));

		expect(stored[AUTH_KEY]).toBeUndefined();
		expect(stored[cacheKey]).toBeUndefined();
		expect(await send("bootstrap")).toMatchObject({ ok: true, auth: null });
	});

	it.each(["old-account", "new-account"])(
		"starts a fresh request after signing in as %s and ignores the old response",
		async (userId) => {
			const stale = deferred<Response>();
			const fresh = deferred<Response>();
			const freshRequested = deferred<void>();
			const newAuth = { authApiKey: "new-fixture-key", userId };
			const newBootstrap: BootstrapData = {
				user: {
					id: userId as BootstrapData["user"]["id"],
					email: "new@example.invalid",
				},
				organization: {
					id: "new-organization" as BootstrapData["organization"]["id"],
					name: "New organization",
				},
				plan: { isPro: true, maxRecordingSeconds: null },
			};
			requests.mockImplementation(async (url, options) => {
				if (!String(url).endsWith("/bootstrap")) {
					return Response.json({ success: true });
				}
				if (
					new Headers(options?.headers).get("Authorization") ===
					`Bearer ${oldAuth.authApiKey}`
				)
					return stale.promise;
				freshRequested.resolve();
				return fresh.promise;
			});
			await send("bootstrap");
			await signIn(newAuth);
			await freshRequested.promise;
			expect(stored[AUTH_KEY]).toEqual(newAuth);
			expect(requests).toHaveBeenCalledWith(
				expect.stringContaining("/bootstrap"),
				expect.objectContaining({
					headers: expect.objectContaining({
						Authorization: `Bearer ${newAuth.authApiKey}`,
					}),
				}),
			);
			expect(stored[cacheKey]).toBeUndefined();
			fresh.resolve(Response.json(newBootstrap));
			await cacheSaved.promise;
			expect(stored[cacheKey]).toMatchObject({ bootstrap: newBootstrap });
			stale.resolve(Response.json(oldBootstrap));
			await new Promise<void>((resolve) => setImmediate(resolve));

			expect(await send("bootstrap")).toMatchObject({
				ok: true,
				auth: newAuth,
				bootstrap: newBootstrap,
			});
			expect(stored[cacheKey]).toMatchObject({ bootstrap: newBootstrap });
		},
	);

	it("discards an initial fetch that finishes after sign-out", async () => {
		delete stored[cacheKey];
		const stale = deferred<Response>();
		const requested = deferred<void>();
		requests.mockImplementation(async (url) => {
			if (!String(url).endsWith("/bootstrap"))
				return Response.json({ success: true });
			requested.resolve();
			return stale.promise;
		});
		const loading = send("bootstrap");
		await requested.promise;
		expect(requests).toHaveBeenCalledTimes(1);
		await send("auth-revoke");
		stale.resolve(Response.json(oldBootstrap));

		expect(await loading).toMatchObject({ ok: false });
		expect(stored[cacheKey]).toBeUndefined();
	});

	it("ignores another account's persisted cache after a worker restart", async () => {
		stored[AUTH_KEY] = { ...oldAuth, userId: "new-account" };
		const newBootstrap: BootstrapData = {
			...oldBootstrap,
			user: {
				id: "new-account" as BootstrapData["user"]["id"],
				email: "new@example.invalid",
			},
			plan: { isPro: true, maxRecordingSeconds: null },
		};
		requests.mockImplementation(async () => Response.json(newBootstrap));

		expect(await send("bootstrap")).toMatchObject({
			ok: true,
			bootstrap: newBootstrap,
		});
	});
});

afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

const broadcast = (status: RecordingStatus) =>
	onMessage(
		{
			target: "recording-status",
			type: "recording-status-changed",
			status,
		},
		{},
		vi.fn(),
	);

const pollStatus = () =>
	new Promise<ServiceWorkerResponse>((resolve) => {
		onMessage(
			{ target: "service-worker", type: "get-recording-status" },
			{},
			resolve,
		);
	});

describe("recording status synchronization", () => {
	it.each(["recording", "paused", "uploading"] as const)(
		"restores %s from the offscreen document after a worker restart",
		async (phase) => {
			const currentStatus = { ...liveStatus, phase };
			offscreenPresent = true;
			const poll = nextOffscreenRequest();
			const response = pollStatus();
			const reply = await poll;
			expect(chrome.runtime.getContexts).toHaveBeenCalledTimes(2);
			expect(sendRuntimeMessage).toHaveBeenCalledTimes(1);
			reply({ ok: true, status: currentStatus });

			expect(await response).toMatchObject({ ok: true, status: currentStatus });
			expect(stored[RECORDING_STATE_KEY]).toMatchObject({
				status: currentStatus,
			});
		},
	);

	it.each([
		{
			phase: "completed",
			videoId: "video" as VideoId,
			shareUrl: "https://cap.so/s/video",
		},
		{ phase: "error", message: "Upload failed", recoverable: true },
	] satisfies RecordingStatus[])(
		"preserves a newer $phase broadcast over an older poll response",
		async (nextStatus) => {
			offscreenPresent = true;
			const poll = nextOffscreenRequest();
			const response = pollStatus();
			const reply = await poll;
			expect(chrome.runtime.getContexts).toHaveBeenCalledTimes(2);
			expect(sendRuntimeMessage).toHaveBeenCalledTimes(1);

			broadcast(nextStatus);
			reply({ ok: true, status: liveStatus });

			expect(await response).toMatchObject({ ok: true, status: nextStatus });
			expect(stored[RECORDING_STATE_KEY]).toMatchObject({ status: nextStatus });
			expect(chrome.action.setBadgeText).toHaveBeenLastCalledWith(
				{ text: "" },
				expect.any(Function),
			);
		},
	);

	it("preserves a recording broadcast received while checking for the offscreen document", async () => {
		vi.mocked(chrome.runtime.getContexts).mockImplementationOnce(
			(_filter, callback) => {
				broadcast(liveStatus);
				callback([]);
			},
		);
		const response = pollStatus();

		expect(await response).toMatchObject({ ok: true, status: liveStatus });
		expect(stored[RECORDING_STATE_KEY]).toMatchObject({ status: liveStatus });
	});

	it("clears a phantom recording when its offscreen document is gone", async () => {
		broadcast(liveStatus);
		const response = pollStatus();

		expect(await response).toMatchObject({
			ok: true,
			status: { phase: "idle" },
		});
		expect(stored[RECORDING_STATE_KEY]).toMatchObject({
			status: { phase: "idle" },
		});
	});
});

describe("offscreen messaging", () => {
	it("retries a request that reached the extension before the offscreen listener", async () => {
		vi.useFakeTimers();
		offscreenPresent = true;
		const first = nextOffscreenRequest();
		const retry = nextOffscreenRequest();
		const response = new Promise<ServiceWorkerResponse>((resolve) => {
			onMessage(
				{ target: "service-worker", type: "pause-recording" },
				{},
				resolve,
			);
		});
		const firstReply = await first;
		expect(sendRuntimeMessage).toHaveBeenCalledTimes(1);
		const runtime = chrome.runtime as { lastError?: { message: string } };
		runtime.lastError = {
			message: "The message port closed before a response was received.",
		};
		firstReply();
		runtime.lastError = undefined;

		await vi.runAllTimersAsync();
		const retryReply = await retry;
		expect(chrome.runtime.getContexts).toHaveBeenCalledTimes(2);
		expect(sendRuntimeMessage).toHaveBeenCalledTimes(2);
		const pausedStatus = { ...liveStatus, phase: "paused" as const };
		retryReply({ ok: true, status: pausedStatus });

		expect(await response).toMatchObject({ ok: true, status: pausedStatus });
	});
});

describe("recorder on browser pages", () => {
	it("does not broadcast a stale hide while an idle tab gains focus", async () => {
		const tab = { id: 7, active: true, url: "https://cap.test/" };
		const sendMessage = vi.fn((_id, _message, callback) => callback());
		Object.assign(chrome.tabs, {
			get: (_id: number, callback: (value: object) => void) => callback(tab),
			query: (_query: object, callback: (tabs: object[]) => void) =>
				callback([tab]),
			sendMessage,
		});
		stored[SETTINGS_KEY] = {
			...defaultSettings,
			webcam: { ...defaultSettings.webcam, enabled: true, deviceId: "camera" },
		};
		const result = await new Promise<ServiceWorkerResponse>((resolve) => {
			onMessage(
				{
					target: "service-worker",
					type: "recording-capture-source",
					source: {
						requestedMode: "tab",
						detectedMode: "tab",
						displaySurface: "browser",
						label: null,
						tabId: tab.id,
					},
				},
				{},
				resolve,
			);
		});
		expect(result.ok).toBe(true);
		expect(tabsApi.update).toHaveBeenCalledOnce();
		expect(sendMessage).not.toHaveBeenCalled();
	});

	it("only sends the countdown to active tabs and the captured tab", async () => {
		const sendMessage = vi.fn((_id, _message, callback) => callback());
		Object.assign(chrome.tabs, {
			query: (_query: object, callback: (tabs: object[]) => void) =>
				callback([
					{ id: 1, active: true },
					{ id: 2, active: false },
					{ id: 3, active: false },
				]),
			sendMessage,
		});
		const endsAt = Date.now() + 3000;
		const result = await new Promise<ServiceWorkerResponse>((resolve) => {
			onMessage(
				{
					target: "service-worker",
					type: "show-countdown",
					seconds: 3,
					durationMs: 3000,
					endsAt,
					tabId: 3,
				},
				{},
				resolve,
			);
		});
		expect(result.ok).toBe(true);
		expect(sendMessage.mock.calls.map(([id]) => id)).toEqual([1, 3]);
		expect(sendMessage).toHaveBeenCalledWith(
			3,
			{ type: "overlay-countdown", seconds: 3, durationMs: 3000, endsAt },
			expect.any(Function),
		);
	});

	it("retries the preview while the welcome page switches overlay listeners", async () => {
		const tab = {
			id: 7,
			url: chrome.runtime.getURL("welcome.html"),
		} as chrome.tabs.Tab;
		stored[AUTH_KEY] = { authApiKey: "fixture-key", userId: "test-user" };
		stored[SETTINGS_KEY] = {
			...defaultSettings,
			webcam: { ...defaultSettings.webcam, enabled: true, deviceId: "camera" },
		};
		const runtime = chrome.runtime as { lastError?: { message: string } };
		const sendMessage = vi
			.fn((_tabId, _message, callback) => callback())
			.mockImplementationOnce((_tabId, _message, callback) => {
				runtime.lastError = { message: "Receiving end does not exist." };
				callback();
				runtime.lastError = undefined;
			});
		Object.assign(chrome.tabs, {
			get: (_id: number, callback: (tab: chrome.tabs.Tab) => void) =>
				callback(tab),
			sendMessage,
		});

		const response = await new Promise<ServiceWorkerResponse>((resolve) => {
			onMessage(
				{ target: "service-worker", type: "show-recorder-panel" },
				{ tab, frameId: 0, url: tab.url },
				resolve,
			);
		});

		expect(response.ok).toBe(true);
		expect(sendMessage).toHaveBeenCalledTimes(2);
		expect(sendMessage).toHaveBeenLastCalledWith(
			tab.id,
			expect.objectContaining({ type: "overlay-settings" }),
			expect.any(Function),
		);
	});

	const clickOn = async (url: string) => {
		onActionClicked({ id: 7, index: 2, windowId: 1, url } as chrome.tabs.Tab);
		await tabOpened.promise;
		expect(
			tabsApi.update.mock.calls.length + tabsApi.create.mock.calls.length,
		).toBe(1);
	};
	const capPage = expect.stringMatching(
		/^chrome-extension:\/\/test\/how-it-works\.html\?recorder=open$/,
	);

	it.each(["chrome://newtab/", "edge://newtab/"])(
		"replaces an empty %s with the recorder page",
		async (url) => {
			await clickOn(url);

			expect(tabsApi.update).toHaveBeenCalledWith(
				7,
				{ url: capPage, active: true },
				expect.any(Function),
			);
			expect(tabsApi.create).not.toHaveBeenCalled();
		},
	);

	it("opens the recorder page beside any other browser page", async () => {
		await clickOn("chrome://settings/");

		expect(tabsApi.create).toHaveBeenCalledWith(
			expect.objectContaining({
				url: capPage,
				active: true,
				windowId: 1,
				index: 3,
				openerTabId: 7,
			}),
			expect.any(Function),
		);
		expect(tabsApi.update).not.toHaveBeenCalled();
	});
});

describe("canceling a start after a worker restart", () => {
	// The restarted worker has no handle on the pending start; the recorder
	// answers every request with its current start status.
	const cancelWith = async (
		status: RecordingStatus,
		settledStatus: RecordingStatus = status,
	) => {
		vi.useFakeTimers();
		offscreenPresent = true;
		let replies = 0;
		sendRuntimeMessage.mockImplementation((_message, reply) => {
			replies += 1;
			// Sync, stop and the stage check see the pending start; later
			// polls see it unwound.
			reply({ ok: true, status: replies <= 3 ? status : settledStatus });
		});
		const response = new Promise<ServiceWorkerResponse>((resolve) => {
			onMessage(
				{ target: "service-worker", type: "cancel-recording-start" },
				{},
				resolve,
			);
		});
		await vi.runAllTimersAsync();
		return response;
	};

	it("closes the recorder when the start is still waiting on the picker", async () => {
		const response = await cancelWith({
			phase: "creating",
			capturePending: true,
		});

		expect(closeOffscreenDocument).toHaveBeenCalledTimes(1);
		expect(response).toMatchObject({ ok: true, status: { phase: "idle" } });
	});

	it("lets a start past the picker unwind itself", async () => {
		await cancelWith({ phase: "creating" }, { phase: "idle" });

		expect(closeOffscreenDocument).not.toHaveBeenCalled();
		expect(chrome.runtime.sendMessage).toHaveBeenCalledWith(
			{ target: "offscreen", type: "stop-recording" },
			expect.any(Function),
		);
	});
});

describe("upload progress broadcasts", () => {
	const sendRecordingBroadcast = (status: RecordingStatus) => {
		const settled = deferred<unknown>();
		onMessage(
			{
				target: "recording-status",
				type: "recording-status-changed",
				status,
			},
			{},
			(response: unknown) => settled.resolve(response),
		);
		if (status.phase === "recording" || status.phase === "paused") {
			settled.resolve(undefined);
		}
		return settled.promise;
	};

	const uploadingStatus = (tick: number): RecordingStatus => ({
		phase: "uploading",
		videoId: "video-1" as VideoId,
		startedAt: 1,
		durationMs: 1000,
		updatedAt: 2000 + tick * 500,
		uploadStatus: {
			status: "uploadingVideo",
			capId: "video-1",
			progress: tick * 10,
			thumbnailUrl: undefined,
		},
	});

	it("hides overlays only on phase transitions instead of every upload progress tick", async () => {
		const getContexts = chrome.runtime.getContexts as ReturnType<typeof vi.fn>;
		getContexts.mockImplementation(
			(_filter: object, callback: (contexts: object[]) => void) => callback([]),
		);
		openTabs = Array.from({ length: 20 }, (_, index) => ({
			id: index + 1,
			url: `https://example.com/tab-${index + 1}`,
		}));

		await sendRecordingBroadcast(liveStatus);
		tabsApi.query.mockClear();
		tabsApi.sendMessage.mockClear();
		sessionSet.mockClear();
		getContexts.mockClear();

		for (let tick = 1; tick <= 10; tick++) {
			await sendRecordingBroadcast(uploadingStatus(tick));
		}

		const dismissedWrites = sessionSet.mock.calls.filter(
			([items]) =>
				typeof items === "object" &&
				items !== null &&
				WEBCAM_PREVIEW_DISMISSED_KEY in items,
		);
		expect(
			tabsApi.sendMessage.mock.calls.filter(
				([, message]) =>
					typeof message === "object" &&
					message !== null &&
					"type" in message &&
					message.type === "overlay-hide",
			),
		).toHaveLength(20);
		expect(dismissedWrites).toHaveLength(1);
		expect(getContexts).toHaveBeenCalledTimes(1);
	});

	it("does not launch a second overlay hide while the first hide is still awaiting tab replies", async () => {
		const getContexts = chrome.runtime.getContexts as ReturnType<typeof vi.fn>;
		getContexts.mockImplementation(
			(_filter: object, callback: (contexts: object[]) => void) => callback([]),
		);
		openTabs = [
			{ id: 1, url: "https://example.com/tab-1" },
			{ id: 2, url: "https://example.com/tab-2" },
		];
		const hideDispatched = deferred<void>();
		const pendingTabReplies: Array<() => void> = [];
		tabsApi.sendMessage.mockImplementation(
			(
				_tabId: number,
				message: unknown,
				callback?: (response?: unknown) => void,
			) => {
				if (
					typeof message === "object" &&
					message !== null &&
					"type" in message &&
					message.type === "overlay-hide"
				) {
					pendingTabReplies.push(() => callback?.({ ok: true }));
					if (pendingTabReplies.length === openTabs.length) {
						hideDispatched.resolve();
					}
					return;
				}
				callback?.({ ok: true });
			},
		);

		onMessage(
			{ target: "service-worker", type: "webcam-preview-ready" },
			{ tab: { id: 1 } as chrome.tabs.Tab },
			() => undefined,
		);
		await sendRecordingBroadcast(liveStatus);
		tabsApi.sendMessage.mockClear();
		sessionSet.mockClear();
		getContexts.mockClear();

		const firstTick = sendRecordingBroadcast(uploadingStatus(1));
		await hideDispatched.promise;
		const secondTick = sendRecordingBroadcast(uploadingStatus(2));

		while (pendingTabReplies.length > 0) {
			pendingTabReplies.shift()?.();
		}
		await Promise.all([firstTick, secondTick]);

		const overlayHideSends = tabsApi.sendMessage.mock.calls.filter(
			([, message]) =>
				typeof message === "object" &&
				message !== null &&
				"type" in message &&
				message.type === "overlay-hide",
		);
		expect(overlayHideSends).toHaveLength(2);
		expect(getContexts).toHaveBeenCalledTimes(1);
	});

	it("retries hiding overlays on the next upload tick if saving the dismissed flag fails", async () => {
		const getContexts = chrome.runtime.getContexts as ReturnType<typeof vi.fn>;
		getContexts.mockImplementation(
			(_filter: object, callback: (contexts: object[]) => void) => callback([]),
		);
		openTabs = [
			{ id: 1, url: "https://example.com/tab-1" },
			{ id: 2, url: "https://example.com/tab-2" },
		];
		await sendRecordingBroadcast(liveStatus);
		tabsApi.sendMessage.mockClear();
		getContexts.mockClear();

		let failDismissalOnce = true;
		sessionSet.mockImplementation((items: object, callback: () => void) => {
			if (failDismissalOnce && WEBCAM_PREVIEW_DISMISSED_KEY in items) {
				failDismissalOnce = false;
				(chrome.runtime as { lastError?: { message: string } }).lastError = {
					message: "Storage error",
				};
				callback();
				delete (chrome.runtime as { lastError?: { message: string } })
					.lastError;
				return;
			}
			Object.assign(stored, items);
			callback();
		});

		const firstResult = await sendRecordingBroadcast(uploadingStatus(1));
		expect(firstResult).toEqual({ ok: false });
		expect(tabsApi.sendMessage).not.toHaveBeenCalledWith(
			expect.any(Number),
			{ type: "overlay-hide" },
			expect.any(Function),
		);

		const secondResult = await sendRecordingBroadcast(uploadingStatus(2));
		expect(secondResult).toEqual({ ok: true });
		const thirdResult = await sendRecordingBroadcast(uploadingStatus(3));
		expect(thirdResult).toEqual({ ok: true });

		const overlayHideSends = tabsApi.sendMessage.mock.calls.filter(
			([, message]) =>
				typeof message === "object" &&
				message !== null &&
				"type" in message &&
				message.type === "overlay-hide",
		);
		expect(overlayHideSends).toHaveLength(2);
		expect(getContexts).toHaveBeenCalledTimes(1);
	});

	it("still hides overlays once after a worker restart even if a status poll restored uploading first", async () => {
		const getContexts = chrome.runtime.getContexts as ReturnType<typeof vi.fn>;
		getContexts.mockImplementation(
			(_filter: object, callback: (contexts: object[]) => void) =>
				callback([{ contextType: "OFFSCREEN_DOCUMENT" }]),
		);
		const sendMessage = chrome.runtime.sendMessage as ReturnType<typeof vi.fn>;
		sendMessage.mockImplementation(
			(
				message: { type?: string },
				callback: (response: OffscreenResponse) => void,
			) => {
				if (message.type === "get-recording-status") {
					callback({ ok: true, status: uploadingStatus(1) });
					return;
				}
				callback({ ok: true });
			},
		);
		openTabs = [
			{ id: 1, url: "https://example.com/tab-1" },
			{ id: 2, url: "https://example.com/tab-2" },
		];

		const polled = deferred<ServiceWorkerResponse>();
		onMessage(
			{ target: "service-worker", type: "get-recording-status" },
			{},
			(response: ServiceWorkerResponse) => polled.resolve(response),
		);
		await polled.promise;
		tabsApi.sendMessage.mockClear();

		await sendRecordingBroadcast(uploadingStatus(2));
		await sendRecordingBroadcast(uploadingStatus(3));

		const overlayHideSends = tabsApi.sendMessage.mock.calls.filter(
			([, message]) =>
				typeof message === "object" &&
				message !== null &&
				"type" in message &&
				message.type === "overlay-hide",
		);
		expect(overlayHideSends).toHaveLength(2);
	});

	it("hides overlays once when stop-recording returns uploading alongside the uploading broadcast", async () => {
		const getContexts = chrome.runtime.getContexts as ReturnType<typeof vi.fn>;
		getContexts.mockImplementation(
			(_filter: object, callback: (contexts: object[]) => void) =>
				callback([{ contextType: "OFFSCREEN_DOCUMENT" }]),
		);
		openTabs = [
			{ id: 1, url: "https://example.com/tab-1" },
			{ id: 2, url: "https://example.com/tab-2" },
		];
		await sendRecordingBroadcast(liveStatus);
		tabsApi.sendMessage.mockClear();
		sessionSet.mockClear();

		let broadcastPromise: Promise<unknown> | undefined;
		const sendMessage = chrome.runtime.sendMessage as ReturnType<typeof vi.fn>;
		sendMessage.mockImplementation(
			(
				message: { type?: string },
				callback: (response: OffscreenResponse) => void,
			) => {
				if (message.type === "stop-recording") {
					const status = uploadingStatus(1);
					broadcastPromise = sendRecordingBroadcast(status);
					callback({ ok: true, status });
					return;
				}
				callback({ ok: true });
			},
		);

		const stopResult = deferred<ServiceWorkerResponse>();
		onMessage(
			{ target: "service-worker", type: "stop-recording" },
			{},
			(response: ServiceWorkerResponse) => stopResult.resolve(response),
		);
		await stopResult.promise;
		await broadcastPromise;

		const overlayHideSends = tabsApi.sendMessage.mock.calls.filter(
			([, message]) =>
				typeof message === "object" &&
				message !== null &&
				"type" in message &&
				message.type === "overlay-hide",
		);
		const dismissedWrites = sessionSet.mock.calls.filter(
			([items]) =>
				typeof items === "object" &&
				items !== null &&
				WEBCAM_PREVIEW_DISMISSED_KEY in items,
		);
		expect(overlayHideSends).toHaveLength(2);
		expect(dismissedWrites).toHaveLength(1);
	});

	it("opens the upload tab when stop joins an overlay hide whose storage write fails", async () => {
		const getContexts = chrome.runtime.getContexts as ReturnType<typeof vi.fn>;
		getContexts.mockImplementation(
			(_filter: object, callback: (contexts: object[]) => void) =>
				callback([{ contextType: "OFFSCREEN_DOCUMENT" }]),
		);
		openTabs = [{ id: 1, url: "https://example.com/tab-1" }];
		await sendRecordingBroadcast(liveStatus);
		tabsApi.sendMessage.mockClear();

		const firstWriteHeld = deferred<() => void>();
		const stopStatusSaved = deferred<void>();
		const stopStatus = uploadingStatus(2);
		let dismissedWrites = 0;
		sessionSet.mockImplementation(
			(items: Record<string, unknown>, callback: () => void) => {
				if (WEBCAM_PREVIEW_DISMISSED_KEY in items) {
					dismissedWrites += 1;
					if (dismissedWrites === 1) {
						firstWriteHeld.resolve(() => {
							const runtime = chrome.runtime as {
								lastError?: { message: string };
							};
							runtime.lastError = { message: "Storage error" };
							callback();
							delete runtime.lastError;
						});
						return;
					}
				}
				Object.assign(stored, items);
				callback();
				const shared = items[RECORDING_STATE_KEY] as
					| { status: RecordingStatus }
					| undefined;
				if (shared?.status === stopStatus) stopStatusSaved.resolve();
			},
		);
		const sendMessage = chrome.runtime.sendMessage as ReturnType<typeof vi.fn>;
		sendMessage.mockImplementation(
			(
				message: { type?: string },
				callback: (response: OffscreenResponse) => void,
			) =>
				callback(
					message.type === "stop-recording"
						? { ok: true, status: stopStatus }
						: { ok: true },
				),
		);

		const joinedTick = sendRecordingBroadcast(uploadingStatus(1));
		const failFirstWrite = await firstWriteHeld.promise;
		const stopResult = deferred<ServiceWorkerResponse>();
		onMessage(
			{ target: "service-worker", type: "stop-recording" },
			{},
			(response: ServiceWorkerResponse) => stopResult.resolve(response),
		);
		await stopStatusSaved.promise;
		expect(tabsApi.create).not.toHaveBeenCalled();
		expect(dismissedWrites).toBe(1);
		failFirstWrite();

		await expect(joinedTick).resolves.toEqual({ ok: false });
		await expect(stopResult.promise).resolves.toEqual({
			ok: true,
			status: stopStatus,
		});
		await tabOpened.promise;
		expect(tabsApi.create).toHaveBeenCalledExactlyOnceWith(
			{
				active: true,
				url: "chrome-extension://test/uploading.html?videoId=video-1",
			},
			expect.any(Function),
		);

		await sendRecordingBroadcast(uploadingStatus(3));
		expect(tabsApi.sendMessage).toHaveBeenCalledWith(
			1,
			{ type: "overlay-hide" },
			expect.any(Function),
		);
	});

	it("opens the share page when hiding overlays fails on the last broadcast", async () => {
		await sendRecordingBroadcast(liveStatus);
		stored["cap-extension-upload-progress-tab"] = 7;
		sessionSet.mockImplementation((items: object, callback: () => void) => {
			const runtime = chrome.runtime as { lastError?: { message: string } };
			if (WEBCAM_PREVIEW_DISMISSED_KEY in items) {
				runtime.lastError = { message: "Storage error" };
			}
			callback();
			delete runtime.lastError;
		});

		await sendRecordingBroadcast({
			phase: "completed",
			videoId: "video" as VideoId,
			shareUrl: "https://cap.so/s/done",
		});

		expect(tabsApi.update).toHaveBeenCalledExactlyOnceWith(
			7,
			expect.objectContaining({ url: "https://cap.so/s/done" }),
			expect.any(Function),
		);
	});

	it("hides a webcam preview that is still opening when the upload completes", async () => {
		openTabs = [{ id: 1, url: "https://example.com/tab-1" }];
		await sendRecordingBroadcast(liveStatus);
		await sendRecordingBroadcast(uploadingStatus(1));
		stored[AUTH_KEY] = { authApiKey: "fixture-key", userId: "user" };
		stored[SETTINGS_KEY] = {
			...defaultSettings,
			webcam: { ...defaultSettings.webcam, enabled: true },
		};
		const typeOf = (message: unknown) => (message as { type?: string }).type;
		offscreenPresent = true;
		sendRuntimeMessage.mockImplementation((_message, reply) =>
			reply({ ok: true, status: uploadingStatus(1) }),
		);
		const previewOpening = deferred<void>();
		tabsApi.sendMessage.mockClear();
		tabsApi.sendMessage.mockImplementation(
			(_tabId: number, message: unknown, callback?: (r?: unknown) => void) => {
				if (typeOf(message) === "overlay-settings") previewOpening.resolve();
				else callback?.({ ok: true });
			},
		);

		onActionClicked(openTabs[0] as chrome.tabs.Tab);
		await previewOpening.promise;
		expect(stored[WEBCAM_PREVIEW_DISMISSED_KEY]).toBe(false);
		await sendRecordingBroadcast({
			phase: "completed",
			videoId: "video" as VideoId,
			shareUrl: "https://cap.so/s/done",
		});

		expect(stored[WEBCAM_PREVIEW_DISMISSED_KEY]).toBe(true);
		expect(
			tabsApi.sendMessage.mock.calls.map(([, message]) => typeOf(message)),
		).toContain("overlay-hide");
	});

	it("retries a failed camera disconnect on the next upload tick without re-broadcasting tabs", async () => {
		const getContexts = chrome.runtime.getContexts as ReturnType<typeof vi.fn>;
		getContexts.mockImplementation(
			(_filter: object, callback: (contexts: object[]) => void) =>
				callback([{ contextType: "OFFSCREEN_DOCUMENT" }]),
		);
		let disconnectAttempts = 0;
		const sendMessage = chrome.runtime.sendMessage as ReturnType<typeof vi.fn>;
		sendMessage.mockImplementation(
			(
				message: { type?: string },
				callback: (response: OffscreenResponse) => void,
			) => {
				if (message.type === "disconnect-camera-previews") {
					disconnectAttempts += 1;
					callback(
						disconnectAttempts > 1
							? { ok: true }
							: { ok: false, error: "offscreen busy" },
					);
					return;
				}
				callback({ ok: true });
			},
		);
		openTabs = [
			{ id: 1, url: "https://example.com/tab-1" },
			{ id: 2, url: "https://example.com/tab-2" },
		];
		await sendRecordingBroadcast(liveStatus);
		tabsApi.sendMessage.mockClear();
		sessionSet.mockClear();
		disconnectAttempts = 0;

		await sendRecordingBroadcast(uploadingStatus(1));
		await sendRecordingBroadcast(uploadingStatus(2));
		await sendRecordingBroadcast(uploadingStatus(3));

		const overlayHideSends = tabsApi.sendMessage.mock.calls.filter(
			([, message]) =>
				typeof message === "object" &&
				message !== null &&
				"type" in message &&
				message.type === "overlay-hide",
		);
		expect(disconnectAttempts).toBe(2);
		expect(overlayHideSends).toHaveLength(2);
	});

	it("hides a webcam preview that reopens while the first upload hide is still in flight", async () => {
		const getContexts = chrome.runtime.getContexts as ReturnType<typeof vi.fn>;
		getContexts.mockImplementation(
			(_filter: object, callback: (contexts: object[]) => void) => callback([]),
		);
		openTabs = [
			{ id: 1, url: "https://example.com/tab-1" },
			{ id: 2, url: "https://example.com/tab-2" },
		];
		const firstHideDispatched = deferred<void>();
		const pendingFirstHideReplies: Array<() => void> = [];
		let holdFirstHide = true;
		tabsApi.sendMessage.mockImplementation(
			(
				_tabId: number,
				message: unknown,
				callback?: (response?: unknown) => void,
			) => {
				if (
					holdFirstHide &&
					typeof message === "object" &&
					message !== null &&
					"type" in message &&
					message.type === "overlay-hide"
				) {
					pendingFirstHideReplies.push(() => callback?.({ ok: true }));
					if (pendingFirstHideReplies.length === openTabs.length) {
						holdFirstHide = false;
						firstHideDispatched.resolve();
					}
					return;
				}
				callback?.({ ok: true });
			},
		);

		await sendRecordingBroadcast(liveStatus);
		tabsApi.sendMessage.mockClear();

		const uploadingTick = sendRecordingBroadcast(uploadingStatus(1));
		await firstHideDispatched.promise;

		onMessage(
			{ target: "service-worker", type: "webcam-preview-ready" },
			{ tab: { id: 1 } as chrome.tabs.Tab },
			() => undefined,
		);
		const completedTick = sendRecordingBroadcast({
			phase: "completed",
			videoId: "video" as VideoId,
			shareUrl: "https://cap.so/s/done",
		});

		while (pendingFirstHideReplies.length > 0) {
			pendingFirstHideReplies.shift()?.();
		}
		await Promise.all([uploadingTick, completedTick]);

		const tab1HideSends = tabsApi.sendMessage.mock.calls.filter(
			([tabId, message]) =>
				tabId === 1 &&
				typeof message === "object" &&
				message !== null &&
				"type" in message &&
				message.type === "overlay-hide",
		);
		expect(tab1HideSends).toHaveLength(2);
	});

	it("retries a failed camera disconnect after a preview reopens following an earlier successful disconnect", async () => {
		const getContexts = chrome.runtime.getContexts as ReturnType<typeof vi.fn>;
		getContexts.mockImplementation(
			(_filter: object, callback: (contexts: object[]) => void) =>
				callback([{ contextType: "OFFSCREEN_DOCUMENT" }]),
		);
		let disconnectAttempts = 0;
		const sendMessage = chrome.runtime.sendMessage as ReturnType<typeof vi.fn>;
		sendMessage.mockImplementation(
			(
				message: { type?: string },
				callback: (response: OffscreenResponse) => void,
			) => {
				if (message.type === "disconnect-camera-previews") {
					disconnectAttempts += 1;
					callback(
						disconnectAttempts === 2
							? { ok: false, error: "offscreen busy" }
							: { ok: true },
					);
					return;
				}
				callback({ ok: true });
			},
		);
		openTabs = [
			{ id: 1, url: "https://example.com/tab-1" },
			{ id: 2, url: "https://example.com/tab-2" },
		];
		await sendRecordingBroadcast(liveStatus);
		tabsApi.sendMessage.mockClear();
		disconnectAttempts = 0;

		await sendRecordingBroadcast(uploadingStatus(1));
		onMessage(
			{ target: "service-worker", type: "webcam-preview-ready" },
			{ tab: { id: 1 } as chrome.tabs.Tab },
			() => undefined,
		);
		await sendRecordingBroadcast(uploadingStatus(2));
		tabsApi.sendMessage.mockClear();
		await sendRecordingBroadcast(uploadingStatus(3));
		await sendRecordingBroadcast(uploadingStatus(4));

		const overlayHideSends = tabsApi.sendMessage.mock.calls.filter(
			([, message]) =>
				typeof message === "object" &&
				message !== null &&
				"type" in message &&
				message.type === "overlay-hide",
		);
		expect(disconnectAttempts).toBe(3);
		expect(overlayHideSends).toHaveLength(0);
	});
});
