import { createHash } from "node:crypto";
import { db } from "@cap/database";
import { mediaProcessingBudgets } from "@cap/database/schema";
import { asc, inArray, sql } from "drizzle-orm";

export const MAX_MEDIA_OBJECTS_PER_VIDEO = 400;

// For an account outside CAP_CREATOR_EMAILS. Anyone may get such an account,
// so the bytes it can store are bounded too.
export const MAX_VIEWER_MEDIA_COMMENT_BYTES = 200 * 1024 ** 2;
export const MAX_VIEWER_THUMBNAIL_BYTES = 5 * 1024 ** 2;
export const MAX_VIEWER_MEDIA_BYTES_PER_DAY = 1024 ** 3;

// Matches the comment media upload token lifetime. A reservation counts in its
// own window and the two after it, so it outlives its token by at least one
// full window. That margin covers the bucket listing taken before the
// reservation and the token minted after it falling on either side of a window
// boundary.
export const COMMENT_MEDIA_RESERVATION_WINDOW_MS = 6 * 60 * 60 * 1000;
const COUNTED_WINDOWS = 3;
// The current window and the four before it always cover the last 24 hours.
const DAY_COUNTED_WINDOWS = 5;

const reservationKey = (scope: string, id: string, windowIndex: number) =>
	createHash("sha256")
		.update(JSON.stringify([scope, id, windowIndex]))
		.digest("hex");

export const reserveCommentMediaObjects = (input: {
	videoId: string;
	objects: number;
	storedObjects: number;
	now?: Date;
}) =>
	reserve({
		scope: "comment-media",
		id: input.videoId,
		amount: input.objects,
		used: input.storedObjects,
		limit: MAX_MEDIA_OBJECTS_PER_VIDEO,
		countedWindows: COUNTED_WINDOWS,
		now: input.now,
	});

export const reserveViewerMediaBytes = (input: {
	userId: string;
	bytes: number;
	now?: Date;
}) =>
	reserve({
		scope: "comment-media-viewer-bytes",
		id: input.userId,
		amount: input.bytes,
		used: 0,
		limit: MAX_VIEWER_MEDIA_BYTES_PER_DAY,
		countedWindows: DAY_COUNTED_WINDOWS,
		now: input.now,
	});

async function reserve(input: {
	scope: string;
	id: string;
	amount: number;
	used: number;
	limit: number;
	countedWindows: number;
	now?: Date;
}) {
	const now = (input.now ?? new Date()).getTime();
	const windowIndex = Math.floor(now / COMMENT_MEDIA_RESERVATION_WINDOW_MS);
	const currentKey = reservationKey(input.scope, input.id, windowIndex);
	const windows = Array.from({ length: input.countedWindows }, (_, age) => ({
		id: reservationKey(input.scope, input.id, windowIndex - age),
		index: windowIndex - age,
	})).sort((left, right) => left.id.localeCompare(right.id));

	return db().transaction(async (tx) => {
		await tx
			.insert(mediaProcessingBudgets)
			.values(
				windows.map((window) => ({
					id: window.id,
					limitBytes: input.limit,
					expiresAt: new Date(
						(window.index + input.countedWindows) *
							COMMENT_MEDIA_RESERVATION_WINDOW_MS,
					),
				})),
			)
			.onDuplicateKeyUpdate({
				set: { id: sql`${mediaProcessingBudgets.id}` },
			});
		const locked = await tx
			.select()
			.from(mediaProcessingBudgets)
			.where(
				inArray(
					mediaProcessingBudgets.id,
					windows.map((window) => window.id),
				),
			)
			.orderBy(asc(mediaProcessingBudgets.id))
			.for("update");
		if (locked.length !== windows.length)
			throw new Error("Comment media quota is unavailable");

		const reserved = locked.reduce((sum, row) => sum + row.reservedBytes, 0);
		if (input.used + reserved + input.amount > input.limit) return false;

		await tx
			.update(mediaProcessingBudgets)
			.set({
				reservedBytes: sql`${mediaProcessingBudgets.reservedBytes} + ${input.amount}`,
			})
			.where(inArray(mediaProcessingBudgets.id, [currentKey]));
		return true;
	});
}
