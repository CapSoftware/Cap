import type { VideoId } from "@cap/recorder-core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
	AUTH_KEY,
	defaultSettings,
	FAILED_RECORDINGS_KEY,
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
let onCommand: (command: string, tab?: chrome.tabs.Tab) => void;
let tabsApi: Record<string, ReturnType<typeof vi.fn>>;
let sessionSet: ReturnType<typeof vi.fn>;
let openTabs: Array<{ id: number; url: string }>;

const failedStatus = {
	phase: "error",
	videoId: "previous" as VideoId,
	message: "Upload failed",
	recoverable: false,
} satisfies RecordingStatus;
const showFailedRecording = () =>
	new Promise<void>((resolve) =>
		onMessage(
			{
				target: "recording-status",
				type: "recording-status-changed",
				status: failedStatus,
			},
			{},
			() => resolve(),
		),
	);
const lateSave = () =>
	onMessage(
		{
			target: "recording-status",
			type: "recording-status-changed",
			openRecovery: "late",
			status: { ...failedStatus, recoverable: true },
		},
		{},
		vi.fn(),
	);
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

	it("keeps the upload tab when another start is refused", async () => {
		requests.mockImplementation(async () => Response.json(oldBootstrap));
		offscreenPresent = true;
		stored[SETTINGS_KEY] = {
			...defaultSettings,
			microphoneWarning: { enabled: false },
		};
		const videoId = failedStatus.videoId;
		const shareUrl = "https://example.test/share/previous";
		stored["cap-extension-upload-progress-tab"] = { tabId: 99, videoId };
		Object.assign(chrome.tabs, {
			get: (id: number, callback: (tab: object) => void) =>
				callback({
					id,
					url: chrome.runtime.getURL("uploading.html?videoId=previous"),
				}),
		});
		sendRuntimeMessage.mockImplementation((_message, reply) =>
			reply({ ok: false, error: "Recording is already active" }),
		);
		const started = await new Promise<ServiceWorkerResponse>((resolve) =>
			onMessage(
				{
					target: "service-worker",
					type: "start-recording",
					mode: "fullscreen",
				},
				{},
				resolve,
			),
		);
		expect(started).toMatchObject({
			ok: false,
			error: "Recording is already active",
		});
		await new Promise<void>((resolve) =>
			onMessage(
				{
					target: "recording-status",
					type: "recording-status-changed",
					status: { phase: "completed", videoId, shareUrl },
				},
				{},
				() => resolve(),
			),
		);
		expect(tabsApi.update).toHaveBeenCalledWith(
			99,
			{ url: shareUrl, active: true },
			expect.any(Function),
		);
	});

	const attemptStart = (mode = "fullscreen") =>
		new Promise<ServiceWorkerResponse>((resolve) =>
			onMessage(
				{ target: "service-worker", type: "start-recording", mode },
				{ tab: { id: 7, url: "https://example.test/" } as chrome.tabs.Tab },
				resolve,
			),
		);
	it("opens recovery after a start fails before camera selection", async () => {
		requests.mockImplementation(async () => Response.json(oldBootstrap));
		await showFailedRecording();
		const started = attemptStart("camera");
		lateSave();
		expect(await started).toMatchObject({
			ok: false,
			error: "Select a camera before recording.",
		});
		await send("bootstrap");
		expect(tabsApi.create).toHaveBeenCalledOnce();
	});

	it("waits for two consecutive declined starts before opening recovery", async () => {
		requests.mockImplementation(async () => Response.json(oldBootstrap));
		await showFailedRecording();
		stored[SETTINGS_KEY] = {
			...defaultSettings,
			microphone: { enabled: false },
			microphoneWarning: { enabled: true },
		};
		const prompts = [deferred<string>(), deferred<string>()];
		let count = 0;
		Object.assign(chrome.tabs, {
			sendMessage: (
				_id: number,
				message: { requestId: string },
				callback: () => void,
			) => {
				callback();
				prompts[count++]?.resolve(message.requestId);
			},
		});
		const decline = (requestId: string) =>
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
		const first = attemptStart();
		const firstId = await prompts[0].promise;
		lateSave();
		let second: Promise<ServiceWorkerResponse> | undefined;
		vi.mocked(chrome.action.setTitle).mockImplementationOnce(
			(_details, callback) => {
				callback?.();
				second = attemptStart();
			},
		);
		decline(firstId);
		expect(await first).toMatchObject({ canceled: true });
		const secondId = await prompts[1].promise;
		expect(tabsApi.create).not.toHaveBeenCalled();
		decline(secondId);
		expect(await second).toMatchObject({ canceled: true });
		await send("bootstrap");
		expect(tabsApi.create).toHaveBeenCalledOnce();
	});

	it("keeps a successful new recording active when the previous save finishes", async () => {
		requests.mockImplementation(async () => Response.json(oldBootstrap));
		await showFailedRecording();
		stored[SETTINGS_KEY] = {
			...defaultSettings,
			microphoneWarning: { enabled: false },
		};
		offscreenPresent = true;
		sendRuntimeMessage.mockImplementation((message, reply) => {
			if (
				message &&
				typeof message === "object" &&
				"type" in message &&
				message.type === "start-recording"
			)
				reply({ ok: true, status: liveStatus });
			else reply({ ok: true });
		});
		const started = attemptStart();
		lateSave();
		expect(await started).toMatchObject({ ok: true, status: liveStatus });
		expect(sendRuntimeMessage).toHaveBeenCalledWith(
			expect.objectContaining({ type: "start-recording" }),
			expect.any(Function),
		);
		expect(stored[RECORDING_STATE_KEY]).toMatchObject({ status: liveStatus });
		expect(tabsApi.create).not.toHaveBeenCalled();
	});

	it.each(["during", "after"])(
		"shows a save that finished %s a declined microphone prompt",
		async (timing) => {
			requests.mockImplementation(async () => Response.json(oldBootstrap));
			await showFailedRecording();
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
			const started = attemptStart();
			const reply = await probe;
			expect(sendRuntimeMessage).toHaveBeenCalledTimes(1);
			offscreenPresent = false;
			reply({
				ok: true,
				micProbe: { available: false, hasSound: false },
			});
			const requestId = await confirmation.promise;
			const before = stored[RECORDING_STATE_KEY];
			if (timing === "during") lateSave();
			expect(stored[RECORDING_STATE_KEY]).toBe(before);
			expect(sendMessage).toHaveBeenCalledTimes(1);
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
			if (timing === "after") lateSave();
			await tabOpened.promise;
			expect(tabsApi.create).toHaveBeenCalledOnce();
			expect(stored[RECORDING_STATE_KEY]).toMatchObject({
				status: { ...failedStatus, recoverable: true },
			});
			expect(chrome.runtime.sendMessage).not.toHaveBeenCalledWith(
				expect.objectContaining({ type: "start-recording" }),
				expect.any(Function),
			);
		},
	);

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
			expect(stored[AUTH_KEY]).toEqual({
				...newAuth,
				apiBaseUrl: new URL(defaultSettings.apiBaseUrl).origin,
			});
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

	describe("server the sign-in belongs to", () => {
		const defaultOrigin = new URL(defaultSettings.apiBaseUrl).origin;
		const otherServer = "https://cap.example.invalid";

		const updateSettings = (apiBaseUrl: string) =>
			new Promise<ServiceWorkerResponse>((resolve) => {
				onMessage(
					{
						target: "service-worker",
						type: "save-options",
						settings: { ...defaultSettings, apiBaseUrl },
					},
					{
						tab: { id: 2 } as chrome.tabs.Tab,
						frameId: 0,
						url: chrome.runtime.getURL("options.html"),
					},
					resolve,
				);
			});

		it.each(["offline", "500", "timeout"])(
			"saves the new address and reports an unconfirmed sign-out (%s)",
			async (reason) => {
				const timeout = vi.spyOn(AbortSignal, "timeout");
				try {
					requests.mockImplementationOnce(async (_url, init) => {
						if (reason === "500") return new Response(null, { status: 500 });
						if (reason === "timeout") {
							expect(init?.signal).toBeDefined();
							throw new DOMException("Timed out", "TimeoutError");
						}
						throw new TypeError("Offline");
					});
					expect(await updateSettings(otherServer)).toMatchObject({
						ok: true,
						settings: { apiBaseUrl: otherServer },
						signOutWarning: `Saved. We couldn't sign you out of ${new URL(defaultOrigin).host}. If it's still running, sign out there too.`,
					});
					expect(timeout).toHaveBeenCalledWith(5000);
					expect(stored[AUTH_KEY]).toBeUndefined();
					expect(stored[cacheKey]).toBeUndefined();
					expect(await updateSettings(defaultOrigin)).toMatchObject({
						ok: true,
					});
					expect(await send("bootstrap")).toMatchObject({
						ok: true,
						auth: null,
					});
					expect(requests).toHaveBeenCalledTimes(1);
				} finally {
					timeout.mockRestore();
				}
			},
		);
		it("keeps the sign-in if explicit sign-out cannot reach Cap", async () => {
			requests.mockRejectedValueOnce(new TypeError("Offline"));
			expect(await send("auth-revoke")).toMatchObject({ ok: false });
			expect(stored[AUTH_KEY]).toMatchObject(oldAuth);
		});
		it("allows a server change when the recorder closed during a recording", async () => {
			offscreenPresent = true;
			const probe = nextOffscreenRequest();
			const reading = pollStatus();
			(await probe)({ ok: true, status: liveStatus });
			expect(await reading).toMatchObject({ ok: true, status: liveStatus });
			offscreenPresent = false;

			expect(stored[RECORDING_STATE_KEY]).toMatchObject({ status: liveStatus });
			expect(await updateSettings(otherServer)).toMatchObject({
				ok: true,
				settings: { apiBaseUrl: otherServer },
			});
			expect(stored[AUTH_KEY]).toBeUndefined();
		});
		it("checks the offscreen retry after a worker restart", async () => {
			offscreenPresent = true;
			const probe = nextOffscreenRequest();
			const saving = updateSettings(otherServer);
			(await probe)({
				ok: true,
				status: { phase: "idle" },
				retryInProgress: true,
			});
			expect(await saving).toMatchObject({
				ok: false,
				error: expect.stringContaining("finishes uploading"),
			});
			expect(stored[AUTH_KEY]).toMatchObject(oldAuth);
			expect(requests).not.toHaveBeenCalled();
		});
		it("retries only the selected session when two servers share a video id", async () => {
			offscreenPresent = true;
			const original = {
				sessionId: "older",
				videoId: "same",
				userId: oldAuth.userId,
				apiOrigin: defaultOrigin,
				mimeType: "video/webm",
				createdAt: 1,
				totalBytes: 10,
			};
			stored[FAILED_RECORDINGS_KEY] = [
				{
					...original,
					sessionId: "newer",
					apiOrigin: otherServer,
					createdAt: 2,
				},
				original,
			];
			const retry = (sessionId?: string) =>
				new Promise<ServiceWorkerResponse>((resolve) =>
					onMessage(
						{
							target: "service-worker",
							type: "retry-upload",
							videoId: "same",
							sessionId,
						},
						{},
						resolve,
					),
				);
			expect(await retry()).toMatchObject({
				ok: false,
				error: expect.stringContaining("Settings"),
			});
			expect(await retry("gone")).toMatchObject({
				ok: false,
				error: expect.stringContaining("no longer available"),
			});
			expect(await retry("newer")).toMatchObject({
				ok: false,
				error: expect.stringContaining("original Cap account"),
			});
			expect(sendRuntimeMessage).not.toHaveBeenCalled();
			sendRuntimeMessage.mockImplementation((_message, reply) =>
				reply({ ok: true, status: { phase: "idle" } }),
			);
			expect(await retry("older")).toMatchObject({ ok: true });
			expect(sendRuntimeMessage).toHaveBeenCalledWith(
				expect.objectContaining({
					type: "retry-upload",
					failed: expect.objectContaining({ sessionId: "older" }),
				}),
				expect.any(Function),
			);
		});
		it("keeps the server while a retry is preparing its upload", async () => {
			offscreenPresent = true;
			stored[FAILED_RECORDINGS_KEY] = [
				{
					sessionId: "retry",
					videoId: "v",
					userId: oldAuth.userId,
					apiOrigin: defaultOrigin,
					mimeType: "video/webm",
					createdAt: 1,
					totalBytes: 10,
				},
			];
			const preparing = nextOffscreenRequest();
			const retry = new Promise<ServiceWorkerResponse>((resolve) =>
				onMessage(
					{ target: "service-worker", type: "retry-upload", videoId: "v" },
					{},
					resolve,
				),
			);
			const finish = await preparing;
			const probe = nextOffscreenRequest();
			const saving = updateSettings(otherServer);
			(await probe)({ ok: true, status: { phase: "idle" } });
			expect(await saving).toMatchObject({
				ok: false,
				error: expect.stringContaining("finishes uploading"),
			});
			expect(requests).not.toHaveBeenCalled();
			finish({ ok: true, status: { phase: "idle" } });
			expect(await retry).toMatchObject({ ok: true });
			offscreenPresent = false;
			expect(await updateSettings(otherServer)).toMatchObject({ ok: true });
		});
		it("returns a signed-out state on the first read after a server change", async () => {
			stored[AUTH_KEY] = { ...oldAuth, apiBaseUrl: otherServer };
			expect(await send("bootstrap")).toMatchObject({
				ok: true,
				auth: null,
				bootstrap: undefined,
				authError: expect.stringContaining("Cap URL changed"),
			});
			expect(requests).toHaveBeenCalledWith(
				`${otherServer}/api/extension/auth/revoke`,
				expect.objectContaining({ method: "POST" }),
			);
		});
		it("allows an invalid saved URL to be corrected", async () => {
			stored[SETTINGS_KEY] = {
				...defaultSettings,
				apiBaseUrl: "htps://cap.example.invalid",
			};
			expect(await updateSettings(defaultOrigin)).toMatchObject({ ok: true });
			expect(stored[AUTH_KEY]).toBeUndefined();
			expect(requests).not.toHaveBeenCalled();
		});
		it("rejects an unsupported URL before changing the account", async () => {
			expect(await updateSettings("ftp://cap.example.invalid")).toMatchObject({
				ok: false,
			});
			expect(stored[AUTH_KEY]).toEqual(oldAuth);
		});
		it("cancels pending sign-in when the server changes", async () => {
			delete stored[AUTH_KEY];
			expect(await send("auth-start")).toMatchObject({ ok: true });
			expect(await updateSettings(otherServer)).toMatchObject({ ok: true });
			expect(await send("bootstrap")).toMatchObject({
				ok: true,
				auth: null,
				authPending: false,
			});
			expect(await send("auth-start")).toMatchObject({ ok: true });
			expect(chrome.identity.launchWebAuthFlow).toHaveBeenCalledTimes(2);
			const stale = vi.mocked(chrome.identity.launchWebAuthFlow).mock.calls[0];
			if (!stale?.[1]) throw new Error("Expected the first sign-in");
			const state = new URL(stale[0].url).searchParams.get("state");
			const revoke = deferred<string>();
			requests.mockImplementationOnce(async (url) => {
				revoke.resolve(String(url));
				return Response.json({ success: true });
			});
			stale[1](
				`https://test.chromiumapp.org/#state=${state}&userId=user&authApiKey=fixture`,
			);
			expect(await revoke.promise).toBe(
				`${defaultOrigin}/api/extension/auth/revoke`,
			);
			expect(await send("bootstrap")).toMatchObject({
				ok: true,
				auth: null,
				authPending: true,
			});
		});
		it.each([undefined, defaultOrigin])(
			"signs out when changing server from %s",
			async (apiBaseUrl) => {
				stored[AUTH_KEY] = { ...oldAuth, apiBaseUrl };
				await updateSettings(otherServer);
				expect(stored[AUTH_KEY]).toBeUndefined();
				expect(stored[cacheKey]).toBeUndefined();
				expect(requests).toHaveBeenCalledWith(
					`${defaultOrigin}/api/extension/auth/revoke`,
					expect.objectContaining({ method: "POST" }),
				);
				const state = await send("bootstrap");
				expect(state).toMatchObject({ ok: true, auth: null });
				expect(state.ok && state.authError).toContain("cap.example.invalid");
			},
		);
		it.each(["popup.html", "options.html"])(
			"keeps the current server when a stale overlay saves preferences from %s",
			async (path) => {
				await updateSettings(otherServer);
				const response = await new Promise<ServiceWorkerResponse>((resolve) =>
					onMessage(
						{
							target: "service-worker",
							type: "settings-updated",
							settings: defaultSettings,
						},
						{
							tab: { id: 2 } as chrome.tabs.Tab,
							frameId: 0,
							url: chrome.runtime.getURL(path),
						},
						resolve,
					),
				);
				expect(response).toMatchObject({
					ok: true,
					settings: { apiBaseUrl: otherServer },
				});
			},
		);
		it("keeps the sign-in when the Cap URL still points at the same server", async () => {
			stored[AUTH_KEY] = { ...oldAuth, apiBaseUrl: defaultOrigin };
			await updateSettings(`${defaultOrigin}/`);

			expect(stored[AUTH_KEY]).toEqual({
				...oldAuth,
				apiBaseUrl: defaultOrigin,
			});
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

describe("upload destination ownership", () => {
	const uploadUrl = "chrome-extension://test/uploading.html?videoId=video";
	const uploading: RecordingStatus = {
		...liveStatus,
		phase: "uploading",
		videoId: "video" as VideoId,
	};
	const completed: RecordingStatus = {
		phase: "completed",
		videoId: "video" as VideoId,
		shareUrl: "https://cap.so/s/video",
	};
	let tab: { id: number; url: string; pendingUrl?: string } | null;

	const stop = () =>
		new Promise<ServiceWorkerResponse>((resolve) => {
			onMessage(
				{ target: "service-worker", type: "stop-recording" },
				{},
				resolve,
			);
		});
	const complete = () =>
		new Promise((resolve) => {
			onMessage(
				{
					target: "recording-status",
					type: "recording-status-changed",
					status: completed,
				},
				{},
				resolve,
			);
		});

	beforeEach(() => {
		tab = { id: 42, url: uploadUrl };
		tabsApi.get.mockImplementation((_id, callback) => callback(tab));
		offscreenPresent = true;
		sendRuntimeMessage.mockImplementation((_message, callback) =>
			callback({ ok: true, status: uploading }),
		);
		stored["cap-extension-upload-progress-tab"] = {
			tabId: 42,
			videoId: "video",
		};
	});

	it.each(["persisted", "in memory"])(
		"does not redirect a navigated tab with its id %s",
		async (state) => {
			if (state === "in memory") {
				delete stored["cap-extension-upload-progress-tab"];
				await Promise.all([tabOpened.promise, stop()]);
				delete stored["cap-extension-upload-progress-tab"];
			}
			if (!tab) throw new Error("Missing upload tab");
			tab.url = "https://example.com/work";

			await complete();

			expect(tabsApi.get).toHaveBeenCalled();
			expect(tabsApi.update).not.toHaveBeenCalled();
		},
	);

	it("does not replace a pending navigation on completion", async () => {
		if (!tab) throw new Error("Missing upload tab");
		tab.pendingUrl = "https://example.com/work";
		await complete();
		expect(tabsApi.update).not.toHaveBeenCalled();
	});

	it("does not redirect another recording's upload page", async () => {
		if (!tab) throw new Error("Missing upload tab");
		tab.url = "chrome-extension://test/uploading.html?videoId=other-video";
		await complete();
		expect(tabsApi.update).not.toHaveBeenCalled();
	});

	it("opens a separate upload page for the next recording", async () => {
		stored["cap-extension-upload-progress-tab"] = {
			tabId: 42,
			videoId: "previous-video",
		};
		await Promise.all([tabOpened.promise, stop()]);
		expect(tabsApi.create).toHaveBeenCalledWith(
			{ url: uploadUrl, active: true },
			expect.any(Function),
		);
		expect(tabsApi.update).not.toHaveBeenCalled();
	});
});

describe("recording status synchronization", () => {
	it("opens recovery for a late save without hiding the overlay again", async () => {
		await showFailedRecording();
		const hide = vi.fn((_id, _message, callback) => callback());
		await pollStatus();
		Object.assign(chrome.tabs, {
			query: (_query: object, callback: (tabs: object[]) => void) =>
				callback([{ id: 7, url: "https://example.test/" }]),
			sendMessage: hide,
		});
		lateSave();
		await tabOpened.promise;
		expect(tabsApi.create).toHaveBeenCalledTimes(1);
		expect(hide).not.toHaveBeenCalled();
		expect(stored[RECORDING_STATE_KEY]).toMatchObject({
			status: { ...failedStatus, recoverable: true },
		});
	});
	it("keeps a closed progress tab closed after a late save", async () => {
		stored["cap-extension-upload-progress-tab"] = {
			tabId: 99,
			videoId: failedStatus.videoId,
		};
		await showFailedRecording();
		lateSave();
		await new Promise<void>((resolve) =>
			onMessage(
				{
					target: "recording-status",
					type: "recording-status-changed",
					openRecovery: true,
					status: { ...failedStatus, recoverable: true },
				},
				{},
				() => resolve(),
			),
		);
		expect(stored[RECORDING_STATE_KEY]).toMatchObject({
			status: { ...failedStatus, recoverable: true },
		});
		expect(tabsApi.create).not.toHaveBeenCalled();
	});

	it("ignores a late save while the offscreen error is being dismissed", async () => {
		await showFailedRecording();
		offscreenPresent = true;
		const poll = nextOffscreenRequest();
		const closing = new Promise<ServiceWorkerResponse>((resolve) =>
			onMessage(
				{ target: "service-worker", type: "close-extension-ui" },
				{},
				resolve,
			),
		);
		const reply = await poll;
		const ack = nextOffscreenRequest();
		reply({ ok: true, status: failedStatus });
		const finish = await ack;
		offscreenPresent = false;
		lateSave();
		finish({ ok: true, status: { phase: "idle" } });
		expect(await closing).toMatchObject({ ok: true });
		expect(stored[RECORDING_STATE_KEY]).toMatchObject({
			status: { phase: "idle" },
		});
		expect(tabsApi.create).not.toHaveBeenCalled();
	});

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
		const videoId = "video" as VideoId;
		stored["cap-extension-upload-progress-tab"] = { tabId: 7, videoId };
		Object.assign(chrome.tabs, {
			get: (id: number, callback: (tab: object) => void) =>
				callback({
					id,
					url: chrome.runtime.getURL("uploading.html?videoId=video"),
				}),
		});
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
			videoId,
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

	it.each([1, 2])(
		"hides overlays on completion when %i hides before it failed",
		async (failures) => {
			openTabs = [{ id: 1, url: "https://example.com/tab-1" }];
			await sendRecordingBroadcast(liveStatus);
			tabsApi.sendMessage.mockClear();
			const firstWrite = deferred<() => void>();
			let writes = 0;
			sessionSet.mockImplementation((items: object, callback: () => void) => {
				if (!(WEBCAM_PREVIEW_DISMISSED_KEY in items) || ++writes > failures) {
					Object.assign(stored, items);
					callback();
					return;
				}
				const fail = () => {
					const runtime = chrome.runtime as { lastError?: { message: string } };
					runtime.lastError = { message: "Storage error" };
					callback();
					delete runtime.lastError;
				};
				if (writes === 1) firstWrite.resolve(fail);
				else fail();
			});

			const uploading = Array.from({ length: failures }, (_, index) =>
				sendRecordingBroadcast(uploadingStatus(index + 1)),
			);
			const failFirstWrite = await firstWrite.promise;
			const completed = sendRecordingBroadcast({
				phase: "completed",
				videoId: "video" as VideoId,
				shareUrl: "https://cap.so/s/done",
			});
			failFirstWrite();
			await Promise.all([...uploading, completed]);

			expect(tabsApi.sendMessage).toHaveBeenCalledWith(
				1,
				{ type: "overlay-hide" },
				expect.any(Function),
			);
		},
	);

	it("turns off a camera preview that connects after the upload hide", async () => {
		offscreenPresent = true;
		const sent: (string | undefined)[] = [];
		sendRuntimeMessage.mockImplementation((message, reply) => {
			sent.push((message as { type?: string }).type);
			reply({ ok: true, status: uploadingStatus(1) });
		});
		const request = (message: object) => {
			const reply = deferred<ServiceWorkerResponse>();
			onMessage(
				{ target: "service-worker", ...message },
				{ tab: { id: 1 } as chrome.tabs.Tab, url: "https://example.com" },
				(response: ServiceWorkerResponse) => reply.resolve(response),
			);
			return reply.promise;
		};
		await sendRecordingBroadcast(liveStatus);
		await sendRecordingBroadcast(uploadingStatus(1));

		await request({ type: "register-overlay-token", token: "token" });
		await expect(
			request({ type: "connect-camera-preview", sessionId: "token:1" }),
		).resolves.toMatchObject({ ok: true });
		sent.length = 0;
		await sendRecordingBroadcast(uploadingStatus(2));
		await sendRecordingBroadcast(uploadingStatus(3));

		expect(sent).toEqual(["disconnect-camera-previews"]);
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

describe("recording recovery", () => {
	const sweep = () =>
		new Promise<ServiceWorkerResponse>((resolve) =>
			onMessage(
				{
					target: "service-worker",
					type: "recording-recovery",
					action: { kind: "sweep" },
				},
				{ url: chrome.runtime.getURL("offscreen.html") },
				resolve,
			),
		);
	const day = 86400000;
	const session = (sessionId: string, updatedAt = Date.now() - 30 * day) => ({
		sessionId,
		updatedAt,
		createdAt: updatedAt,
		mimeType: "video/webm",
		chunkCount: 2,
		totalBytes: 9,
	});
	afterEach(() => {
		vi.restoreAllMocks();
	});
	it("gives every older recording fourteen days from the update", async () => {
		vi.useFakeTimers();
		const core = await import("@cap/recorder-core");
		const storage = await import("../shared/storage");
		vi.spyOn(core, "holdRecordingSpoolLock").mockResolvedValue(() => undefined);
		const sessions = Array.from({ length: 7 }, (_, i) => session(String(i)));
		await storage.saveFailedRecordings([
			{
				...sessions[0],
				videoId: null,
				shareUrl: null,
				subpath: null,
				durationMs: 0,
				width: null,
				height: null,
				fps: null,
				message: null,
			},
		]);
		vi.spyOn(core, "listRecordingSpoolSessions")
			.mockRejectedValueOnce(new Error("Busy"))
			.mockResolvedValue(sessions);
		const remove = vi
			.spyOn(core, "deleteRecoveredRecordingSpool")
			.mockResolvedValue();
		expect(await sweep()).toMatchObject({ ok: false });
		expect(remove).not.toHaveBeenCalled();
		vi.advanceTimersByTime(3 * day);
		expect(await sweep()).toEqual({ ok: true });
		expect(await storage.loadFailedRecordings()).toHaveLength(7);
		vi.advanceTimersByTime(11 * day);
		await sweep();
		expect(remove).not.toHaveBeenCalled();
		vi.advanceTimersByTime(1);
		await sweep();
		expect(remove).toHaveBeenCalledTimes(7);
		expect(await storage.loadFailedRecordings()).toHaveLength(0);
	});
	it("does not offer a live recording and only offers the saved part after a failed write", async () => {
		const core = await import("@cap/recorder-core");
		const storage = await import("../shared/storage");
		const interrupted = { ...session("partial"), lockGuarded: true };
		vi.spyOn(core, "listRecordingSpoolSessions").mockResolvedValue([
			interrupted,
		]);
		const locks = vi
			.spyOn(core, "listHeldRecordingSpoolLocks")
			.mockResolvedValue(new Set(["partial"]));
		await storage.saveLiveRecordingManifest({
			sessionId: "partial",
			videoId: "video",
			userId: "user",
			apiOrigin: "https://cap.test",
			mimeType: "video/webm",
			shareUrl: "https://cap.test/s/video",
			width: 1280,
			height: 720,
			fps: 30,
			startedAt: interrupted.createdAt,
			subpath: "raw-upload.webm",
			partial: true,
		});
		await sweep();
		expect(await storage.loadFailedRecordings()).toEqual([]);
		locks.mockResolvedValue(null);
		await sweep();
		expect(await storage.loadFailedRecordings()).toEqual([]);
		locks.mockResolvedValue(new Set());
		await sweep();
		expect(await storage.loadFailedRecordings()).toMatchObject([
			{ sessionId: "partial", videoId: null, partial: true },
		]);
	});
	it("saves a new manifest while an older recording is being deleted", async () => {
		const core = await import("@cap/recorder-core");
		const storage = await import("../shared/storage");
		const { runRecovery } = await import("./recovery");
		await storage.setSpoolCleanupPending("finished", true);
		vi.spyOn(core, "listRecordingSpoolSessions").mockResolvedValue([]);
		const deleting = deferred<void>();
		const finish = deferred<void>();
		vi.spyOn(core, "deleteRecoveredRecordingSpool").mockImplementation(
			async () => {
				deleting.resolve();
				await finish.promise;
			},
		);
		const cleaning = sweep();
		await deleting.promise;
		const manifest = {
			sessionId: "current",
			userId: "user",
			apiOrigin: "https://cap.test",
			videoId: "video",
			shareUrl: "https://cap.test/s/video",
			mimeType: "video/webm",
			subpath: "raw-upload.webm",
			width: 1280,
			height: 720,
			fps: 30,
			startedAt: Date.now(),
		};
		await runRecovery({ kind: "manifest", manifest });
		expect(await storage.loadLiveRecordingManifests()).toEqual([manifest]);
		finish.resolve();
		expect(await cleaning).toEqual({ ok: true });
		expect(await storage.loadLiveRecordingManifests()).toEqual([manifest]);
	});
	it("keeps a late discovery available when Settings refreshes the popup list", async () => {
		vi.useFakeTimers();
		const storage = await import("../shared/storage");
		const core = await import("@cap/recorder-core");
		await storage.recoveryStartedAt();
		vi.advanceTimersByTime(20 * day);
		const old = session("old");
		vi.spyOn(core, "listRecordingSpoolSessions").mockResolvedValue([old]);
		vi.spyOn(core, "holdRecordingSpoolLock").mockResolvedValue(() => undefined);
		const remove = vi
			.spyOn(core, "deleteRecoveredRecordingSpool")
			.mockResolvedValue();
		await sweep();
		await sweep();
		expect(remove).not.toHaveBeenCalled();
		expect(await storage.loadFailedRecordings()).toMatchObject([
			{ sessionId: "old", videoId: null },
		]);
		vi.advanceTimersByTime(14 * day + 1);
		await sweep();
		expect(remove).toHaveBeenCalledWith("old");
	});
	it("allows confirmed removal of an idle Settings fallback only with the lock", async () => {
		const { runRecovery } = await import("./recovery");
		const core = await import("@cap/recorder-core");
		vi.spyOn(core, "listRecordingSpoolSessions").mockResolvedValue([
			session("fallback"),
		]);
		const lock = vi
			.spyOn(core, "holdRecordingSpoolLock")
			.mockResolvedValue(null);
		const remove = vi
			.spyOn(core, "deleteRecoveredRecordingSpool")
			.mockResolvedValue();
		const action = { kind: "remove", sessionId: "fallback" } as const;
		await expect(runRecovery(action)).rejects.toThrow("in use");
		expect(remove).not.toHaveBeenCalled();
		lock.mockResolvedValue(() => undefined);
		await runRecovery(action);
		expect(remove).toHaveBeenCalledWith("fallback");
	});
	it("does no cleanup if recovery metadata is unavailable", async () => {
		const core = await import("@cap/recorder-core");
		const storage = await import("../shared/storage");
		vi.spyOn(core, "listRecordingSpoolSessions").mockResolvedValue([
			session("interrupted"),
		]);
		const remove = vi
			.spyOn(core, "deleteRecoveredRecordingSpool")
			.mockResolvedValue();
		vi.spyOn(storage, "loadFailedRecordings").mockRejectedValue(
			new Error("Unavailable"),
		);
		expect(await sweep()).toMatchObject({ ok: false });
		expect(remove).not.toHaveBeenCalled();
	});
	it("keeps completed recordings out of recovery until cleanup succeeds", async () => {
		const core = await import("@cap/recorder-core");
		const storage = await import("../shared/storage");
		const sessions = [session("uploaded"), session("interrupted")];
		await storage.saveFailedRecordings(
			sessions.map((item) => ({
				...item,
				videoId: null,
				shareUrl: null,
				subpath: null,
				durationMs: 0,
				width: null,
				height: null,
				fps: null,
				message: null,
			})),
		);
		await storage.setSpoolCleanupPending("uploaded", true);
		vi.spyOn(core, "listRecordingSpoolSessions").mockResolvedValue(sessions);
		const remove = vi
			.spyOn(core, "deleteRecoveredRecordingSpool")
			.mockRejectedValueOnce(new Error("Busy"))
			.mockResolvedValue();
		await sweep();
		expect(await storage.loadCompletedSpoolIds()).toEqual(
			new Set(["uploaded"]),
		);
		await sweep();
		expect(remove.mock.calls).toEqual([["uploaded"], ["uploaded"]]);
		expect(await storage.loadCompletedSpoolIds()).toEqual(new Set());
		expect(await storage.loadFailedRecordings()).toMatchObject([
			{ sessionId: "interrupted" },
		]);
	});
});
