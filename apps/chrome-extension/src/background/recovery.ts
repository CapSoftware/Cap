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

const sweep = async () => {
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
	for (const id of completed) await retryCleanup(id).catch(() => undefined);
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
			(previous && now - Math.max(started, updatedAt) > retentionMs)
		) {
			const removed = await removeIdleSpool(sessionId).then(
				() => true,
				() => false,
			);
			if (removed) {
				remaining.delete(sessionId);
				continue;
			}
		}
		if (!session.chunkCount || !totalBytes) continue;
		if (previous) {
			entries.push(previous);
			continue;
		}
		const manifest = live.get(sessionId);
		entries.push({
			sessionId,
			videoId: manifest?.partial ? null : (manifest?.videoId ?? null),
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
		entries.length !== failed.length ||
		entries.some((entry) => !known.has(entry.sessionId))
	)
		await saveFailedRecordings(entries);
	await pruneLiveRecordingManifests(remaining);
};

const performRecovery = async (
	action: RecoveryAction | { kind: "remove"; sessionId: string },
) => {
	switch (action.kind) {
		case "sweep":
			return sweep();
		case "manifest":
			return saveLiveRecordingManifest(action.manifest);
		case "failure":
			return upsertFailedRecording(action.entry);
		case "cleanup":
			if (action.pending) {
				await setSpoolCleanupPending(action.sessionId, true);
				await retryCleanup(action.sessionId).catch(() => undefined);
			}
			break;
		case "remove": {
			const entries = await loadFailedRecordings();
			if (!entries.some((entry) => entry.sessionId === action.sessionId))
				throw new Error("This recording is unavailable.");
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
export const runRecovery = (action: Parameters<typeof performRecovery>[0]) => {
	const result = pending.then(() => performRecovery(action));
	pending = result.catch(() => undefined);
	return result;
};
