import type { VideoId } from "@cap/recorder-core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AUTH_KEY, defaultSettings, SETTINGS_KEY } from "../shared/storage";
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
let onCommand: (command: string, tab?: chrome.tabs.Tab) => void;
let tabsApi: Record<string, ReturnType<typeof vi.fn>>;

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
	tabsApi = {
		update: vi.fn((tabId, properties, callback) => {
			callback({ id: tabId, windowId: 1, ...properties });
			tabOpened.resolve();
		}),
		create: vi.fn((properties, callback) => {
			callback({ id: 99, ...properties });
			tabOpened.resolve();
		}),
	};
	closeOffscreenDocument = vi.fn((callback: () => void) => callback());
	vi.stubGlobal("chrome", {
		storage: { local: storage, session: storage },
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
		commands: {
			onCommand: {
				addListener: (
					listener: (command: string, tab?: chrome.tabs.Tab) => void,
				) => {
					onCommand = listener;
				},
			},
		},
		identity: {
			getRedirectURL: () => "https://test.chromiumapp.org/",
			launchWebAuthFlow: vi.fn(),
		},
		tabs: {
			...tabsApi,
			query: (_query: object, callback: (tabs: object[]) => void) =>
				callback([]),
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

describe("recording keyboard commands", () => {
	it.each([
		{ source: "event tab", withTab: true, tabId: 7 },
		{ source: "active tab fallback", withTab: false, tabId: 9 },
	])("starts the saved mode using the $source", async ({ withTab, tabId }) => {
		offscreenPresent = true;
		const auth: ExtensionAuth = {
			authApiKey: "fixture-key",
			userId: "account-test",
		};
		const bootstrap: BootstrapData = {
			user: {
				id: "account-test" as BootstrapData["user"]["id"],
				email: "account@example.invalid",
			},
			organization: {
				id: "organization-test" as BootstrapData["organization"]["id"],
				name: "Test organization",
			},
			plan: { isPro: true, maxRecordingSeconds: null },
		};
		stored[AUTH_KEY] = auth;
		stored[cacheKey] = { bootstrap, cachedAt: Date.now() };
		stored[SETTINGS_KEY] = {
			...defaultSettings,
			microphoneWarning: { enabled: false },
		};
		vi.stubGlobal(
			"fetch",
			vi.fn(async () => Response.json(bootstrap)),
		);
		Object.assign(chrome.tabs, {
			query: (_query: object, callback: (tabs: object[]) => void) =>
				callback([{ id: 9, active: true, url: "https://example.test/" }]),
			sendMessage: vi.fn((_id, _message, callback) => callback()),
		});
		const startRequest = deferred<void>();
		sendRuntimeMessage.mockImplementation((message, reply) => {
			const type = (message as { type?: string }).type;
			if (type === "get-recording-status") {
				reply({ ok: true, status: { phase: "idle" } });
			} else if (type === "start-recording") {
				startRequest.resolve();
				reply({ ok: true, status: liveStatus });
			} else {
				reply({ ok: true, status: { phase: "idle" } });
			}
		});
		const tab = {
			id: 7,
			index: 0,
			windowId: 1,
			url: "https://example.test/",
		} as chrome.tabs.Tab;

		if (withTab) onCommand("toggle-recording", tab);
		else onCommand("toggle-recording");

		await startRequest.promise;
		expect(sendRuntimeMessage).toHaveBeenCalledWith(
			expect.objectContaining({
				type: "start-recording",
				mode: "fullscreen",
				tabId,
			}),
			expect.any(Function),
		);
	});

	it("opens the recorder on the active tab when signed out and no tab is supplied", async () => {
		const tab = { id: 9, active: true, url: "https://example.test/" };
		const sendMessage = vi.fn((_id, _message, callback) => callback());
		Object.assign(chrome.tabs, {
			get: (_id: number, callback: (value: object) => void) => callback(tab),
			query: (_query: object, callback: (tabs: object[]) => void) =>
				callback([tab]),
			sendMessage,
		});

		onCommand("toggle-recording");
		await tabOpened.promise;

		expect(sendMessage).toHaveBeenCalledWith(
			tab.id,
			{ type: "overlay-panel-toggle" },
			expect.any(Function),
		);
		expect(tabsApi.update).toHaveBeenCalledWith(
			tab.id,
			{ active: true },
			expect.any(Function),
		);
		expect(sendRuntimeMessage).not.toHaveBeenCalledWith(
			expect.objectContaining({ type: "start-recording" }),
			expect.any(Function),
		);
	});

	const answerStatus = (
		currentStatus: RecordingStatus,
		commandType: string,
		commandStatus: RecordingStatus,
	) => {
		const commandRequest = deferred<void>();
		sendRuntimeMessage.mockImplementation((message, reply) => {
			const type = (message as { type?: string }).type;
			if (type === "get-recording-status") {
				reply({ ok: true, status: currentStatus });
			} else if (type === commandType) {
				commandRequest.resolve();
				reply({ ok: true, status: commandStatus });
			}
		});
		return commandRequest.promise;
	};

	it.each([true, false])(
		"stops an active recording with tab=%s",
		async (withTab) => {
			offscreenPresent = true;
			broadcast(liveStatus);
			const stopRequest = answerStatus(liveStatus, "stop-recording", {
				phase: "idle",
			});

			if (withTab) {
				onCommand("toggle-recording", {
					id: 7,
					index: 0,
					windowId: 1,
					url: "https://example.test/",
				} as chrome.tabs.Tab);
			} else {
				onCommand("toggle-recording");
			}

			await stopRequest;
			expect(sendRuntimeMessage).toHaveBeenCalledWith(
				expect.objectContaining({ type: "stop-recording" }),
				expect.any(Function),
			);
		},
	);

	it.each([true, false])(
		"cancels a pending start with tab=%s",
		async (withTab) => {
			vi.useFakeTimers();
			offscreenPresent = true;
			const creatingStatus = {
				phase: "creating",
				capturePending: true,
			} satisfies RecordingStatus;
			broadcast(creatingStatus);
			let replies = 0;
			sendRuntimeMessage.mockImplementation((_message, reply) => {
				replies += 1;
				reply({
					ok: true,
					status: replies <= 4 ? creatingStatus : { phase: "idle" },
				});
			});

			if (withTab) {
				onCommand("toggle-recording", {
					id: 7,
					index: 0,
					windowId: 1,
					url: "https://example.test/",
				} as chrome.tabs.Tab);
			} else {
				onCommand("toggle-recording");
			}
			await vi.runAllTimersAsync();

			expect(sendRuntimeMessage).toHaveBeenCalledWith(
				{ target: "offscreen", type: "stop-recording" },
				expect.any(Function),
			);
		},
	);

	it.each([
		{
			currentPhase: "recording" as const,
			commandType: "pause-recording",
			nextPhase: "paused" as const,
		},
		{
			currentPhase: "paused" as const,
			commandType: "resume-recording",
			nextPhase: "recording" as const,
		},
	])(
		"forwards toggle-pause from $currentPhase as $commandType",
		async ({ currentPhase, commandType, nextPhase }) => {
			offscreenPresent = true;
			const currentStatus = { ...liveStatus, phase: currentPhase };
			const nextStatus = { ...liveStatus, phase: nextPhase };
			broadcast(currentStatus);
			const commandRequest = answerStatus(
				currentStatus,
				commandType,
				nextStatus,
			);

			onCommand("toggle-pause");

			await commandRequest;
			expect(sendRuntimeMessage).toHaveBeenCalledWith(
				expect.objectContaining({ type: commandType }),
				expect.any(Function),
			);
		},
	);

	it("forwards a microphone toggle while live", async () => {
		offscreenPresent = true;
		const currentStatus = {
			...liveStatus,
			microphone: "live" as const,
		};
		const nextStatus = {
			...liveStatus,
			microphone: "muted" as const,
		};
		broadcast(currentStatus);
		const toggleRequest = answerStatus(
			currentStatus,
			"toggle-microphone-mute",
			nextStatus,
		);

		onCommand("toggle-microphone-mute");

		await toggleRequest;
		expect(sendRuntimeMessage).toHaveBeenCalledWith(
			expect.objectContaining({
				type: "toggle-microphone-mute",
			}),
			expect.any(Function),
		);
	});

	it("forwards a microphone toggle while muted", async () => {
		offscreenPresent = true;
		const currentStatus = {
			...liveStatus,
			microphone: "muted" as const,
		};
		const nextStatus = {
			...liveStatus,
			microphone: "live" as const,
		};
		broadcast(currentStatus);
		const toggleRequest = answerStatus(
			currentStatus,
			"toggle-microphone-mute",
			nextStatus,
		);

		onCommand("toggle-microphone-mute");

		await toggleRequest;
		expect(sendRuntimeMessage).toHaveBeenCalledWith(
			expect.objectContaining({
				type: "toggle-microphone-mute",
			}),
			expect.any(Function),
		);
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
