import { createHash } from "node:crypto";
import { db } from "@cap/database";
import { mediaProcessingBudgets } from "@cap/database/schema";
import { and, asc, inArray, lt, notLike, sql } from "drizzle-orm";

const MiB = 1024 ** 2;
export class MediaProcessingBudgetError extends Error {
	constructor(readonly scope: "recording") {
		super(`Recording processing paused: ${scope} transfer budget exhausted`);
		this.name = "MediaProcessingBudgetError";
	}
}
const key = (parts: string[]) =>
	createHash("sha256").update(JSON.stringify(parts)).digest("hex");

export const recordingBudgetKey = (videoId: string, generation: string) =>
	key(["recording", videoId, generation]);

// A recording's transfer budget covers every automatic attempt, so the attempt limit (not the
// budget) decides when processing stops. Media workers read sources in-region, so retries cost time, not egress.
export const RECORDING_PROCESSING_ATTEMPTS = 5;

export function getMediaProcessingReservation(sourceBytes: number) {
	if (
		!Number.isSafeInteger(sourceBytes) ||
		sourceBytes <= 0 ||
		sourceBytes > Number.MAX_SAFE_INTEGER / 20
	)
		throw new Error("Invalid processing source size");
	const attemptBytes = sourceBytes * 3 + 16 * MiB;
	return {
		attemptBytes,
		recordingBytes: attemptBytes * RECORDING_PROCESSING_ATTEMPTS,
	};
}

export async function reserveMediaProcessingBudget(input: {
	videoId: string;
	generation: string;
	attemptId: string;
	sourceBytes: number;
	now?: Date;
}) {
	const now = input.now ?? new Date();
	const { attemptBytes, recordingBytes } = getMediaProcessingReservation(
		input.sourceBytes,
	);
	const attemptKey = key([
		"attempt",
		input.videoId,
		input.generation,
		input.attemptId,
	]);
	const recordingKey = recordingBudgetKey(input.videoId, input.generation);
	const expiresAt = new Date(now.getTime() + 30 * 24 * 60 * 60_000);
	return db().transaction(async (tx) => {
		const limits = [
			{ id: attemptKey, limitBytes: attemptBytes },
			{ id: recordingKey, limitBytes: recordingBytes },
		].sort((left, right) => left.id.localeCompare(right.id));
		await tx
			.insert(mediaProcessingBudgets)
			.values(limits.map((limit) => ({ ...limit, expiresAt })))
			.onDuplicateKeyUpdate({
				set: {
					id: sql`${mediaProcessingBudgets.id}`,
					expiresAt: sql`GREATEST(${mediaProcessingBudgets.expiresAt}, ${expiresAt})`,
				},
			});
		const locked = await tx
			.select()
			.from(mediaProcessingBudgets)
			.where(
				inArray(
					mediaProcessingBudgets.id,
					limits.map((limit) => limit.id),
				),
			)
			.orderBy(asc(mediaProcessingBudgets.id))
			.for("update");
		const rows = new Map(locked.map((row) => [row.id, row]));
		if (rows.size !== limits.length)
			throw new Error("Processing budget is unavailable");

		const attempt = rows.get(attemptKey);
		if (attempt?.reservedBytes) {
			if (attempt.reservedBytes !== attemptBytes)
				throw new Error("Processing reservation changed");
			return attemptBytes;
		}
		for (const [id, scope] of [[recordingKey, "recording"]] as const) {
			const row = rows.get(id);
			if (!row || row.reservedBytes + attemptBytes > row.limitBytes)
				throw new MediaProcessingBudgetError(scope);
		}
		await tx
			.update(mediaProcessingBudgets)
			.set({
				reservedBytes: sql`${mediaProcessingBudgets.reservedBytes} + ${attemptBytes}`,
			})
			.where(
				inArray(
					mediaProcessingBudgets.id,
					limits.map((limit) => limit.id),
				),
			);

		return attemptBytes;
	});
}

export async function cleanupExpiredMediaProcessingBudgets(now = new Date()) {
	const result = await db()
		.delete(mediaProcessingBudgets)
		.where(
			and(
				lt(mediaProcessingBudgets.expiresAt, now),
				notLike(mediaProcessingBudgets.id, "discarded-comment:%"),
			),
		)
		.limit(1_000);
	return result[0].affectedRows;
}
