import { randomUUID } from "node:crypto";
import { db } from "@cap/database";
import { videos } from "@cap/database/schema";
import type { Video } from "@cap/web-domain";
import { and, eq, sql } from "drizzle-orm";
import { RetryableError } from "workflow";
import { LOOM_REASSIGN_CLAIM_TTL_MS } from "@/lib/loom-original-key";

const UPLOAD_TIMEOUT_MS = 60_000;
const CLAIM_MS = 2 * UPLOAD_TIMEOUT_MS;
const EXPIRING_MS = CLAIM_MS - 10_000;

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

// Starts the work only if there is time left, and stops waiting at the deadline
// without interrupting it. A Drive upload creates folders and updates rows as it
// goes; cutting it off leaves them pending.
export async function waitUntilAborted<T>(
	start: () => Promise<T>,
	signal?: AbortSignal,
) {
	if (!signal) return start();
	signal.throwIfAborted();
	return Promise.race([
		start(),
		new Promise<never>((_, reject) => {
			signal.addEventListener("abort", () => reject(signal.reason), {
				once: true,
			});
		}),
	]);
}

export type TranscriptReservation = {
	// Aborts at the deadline. Pass it to requests, and stop waiting for reads.
	signal: AbortSignal;
	// Aborts just before the reservation expires. Wait for uploads until then: a
	// Drive upload past the deadline still updates its records, and a retry must
	// not change the same ones.
	expiring: AbortSignal;
};

// Drive needs the database pool during a PUT. Reserve the transcript across
// storage calls without keeping a transaction open, and abort before expiry.
// A finished write is never reported as late, so each storage call inside it must
// use waitUntilAborted.
export async function withEditTranscriptWrite<T>(
	videoId: Video.VideoId,
	write: (reservation: TranscriptReservation) => Promise<T>,
) {
	const token = randomUUID();
	const signal = AbortSignal.timeout(UPLOAD_TIMEOUT_MS);
	const expiring = AbortSignal.timeout(EXPIRING_MS);
	const [claim] = await db()
		.update(videos)
		.set({
			metadata: sql`JSON_SET(COALESCE(${videos.metadata}, JSON_OBJECT()), '$.editTranscriptWrite', JSON_OBJECT('token', ${token}, 'expiresAt', UNIX_TIMESTAMP() + ${CLAIM_MS / 1000}))`,
			updatedAt: sql`${videos.updatedAt}`,
		})
		.where(and(eq(videos.id, videoId), canClaimTranscriptWrite(new Date())));
	if (!claim.affectedRows) throw editTranscriptBusyError();

	try {
		signal.throwIfAborted();
		return await write({ signal, expiring });
	} finally {
		await db()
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
	}
}
