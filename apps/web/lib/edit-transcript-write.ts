import { randomUUID } from "node:crypto";
import { db } from "@cap/database";
import { videos } from "@cap/database/schema";
import type { Video } from "@cap/web-domain";
import { and, eq, sql } from "drizzle-orm";
import { RetryableError } from "workflow";
import { LOOM_REASSIGN_CLAIM_TTL_MS } from "@/lib/loom-original-key";

const UPLOAD_TIMEOUT_MS = 60_000;
const CLAIM_MS = 2 * UPLOAD_TIMEOUT_MS;

export const editTranscriptWriteActive = sql<number>`COALESCE(JSON_EXTRACT(${videos.metadata}, '$.editTranscriptWrite.expiresAt'), 0) > UNIX_TIMESTAMP()`;

export function canClaimTranscriptWrite(now: Date) {
	const expiredBefore = new Date(now.getTime() - LOOM_REASSIGN_CLAIM_TTL_MS);
	return and(
		sql`NOT (${editTranscriptWriteActive})`,
		sql`(JSON_EXTRACT(${videos.metadata}, '$.loomReassignClaim') IS NULL OR JSON_UNQUOTE(JSON_EXTRACT(${videos.metadata}, '$.loomReassignClaim.at')) < ${expiredBefore.toISOString()})`,
	);
}

export function editTranscriptBusyError() {
	return new RetryableError("Edit transcript is being written or moved", {
		retryAfter: CLAIM_MS,
	});
}

// Stops waiting at the deadline without interrupting the work. A Drive upload
// creates folders and updates rows as it goes; cutting it off leaves them pending.
export function waitUntilAborted<T>(work: Promise<T>, signal?: AbortSignal) {
	if (!signal) return work;
	return Promise.race([
		work,
		new Promise<never>((_, reject) => {
			const stop = () => reject(signal.reason);
			if (signal.aborted) stop();
			else signal.addEventListener("abort", stop, { once: true });
		}),
	]);
}

export type TranscriptReservation = {
	signal: AbortSignal;
	waitForUpload: <T>(upload: Promise<T>) => Promise<T>;
};

// Drive needs the database pool during a PUT. Reserve the transcript across
// storage calls without keeping a transaction open, and abort before expiry.
// A finished write is never reported as late, so reads inside it must use
// waitUntilAborted and uploads waitForUpload. An upload still running at the
// deadline keeps the reservation until it ends or the reservation expires, so a
// retry can't touch the same Drive records at the same time.
export async function withEditTranscriptWrite<T>(
	videoId: Video.VideoId,
	write: (reservation: TranscriptReservation) => Promise<T>,
) {
	const token = randomUUID();
	const signal = AbortSignal.timeout(UPLOAD_TIMEOUT_MS);
	const [claim] = await db()
		.update(videos)
		.set({
			metadata: sql`JSON_SET(COALESCE(${videos.metadata}, JSON_OBJECT()), '$.editTranscriptWrite', JSON_OBJECT('token', ${token}, 'expiresAt', UNIX_TIMESTAMP() + ${CLAIM_MS / 1000}))`,
			updatedAt: sql`${videos.updatedAt}`,
		})
		.where(and(eq(videos.id, videoId), canClaimTranscriptWrite(new Date())));
	if (!claim.affectedRows) throw editTranscriptBusyError();

	const release = () =>
		db()
			.update(videos)
			.set({
				metadata: sql`JSON_REMOVE(${videos.metadata}, '$.editTranscriptWrite')`,
				updatedAt: sql`${videos.updatedAt}`,
			})
			.where(
				and(
					eq(videos.id, videoId),
					sql`JSON_UNQUOTE(JSON_EXTRACT(${videos.metadata}, '$.editTranscriptWrite.token')) = ${token}`,
				),
			);

	const running = new Set<Promise<void>>();
	const waitForUpload = <U>(upload: Promise<U>) => {
		const ended = () => {
			running.delete(settled);
		};
		const settled = upload.then(ended, ended);
		running.add(settled);
		return waitUntilAborted(upload, signal);
	};

	try {
		signal.throwIfAborted();
		return await write({ signal, waitForUpload });
	} finally {
		if (running.size === 0) await release();
		else
			void Promise.all(running)
				.then(release)
				.catch((error) =>
					console.warn(
						`Failed to release the edit transcript reservation for ${videoId}`,
						error,
					),
				);
	}
}
