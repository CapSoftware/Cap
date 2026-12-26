import type { RecordingSpool } from "@cap/recorder-core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
	ExtensionSettings,
	OffscreenResponse,
	RecordingMode,
	RecoveryAction,
	ServiceWorkerRequest,
} from "../shared/types";

type MessageListener = Parameters<
	typeof chrome.runtime.onMessage.addListener
>[0];

class Track extends EventTarget {
	enabled = true;
	readyState = "live";
	label = "Test capture";

	constructor(readonly kind: "audio" | "video") {
		super();
	}

	getSettings() {
		return { width: 320, height: 180, frameRate: 30 };
	}

	stop() {
		this.readyState = "ended";
	}
}

class Stream {
	constructor(private tracks: Track[] = []) {}

	getTracks() {
		return this.tracks;
	}

	getAudioTracks() {
		return this.tracks.filter((track) => track.kind === "audio");
	}

	getVideoTracks() {
		return this.tracks.filter((track) => track.kind === "video");
	}

	addTrack(track: Track) {
		this.tracks.push(track);
	}
}

let onMessage: MessageListener;
let capturedStream: Stream;
let latestRecorder: {
	ondataavailable?: (event: { data: Blob }) => void;
	onerror?: () => void;
	onstop?: () => void;
	state: string;
};
let speakerStreams: Stream[];
let mixContextOptions: unknown[];
let spool: Pick<
	RecordingSpool,
	"sessionId" | "appendChunk" | "recoverBlob" | "dispose" | "releaseLock"
>;
let chunks: Blob[];
let recovery: RecoveryAction[];
let holdRecovery: ((resume: () => void) => void) | undefined;
let manifestSaved: (() => void) | undefined;

beforeEach(async () => {
	vi.resetModules();
	speakerStreams = [];
	mixContextOptions = [];
	chunks = [];
	vi.useFakeTimers();
	recovery = [];
	holdRecovery = undefined;
	manifestSaved = undefined;
	vi.stubGlobal("window", globalThis);
	vi.stubGlobal("chrome", {
		runtime: {
			onMessage: {
				addListener: (listener: MessageListener) => {
					onMessage = listener;
				},
			},
			sendMessage: vi.fn(
				(
					message: ServiceWorkerRequest,
					callback: (response: unknown) => void,
				) => {
					if (message.type === "recording-recovery") {
						if (holdRecovery)
							return holdRecovery(() => {
								recovery.push(message.action);
								callback({ ok: true });
							});
						recovery.push(message.action);
						if (message.action.kind === "manifest") manifestSaved?.();
					}
					callback({ ok: true });
				},
			),
		},
	});
	vi.stubGlobal("MediaStream", Stream);
	vi.stubGlobal(
		"MediaRecorder",
		class {
			ondataavailable?: (event: { data: Blob }) => void;
			onstop?: () => void;
			onerror?: () => void;
			state = "inactive";

			static isTypeSupported() {
				return true;
			}

			constructor(stream: Stream) {
				capturedStream = stream;
				latestRecorder = this;
			}

			start() {
				this.state = "recording";
			}

			pause() {
				this.state = "paused";
			}

			resume() {
				this.state = "recording";
			}

			requestData() {}

			stop() {
				this.state = "inactive";
				for (const data of chunks) this.ondataavailable?.({ data });
				this.onstop?.();
			}
		},
	);
	vi.stubGlobal(
		"AudioContext",
		class {
			destination = {};

			constructor(readonly options?: unknown) {}

			createMediaStreamDestination() {
				mixContextOptions.push(this.options);
				return { stream: new Stream([new Track("audio")]) };
			}

			createMediaStreamSource(stream: Stream) {
				return {
					connect: (destination: object) => {
						if (destination === this.destination) speakerStreams.push(stream);
					},
				};
			}

			close() {
				return Promise.resolve();
			}
		},
	);
	vi.stubGlobal(
		"fetch",
		vi.fn(async (input: string | URL | Request) => {
			const url = input.toString();
			if (url.endsWith("/instant-recordings")) {
				return Response.json({
					id: "video-test",
					shareUrl: "https://cap.test/s/video-test",
				});
			}
			if (url.endsWith("/initiate")) {
				return Response.json({ uploadId: "upload-test", provider: "s3" });
			}
			if (url.endsWith("/instant-recordings/video-test")) {
				return Response.json({ success: true });
			}
			throw new Error(`Unexpected request: ${url}`);
		}),
	);
	const { RecordingSpool } = await import("@cap/recorder-core");
	spool = {
		sessionId: "spool-test",
		releaseLock: vi.fn(),
		appendChunk: vi.fn(async () => undefined),
		recoverBlob: vi.fn(async () => new Blob(chunks)),
		dispose: vi.fn(async () => undefined),
	};
	vi.spyOn(RecordingSpool, "create").mockResolvedValue(spool as RecordingSpool);
});

afterEach(() => {
	vi.clearAllTimers();
	vi.useRealTimers();
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
});

const send = (message: Record<string, unknown>) =>
	new Promise<OffscreenResponse>((resolve) => {
		onMessage({ target: "offscreen", ...message }, {}, resolve);
	});

const start = async (
	settings: Partial<ExtensionSettings> = {},
	mode: RecordingMode = "fullscreen",
) => {
	const { defaultSettings } = await import("../shared/storage");
	await import("./recorder");
	return send({
		type: "start-recording",
		mode,
		tabStreamId: "tab-test",
		settings: {
			...defaultSettings,
			apiBaseUrl: "https://cap.test",
			sounds: { enabled: false },
			countdown: { enabled: false, seconds: 3 },
			...settings,
		},
		auth: {
			authApiKey: "test",
			userId: "user-test",
			apiBaseUrl: "https://cap.test",
		},
		bootstrap: {
			organization: { id: "org-test" },
			plan: { isPro: true, maxRecordingSeconds: null },
		},
	});
};

describe("streaming upload completion", () => {
	beforeEach(() => {
		vi.stubGlobal("navigator", {
			userAgent: "Chrome/152.0.0.0",
			mediaDevices: {
				getDisplayMedia: async () => new Stream([new Track("video")]),
			},
		});
		chunks = [new Blob(["first"]), new Blob([]), new Blob(["last"])];
	});

	const recordAndStop = async () => {
		expect(
			await start({ microphone: { enabled: false, deviceId: null } }),
		).toMatchObject({
			ok: true,
			status: { phase: "recording" },
		});
		await send({ type: "stop-recording" });
		await vi.advanceTimersByTimeAsync(0);
		return send({ type: "get-recording-status" });
	};

	it("starts and finishes while recovery waits behind a slow sweep", async () => {
		const core = await import("@cap/recorder-core");
		vi.spyOn(
			core.InstantRecordingUploader.prototype,
			"finalize",
		).mockResolvedValue();
		const replies: Array<() => void> = [];

		const waiting = new Promise<void>((resolve) => {
			holdRecovery = (resume) => {
				replies.push(resume);
				if (replies.length === 2) resolve();
			};
		});
		const starting = start({ microphone: { enabled: false, deviceId: null } });
		await waiting;
		await vi.advanceTimersByTimeAsync(500);
		expect(await starting).toMatchObject({ status: { phase: "recording" } });
		await send({ type: "stop-recording" });
		await vi.advanceTimersByTimeAsync(500);
		expect(await send({ type: "get-recording-status" })).toMatchObject({
			status: { phase: "completed" },
		});
		expect(recovery).toEqual([]);
		for (const reply of replies) reply();
		expect(recovery.map((action) => action.kind)).toEqual([
			"sweep",
			"manifest",
			"cleanup",
		]);
	});
	it("preserves the saved recording when the worker never answers", async () => {
		const core = await import("@cap/recorder-core");
		vi.spyOn(
			core.InstantRecordingUploader.prototype,
			"finalize",
		).mockRejectedValue(new Error("Upload failed"));
		const reached = new Promise<void>((resolve) => {
			holdRecovery = () => resolve();
		});
		const starting = start({ microphone: { enabled: false, deviceId: null } });
		await reached;
		await vi.advanceTimersByTimeAsync(1000);
		expect(await starting).toMatchObject({ status: { phase: "recording" } });
		await send({ type: "stop-recording" });
		await vi.advanceTimersByTimeAsync(5000);
		expect(await send({ type: "get-recording-status" })).toMatchObject({
			status: { phase: "error", recoverable: false },
		});
		expect(spool.dispose).not.toHaveBeenCalled();
	});
	it.each(["current", "dismissed", "replaced"])(
		"handles a late save when the error is %s",
		async (state) => {
			const core = await import("@cap/recorder-core");
			vi.spyOn(
				core.InstantRecordingUploader.prototype,
				"finalize",
			).mockRejectedValue(new Error("Upload failed"));
			const settings = { microphone: { enabled: false, deviceId: null } };
			await start(settings);
			const pending = new Promise<() => void>((resolve) => {
				holdRecovery = (resume) => resolve(resume);
			});
			await send({ type: "stop-recording" });
			const resume = await pending;
			holdRecovery = undefined;
			await vi.advanceTimersByTimeAsync(5000);
			const current = () => send({ type: "get-recording-status" });
			expect(await current()).toMatchObject({
				status: { phase: "error", recoverable: false },
			});
			if (state === "dismissed") await send({ type: "acknowledge-error" });
			if (state === "replaced") await start(settings);
			const before = await current();
			resume();
			await vi.advanceTimersByTimeAsync(0);
			const opened = expect.objectContaining({
				openRecovery: "late",
				status: expect.objectContaining({
					phase: "error",
					recoverable: true,
					message: "Upload failed",
				}),
			});
			if (state === "current") {
				expect(await current()).toMatchObject({
					status: { phase: "error", recoverable: true },
				});
				expect(chrome.runtime.sendMessage).toHaveBeenCalledWith(
					opened,
					expect.any(Function),
				);
			} else {
				expect(before).toMatchObject({
					status: { phase: state === "dismissed" ? "idle" : "recording" },
				});
				expect(await current()).toEqual(before);
				expect(chrome.runtime.sendMessage).not.toHaveBeenCalledWith(
					opened,
					expect.any(Function),
				);
			}
		},
	);
	it("points to Settings when local storage is full", async () => {
		const core = await import("@cap/recorder-core");
		vi.mocked(core.RecordingSpool.create).mockRejectedValueOnce(
			new DOMException("Full", "QuotaExceededError"),
		);
		expect(
			await start({ microphone: { enabled: false, deviceId: null } }),
		).toMatchObject({
			ok: false,
			error: expect.stringContaining("Recovered recordings in Settings"),
		});
	});
	it("counts the last chunk and completes without reading the local copy", async () => {
		const { InstantRecordingUploader } = await import("@cap/recorder-core");
		const handle = vi.spyOn(InstantRecordingUploader.prototype, "handleChunk");
		const finalize = vi
			.spyOn(InstantRecordingUploader.prototype, "finalize")
			.mockResolvedValue();
		vi.mocked(spool.recoverBlob).mockRejectedValue(new Error("Read failed"));

		expect(await recordAndStop()).toMatchObject({
			status: { phase: "completed" },
		});
		expect(handle.mock.calls).toEqual([
			[chunks[0], 5],
			[chunks[2], 9],
		]);
		expect(finalize).toHaveBeenCalledOnce();
		expect(finalize.mock.calls[0]?.[0].finalBlob).toBeUndefined();
		expect(spool.recoverBlob).not.toHaveBeenCalled();
		expect(spool.dispose).toHaveBeenCalledOnce();
	});

	it("asks the worker to finish cleanup when the local delete fails", async () => {
		const core = await import("@cap/recorder-core");

		vi.spyOn(
			core.InstantRecordingUploader.prototype,
			"finalize",
		).mockResolvedValue();
		vi.mocked(spool.dispose).mockRejectedValue(new Error("Delete failed"));
		expect(await recordAndStop()).toMatchObject({
			status: { phase: "completed" },
		});
		expect(recovery).toContainEqual({
			kind: "cleanup",
			sessionId: spool.sessionId,
			pending: true,
		});
	});

	it.each(["failed", "uncertain"])(
		"preserves the local copy when completion is %s",
		async (failure) => {
			const core = await import("@cap/recorder-core");
			vi.spyOn(
				core.InstantRecordingUploader.prototype,
				"finalize",
			).mockRejectedValue(
				failure === "uncertain"
					? new core.MultipartCompletionUncertainError()
					: new Error("Upload failed"),
			);

			expect(await recordAndStop()).toMatchObject({
				status: { phase: "error", recoverable: true },
			});
			expect(spool.dispose).not.toHaveBeenCalled();
			expect(spool.appendChunk).toHaveBeenCalledTimes(2);
			expect(recovery).toContainEqual({
				kind: "failure",
				entry: expect.objectContaining({
					sessionId: spool.sessionId,
					videoId: "video-test",
					totalBytes: 9,
					completionUncertain: failure === "uncertain",
				}),
			});
			expect(recovery.some((action) => action.kind === "cleanup")).toBe(false);
		},
	);

	it.each([false, true, undefined])(
		"moves a partial retry to Settings without starting another upload (uncertainty=%s)",
		async (completionUncertain) => {
			const core = await import("@cap/recorder-core");
			const {
				defaultSettings,
				PARTIAL_RETRY_MESSAGE,
				UNCERTAIN_COMPLETION_MESSAGE,
			} = await import("../shared/storage");
			const blob = new Blob(["saved recording"], { type: "video/webm" });
			const release = vi.fn();
			vi.spyOn(core, "holdRecordingSpoolLock").mockResolvedValue(release);
			vi.spyOn(core, "recoverRecordingSpoolSession").mockResolvedValue({
				sessionId: "spool-retry",
				mimeType: blob.type,
				totalBytes: blob.size,
				chunkCount: 1,
				createdAt: 0,
				updatedAt: 1,
				blob,
				partial: true,
			});
			await import("./recorder");
			const failed = {
				sessionId: "spool-retry",
				videoId: "video-test",
				shareUrl: "https://cap.test/s/video-test",
				mimeType: blob.type,
				subpath: "raw-upload.webm",
				durationMs: 1000,
				width: 320,
				height: 180,
				fps: 30,
				totalBytes: blob.size,
				createdAt: 0,
				message: UNCERTAIN_COMPLETION_MESSAGE,
				completionUncertain,
				userId: "user-test",
				apiOrigin: "https://cap.test",
			};
			expect(
				await send({
					type: "retry-upload",
					failed,
					settings: { ...defaultSettings, apiBaseUrl: "https://cap.test" },
					auth: {
						authApiKey: "test",
						userId: "user-test",
						apiBaseUrl: "https://cap.test",
					},
				}),
			).toMatchObject({
				ok: false,
				error: PARTIAL_RETRY_MESSAGE,
			});
			expect(recovery).toContainEqual({
				kind: "failure",
				entry: {
					...failed,
					videoId: completionUncertain !== false ? failed.videoId : null,
					completionUncertain: completionUncertain !== false,
					partial: true,
					message: PARTIAL_RETRY_MESSAGE,
				},
			});
			expect(fetch).not.toHaveBeenCalled();
			expect(release).toHaveBeenCalledOnce();
		},
	);

	it.each([
		[false, false, false, "https://cap.test/s/video-test", false],
		[false, true, true, "https://cap.test/s/video-test", true],
		[false, undefined, true, "https://cap.test/s/video-test", false],
		[true, false, true, null, false],
		[false, true, true, null, false],
	])(
		"preserves original uncertainty on failed retry (new=%s, prior=%s, expected=%s, link=%s, initiation=%s)",
		async (
			uncertain,
			priorUncertainty,
			expectedUncertainty,
			priorLink,
			failInitiation,
		) => {
			const core = await import("@cap/recorder-core");
			const { defaultSettings, UNCERTAIN_COMPLETION_MESSAGE } = await import(
				"../shared/storage"
			);
			const blob = new Blob(["saved recording"], { type: "video/webm" });
			vi.spyOn(core, "holdRecordingSpoolLock").mockResolvedValue(vi.fn());
			vi.spyOn(core, "recoverRecordingSpoolSession").mockResolvedValue({
				sessionId: "spool-retry",
				mimeType: blob.type,
				totalBytes: blob.size,
				chunkCount: 1,
				createdAt: 0,
				updatedAt: 1,
				blob,
			});
			if (failInitiation) {
				vi.spyOn(core, "initiateMultipartUpload").mockRejectedValue(
					new Error("Retry failed"),
				);
			}
			const finalize = vi
				.spyOn(core.InstantRecordingUploader.prototype, "finalize")
				.mockRejectedValue(
					uncertain
						? new core.MultipartCompletionUncertainError()
						: new Error("Retry failed"),
				);
			await import("./recorder");
			const failed = {
				sessionId: "spool-retry",
				videoId: "video-test",
				shareUrl: priorLink,
				mimeType: blob.type,
				subpath: "raw-upload.webm",
				durationMs: 1000,
				width: 320,
				height: 180,
				fps: 30,
				totalBytes: blob.size,
				createdAt: 0,
				message: UNCERTAIN_COMPLETION_MESSAGE,
				userId: "user-test",
				apiOrigin: "https://cap.test",
				completionUncertain: priorUncertainty,
			};
			const result = await send({
				type: "retry-upload",
				failed,
				settings: { ...defaultSettings, apiBaseUrl: "https://cap.test" },
				auth: {
					authApiKey: "test",
					userId: "user-test",
					apiBaseUrl: "https://cap.test",
				},
			});
			const message = uncertain ? UNCERTAIN_COMPLETION_MESSAGE : "Retry failed";
			expect(result).toMatchObject({
				status: {
					phase: "error",
					message: expect.stringContaining(message),
					recoverable: true,
				},
			});
			if (!result.ok) throw new Error(result.error);
			const expectedLink = uncertain
				? "https://cap.test/s/video-test"
				: expectedUncertainty
					? priorLink
					: null;
			if (expectedLink)
				expect(result.status).toMatchObject({ shareUrl: expectedLink });
			else expect(result.status).not.toHaveProperty("shareUrl");
			if (!uncertain && expectedUncertainty)
				expect(result.status).toMatchObject({
					message: expect.stringContaining("original upload"),
				});
			if (failInitiation) expect(finalize).not.toHaveBeenCalled();
			expect(recovery).toContainEqual({
				kind: "failure",
				entry: expect.objectContaining({
					sessionId: failed.sessionId,
					completionUncertain: expectedUncertainty,
					message: expect.stringContaining(message),
					shareUrl: expectedLink ?? priorLink,
				}),
			});
		},
	);

	it("waits for the last local write before offering recovery after a recorder error", async () => {
		const failures = () => recovery.filter(({ kind }) => kind === "failure");
		let completeWrite = () => {};
		const pendingWrite = new Promise<void>((resolve) => {
			completeWrite = resolve;
		});
		vi.mocked(spool.appendChunk).mockReturnValueOnce(pendingWrite);

		expect(
			await start({ microphone: { enabled: false, deviceId: null } }),
		).toMatchObject({ status: { phase: "recording" } });
		latestRecorder.state = "inactive";
		latestRecorder.onerror?.();
		await vi.advanceTimersByTimeAsync(10);
		latestRecorder.ondataavailable?.({ data: new Blob(["last"]) });
		latestRecorder.onstop?.();
		await vi.advanceTimersByTimeAsync(0);

		try {
			expect(spool.appendChunk).toHaveBeenCalledOnce();
			expect(failures()).toEqual([]);
		} finally {
			completeWrite();
			await vi.advanceTimersByTimeAsync(0);
		}

		expect(failures()).toMatchObject([
			{
				entry: {
					sessionId: spool.sessionId,
					videoId: "video-test",
					totalBytes: 4,
				},
			},
		]);
		expect(await send({ type: "get-recording-status" })).toMatchObject({
			status: { phase: "error", recoverable: true },
		});
	});

	it("offers recovery when the recorder never reports a stop after an error", async () => {
		const failures = () => recovery.filter(({ kind }) => kind === "failure");
		expect(
			await start({ microphone: { enabled: false, deviceId: null } }),
		).toMatchObject({ status: { phase: "recording" } });
		latestRecorder.ondataavailable?.({ data: new Blob(["saved"]) });
		latestRecorder.state = "inactive";
		latestRecorder.onerror?.();
		await vi.advanceTimersByTimeAsync(4_999);
		expect(failures()).toEqual([]);
		await vi.advanceTimersByTimeAsync(10);

		expect(failures()).toMatchObject([
			{
				entry: {
					sessionId: spool.sessionId,
					videoId: "video-test",
					totalBytes: 5,
				},
			},
		]);
		expect(await send({ type: "get-recording-status" })).toMatchObject({
			status: { phase: "error", recoverable: true },
		});
	});

	it("refuses to complete an empty recording", async () => {
		const { InstantRecordingUploader } = await import("@cap/recorder-core");
		const finalize = vi.spyOn(InstantRecordingUploader.prototype, "finalize");
		chunks = [new Blob([])];
		expect(await recordAndStop()).toMatchObject({
			status: { phase: "error", message: "No recording data was captured" },
		});
		expect(finalize).not.toHaveBeenCalled();
	});
});

describe("restarting a recording", () => {
	const restart = (startedAt: number) =>
		send({ type: "restart-recording", startedAt });
	const nextSpool = async (sessionId: string) => {
		const { RecordingSpool } = await import("@cap/recorder-core");
		const next: typeof spool = {
			...spool,
			sessionId,
			appendChunk: vi.fn(async (_data: Blob) => undefined),
			dispose: vi.fn(async () => undefined),
		};
		vi.mocked(RecordingSpool.create).mockResolvedValueOnce(
			next as RecordingSpool,
		);
		return next;
	};

	const setup = async (mode: RecordingMode = "fullscreen") => {
		const main = new Stream([new Track("video"), new Track("audio")]);
		const mic = new Track("audio");
		const devices = {
			getDisplayMedia: vi.fn(async () => main),
			getUserMedia: vi.fn(async (constraints: MediaStreamConstraints) =>
				constraints.video ? main : new Stream([mic]),
			),
		};
		vi.stubGlobal("navigator", {
			userAgent: "Chrome/152.0.0.0",
			mediaDevices: devices,
		});
		const { InstantRecordingUploader } = await import("@cap/recorder-core");
		const finalize = vi
			.spyOn(InstantRecordingUploader.prototype, "finalize")
			.mockResolvedValue();
		const first = await start(
			{
				microphone: { enabled: true, deviceId: null },
				systemAudio: { enabled: true },
			},
			mode,
		);
		if (!first.ok || first.status?.phase !== "recording")
			throw new Error("Setup failed");
		return { first: first.status, devices, mic, finalize };
	};

	it.each(["fullscreen", "window", "tab", "camera"] as const)(
		"reuses the %s capture, mute state and link without mixing chunks",
		async (mode) => {
			const { first, devices, mic, finalize } = await setup(mode);

			const originalStream = capturedStream;
			const lateChunk = latestRecorder.ondataavailable;
			chunks = [new Blob(["discarded"])];
			lateChunk?.({ data: chunks[0] });
			await vi.advanceTimersByTimeAsync(2100);
			await send({ type: "toggle-microphone-mute", muted: true });
			await send({ type: "pause-recording" });
			const next = await nextSpool("second");
			const restarted = await restart(first.startedAt);
			expect(restarted).toMatchObject({
				ok: true,
				status: {
					phase: "recording",
					videoId: first.videoId,
					microphone: "muted",
					durationMs: 0,
					startedAt: Date.now(),
				},
			});
			lateChunk?.({ data: new Blob(["late"]) });
			await vi.advanceTimersByTimeAsync(0);
			expect(finalize).not.toHaveBeenCalled();
			expect(mic.enabled).toBe(false);
			expect(capturedStream).toBe(originalStream);
			expect(
				capturedStream
					.getTracks()
					.every((track) => track.readyState === "live"),
			).toBe(true);
			expect(
				devices.getDisplayMedia.mock.calls.length +
					devices.getUserMedia.mock.calls.length,
			).toBe(2);
			expect(mixContextOptions).toHaveLength(1);
			expect(spool.dispose).toHaveBeenCalledOnce();
			expect(spool.recoverBlob).not.toHaveBeenCalled();
			expect(next.appendChunk).not.toHaveBeenCalled();
			expect(recovery).toContainEqual({
				kind: "manifest",
				manifest: expect.objectContaining({
					sessionId: "second",
					videoId: first.videoId,
				}),
			});
			expect(recovery).toContainEqual({
				kind: "cleanup",
				sessionId: spool.sessionId,
				pending: false,
			});
			expect(fetch).toHaveBeenCalledTimes(2);
			chunks = [new Blob(["new"])];
			await vi.advanceTimersByTimeAsync(1200);
			await send({ type: "stop-recording" });
			await vi.advanceTimersByTimeAsync(0);
			expect(next.appendChunk).toHaveBeenCalledExactlyOnceWith(chunks[0]);
			expect(finalize).toHaveBeenCalledExactlyOnceWith(
				expect.objectContaining({ durationSeconds: 1 }),
			);
			expect(await send({ type: "get-recording-status" })).toMatchObject({
				status: {
					phase: "completed",
					videoId: first.videoId,
					shareUrl: "https://cap.test/s/video-test",
				},
			});
			expect(recovery).toContainEqual({
				kind: "cleanup",
				sessionId: "second",
				pending: false,
			});
			expect(recovery.some((action) => action.kind === "failure")).toBe(false);
		},
	);

	it("ignores duplicate confirmations and restarts while upload setup is pending", async () => {
		const { first, finalize } = await setup();
		const { InstantRecordingUploader, RecordingSpool } = await import(
			"@cap/recorder-core"
		);
		let release = () => {};
		const pending = new Promise<void>((resolve) => {
			release = resolve;
		});
		vi.spyOn(
			InstantRecordingUploader.prototype,
			"restartSession",
		).mockImplementationOnce(async () => {
			await pending;
			return { uploadId: "new", provider: "s3" };
		});
		const handle = vi.spyOn(InstantRecordingUploader.prototype, "handleChunk");
		await nextSpool("second");
		const [second] = await Promise.all([
			restart(first.startedAt),
			restart(first.startedAt),
		]);
		if (!second.ok || second.status?.phase !== "recording")
			throw new Error("Restart failed");
		latestRecorder.ondataavailable?.({ data: new Blob(["discard"]) });
		await restart(first.startedAt);
		expect(RecordingSpool.create).toHaveBeenCalledTimes(2);
		const last = await nextSpool("third");
		await restart(second.status.startedAt);
		chunks = [new Blob(["last"])];
		await send({ type: "stop-recording" });
		await vi.advanceTimersByTimeAsync(0);
		expect(last.appendChunk).toHaveBeenCalledOnce();
		expect(finalize).not.toHaveBeenCalled();
		release();
		await vi.advanceTimersByTimeAsync(0);
		expect(handle.mock.calls).toEqual([[chunks[0], 4]]);
		expect(finalize).toHaveBeenCalledOnce();
	});

	it("keeps only the new take for retry if the replacement upload fails", async () => {
		const { first, finalize } = await setup();
		const { InstantRecordingUploader } = await import("@cap/recorder-core");

		vi.spyOn(
			InstantRecordingUploader.prototype,
			"restartSession",
		).mockRejectedValueOnce(new Error("offline"));
		const next = await nextSpool("second");
		await restart(first.startedAt);
		chunks = [new Blob(["new take"])];
		await send({ type: "stop-recording" });
		await vi.advanceTimersByTimeAsync(0);
		expect(finalize).not.toHaveBeenCalled();
		expect(next.appendChunk).toHaveBeenCalledWith(chunks[0]);
		expect(
			recovery.filter((action) => action.kind === "failure"),
		).toMatchObject([
			{ entry: { sessionId: "second", videoId: first.videoId } },
		]);
	});

	it("preserves the original take if Chrome cannot start the replacement", async () => {
		const { first, finalize } = await setup();
		const next = await nextSpool("failed");
		const fail = () => {
			throw new Error("No encoder");
		};
		vi.spyOn(MediaRecorder.prototype, "start").mockImplementation(fail);
		expect(await restart(first.startedAt)).toMatchObject({
			ok: false,
			error: "No encoder",
		});
		expect(next.dispose).toHaveBeenCalledOnce();
		expect(spool.dispose).not.toHaveBeenCalled();
		expect(await send({ type: "get-recording-status" })).toMatchObject({
			status: first,
		});
		chunks = [new Blob(["original"])];
		await send({ type: "stop-recording" });
		await vi.advanceTimersByTimeAsync(0);
		expect(finalize).toHaveBeenCalledOnce();
		expect(spool.appendChunk).toHaveBeenCalledWith(chunks[0]);
	});

	it("lets stop win while allocating storage for a restart", async () => {
		const { first, finalize } = await setup();
		const next = await nextSpool("unused");
		const start = vi.spyOn(MediaRecorder.prototype, "start");
		chunks = [new Blob(["original"])];
		const restarting = restart(first.startedAt);
		await send({ type: "stop-recording" });
		await restarting;
		await vi.advanceTimersByTimeAsync(0);
		expect(start).not.toHaveBeenCalled();
		expect(next.dispose).toHaveBeenCalledOnce();
		expect(finalize).toHaveBeenCalledOnce();
	});
});

describe("recording microphone mute", () => {
	it.each([
		{ mode: "tab", microphone: true, systemAudio: true },
		{ mode: "tab", microphone: true, systemAudio: false },
		{ mode: "fullscreen", microphone: true, systemAudio: true },
		{ mode: "camera", microphone: true, systemAudio: false },
		{ mode: "tab", microphone: false, systemAudio: true },
	] satisfies Array<{
		mode: RecordingMode;
		microphone: boolean;
		systemAudio: boolean;
	}>)(
		"mutes only microphone capture in $mode with microphone=$microphone, systemAudio=$systemAudio",
		async ({ mode, microphone, systemAudio }) => {
			const mic = new Track("audio");
			const system = new Track("audio");
			const main = new Stream([new Track("video")]);
			if (systemAudio) main.addTrack(system);
			vi.stubGlobal("navigator", {
				userAgent: "Chrome/152.0.0.0",
				mediaDevices: {
					getUserMedia: async (constraints: MediaStreamConstraints) =>
						constraints.video ? main : new Stream([mic]),
					getDisplayMedia: async () => main,
				},
			});
			const started = await start(
				{
					microphone: { enabled: microphone, deviceId: null },
					systemAudio: { enabled: systemAudio },
				},
				mode,
			);
			expect(started).toMatchObject({
				ok: true,
				status: { phase: "recording" },
			});
			const recordingMicrophone = (response: unknown) =>
				(response as { status?: { microphone?: string } }).status?.microphone;
			expect(recordingMicrophone(started)).toBe(
				microphone ? "live" : undefined,
			);

			expect(speakerStreams).toEqual(
				mode === "tab" && systemAudio ? [main] : [],
			);
			expect(mixContextOptions).toEqual([{ sinkId: { type: "none" } }]);

			const muted = await send({ type: "toggle-microphone-mute", muted: true });
			expect(muted).toMatchObject({ ok: true });
			expect(recordingMicrophone(muted)).toBe(microphone ? "muted" : undefined);
			expect(mic.enabled).toBe(!microphone);
			expect(system.enabled).toBe(true);
			if (systemAudio) {
				expect(capturedStream.getAudioTracks()[0]?.enabled).toBe(true);
			}

			const unmuted = await send({
				type: "toggle-microphone-mute",
				muted: false,
			});
			expect(unmuted).toMatchObject({ ok: true });
			expect(recordingMicrophone(unmuted)).toBe(
				microphone ? "live" : undefined,
			);
			expect(mic.enabled).toBe(true);
			expect(system.enabled).toBe(true);
		},
	);
});

describe("recording source ending", () => {
	let video: Track;
	let microphone: Track;

	beforeEach(() => {
		video = new Track("video");
		microphone = new Track("audio");
		vi.stubGlobal("navigator", {
			userAgent: "Chrome/152.0.0.0",
			mediaDevices: {
				getDisplayMedia: async () => new Stream([video]),
				getUserMedia: async () => new Stream([microphone]),
			},
		});
	});

	it.each(["countdown", "recording creation", "manifest persistence"])(
		"cancels when screen capture ends during %s",
		async (stage) => {
			const endSource = () => {
				video.stop();
				video.dispatchEvent(new Event("ended"));
			};
			const api = await import("../shared/api");

			if (stage === "recording creation") {
				const create = api.createInstantRecording;
				vi.spyOn(api, "createInstantRecording").mockImplementationOnce(
					(input) => {
						const pending = create(input);
						endSource();
						return pending;
					},
				);
			}
			if (stage === "manifest persistence") {
				manifestSaved = endSource;
			}
			const recorderStart = vi.spyOn(MediaRecorder.prototype, "start");
			const closeAudio = vi.spyOn(AudioContext.prototype, "close");
			await import("./recorder");
			const pending = start({
				countdown: { enabled: stage === "countdown", seconds: 3 },
			});
			if (stage === "countdown") {
				await vi.advanceTimersByTimeAsync(1000);
				expect(await send({ type: "get-recording-status" })).toMatchObject({
					status: { phase: "creating" },
				});
				endSource();
				await vi.advanceTimersByTimeAsync(2000);
			}

			expect(await pending).toMatchObject({ ok: false, canceled: true });
			expect(await send({ type: "get-recording-status" })).toEqual({
				ok: true,
				status: { phase: "idle" },
			});
			expect(recorderStart).not.toHaveBeenCalled();
			expect(microphone.readyState).toBe("ended");
			expect(
				capturedStream
					.getTracks()
					.every((track) => track.readyState === "ended"),
			).toBe(true);
			expect(closeAudio).toHaveBeenCalledOnce();
			expect(spool.appendChunk).not.toHaveBeenCalled();
			expect(spool.dispose).toHaveBeenCalledOnce();
			if (stage === "manifest persistence")
				expect(recovery).toContainEqual({
					kind: "cleanup",
					sessionId: spool.sessionId,
					pending: false,
				});
			expect(fetch).toHaveBeenCalledWith(
				"https://cap.test/api/extension/instant-recordings/video-test",
				expect.objectContaining({ method: "DELETE" }),
			);
			expect(
				vi.mocked(fetch).mock.calls.some(([, init]) => init?.method === "PUT"),
			).toBe(false);
			expect(chrome.runtime.sendMessage).not.toHaveBeenCalledWith(
				{ target: "service-worker", type: "stop-recording" },
				expect.any(Function),
			);
		},
	);

	it("requests a normal stop when screen capture ends after startup", async () => {
		expect(await start()).toMatchObject({
			ok: true,
			status: { phase: "recording" },
		});
		video.stop();
		video.dispatchEvent(new Event("ended"));
		expect(chrome.runtime.sendMessage).toHaveBeenCalledWith(
			{ target: "service-worker", type: "stop-recording" },
			expect.any(Function),
		);
	});
});

describe("capture device acquisition", () => {
	const deviceError = (name: string) => new DOMException(name, name);
	// Runs fake timers until the start settles, so a delayed retry fires.
	const settle = async <T>(promise: Promise<T>) => {
		let settled = false;
		void promise.finally(() => {
			settled = true;
		});
		while (!settled) await vi.advanceTimersByTimeAsync(50);
		return promise;
	};

	it.each(["fullscreen", "camera"] satisfies RecordingMode[])(
		"records from the default mic when the saved one is gone in %s",
		async (mode) => {
			const mic = new Track("audio");
			const requests: MediaStreamConstraints[] = [];
			vi.stubGlobal("navigator", {
				userAgent: "Chrome/152.0.0.0",
				mediaDevices: {
					getUserMedia: async (constraints: MediaStreamConstraints) => {
						requests.push(constraints);
						if (constraints.video) return new Stream([new Track("video")]);
						const audio = constraints.audio as MediaTrackConstraints;
						if (audio.deviceId) throw deviceError("OverconstrainedError");
						return new Stream([mic]);
					},
					getDisplayMedia: async () => new Stream([new Track("video")]),
				},
			});
			const started = await start(
				{
					microphone: { enabled: true, deviceId: "unplugged-mic" },
					webcam: {
						...(await import("../shared/storage")).defaultSettings.webcam,
						deviceId: "camera-1",
					},
				},
				mode,
			);

			expect(started).toMatchObject({
				ok: true,
				status: { phase: "recording", microphone: "live" },
			});
			expect(requests.filter((request) => request.audio)).toEqual([
				expect.objectContaining({
					audio: expect.objectContaining({
						deviceId: { exact: "unplugged-mic" },
					}),
				}),
				expect.objectContaining({
					audio: expect.not.objectContaining({ deviceId: expect.anything() }),
				}),
			]);
			expect(requests.filter((request) => request.video)).toEqual(
				mode === "camera" ? [expect.objectContaining({ audio: false })] : [],
			);
		},
	);

	it("retries a mic that is still being released", async () => {
		const mic = new Track("audio");
		let micAttempts = 0;
		vi.stubGlobal("navigator", {
			userAgent: "Chrome/152.0.0.0",
			mediaDevices: {
				getUserMedia: async () => {
					micAttempts += 1;
					if (micAttempts === 1) throw deviceError("NotReadableError");
					return new Stream([mic]);
				},
				getDisplayMedia: async () => new Stream([new Track("video")]),
			},
		});
		const started = start({ microphone: { enabled: true, deviceId: null } });

		expect(await settle(started)).toMatchObject({
			ok: true,
			status: { phase: "recording", microphone: "live" },
		});
		expect(micAttempts).toBe(2);
	});

	it("does not retry a mic the user has blocked", async () => {
		let micAttempts = 0;
		vi.stubGlobal("navigator", {
			userAgent: "Chrome/152.0.0.0",
			mediaDevices: {
				getUserMedia: async () => {
					micAttempts += 1;
					throw deviceError("NotAllowedError");
				},
				getDisplayMedia: async () => new Stream([new Track("video")]),
			},
		});
		const started = await start({
			microphone: { enabled: true, deviceId: "blocked-mic" },
		});

		expect(started).toMatchObject({ ok: true, status: { phase: "recording" } });
		expect(
			(started as { status?: { microphone?: string } }).status?.microphone,
		).toBeUndefined();
		expect(micAttempts).toBe(1);
	});

	it("retries a camera that is still being released in Camera mode", async () => {
		let cameraAttempts = 0;
		vi.stubGlobal("navigator", {
			userAgent: "Chrome/152.0.0.0",
			mediaDevices: {
				getUserMedia: async (constraints: MediaStreamConstraints) => {
					if (!constraints.video) return new Stream([new Track("audio")]);
					cameraAttempts += 1;
					if (cameraAttempts === 1) throw deviceError("NotReadableError");
					return new Stream([new Track("video")]);
				},
				getDisplayMedia: async () => new Stream([new Track("video")]),
			},
		});
		const started = start(
			{
				microphone: { enabled: true, deviceId: null },
				webcam: {
					...(await import("../shared/storage")).defaultSettings.webcam,
					deviceId: "__cap_default_camera__",
				},
			},
			"camera",
		);

		expect(await settle(started)).toMatchObject({
			ok: true,
			status: { phase: "recording", microphone: "live" },
		});
		expect(cameraAttempts).toBe(2);
	});
});

describe("tab capture size", () => {
	it("lets the frame follow the tab's shape instead of letterboxing it", async () => {
		const requests: MediaStreamConstraints[] = [];
		vi.stubGlobal("navigator", {
			userAgent: "Chrome/152.0.0.0",
			mediaDevices: {
				getUserMedia: async (constraints: MediaStreamConstraints) => {
					requests.push(constraints);
					return new Stream([new Track("video")]);
				},
				getDisplayMedia: async () => new Stream([new Track("video")]),
			},
		});

		const started = await start(
			{
				microphone: { enabled: false, deviceId: null },
				systemAudio: { enabled: false },
			},
			"tab",
		);
		expect(started).toMatchObject({ ok: true });

		expect(requests[0]?.video).toMatchObject({
			mandatory: { minWidth: 2, minHeight: 2, maxWidth: 1920, maxHeight: 1080 },
		});
	});
});
