import {
	deleteRecoveredRecordingSpool,
	holdRecordingSpoolLock,
	listHeldRecordingSpoolLocks,
	listRecordingSpoolSessions,
	RECORDING_SPOOL_LIVE_MIN_IDLE_MS,
} from "@cap/recorder-core";
import {
	type FailedRecording,
	loadCompletedSpoolIds,
	loadFailedRecordings,
	loadLiveRecordingManifests,
	pruneLiveRecordingManifests,
	recoveryStartedAt,
	removeFailedRecording,
	removeLiveRecordingManifest,
	saveFailedRecordings,
	saveLiveRecordingManifest,
	setSpoolCleanupPending,
	upsertFailedRecording,
} from "../shared/storage";
import type { RecoveryAction } from "../shared/types";

const retentionMs = 14 * 24 * 60 * 60 * 1000;

const retryCleanup = async (sessionId: string) => {
	await deleteRecoveredRecordingSpool(sessionId);
	await setSpoolCleanupPending(sessionId, false);
};

const removeIdleSpool = async (sessionId: string) => {
	const release = await holdRecordingSpoolLock(sessionId);
	if (!release) throw new Error("This recording is in use.");
	try {
		await deleteRecoveredRecordingSpool(sessionId);
	} finally {
		release();
	}
};

const inventory = async () => {
	const started = await recoveryStartedAt();
	const [sessions, failed, manifests, completed] = await Promise.all([
		listRecordingSpoolSessions(),
		loadFailedRecordings(),
		loadLiveRecordingManifests(),
		loadCompletedSpoolIds(),
	]);
	const held = await listHeldRecordingSpoolLocks();
	const now = Date.now();
	const known = new Map(failed.map((entry) => [entry.sessionId, entry]));
	const live = new Map(manifests.map((entry) => [entry.sessionId, entry]));
	const entries: FailedRecording[] = [];
	const remaining = new Set<string>();
	const expired: string[] = [];
	for (const session of sessions) {
		const { sessionId, updatedAt, totalBytes, mimeType } = session;
		if (completed.has(sessionId)) continue;
		const previous = known.get(sessionId);
		remaining.add(sessionId);
		if (held?.has(sessionId) || (session.lockGuarded && !held)) {
			if (previous) entries.push(previous);
			continue;
		}
		const empty = session.chunkCount === 0 && totalBytes === 0;
		if (
			(empty && now - updatedAt > RECORDING_SPOOL_LIVE_MIN_IDLE_MS) ||
			(previous &&
				now - Math.max(started, updatedAt, previous.discoveredAt ?? 0) >
					retentionMs)
		) {
			expired.push(sessionId);
		}
		if (!session.chunkCount || !totalBytes) continue;
		if (previous) {
			entries.push(previous);
			continue;
		}
		const manifest = live.get(sessionId);
		entries.push({
			sessionId,
			...(now - Math.max(started, updatedAt) > retentionMs
				? { discoveredAt: now }
				: {}),
			videoId:
				manifest?.partial || !manifest?.userId || !manifest.apiOrigin
					? null
					: manifest.videoId,
			partial: manifest?.partial,
			userId: manifest?.userId,
			apiOrigin: manifest?.apiOrigin,
			shareUrl: manifest?.shareUrl ?? null,
			mimeType,
			subpath: manifest?.subpath ?? null,
			durationMs: manifest ? Math.max(0, updatedAt - manifest.startedAt) : 0,
			width: manifest?.width ?? null,
			height: manifest?.height ?? null,
			fps: manifest?.fps ?? null,
			totalBytes,
			createdAt: updatedAt,
			message: "The recording was interrupted before its upload finished.",
		});
	}
	if (
		completed.size > 0 ||
		entries.length !== failed.length ||
		entries.some((entry) => !known.has(entry.sessionId))
	)
		await saveFailedRecordings(entries);
	await pruneLiveRecordingManifests(remaining);
	return { expired, completed };
};

const performRecovery = async (
	action:
		| Exclude<RecoveryAction, { kind: "sweep" }>
		| { kind: "remove"; sessionId: string },
) => {
	switch (action.kind) {
		case "manifest":
			return saveLiveRecordingManifest(action.manifest);
		case "failure":
			return upsertFailedRecording(action.entry);
		case "cleanup":
			if (action.pending) {
				await setSpoolCleanupPending(action.sessionId, true);
			}
			break;
		case "remove": {
			const entries = await loadFailedRecordings();
			if (!entries.some((entry) => entry.sessionId === action.sessionId)) {
				const sessions = await listRecordingSpoolSessions();
				const session = sessions.find(
					(item) => item.sessionId === action.sessionId,
				);
				if (
					!session ||
					Date.now() - session.updatedAt < RECORDING_SPOOL_LIVE_MIN_IDLE_MS
				)
					throw new Error("This recording is unavailable.");
			}
			await removeIdleSpool(action.sessionId);
			break;
		}
		default:
			throw new Error("Unknown recovery request");
	}
	await removeFailedRecording(action.sessionId);
	await removeLiveRecordingManifest(action.sessionId);
};

let pending = Promise.resolve();
const enqueue = <T>(work: () => Promise<T>) => {
	const result = pending.then(work);
	pending = result.then(
		() => undefined,
		() => undefined,
	);
	return result;
};

export const runRecovery = async (
	action: RecoveryAction | { kind: "remove"; sessionId: string },
) => {
	if (action.kind !== "sweep") {
		await enqueue(() => performRecovery(action));
		if (action.kind === "cleanup" && action.pending)
			await retryCleanup(action.sessionId).catch(() => undefined);
		return;
	}
	const { expired, completed } = await enqueue(inventory);
	// Deleting old video can take seconds. Let a new take save its manifest in the meantime.
	for (const id of completed) await retryCleanup(id).catch(() => undefined);
	for (const sessionId of expired) {
		await removeIdleSpool(sessionId).then(
			() =>
				enqueue(() =>
					performRecovery({ kind: "cleanup", sessionId, pending: false }),
				),
			() => undefined,
		);
	}
};
