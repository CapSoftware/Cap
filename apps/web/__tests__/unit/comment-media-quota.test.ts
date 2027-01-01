import { beforeEach, describe, expect, it, vi } from "vitest";
import {
	COMMENT_MEDIA_RESERVATION_WINDOW_MS,
	MAX_MEDIA_OBJECTS_PER_VIDEO,
	MAX_VIEWER_MEDIA_BYTES_PER_DAY,
	MAX_VIEWER_MEDIA_COMMENT_BYTES,
	reserveCommentMediaObjects,
	reserveViewerMediaBytes,
} from "@/lib/comment-media-quota";

type Row = {
	id: string;
	limitBytes: number;
	reservedBytes: number;
	expiresAt: Date;
};

const state = vi.hoisted(() => ({
	rows: new Map<string, Row>(),
	locks: new Map<string, Promise<void>>(),
	lockRows: true,
}));

const pause = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

vi.mock("@cap/database/schema", () => ({
	mediaProcessingBudgets: { id: "id", reservedBytes: "reservedBytes" },
}));
vi.mock("drizzle-orm", () => ({
	asc: (value: unknown) => value,
	inArray: (_column: unknown, ids: string[]) => ids,
	sql: (_strings: TemplateStringsArray, ...values: unknown[]) => values,
}));
vi.mock("@cap/database", () => ({
	db: () => ({
		transaction: async (run: (tx: unknown) => Promise<boolean>) => {
			const releases: (() => void)[] = [];
			const acquire = async (id: string) => {
				const previous = state.locks.get(id) ?? Promise.resolve();
				let release = () => {};
				const held = new Promise<void>((resolve) => {
					release = resolve;
				});
				state.locks.set(
					id,
					previous.then(() => held),
				);
				await previous;
				releases.push(release);
			};
			try {
				return await run({
					insert: () => ({
						values: (rows: Omit<Row, "reservedBytes">[]) => ({
							onDuplicateKeyUpdate: async () => {
								await pause();
								for (const row of rows)
									if (!state.rows.has(row.id))
										state.rows.set(row.id, { ...row, reservedBytes: 0 });
							},
						}),
					}),
					select: () => ({
						from: () => ({
							where: (ids: string[]) => ({
								orderBy: () => ({
									for: async () => {
										if (state.lockRows) for (const id of ids) await acquire(id);
										await pause();
										return ids
											.map((id) => state.rows.get(id))
											.filter(Boolean)
											.map((row) => ({ ...(row as Row) }));
									},
								}),
							}),
						}),
					}),
					update: () => ({
						set: (values: { reservedBytes: [unknown, number] }) => ({
							where: async (ids: string[]) => {
								await pause();
								for (const id of ids) {
									const row = state.rows.get(id);
									if (row) row.reservedBytes += values.reservedBytes[1];
								}
							},
						}),
					}),
				});
			} finally {
				for (const release of releases) release();
			}
		},
	}),
}));

const now = new Date(COMMENT_MEDIA_RESERVATION_WINDOW_MS * 1000 + 60_000);

const reserve = (
	input: Partial<Parameters<typeof reserveCommentMediaObjects>[0]> = {},
) =>
	reserveCommentMediaObjects({
		videoId: "video-1",
		objects: 1,
		storedObjects: 0,
		now,
		...input,
	});

beforeEach(() => {
	state.rows.clear();
	state.locks.clear();
	state.lockRows = true;
});

describe("comment media object quota", () => {
	it("lets a normal upload through on a video with room", async () => {
		await expect(reserve()).resolves.toBe(true);
		await expect(reserve({ objects: 2, storedObjects: 3 })).resolves.toBe(true);
	});

	it("refuses an upload that would pass the per-video cap", async () => {
		await expect(
			reserve({ storedObjects: MAX_MEDIA_OBJECTS_PER_VIDEO }),
		).resolves.toBe(false);
		await expect(
			reserve({ objects: 2, storedObjects: MAX_MEDIA_OBJECTS_PER_VIDEO - 1 }),
		).resolves.toBe(false);
		await expect(
			reserve({ storedObjects: MAX_MEDIA_OBJECTS_PER_VIDEO - 1 }),
		).resolves.toBe(true);
		await expect(
			reserve({ storedObjects: MAX_MEDIA_OBJECTS_PER_VIDEO - 1 }),
		).resolves.toBe(false);
	});

	it("never issues more than the cap to concurrent initiates", async () => {
		const results = await Promise.all(
			Array.from({ length: 500 }, () => reserve()),
		);
		expect(results.filter(Boolean)).toHaveLength(MAX_MEDIA_OBJECTS_PER_VIDEO);
	});

	it("counts thumbnails against the cap under concurrency", async () => {
		const results = await Promise.all(
			Array.from({ length: 300 }, () => reserve({ objects: 2 })),
		);
		expect(results.filter(Boolean)).toHaveLength(
			MAX_MEDIA_OBJECTS_PER_VIDEO / 2,
		);
	});

	it("needs the row lock to hold the cap", async () => {
		state.lockRows = false;
		const results = await Promise.all(
			Array.from({ length: 500 }, () => reserve()),
		);
		expect(results.filter(Boolean).length).toBeGreaterThan(
			MAX_MEDIA_OBJECTS_PER_VIDEO,
		);
	});

	it("keeps counting a reservation past its token across window boundaries", async () => {
		const W = COMMENT_MEDIA_RESERVATION_WINDOW_MS;
		const lastMomentOfWindow = new Date(2 * W - 1);
		await Promise.all(
			Array.from({ length: MAX_MEDIA_OBJECTS_PER_VIDEO }, () =>
				reserve({ now: lastMomentOfWindow }),
			),
		);

		for (const at of [
			lastMomentOfWindow.getTime() + 1,
			lastMomentOfWindow.getTime() + W + 60_000,
			3 * W + W - 1,
		])
			await expect(reserve({ now: new Date(at) })).resolves.toBe(false);

		await expect(reserve({ now: new Date(4 * W) })).resolves.toBe(true);
	});

	it("keeps each video's reservations separate", async () => {
		await Promise.all(
			Array.from({ length: MAX_MEDIA_OBJECTS_PER_VIDEO }, () => reserve()),
		);
		await expect(reserve({ videoId: "video-2" })).resolves.toBe(true);
	});
});

describe("daily bytes of an account that may only comment", () => {
	const HOUR = 60 * 60 * 1000;
	const start = now.getTime();
	const reserveBytes = (
		bytes: number,
		{ at = start, userId = "viewer-1" } = {},
	) => reserveViewerMediaBytes({ userId, bytes, now: new Date(at) });

	it("allows 200 MB for one comment and 1 GB for a day", () => {
		expect(MAX_VIEWER_MEDIA_COMMENT_BYTES).toBe(200 * 1024 * 1024);
		expect(MAX_VIEWER_MEDIA_BYTES_PER_DAY).toBe(1024 * 1024 * 1024);
	});

	it("refuses the byte over the limit, also for concurrent uploads", async () => {
		const results = await Promise.all(
			Array.from({ length: 20 }, () =>
				reserveBytes(MAX_VIEWER_MEDIA_COMMENT_BYTES),
			),
		);
		expect(results.filter(Boolean)).toHaveLength(5);
		const left =
			MAX_VIEWER_MEDIA_BYTES_PER_DAY - 5 * MAX_VIEWER_MEDIA_COMMENT_BYTES;
		await expect(reserveBytes(left + 1)).resolves.toBe(false);
		await expect(reserveBytes(left)).resolves.toBe(true);
		await expect(reserveBytes(1)).resolves.toBe(false);
	});

	it.each([0, 1, 3, 5.9])(
		"holds the limit for 24 hours from hour %d of a window",
		async (hour) => {
			const windowStart = start - (start % COMMENT_MEDIA_RESERVATION_WINDOW_MS);
			const at = windowStart + hour * HOUR;
			await reserveBytes(MAX_VIEWER_MEDIA_BYTES_PER_DAY, { at });
			await expect(reserveBytes(1, { at: at + 24 * HOUR - 1 })).resolves.toBe(
				false,
			);
			await expect(reserveBytes(1, { at: at + 31 * HOUR })).resolves.toBe(true);
		},
	);

	it("keeps accounts apart, and apart from the space of a video", async () => {
		await reserveBytes(MAX_VIEWER_MEDIA_BYTES_PER_DAY);
		await expect(reserveBytes(1, { userId: "viewer-2" })).resolves.toBe(true);
		await expect(reserve({ videoId: "viewer-1" })).resolves.toBe(true);
	});
});
