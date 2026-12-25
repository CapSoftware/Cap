import { beforeEach, describe, expect, it } from "vitest";
import {
	AUTH_KEY,
	defaultSettings,
	type FailedRecording,
	loadAuth,
	loadFailedRecordings,
	loadOverlayTokens,
	loadSavedAuth,
	loadSharedRecordingState,
	loadSharedUiState,
	registerOverlayToken,
	saveAuth,
	saveAuthServer,
	saveSettings,
	saveSharedRecordingState,
	updateSharedUiState,
	upsertFailedRecording,
} from "./storage";

// chrome.storage resolves callbacks asynchronously, which is what lets
// concurrent read-modify-write calls interleave (both read before either
// writes). The fake reproduces that timing so the tests fail without the
// per-key write queue in storage.ts.
const createAsyncStorageArea = (
	getSetDelayMs: (writeIndex: number) => number = () => 0,
) => {
	const data = new Map<string, unknown>();
	let writeIndex = 0;
	return {
		get(keys: string[], callback: (items: Record<string, unknown>) => void) {
			const snapshot: Record<string, unknown> = {};
			for (const key of keys) {
				if (data.has(key)) snapshot[key] = data.get(key);
			}
			setTimeout(() => callback(snapshot), 0);
		},
		set(items: Record<string, unknown>, callback: () => void) {
			const delayMs = getSetDelayMs(writeIndex);
			writeIndex += 1;
			setTimeout(() => {
				for (const [key, value] of Object.entries(items)) {
					data.set(key, value);
				}
				callback();
			}, delayMs);
		},
		remove(keys: string[] | string, callback: () => void) {
			setTimeout(() => {
				for (const key of Array.isArray(keys) ? keys : [keys]) {
					data.delete(key);
				}
				callback();
			}, 0);
		},
	};
};

const failedRecording = (sessionId: string): FailedRecording => ({
	sessionId,
	videoId: null,
	shareUrl: null,
	mimeType: "video/webm",
	subpath: null,
	durationMs: 1000,
	width: null,
	height: null,
	fps: null,
	totalBytes: 1024,
	createdAt: Date.now(),
	message: null,
});

beforeEach(() => {
	(globalThis as { chrome?: unknown }).chrome = {
		runtime: {},
		storage: {
			local: createAsyncStorageArea(),
			session: createAsyncStorageArea(),
		},
	};
});

describe("the server a saved sign-in belongs to", () => {
	const first = "https://first.test";
	const second = "https://second.test";
	const settingsFor = (apiBaseUrl: string) => ({
		...defaultSettings,
		apiBaseUrl,
	});
	const saveOldSignIn = () =>
		new Promise<void>((resolve) => {
			chrome.storage.local.set(
				{ [AUTH_KEY]: { authApiKey: "fixture-key", userId: "user" } },
				resolve,
			);
		});

	it("only counts while the Cap URL points at that server", async () => {
		await saveSettings(settingsFor(first));
		await saveAuth({
			authApiKey: "fixture-key",
			userId: "user",
			apiBaseUrl: first,
		});
		for (const sameServer of [`${first}/`, `${first}:443/dashboard`]) {
			await saveSettings(settingsFor(sameServer));
			expect(await loadAuth()).toMatchObject({ apiBaseUrl: first });
		}
		for (const otherServer of [
			second,
			"http://first.test",
			"https://www.first.test",
			`${first}:8443`,
		]) {
			await saveSettings(settingsFor(otherServer));
			expect(await loadAuth()).toBeNull();
			expect(await loadSavedAuth()).toMatchObject({ apiBaseUrl: first });
		}
		await saveSettings(settingsFor(first));
		expect(await loadAuth()).toMatchObject({ apiBaseUrl: first });
	});

	it("gives a sign-in from an older version the Cap URL saved before the change", async () => {
		await saveSettings(settingsFor(first));
		await saveOldSignIn();
		expect(await loadAuth()).toMatchObject({ apiBaseUrl: first });

		await saveSettings(settingsFor(second));

		expect(await loadAuth()).toBeNull();
		expect(await loadSavedAuth()).toEqual({
			authApiKey: "fixture-key",
			userId: "user",
			apiBaseUrl: first,
		});
	});

	it("does not move a sign-in that already has its server", async () => {
		await saveOldSignIn();
		await saveAuthServer();
		await saveSettings(settingsFor(second));
		await saveAuthServer();
		expect(await loadSavedAuth()).toMatchObject({
			apiBaseUrl: new URL(defaultSettings.apiBaseUrl).origin,
		});
	});
});

describe("storage read-modify-write serialization", () => {
	it("keeps every overlay token registered by concurrent calls", async () => {
		await Promise.all([
			registerOverlayToken("token-a"),
			registerOverlayToken("token-b"),
			registerOverlayToken("token-c"),
		]);

		const tokens = await loadOverlayTokens();
		expect(Object.keys(tokens).sort()).toEqual([
			"token-a",
			"token-b",
			"token-c",
		]);
	});

	it("applies concurrent shared UI state updates without dropping either", async () => {
		await Promise.all([
			updateSharedUiState((current) => ({
				...current,
				panelOpen: true,
				updatedAt: Date.now(),
			})),
			updateSharedUiState((current) => ({
				...current,
				readyBarDismissed: true,
				updatedAt: Date.now(),
			})),
		]);

		const state = await loadSharedUiState();
		expect(state.panelOpen).toBe(true);
		expect(state.readyBarDismissed).toBe(true);
	});

	it("keeps every failed recording upserted by concurrent calls", async () => {
		await Promise.all([
			upsertFailedRecording(failedRecording("session-a")),
			upsertFailedRecording(failedRecording("session-b")),
		]);

		const recordings = await loadFailedRecordings();
		expect(recordings.map((entry) => entry.sessionId).sort()).toEqual([
			"session-a",
			"session-b",
		]);
	});

	it("keeps the newest recording status when an earlier write is slower", async () => {
		(globalThis as { chrome?: unknown }).chrome = {
			runtime: {},
			storage: {
				local: createAsyncStorageArea(),
				session: createAsyncStorageArea((writeIndex) =>
					writeIndex === 0 ? 20 : 0,
				),
			},
		};

		await Promise.all([
			saveSharedRecordingState({
				status: { phase: "creating" },
				plan: null,
				updatedAt: 1,
			}),
			saveSharedRecordingState({
				status: { phase: "idle" },
				plan: null,
				updatedAt: 2,
			}),
		]);

		expect((await loadSharedRecordingState())?.status.phase).toBe("idle");
	});
});
