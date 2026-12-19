export type RecordingSpoolUploadTarget = {
	videoId: string;
	shareUrl: string;
	subpath: string;
	width?: number;
	height?: number;
	fps?: number;
};

export type RecordingSpoolSessionRecord = {
	sessionId: string;
	mimeType: string;
	totalBytes: number;
	chunkCount: number;
	createdAt: number;
	updatedAt: number;
	upload?: RecordingSpoolUploadTarget;
	durationMs?: number;
	lockGuarded?: boolean;
	partial?: boolean;
	uploaded?: boolean;
	completionUncertain?: boolean;
};

type RecordingSpoolChunk = {
	sessionId: string;
	index: number;
	blob: Blob;
};

export interface RecordingSpoolBackend {
	initialize(): Promise<void>;
	createSession(session: RecordingSpoolSessionRecord): Promise<void>;
	appendChunk(
		session: RecordingSpoolSessionRecord,
		index: number,
		chunk: Blob,
	): Promise<void>;
	readChunks(sessionId: string): Promise<Blob[]>;
	listSessions(): Promise<RecordingSpoolSessionRecord[]>;
	deleteSession(sessionId: string): Promise<void>;
	/** Keyed lookup; backends without it fall back to listSessions(). */
	getSession?(sessionId: string): Promise<RecordingSpoolSessionRecord | null>;
	assertBlobStorage?(): Promise<void>;
}

export type RecoveredRecordingSpool = RecordingSpoolSessionRecord & {
	blob: Blob;
};

const DATABASE_NAME = "cap-recording-spool";
const DATABASE_VERSION = 1;
const SESSIONS_STORE = "sessions";
const CHUNKS_STORE = "chunks";
const DEFAULT_MAX_PENDING_CHUNK_BYTES = 32 * 1024 * 1024;
const BLOB_PROBE_SESSION_ID = "__cap-blob-probe__";
// WebKit private sessions reject Blob writes with a null error, and every
// IndexedDB request on that database then never settles. Without a deadline
// a stuck request would hold Stop on "Finishing up" forever.
const INDEXED_DB_OPERATION_TIMEOUT_MS = 20_000;

// Liveness contract between live recorders and recovery sweeps: a spool whose
// session was updated within this window must be treated as live and never
// offered as "recovered" (dismissing a recovered spool deletes the live
// session's crash backup out from under it). Chunk writes alone are not a
// reliable liveness signal — a paused MediaRecorder produces no chunks — so
// recorders also call RecordingSpool.touch() on the heartbeat interval below.
// The window is sized at 3x the worst-case heartbeat cadence: background tabs
// under Chrome's intensive timer throttling fire intervals as rarely as once
// per minute.
export const RECORDING_SPOOL_LIVE_MIN_IDLE_MS = 3 * 60 * 1000;
export const RECORDING_SPOOL_HEARTBEAT_INTERVAL_MS = 15 * 1000;

// Sessions created with `lock: true` hold a Web Lock for as long as their
// recorder owns them. The browser releases it when the tab closes, reloads or
// crashes, so a lock-guarded session whose lock is free is orphaned at once
// and recovery does not have to wait out the idle window above.
const RECORDING_SPOOL_LOCK_PREFIX = "cap-recording-spool:";

export const recordingSpoolLockName = (sessionId: string) =>
	`${RECORDING_SPOOL_LOCK_PREFIX}${sessionId}`;

type RecordingSpoolLockManager = {
	request(
		name: string,
		options: { ifAvailable: true },
		callback: (lock: unknown) => Promise<void> | void,
	): Promise<unknown>;
	query(): Promise<{ held?: Array<{ name?: string }> }>;
};

const getLockManager = (): RecordingSpoolLockManager | null => {
	if (typeof navigator === "undefined") return null;
	const locks = (navigator as Navigator & { locks?: RecordingSpoolLockManager })
		.locks;
	if (
		!locks ||
		typeof locks.request !== "function" ||
		typeof locks.query !== "function"
	) {
		return null;
	}
	return locks;
};

export const canUseRecordingSpoolLocks = () => getLockManager() !== null;

export const holdRecordingSpoolLock = (
	sessionId: string,
): Promise<(() => void) | null> => {
	const locks = getLockManager();
	if (!locks) return Promise.resolve(null);

	return new Promise((resolve) => {
		locks
			.request(
				recordingSpoolLockName(sessionId),
				{ ifAvailable: true },
				(lock) => {
					if (!lock) {
						resolve(null);
						return;
					}
					return new Promise<void>((release) => {
						resolve(() => release());
					});
				},
			)
			.catch(() => resolve(null));
	});
};

export const listHeldRecordingSpoolLocks =
	async (): Promise<Set<string> | null> => {
		const locks = getLockManager();
		if (!locks) return null;
		try {
			const snapshot = await locks.query();
			const held = new Set<string>();
			for (const lock of snapshot.held ?? []) {
				if (lock.name?.startsWith(RECORDING_SPOOL_LOCK_PREFIX)) {
					held.add(lock.name.slice(RECORDING_SPOOL_LOCK_PREFIX.length));
				}
			}
			return held;
		} catch {
			return null;
		}
	};

const normalizeError = (error: unknown) =>
	error instanceof Error ? error : new Error(String(error));

const withDeadline = <T>(
	promise: Promise<T>,
	onTimeout: () => void = () => {},
): Promise<T> =>
	new Promise<T>((resolve, reject) => {
		const timeoutId = setTimeout(() => {
			onTimeout();
			reject(new Error("IndexedDB did not respond in time"));
		}, INDEXED_DB_OPERATION_TIMEOUT_MS);
		promise.then(
			(value) => {
				clearTimeout(timeoutId);
				resolve(value);
			},
			(error: unknown) => {
				clearTimeout(timeoutId);
				reject(error);
			},
		);
	});

const requestToPromise = <T>(request: IDBRequest<T>) =>
	withDeadline(
		new Promise<T>((resolve, reject) => {
			request.onsuccess = () => resolve(request.result);
			request.onerror = () =>
				reject(normalizeError(request.error ?? "IndexedDB request failed"));
		}),
	);

const transactionToPromise = (transaction: IDBTransaction) =>
	withDeadline(
		new Promise<void>((resolve, reject) => {
			transaction.oncomplete = () => resolve();
			transaction.onabort = () =>
				reject(
					normalizeError(transaction.error ?? "IndexedDB transaction aborted"),
				);
			transaction.onerror = () =>
				reject(
					normalizeError(transaction.error ?? "IndexedDB transaction failed"),
				);
		}),
		() => {
			try {
				transaction.abort();
			} catch {}
		},
	);

const createSessionId = () => {
	if (
		typeof crypto !== "undefined" &&
		typeof crypto.randomUUID === "function"
	) {
		return crypto.randomUUID();
	}

	const bytes = new Uint8Array(16);
	crypto.getRandomValues(bytes);
	return `recording-${Array.from(bytes, (byte) =>
		byte.toString(16).padStart(2, "0"),
	).join("")}`;
};

export class RecordingSpoolBackpressureError extends Error {
	constructor() {
		super("Recording spool could not keep up with capture");
		this.name = "RecordingSpoolBackpressureError";
	}
}

class IndexedDbRecordingSpoolBackend implements RecordingSpoolBackend {
	private databasePromise: Promise<IDBDatabase> | null = null;

	async initialize() {
		await this.openDatabase();
	}

	async assertBlobStorage() {
		const database = await this.openDatabase();
		const transaction = database.transaction(SESSIONS_STORE, "readwrite");
		const store = transaction.objectStore(SESSIONS_STORE);
		store.put({
			sessionId: BLOB_PROBE_SESSION_ID,
			blob: new Blob([new Uint8Array(1)]),
		});
		store.delete(BLOB_PROBE_SESSION_ID);
		await transactionToPromise(transaction);
	}

	async createSession(session: RecordingSpoolSessionRecord) {
		const database = await this.openDatabase();
		const transaction = database.transaction(SESSIONS_STORE, "readwrite");
		transaction.objectStore(SESSIONS_STORE).put(session);
		await transactionToPromise(transaction);
	}

	async appendChunk(
		session: RecordingSpoolSessionRecord,
		index: number,
		chunk: Blob,
	) {
		const database = await this.openDatabase();
		const transaction = database.transaction(
			[SESSIONS_STORE, CHUNKS_STORE],
			"readwrite",
		);
		transaction.objectStore(SESSIONS_STORE).put(session);
		transaction.objectStore(CHUNKS_STORE).put({
			sessionId: session.sessionId,
			index,
			blob: chunk,
		} satisfies RecordingSpoolChunk);
		await transactionToPromise(transaction);
	}

	async readChunks(sessionId: string) {
		const database = await this.openDatabase();
		const transaction = database.transaction(CHUNKS_STORE, "readonly");
		const index = transaction.objectStore(CHUNKS_STORE).index("by-session");
		const records = await requestToPromise(
			index.getAll(IDBKeyRange.only(sessionId)),
		);
		await transactionToPromise(transaction);
		return (records as RecordingSpoolChunk[]).map((record) => record.blob);
	}

	async listSessions() {
		const database = await this.openDatabase();
		const transaction = database.transaction(SESSIONS_STORE, "readonly");
		const records = await requestToPromise(
			transaction.objectStore(SESSIONS_STORE).getAll(),
		);
		await transactionToPromise(transaction);
		return (records as RecordingSpoolSessionRecord[]).filter(
			(record) => record.sessionId !== BLOB_PROBE_SESSION_ID,
		);
	}

	async getSession(sessionId: string) {
		const database = await this.openDatabase();
		const transaction = database.transaction(SESSIONS_STORE, "readonly");
		const record = await requestToPromise(
			transaction.objectStore(SESSIONS_STORE).get(sessionId),
		);
		await transactionToPromise(transaction);
		return (record as RecordingSpoolSessionRecord | undefined) ?? null;
	}

	async deleteSession(sessionId: string) {
		const database = await this.openDatabase();
		const existingChunks = await this.readChunkKeys(sessionId);
		const transaction = database.transaction(
			[SESSIONS_STORE, CHUNKS_STORE],
			"readwrite",
		);
		transaction.objectStore(SESSIONS_STORE).delete(sessionId);
		const chunksStore = transaction.objectStore(CHUNKS_STORE);
		existingChunks.forEach((key) => {
			chunksStore.delete(key);
		});
		await transactionToPromise(transaction);
	}

	private openDatabase() {
		if (!this.databasePromise) {
			const opening = withDeadline(
				new Promise<IDBDatabase>((resolve, reject) => {
					if (typeof indexedDB === "undefined") {
						reject(new Error("IndexedDB is not available"));
						return;
					}

					const request = indexedDB.open(DATABASE_NAME, DATABASE_VERSION);
					request.onupgradeneeded = () => {
						const database = request.result;
						if (!database.objectStoreNames.contains(SESSIONS_STORE)) {
							database.createObjectStore(SESSIONS_STORE, {
								keyPath: "sessionId",
							});
						}
						if (!database.objectStoreNames.contains(CHUNKS_STORE)) {
							const chunksStore = database.createObjectStore(CHUNKS_STORE, {
								keyPath: ["sessionId", "index"],
							});
							chunksStore.createIndex("by-session", "sessionId", {
								unique: false,
							});
						}
					};
					request.onsuccess = () => resolve(request.result);
					request.onerror = () => reject(normalizeError(request.error));
				}),
			);
			this.databasePromise = opening;
			opening.catch(() => {
				if (this.databasePromise === opening) this.databasePromise = null;
			});
		}

		return this.databasePromise;
	}

	private async readChunkKeys(sessionId: string) {
		const database = await this.openDatabase();
		const transaction = database.transaction(CHUNKS_STORE, "readonly");
		const index = transaction.objectStore(CHUNKS_STORE).index("by-session");
		const keys = await requestToPromise(
			index.getAllKeys(IDBKeyRange.only(sessionId)),
		);
		await transactionToPromise(transaction);
		return keys;
	}
}

export class RecordingSpool {
	private session: RecordingSpoolSessionRecord;
	private nextChunkIndex = 0;
	private pendingWrite = Promise.resolve();
	private pendingChunks: Blob[] = [];
	private pendingChunkBytes = 0;
	private writeError: Error | null = null;
	private disposed = false;
	private durationMs: number | undefined;
	private releaseLockHandle: (() => void) | null;

	private constructor(
		private readonly backend: RecordingSpoolBackend,
		session: RecordingSpoolSessionRecord,
		private readonly maxPendingChunkBytes: number,
		releaseLock: (() => void) | null,
	) {
		this.session = session;
		this.releaseLockHandle = releaseLock;
	}

	static async create(
		options: {
			mimeType: string;
			sessionId?: string;
			maxPendingChunkBytes?: number;
			lock?: boolean;
		},
		backend: RecordingSpoolBackend = new IndexedDbRecordingSpoolBackend(),
	) {
		const now = Date.now();
		const sessionId = options.sessionId ?? createSessionId();
		const releaseLock = options.lock
			? await holdRecordingSpoolLock(sessionId)
			: null;
		const session: RecordingSpoolSessionRecord = {
			sessionId,
			mimeType: options.mimeType,
			totalBytes: 0,
			chunkCount: 0,
			createdAt: now,
			updatedAt: now,
			...(releaseLock ? { lockGuarded: true } : {}),
		};

		try {
			await backend.initialize();
			await backend.assertBlobStorage?.();
			await backend.createSession(session);
		} catch (error) {
			releaseLock?.();
			throw error;
		}

		return new RecordingSpool(
			backend,
			session,
			options.maxPendingChunkBytes ?? DEFAULT_MAX_PENDING_CHUNK_BYTES,
			releaseLock,
		);
	}

	get sessionId() {
		return this.session.sessionId;
	}

	setUploadTarget(upload: RecordingSpoolUploadTarget) {
		return this.writeSession({ upload });
	}

	markPartial() {
		return this.writeSession({ partial: true });
	}

	markUploaded() {
		return this.writeSession({ uploaded: true });
	}

	setCompletionUncertain(completionUncertain: boolean) {
		return this.writeSession({ completionUncertain });
	}

	setDurationMs(durationMs: number) {
		if (Number.isFinite(durationMs) && durationMs >= 0) {
			this.durationMs = Math.round(durationMs);
		}
	}

	releaseLock() {
		const release = this.releaseLockHandle;
		this.releaseLockHandle = null;
		release?.();
	}

	get totalBytes() {
		return this.session.totalBytes;
	}

	get chunkCount() {
		return this.session.chunkCount;
	}

	appendChunk(chunk: Blob) {
		if (this.disposed) {
			return Promise.reject(new Error("Recording spool has been disposed"));
		}

		if (this.writeError) {
			return Promise.reject(this.writeError);
		}

		this.pendingChunks.push(chunk);
		this.pendingChunkBytes += chunk.size;
		if (this.pendingChunkBytes > this.maxPendingChunkBytes) {
			this.writeError = new RecordingSpoolBackpressureError();
			return Promise.reject(this.writeError);
		}

		return this.enqueue(async () => {
			const index = this.nextChunkIndex;
			const updatedSession: RecordingSpoolSessionRecord = {
				...this.session,
				...this.durationFields(),
				totalBytes: this.session.totalBytes + chunk.size,
				chunkCount: this.session.chunkCount + 1,
				updatedAt: Date.now(),
			};

			await this.backend.appendChunk(updatedSession, index, chunk);
			const persistedChunk = this.pendingChunks.shift();
			if (persistedChunk) {
				this.pendingChunkBytes = Math.max(
					0,
					this.pendingChunkBytes - persistedChunk.size,
				);
			}
			this.nextChunkIndex = index + 1;
			this.session = updatedSession;
		});
	}

	// Heartbeat for the liveness contract above: refreshes the session's
	// updatedAt without writing a chunk so paused recordings stay recognisably
	// live to recovery sweeps in other tabs. Failures are swallowed and do not
	// poison the write queue — a missed heartbeat must never degrade an
	// otherwise healthy spool.
	touch(): Promise<void> {
		return this.writeSession({}).catch(() => undefined);
	}

	private durationFields() {
		return this.durationMs === undefined ? {} : { durationMs: this.durationMs };
	}

	private writeSession(
		fields: Partial<
			Pick<
				RecordingSpoolSessionRecord,
				"upload" | "partial" | "uploaded" | "completionUncertain"
			>
		>,
	): Promise<void> {
		if (this.disposed || this.writeError) {
			return Promise.resolve();
		}

		const operation = this.pendingWrite.then(async () => {
			if (this.disposed || this.writeError) return;
			const updatedSession: RecordingSpoolSessionRecord = {
				...this.session,
				...this.durationFields(),
				...fields,
				updatedAt: Date.now(),
			};
			await this.backend.createSession(updatedSession);
			this.session = updatedSession;
		});
		this.pendingWrite = operation.then(
			() => undefined,
			() => undefined,
		);

		return operation;
	}

	async flush() {
		await this.pendingWrite;
		if (this.writeError) {
			throw this.writeError;
		}
	}

	async toBlob() {
		await this.flush();
		return this.readPersistedBlob();
	}

	async recoverBlob() {
		await this.pendingWrite;
		const persistedBlob = await this.readPersistedBlob();
		if (this.pendingChunks.length === 0) {
			return persistedBlob;
		}

		return new Blob(
			persistedBlob
				? [persistedBlob, ...this.pendingChunks]
				: [...this.pendingChunks],
			{ type: this.session.mimeType },
		);
	}

	private async readPersistedBlob() {
		const chunks = await this.backend.readChunks(this.session.sessionId);
		if (chunks.length === 0) {
			return null;
		}

		return new Blob(chunks, { type: this.session.mimeType });
	}

	clearPendingChunks() {
		this.pendingChunks = [];
		this.pendingChunkBytes = 0;
	}

	async dispose() {
		if (this.disposed) {
			return;
		}

		this.disposed = true;
		this.pendingChunks = [];
		this.pendingChunkBytes = 0;
		try {
			await this.pendingWrite;
		} catch {}
		try {
			await this.backend.deleteSession(this.session.sessionId);
		} finally {
			this.releaseLock();
		}
	}

	private enqueue(task: () => Promise<void>) {
		const operation = this.pendingWrite.then(async () => {
			if (this.writeError) {
				throw this.writeError;
			}

			await task();
		});
		this.pendingWrite = operation.then(
			() => undefined,
			() => undefined,
		);

		return operation.catch((error) => {
			this.writeError = normalizeError(error);
			throw this.writeError;
		});
	}
}

export const canUseRecordingSpool = () =>
	typeof window !== "undefined" && typeof indexedDB !== "undefined";

export const recoverOrphanedRecordingSpools = async (
	backend: RecordingSpoolBackend = new IndexedDbRecordingSpoolBackend(),
	options: {
		minIdleMs?: number;
		listHeldLocks?: () => Promise<ReadonlySet<string> | null>;
	} = {},
) => {
	await backend.initialize();
	const sessions = await backend.listSessions();
	const recovered: RecoveredRecordingSpool[] = [];
	const minIdleMs = options.minIdleMs ?? 0;
	// Read held locks only after listing: a recorder takes its lock before it
	// writes its session, so every listed session that is still live shows up.
	const heldLocks = options.listHeldLocks
		? await options.listHeldLocks()
		: null;
	const now = Date.now();

	for (const session of sessions) {
		if (heldLocks?.has(session.sessionId)) {
			continue;
		}
		// A session updated this recently may belong to a recording that is
		// live in another tab (or just starting in this one). Recovering it
		// would offer the user a "recovered" copy whose dismissal deletes the
		// live session's crash backup out from under it.
		const ownerKnownGone = heldLocks !== null && session.lockGuarded === true;
		if (
			!ownerKnownGone &&
			minIdleMs > 0 &&
			now - session.updatedAt < minIdleMs
		) {
			continue;
		}

		try {
			const chunks = await backend.readChunks(session.sessionId);
			if (chunks.length === 0) {
				await backend.deleteSession(session.sessionId);
				continue;
			}

			recovered.push({
				...session,
				blob: new Blob(chunks, { type: session.mimeType }),
			});
		} catch (error) {
			console.error(
				"Failed to recover orphaned recording spool",
				session.sessionId,
				error,
			);
		}
	}

	return recovered.sort((left, right) => right.updatedAt - left.updatedAt);
};

// Session metadata only — no chunk reads, no Blob construction. Startup
// sweeps that just reconcile bookkeeping use this instead of
// recoverOrphanedRecordingSpools, which materialises every stranded
// recording's bytes.
export const listRecordingSpoolSessions = async (
	backend: RecordingSpoolBackend = new IndexedDbRecordingSpoolBackend(),
): Promise<RecordingSpoolSessionRecord[]> => {
	await backend.initialize();
	const sessions = await backend.listSessions();
	return sessions.sort((left, right) => right.updatedAt - left.updatedAt);
};

// Recover a single session without reading every other session's chunks;
// retry and download paths know exactly which spool they need, so a full
// recoverOrphanedRecordingSpools sweep would be wasted I/O.
export const recoverRecordingSpoolSession = async (
	sessionId: string,
	backend: RecordingSpoolBackend = new IndexedDbRecordingSpoolBackend(),
): Promise<RecoveredRecordingSpool | null> => {
	await backend.initialize();
	const session = backend.getSession
		? await backend.getSession(sessionId)
		: ((await backend.listSessions()).find(
				(entry) => entry.sessionId === sessionId,
			) ?? null);
	if (!session) {
		return null;
	}

	const chunks = await backend.readChunks(session.sessionId);
	if (chunks.length === 0) {
		return null;
	}

	return {
		...session,
		blob: new Blob(chunks, { type: session.mimeType }),
	};
};

export const updateRecoveredRecordingSpool = async (
	sessionId: string,
	fields: Partial<
		Pick<RecordingSpoolSessionRecord, "uploaded" | "completionUncertain">
	>,
	backend: RecordingSpoolBackend = new IndexedDbRecordingSpoolBackend(),
) => {
	await backend.initialize();
	const session = backend.getSession
		? await backend.getSession(sessionId)
		: ((await backend.listSessions()).find(
				(entry) => entry.sessionId === sessionId,
			) ?? null);
	if (!session) return;
	await backend.createSession({ ...session, ...fields });
};

export const deleteRecoveredRecordingSpool = async (
	sessionId: string,
	backend: RecordingSpoolBackend = new IndexedDbRecordingSpoolBackend(),
) => {
	await backend.initialize();
	await backend.deleteSession(sessionId);
};
