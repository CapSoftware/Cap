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
let authChanged: ReturnType<typeof deferred<void>>;
let offscreenPresent: boolean;
let closeOffscreenDocument: ReturnType<typeof vi.fn>;
let onActionClicked: (tab: chrome.tabs.Tab) => void;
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
	authChanged = deferred<void>();
	offscreenPresent = false;
	const storage = {
		get: (_keys: string[], callback: (items: object) => void) =>
			callback({ ...stored }),
		set: (items: object, callback: () => void) => {
			Object.assign(stored, items);
			callback();
			if (cacheKey in items) cacheSaved.resolve();
			if (AUTH_KEY in items) authChanged.resolve();
		},
		remove: (keys: string | string[], callback: () => void) => {
			for (const key of typeof keys === "string" ? [keys] : keys) {
				delete stored[key];
			}
			callback();
			if (keys.includes(AUTH_KEY)) authChanged.resolve();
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
	const defaultOrigin = new URL(defaultSettings.apiBaseUrl).origin;
	const oldAuth: ExtensionAuth = {
		authApiKey: "old-fixture-key",
		userId: "old-account",
		apiBaseUrl: defaultOrigin,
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

	const openSignIn = async (auth: Omit<ExtensionAuth, "apiBaseUrl">) => {
		expect(await send("auth-start")).toMatchObject({ ok: true });
		const call = vi.mocked(chrome.identity.launchWebAuthFlow).mock.calls[0];
		if (!call?.[1]) throw new Error("No pending sign-in");
		const state = new URL(call[0].url).searchParams.get("state");
		const fragment = new URLSearchParams({
			state: state ?? "",
			...auth,
		});
		const [, finish] = call;
		return () => finish(`https://test.chromiumapp.org/#${fragment}`);
	};

	const signIn = async (auth: Omit<ExtensionAuth, "apiBaseUrl">) => {
		const finish = await openSignIn(auth);
		authChanged = deferred<void>();
		finish();
		await authChanged.promise;
		expect(stored[AUTH_KEY]).toMatchObject(auth);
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
			expect(stored[AUTH_KEY]).toMatchObject(newAuth);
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

		expect(await loading).toMatchObject({ ok: true, auth: null });
		expect(stored[cacheKey]).toBeUndefined();
	});

	describe("server the sign-in belongs to", () => {
		const otherServer = "https://cap.example.invalid";
		const sentTo = (origin: string) =>
			requests.mock.calls
				.filter(([url]) => new URL(String(url)).origin === origin)
				.map(([url, options]) => ({
					path: new URL(String(url)).pathname,
					key: new Headers(options?.headers).get("Authorization"),
				}));

		const updateSettings = (apiBaseUrl: string) =>
			new Promise<ServiceWorkerResponse>((resolve) => {
				onMessage(
					{
						target: "service-worker",
						type: "settings-updated",
						settings: { ...defaultSettings, apiBaseUrl },
					},
					{},
					resolve,
				);
			});

		it("records the server a new sign-in came from", async () => {
			const newAuth = { authApiKey: "new-fixture-key", userId: "new-account" };
			await signIn(newAuth);
			expect(stored[AUTH_KEY]).toEqual({
				...newAuth,
				apiBaseUrl: defaultOrigin,
			});
		});

		it("signs out when the Cap URL moves to another server", async () => {
			await updateSettings(otherServer);

			expect(stored[cacheKey]).toBeUndefined();
			const state = await send("bootstrap");
			expect(state).toMatchObject({ ok: true, auth: null });
			expect(state.ok && state.authError).toContain("cap.example.invalid");
			expect(sentTo(otherServer)).toEqual([]);
		});

		it("signs in again when the Cap URL moves back", async () => {
			requests.mockImplementation(async () => Response.json(oldBootstrap));
			await updateSettings(otherServer);
			await updateSettings(defaultOrigin);

			expect(await send("bootstrap")).toMatchObject({
				ok: true,
				auth: oldAuth,
				bootstrap: oldBootstrap,
			});
			expect(sentTo(otherServer)).toEqual([]);
		});

		it.each([200, 503])(
			"revokes a replaced sign-in on its own server, which answers %i",
			async (status) => {
				const newAuth = {
					authApiKey: "new-fixture-key",
					userId: "new-account",
				};
				const revoked = deferred<void>();
				requests.mockImplementation(async (url) => {
					if (!String(url).endsWith("/revoke"))
						return Response.json(oldBootstrap);
					revoked.resolve();
					return Response.json({ success: true }, { status });
				});
				await updateSettings(otherServer);
				await signIn(newAuth);
				await revoked.promise;

				expect(sentTo(defaultOrigin)).toEqual([
					{
						path: "/api/extension/auth/revoke",
						key: `Bearer ${oldAuth.authApiKey}`,
					},
				]);
				expect(stored[AUTH_KEY]).toEqual({
					...newAuth,
					apiBaseUrl: otherServer,
				});
				expect(
					sentTo(otherServer).filter(
						({ key }) => key !== null && key !== `Bearer ${newAuth.authApiKey}`,
					),
				).toEqual([]);
			},
		);

		it("drops a sign-in that finishes after the Cap URL moved", async () => {
			const revoked = deferred<string | null>();
			requests.mockImplementation(async (url, options) => {
				if (String(url).endsWith("/revoke"))
					revoked.resolve(new Headers(options?.headers).get("Authorization"));
				return Response.json({ success: true });
			});
			const finish = await openSignIn({
				authApiKey: "late-fixture-key",
				userId: "new-account",
			});
			await updateSettings(otherServer);
			finish();

			expect(await revoked.promise).toBe("Bearer late-fixture-key");
			expect(stored[AUTH_KEY]).toEqual(oldAuth);
			expect(sentTo(otherServer)).toEqual([]);
		});

		it("keeps a sign-in that finishes while the old one signs out", async () => {
			const signOut = deferred<Response>();
			const revoking = deferred<void>();
			requests.mockImplementation(async (url) => {
				if (!String(url).endsWith("/revoke"))
					return Response.json(oldBootstrap);
				revoking.resolve();
				return signOut.promise;
			});
			const signedOut = send("auth-revoke");
			await revoking.promise;
			const newAuth = {
				authApiKey: "new-fixture-key",
				userId: "new-account",
			};
			await signIn(newAuth);
			signOut.resolve(Response.json({ success: true }));

			expect(await signedOut).toMatchObject({ ok: true, auth: newAuth });
			expect(stored[AUTH_KEY]).toMatchObject(newAuth);
		});

		it("signs out on the server the sign-in came from", async () => {
			await send("auth-revoke");
			expect(stored[AUTH_KEY]).toBeUndefined();
			expect(sentTo(defaultOrigin)).toEqual([
				{
					path: "/api/extension/auth/revoke",
					key: `Bearer ${oldAuth.authApiKey}`,
				},
			]);
		});

		it("keeps a sign-in from an older version with the Cap URL it was saved under", async () => {
			stored[AUTH_KEY] = {
				authApiKey: oldAuth.authApiKey,
				userId: oldAuth.userId,
			};
			await updateSettings(otherServer);

			expect(stored[AUTH_KEY]).toEqual(oldAuth);
			expect(await send("bootstrap")).toMatchObject({ ok: true, auth: null });
			expect(sentTo(otherServer)).toEqual([]);
		});

		it("keeps the sign-in when the Cap URL still points at the same server", async () => {
			await updateSettings(`${defaultOrigin}/`);

			expect(stored[AUTH_KEY]).toEqual(oldAuth);
			expect(await send("bootstrap")).toMatchObject({
				ok: true,
				auth: oldAuth,
			});
		});

		it("signs out when the server rejects the key", async () => {
			requests.mockImplementation(
				async () => new Response("", { status: 401 }),
			);
			authChanged = deferred<void>();
			expect(await send("bootstrap")).toMatchObject({ ok: true });
			await authChanged.promise;
			expect(stored[AUTH_KEY]).toBeUndefined();

			const state = await send("bootstrap");
			expect(state).toMatchObject({ ok: true, auth: null });
			expect(state.ok && state.authError).toBe(
				"Your Cap sign-in is no longer valid. Sign in again to keep recording.",
			);
		});

		it("answers signed out when the server rejects the key and nothing is cached", async () => {
			delete stored[cacheKey];
			requests.mockImplementation(
				async () => new Response("", { status: 401 }),
			);

			const state = await send("bootstrap");
			expect(state).toMatchObject({ ok: true, auth: null });
			expect(state.ok && state.authError).toBe(
				"Your Cap sign-in is no longer valid. Sign in again to keep recording.",
			);
			expect(stored[AUTH_KEY]).toBeUndefined();
		});

		it("keeps a newer sign-in when the old key's rejection arrives late", async () => {
			const rejection = deferred<Response>();
			requests.mockImplementation(async (url, options) =>
				String(url).endsWith("/bootstrap") &&
				new Headers(options?.headers).get("Authorization") ===
					`Bearer ${oldAuth.authApiKey}`
					? rejection.promise
					: Response.json(oldBootstrap),
			);
			await send("bootstrap");
			const newAuth = { authApiKey: "new-fixture-key", userId: "old-account" };
			await signIn(newAuth);
			rejection.resolve(new Response("", { status: 401 }));
			await new Promise<void>((resolve) => setImmediate(resolve));

			expect(stored[AUTH_KEY]).toMatchObject(newAuth);
		});

		it("keeps the sign-in when the server is unreachable", async () => {
			requests.mockImplementation(
				async () => new Response("", { status: 503 }),
			);
			await send("bootstrap");
			await new Promise<void>((resolve) => setImmediate(resolve));
			expect(stored[AUTH_KEY]).toEqual(oldAuth);
		});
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
