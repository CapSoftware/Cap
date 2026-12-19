import {
	deleteRecoveredRecordingSpool,
	holdRecordingSpoolLock,
	listHeldRecordingSpoolLocks,
	RecordingSpool,
	type RecordingSpoolBackend,
	RecordingSpoolBackpressureError,
	type RecordingSpoolSessionRecord,
	recordingSpoolLockName,
	recoverOrphanedRecordingSpools,
	updateRecoveredRecordingSpool,
} from "@cap/recorder-core/recording-spool";
import { describe, expect, it } from "vitest";

class MemoryRecordingSpoolBackend implements RecordingSpoolBackend {
	private readonly sessions = new Map<string, RecordingSpoolSessionRecord>();
	private readonly chunks = new Map<
		string,
		Array<{ index: number; blob: Blob }>
	>();
	private readonly failureAtIndex: number | null;
	private readonly readFailureSessionId: string | null;

	constructor(options?: {
		failureAtIndex?: number | null;
		readFailureSessionId?: string | null;
	}) {
		this.failureAtIndex = options?.failureAtIndex ?? null;
		this.readFailureSessionId = options?.readFailureSessionId ?? null;
	}

	async initialize() {}

	async createSession(session: RecordingSpoolSessionRecord) {
		this.sessions.set(session.sessionId, session);
	}

	async appendChunk(
		session: RecordingSpoolSessionRecord,
		index: number,
		chunk: Blob,
	) {
		if (this.failureAtIndex === index) {
			throw new Error(`Failed to persist chunk ${index}`);
		}

		this.sessions.set(session.sessionId, session);
		const existingChunks = this.chunks.get(session.sessionId) ?? [];
		existingChunks.push({ index, blob: chunk });
		this.chunks.set(session.sessionId, existingChunks);
	}

	async readChunks(sessionId: string) {
		if (this.readFailureSessionId === sessionId) {
			throw new Error(`Failed to read chunks for ${sessionId}`);
		}

		return [...(this.chunks.get(sessionId) ?? [])]
			.sort((left, right) => left.index - right.index)
			.map((chunk) => chunk.blob);
	}

	async listSessions() {
		return [...this.sessions.values()];
	}

	async deleteSession(sessionId: string) {
		this.sessions.delete(sessionId);
		this.chunks.delete(sessionId);
	}

	getSessionCount() {
		return this.sessions.size;
	}

	getChunkCount(sessionId: string) {
		return this.chunks.get(sessionId)?.length ?? 0;
	}
}

const blobToText = async (blob: Blob) =>
	new TextDecoder().decode(await blob.arrayBuffer());

class DelayedRecordingSpoolBackend implements RecordingSpoolBackend {
	private readonly sessions = new Map<string, RecordingSpoolSessionRecord>();
	private readonly chunks = new Map<
		string,
		Array<{ index: number; blob: Blob }>
	>();
	private resolveAppend: (() => void) | null = null;
	private pendingAppend: Promise<void> | null = null;

	async initialize() {}

	async createSession(session: RecordingSpoolSessionRecord) {
		this.sessions.set(session.sessionId, session);
	}

	async appendChunk(
		session: RecordingSpoolSessionRecord,
		index: number,
		chunk: Blob,
	) {
		this.sessions.set(session.sessionId, session);

		if (!this.pendingAppend) {
			this.pendingAppend = new Promise<void>((resolve) => {
				this.resolveAppend = resolve;
			});
		}

		await this.pendingAppend;

		const existingChunks = this.chunks.get(session.sessionId) ?? [];
		existingChunks.push({ index, blob: chunk });
		this.chunks.set(session.sessionId, existingChunks);
	}

	async readChunks(sessionId: string) {
		return [...(this.chunks.get(sessionId) ?? [])]
			.sort((left, right) => left.index - right.index)
			.map((entry) => entry.blob);
	}

	async listSessions() {
		return [...this.sessions.values()];
	}

	async deleteSession(sessionId: string) {
		this.sessions.delete(sessionId);
		this.chunks.delete(sessionId);
	}

	releaseAppend() {
		this.resolveAppend?.();
		this.resolveAppend = null;
		this.pendingAppend = null;
	}
}

describe("RecordingSpool", () => {
	it("persists chunks in order and rebuilds the recording blob", async () => {
		const backend = new MemoryRecordingSpoolBackend();
		const spool = await RecordingSpool.create(
			{
				mimeType: "video/webm;codecs=vp9,opus",
				sessionId: "session-1",
			},
			backend,
		);

		await spool.appendChunk(new Blob(["first-"], { type: "video/webm" }));
		await spool.appendChunk(new Blob(["second"], { type: "video/webm" }));

		expect(spool.chunkCount).toBe(2);
		expect(spool.totalBytes).toBe(12);

		const blob = await spool.toBlob();

		expect(blob).not.toBeNull();
		expect(blob?.type).toBe("video/webm;codecs=vp9,opus");
		expect(await blobToText(blob as Blob)).toBe("first-second");
	});

	it("keeps queued chunk indexes unique when appends overlap", async () => {
		const backend = new MemoryRecordingSpoolBackend();
		const spool = await RecordingSpool.create(
			{
				mimeType: "video/webm",
				sessionId: "session-overlap",
			},
			backend,
		);

		await Promise.all([
			spool.appendChunk(new Blob(["first-"], { type: "video/webm" })),
			spool.appendChunk(new Blob(["second-"], { type: "video/webm" })),
			spool.appendChunk(new Blob(["third"], { type: "video/webm" })),
		]);

		const blob = await spool.toBlob();

		expect(await blobToText(blob as Blob)).toBe("first-second-third");
		expect(spool.chunkCount).toBe(3);
		expect(backend.getChunkCount("session-overlap")).toBe(3);
	});

	it("cleans up persisted state when disposed", async () => {
		const backend = new MemoryRecordingSpoolBackend();
		const spool = await RecordingSpool.create(
			{
				mimeType: "video/webm",
				sessionId: "session-2",
			},
			backend,
		);

		await spool.appendChunk(new Blob(["chunk"], { type: "video/webm" }));
		expect(backend.getSessionCount()).toBe(1);
		expect(backend.getChunkCount("session-2")).toBe(1);

		await spool.dispose();

		expect(backend.getSessionCount()).toBe(0);
		expect(backend.getChunkCount("session-2")).toBe(0);
	});

	it("fails fast when the pending spool backlog grows beyond its limit", async () => {
		const backend = new DelayedRecordingSpoolBackend();
		const spool = await RecordingSpool.create(
			{
				mimeType: "video/webm",
				sessionId: "session-backpressure",
				maxPendingChunkBytes: 6,
			},
			backend,
		);

		const firstWrite = spool.appendChunk(
			new Blob(["1234"], { type: "video/webm" }),
		);

		await expect(
			spool.appendChunk(new Blob(["5678"], { type: "video/webm" })),
		).rejects.toBeInstanceOf(RecordingSpoolBackpressureError);

		backend.releaseAppend();
		await Promise.allSettled([firstWrite]);

		const recoveredBlob = await spool.recoverBlob();

		expect(await blobToText(recoveredBlob as Blob)).toBe("12345678");
	});

	it("surfaces storage write failures", async () => {
		const backend = new MemoryRecordingSpoolBackend({ failureAtIndex: 1 });
		const spool = await RecordingSpool.create(
			{
				mimeType: "video/webm",
				sessionId: "session-3",
			},
			backend,
		);

		await spool.appendChunk(new Blob(["chunk-1"], { type: "video/webm" }));
		await expect(
			spool.appendChunk(new Blob(["chunk-2"], { type: "video/webm" })),
		).rejects.toThrow("Failed to persist chunk 1");
		await expect(spool.toBlob()).rejects.toThrow("Failed to persist chunk 1");
	});

	it("recovers the persisted data and failed in-memory chunk after a write failure", async () => {
		const backend = new MemoryRecordingSpoolBackend({ failureAtIndex: 1 });
		const spool = await RecordingSpool.create(
			{
				mimeType: "video/webm",
				sessionId: "session-4",
			},
			backend,
		);

		await spool.appendChunk(new Blob(["chunk-1"], { type: "video/webm" }));
		await expect(
			spool.appendChunk(new Blob(["chunk-2"], { type: "video/webm" })),
		).rejects.toThrow("Failed to persist chunk 1");

		const blob = await spool.recoverBlob();

		expect(await blobToText(blob as Blob)).toBe("chunk-1chunk-2");
	});

	it("clears pending in-memory buffer chunks to prevent memory retention", async () => {
		const backend = new MemoryRecordingSpoolBackend({ failureAtIndex: 1 });
		const spool = await RecordingSpool.create(
			{
				mimeType: "video/webm",
				sessionId: "session-clear-pending",
			},
			backend,
		);

		await spool.appendChunk(new Blob(["chunk-1"], { type: "video/webm" }));
		await expect(
			spool.appendChunk(new Blob(["chunk-2"], { type: "video/webm" })),
		).rejects.toThrow("Failed to persist chunk 1");

		expect(await spool.recoverBlob()).not.toBeNull();
		spool.clearPendingChunks();
		const afterClear = await spool.recoverBlob();
		expect(await blobToText(afterClear as Blob)).toBe("chunk-1");
	});

	it("keeps queued in-memory chunks available after a write failure", async () => {
		const backend = new MemoryRecordingSpoolBackend({ failureAtIndex: 1 });
		const spool = await RecordingSpool.create(
			{
				mimeType: "video/webm",
				sessionId: "session-5",
			},
			backend,
		);

		const firstWrite = spool.appendChunk(
			new Blob(["chunk-1|"], { type: "video/webm" }),
		);
		const secondWrite = spool.appendChunk(
			new Blob(["chunk-2|"], { type: "video/webm" }),
		);
		const thirdWrite = spool.appendChunk(
			new Blob(["chunk-3"], { type: "video/webm" }),
		);

		await firstWrite;
		await expect(secondWrite).rejects.toThrow("Failed to persist chunk 1");
		await expect(thirdWrite).rejects.toThrow("Failed to persist chunk 1");

		const blob = await spool.recoverBlob();

		expect(await blobToText(blob as Blob)).toBe("chunk-1|chunk-2|chunk-3");
	});

	it("cleans up persisted state after a write failure", async () => {
		const backend = new MemoryRecordingSpoolBackend({ failureAtIndex: 1 });
		const spool = await RecordingSpool.create(
			{
				mimeType: "video/webm",
				sessionId: "session-cleanup",
			},
			backend,
		);

		await spool.appendChunk(new Blob(["chunk-1"], { type: "video/webm" }));
		await expect(
			spool.appendChunk(new Blob(["chunk-2"], { type: "video/webm" })),
		).rejects.toThrow("Failed to persist chunk 1");

		await spool.dispose();

		expect(backend.getSessionCount()).toBe(0);
		expect(backend.getChunkCount("session-cleanup")).toBe(0);
	});

	it("recovers orphaned spools in newest-first order without deleting them", async () => {
		const backend = new MemoryRecordingSpoolBackend();
		await backend.initialize();
		await backend.createSession({
			sessionId: "older",
			mimeType: "video/webm",
			totalBytes: 5,
			chunkCount: 1,
			createdAt: 100,
			updatedAt: 200,
		});
		await backend.appendChunk(
			{
				sessionId: "older",
				mimeType: "video/webm",
				totalBytes: 5,
				chunkCount: 1,
				createdAt: 100,
				updatedAt: 200,
			},
			0,
			new Blob(["older"], { type: "video/webm" }),
		);
		await backend.createSession({
			sessionId: "newer",
			mimeType: "video/webm",
			totalBytes: 5,
			chunkCount: 1,
			createdAt: 300,
			updatedAt: 400,
		});
		await backend.appendChunk(
			{
				sessionId: "newer",
				mimeType: "video/webm",
				totalBytes: 5,
				chunkCount: 1,
				createdAt: 300,
				updatedAt: 400,
			},
			0,
			new Blob(["newer"], { type: "video/webm" }),
		);

		const recovered = await recoverOrphanedRecordingSpools(backend);
		const [newer, older] = recovered;

		expect(recovered.map((item) => item.sessionId)).toEqual(["newer", "older"]);
		if (!newer || !older) {
			throw new Error("Expected recovered recordings");
		}
		expect(await blobToText(newer.blob)).toBe("newer");
		expect(await blobToText(older.blob)).toBe("older");
		expect(backend.getSessionCount()).toBe(2);
		expect(backend.getChunkCount("newer")).toBe(1);
		expect(backend.getChunkCount("older")).toBe(1);
	});

	it("skips recently updated spools so live cross-tab recordings are not offered as recovered", async () => {
		const backend = new MemoryRecordingSpoolBackend();
		await backend.initialize();
		const now = Date.now();
		const liveSession = {
			sessionId: "live",
			mimeType: "video/webm",
			totalBytes: 5,
			chunkCount: 1,
			createdAt: now - 10_000,
			updatedAt: now - 1_000,
		};
		await backend.createSession(liveSession);
		await backend.appendChunk(
			liveSession,
			0,
			new Blob(["live!"], { type: "video/webm" }),
		);
		const idleSession = {
			sessionId: "idle",
			mimeType: "video/webm",
			totalBytes: 5,
			chunkCount: 1,
			createdAt: now - 10 * 60_000,
			updatedAt: now - 5 * 60_000,
		};
		await backend.createSession(idleSession);
		await backend.appendChunk(
			idleSession,
			0,
			new Blob(["idle!"], { type: "video/webm" }),
		);

		const recovered = await recoverOrphanedRecordingSpools(backend, {
			minIdleMs: 60_000,
		});

		expect(recovered.map((item) => item.sessionId)).toEqual(["idle"]);
		// The skipped live session keeps its data untouched.
		expect(backend.getSessionCount()).toBe(2);
		expect(backend.getChunkCount("live")).toBe(1);
	});

	it("touch refreshes updatedAt so paused recordings stay invisible to recovery sweeps", async () => {
		const backend = new MemoryRecordingSpoolBackend();
		const spool = await RecordingSpool.create(
			{ mimeType: "video/webm" },
			backend,
		);
		await spool.appendChunk(new Blob(["chunk"], { type: "video/webm" }));
		await spool.flush();

		// Simulate a long pause: backdate the persisted session past the idle
		// threshold, then heartbeat. The sweep must skip the touched session.
		const [session] = await backend.listSessions();
		if (!session) throw new Error("expected a session");
		await backend.createSession({
			...session,
			updatedAt: Date.now() - 10 * 60_000,
		});

		await spool.touch();

		const recovered = await recoverOrphanedRecordingSpools(backend, {
			minIdleMs: 60_000,
		});
		expect(recovered).toEqual([]);
		expect(backend.getChunkCount(spool.sessionId)).toBe(1);
	});

	it("touch failures do not poison the spool write queue", async () => {
		const backend = new MemoryRecordingSpoolBackend();
		const spool = await RecordingSpool.create(
			{ mimeType: "video/webm" },
			backend,
		);
		await spool.appendChunk(new Blob(["one"], { type: "video/webm" }));
		await spool.flush();

		const originalCreateSession = backend.createSession.bind(backend);
		backend.createSession = async () => {
			throw new Error("touch write failed");
		};
		await expect(spool.touch()).resolves.toBeUndefined();
		backend.createSession = originalCreateSession;

		await spool.appendChunk(new Blob(["two"], { type: "video/webm" }));
		await spool.flush();
		expect(backend.getChunkCount(spool.sessionId)).toBe(2);
	});

	it("deletes recovered spools only when explicitly dismissed", async () => {
		const backend = new MemoryRecordingSpoolBackend();
		await backend.initialize();
		await backend.createSession({
			sessionId: "dismiss-me",
			mimeType: "video/webm",
			totalBytes: 5,
			chunkCount: 1,
			createdAt: 100,
			updatedAt: 200,
		});
		await backend.appendChunk(
			{
				sessionId: "dismiss-me",
				mimeType: "video/webm",
				totalBytes: 5,
				chunkCount: 1,
				createdAt: 100,
				updatedAt: 200,
			},
			0,
			new Blob(["stale"], { type: "video/webm" }),
		);

		await deleteRecoveredRecordingSpool("dismiss-me", backend);

		expect(backend.getSessionCount()).toBe(0);
		expect(backend.getChunkCount("dismiss-me")).toBe(0);
	});

	it("preserves sessions that fail during recovery so they can be retried later", async () => {
		const backend = new MemoryRecordingSpoolBackend({
			readFailureSessionId: "stuck",
		});
		await backend.initialize();
		await backend.createSession({
			sessionId: "stuck",
			mimeType: "video/webm",
			totalBytes: 5,
			chunkCount: 1,
			createdAt: 100,
			updatedAt: 200,
		});
		await backend.appendChunk(
			{
				sessionId: "stuck",
				mimeType: "video/webm",
				totalBytes: 5,
				chunkCount: 1,
				createdAt: 100,
				updatedAt: 200,
			},
			0,
			new Blob(["stuck"], { type: "video/webm" }),
		);

		const recovered = await recoverOrphanedRecordingSpools(backend);

		expect(recovered).toEqual([]);
		expect(backend.getSessionCount()).toBe(1);
		expect(backend.getChunkCount("stuck")).toBe(1);
	});

	it("refuses to start a spool when the browser cannot store recording data", async () => {
		const backend = new MemoryRecordingSpoolBackend();
		const unsupported = Object.assign(backend, {
			assertBlobStorage: async () => {
				throw new Error("Blob storage is unavailable");
			},
		});
		await expect(
			RecordingSpool.create(
				{ mimeType: "video/mp4", sessionId: "private", lock: true },
				unsupported,
			),
		).rejects.toThrow("Blob storage is unavailable");
		expect(backend.getSessionCount()).toBe(0);
		const release = await holdRecordingSpoolLock("private");
		expect(release).toBeTypeOf("function");
		release?.();
	});

	it("remembers that a recording reached the server", async () => {
		const backend = new MemoryRecordingSpoolBackend();
		const spool = await RecordingSpool.create(
			{ mimeType: "video/webm", sessionId: "sent" },
			backend,
		);
		await spool.appendChunk(new Blob(["abc"], { type: "video/webm" }));
		await spool.markUploaded();
		const [afterStop] = await recoverOrphanedRecordingSpools(backend);
		expect(afterStop?.uploaded).toBe(true);

		await backend.createSession({
			sessionId: "recovered",
			mimeType: "video/webm",
			totalBytes: 3,
			chunkCount: 1,
			createdAt: 1,
			updatedAt: 1,
		});
		await updateRecoveredRecordingSpool(
			"recovered",
			{ uploaded: true },
			backend,
		);
		const sessions = await backend.listSessions();
		expect(
			sessions.find((session) => session.sessionId === "recovered")?.uploaded,
		).toBe(true);
	});

	it("remembers a recording the browser cut short", async () => {
		const backend = new MemoryRecordingSpoolBackend();
		const spool = await RecordingSpool.create(
			{ mimeType: "video/webm", sessionId: "cut-short" },
			backend,
		);
		await spool.appendChunk(new Blob(["abc"], { type: "video/webm" }));
		await spool.markPartial();
		const [recovered] = await recoverOrphanedRecordingSpools(backend);
		expect(recovered?.partial).toBe(true);
	});

	it("stores the upload target and recording length for recovery", async () => {
		const backend = new MemoryRecordingSpoolBackend();
		const spool = await RecordingSpool.create(
			{ mimeType: "video/webm", sessionId: "with-target" },
			backend,
		);
		await spool.setUploadTarget({
			videoId: "video",
			shareUrl: "https://cap.so/s/video",
			subpath: "raw-upload.webm",
			width: 1920,
			height: 1080,
		});
		spool.setDurationMs(2_400.4);
		await spool.appendChunk(new Blob(["abc"], { type: "video/webm" }));
		spool.setDurationMs(3_100);
		await spool.touch();

		const [recovered] = await recoverOrphanedRecordingSpools(backend);
		expect(recovered?.upload).toEqual({
			videoId: "video",
			shareUrl: "https://cap.so/s/video",
			subpath: "raw-upload.webm",
			width: 1920,
			height: 1080,
		});
		expect(recovered?.durationMs).toBe(3_100);
		expect(await blobToText(recovered?.blob ?? new Blob())).toBe("abc");
	});
});

describe("RecordingSpool locks", () => {
	const lockIsFree = (sessionId: string) =>
		navigator.locks.request(
			recordingSpoolLockName(sessionId),
			{ ifAvailable: true },
			(lock) => lock !== null,
		);
	const lockReleased = (sessionId: string) =>
		navigator.locks.request(recordingSpoolLockName(sessionId), () => {});

	const sessionWithChunk = async (
		backend: MemoryRecordingSpoolBackend,
		lock: boolean,
		sessionId: string,
	) => {
		const spool = await RecordingSpool.create(
			{ mimeType: "video/webm", sessionId, lock },
			backend,
		);
		await spool.appendChunk(new Blob([sessionId], { type: "video/webm" }));
		return spool;
	};

	it("hides a live locked session and recovers it right after its tab lets go", async () => {
		const backend = new MemoryRecordingSpoolBackend();
		const spool = await sessionWithChunk(backend, true, "live");
		expect(await lockIsFree("live")).toBe(false);

		const whileLive = await recoverOrphanedRecordingSpools(backend, {
			minIdleMs: 60_000,
			listHeldLocks: listHeldRecordingSpoolLocks,
		});
		expect(whileLive).toEqual([]);

		spool.releaseLock();
		await lockReleased("live");
		const afterClose = await recoverOrphanedRecordingSpools(backend, {
			minIdleMs: 60_000,
			listHeldLocks: listHeldRecordingSpoolLocks,
		});
		expect(afterClose.map((item) => item.sessionId)).toEqual(["live"]);
		expect(afterClose[0]?.lockGuarded).toBe(true);
	});

	it("still waits out the idle window for sessions without a lock", async () => {
		const backend = new MemoryRecordingSpoolBackend();
		await sessionWithChunk(backend, false, "legacy");
		const recovered = await recoverOrphanedRecordingSpools(backend, {
			minIdleMs: 60_000,
			listHeldLocks: listHeldRecordingSpoolLocks,
		});
		expect(recovered).toEqual([]);
	});

	it("gives a second owner nothing while the first holds the lock", async () => {
		const backend = new MemoryRecordingSpoolBackend();
		const spool = await sessionWithChunk(backend, true, "owned");
		expect(await holdRecordingSpoolLock("owned")).toBeNull();
		await spool.dispose();
		const release = await holdRecordingSpoolLock("owned");
		expect(release).toBeTypeOf("function");
		release?.();
	});

	it("releases the lock when the spool is disposed", async () => {
		const backend = new MemoryRecordingSpoolBackend();
		const spool = await sessionWithChunk(backend, true, "done");
		await spool.dispose();
		await lockReleased("done");
		expect(await lockIsFree("done")).toBe(true);
		expect(backend.getSessionCount()).toBe(0);
	});
});
