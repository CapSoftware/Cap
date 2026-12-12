import { User, Video } from "@cap/web-domain";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({ query: vi.fn() }));

vi.mock("server-only", () => ({}));
vi.mock("@cap/env", () => ({ buildEnv: { NEXT_PUBLIC_IS_CAP: true } }));
vi.mock("@cap/database", async () => {
	const { drizzle } = await import("drizzle-orm/mysql-proxy");
	const client = drizzle(mocks.query);
	return { db: () => client };
});

import { isVideoLockedByShareableLinkLimit } from "@/lib/shareable-link-quota";

const VIDEO = Video.VideoId.make("video-1");

let videoRow: unknown[] | undefined;
let earlierVideos: number;
let imported: number | string | bigint;
let predatesPause: boolean;

beforeEach(() => {
	videoRow = [VIDEO, "user-owner", "2026-10-20 12:00:00", 0, "canceled", null];
	earlierVideos = Video.FREE_PLAN_SHAREABLE_LINKS_PER_MONTH;
	imported = 0;
	predatesPause = false;
	mocks.query.mockReset().mockImplementation(async (query: string) => {
		if (query.includes("`subscription_retention`")) {
			return { rows: predatesPause ? [[VIDEO]] : [] };
		}
		if (query.includes("left join `users`")) {
			return { rows: videoRow ? [videoRow] : [] };
		}
		if (query.includes("from `users`")) {
			return { rows: videoRow ? [videoRow.slice(4)] : [] };
		}
		if (query.includes("count(")) {
			return {
				rows: [
					[
						Math.min(earlierVideos, Video.FREE_PLAN_SHAREABLE_LINKS_PER_MONTH),
						imported,
					],
				],
			};
		}
		throw new Error(`unexpected query: ${query}`);
	});
});

const countQueries = () =>
	mocks.query.mock.calls.filter(([query]) => String(query).includes("count("))
		.length;

describe("isVideoLockedByShareableLinkLimit", () => {
	it("locks a video past the monthly allowance once its owner is no longer Pro", async () => {
		expect(await isVideoLockedByShareableLinkLimit(VIDEO)).toBe(true);

		earlierVideos = Video.FREE_PLAN_SHAREABLE_LINKS_PER_MONTH - 1;
		expect(await isVideoLockedByShareableLinkLimit(VIDEO)).toBe(false);
	});

	it("never locks a Pro owner's video and skips the count", async () => {
		videoRow = [VIDEO, "user-owner", "2026-10-20 12:00:00", 0, "active", null];
		expect(await isVideoLockedByShareableLinkLimit(VIDEO)).toBe(false);

		videoRow = [
			VIDEO,
			"user-owner",
			"2026-10-20 12:00:00",
			0,
			null,
			"sub_third",
		];
		expect(await isVideoLockedByShareableLinkLimit(VIDEO)).toBe(false);
		expect(countQueries()).toBe(0);
	});

	it("never locks screenshots or videos from before enforcement", async () => {
		videoRow = [VIDEO, "user-owner", "2026-10-20 12:00:00", 1, null, null];
		expect(await isVideoLockedByShareableLinkLimit(VIDEO)).toBe(false);

		videoRow = [VIDEO, "user-owner", "2026-08-01 12:00:00", 0, null, null];
		expect(await isVideoLockedByShareableLinkLimit(VIDEO)).toBe(false);
		expect(countQueries()).toBe(0);
	});

	it("never locks an imported video, however many came before it", async () => {
		earlierVideos = Video.FREE_PLAN_SHAREABLE_LINKS_PER_MONTH * 10;
		for (const value of [1, "1", 1n]) {
			imported = value;
			expect(await isVideoLockedByShareableLinkLimit(VIDEO)).toBe(false);
		}
	});

	it("still locks a non-imported video whatever type the driver returns", async () => {
		for (const value of [0, "0", 0n]) {
			imported = value;
			expect(await isVideoLockedByShareableLinkLimit(VIDEO)).toBe(true);
		}
	});

	it("leaves imported videos out of the allowance count", async () => {
		await isVideoLockedByShareableLinkLimit(VIDEO);
		const call = mocks.query.mock.calls.find(([query]) =>
			String(query).includes("count("),
		);
		const query = String(call?.[0]);
		const params: unknown[] = call?.[1] ?? [];
		expect(query).toContain(
			"exists (select `id` from `imported_videos` where `imported_videos`.`id` = ?)",
		);
		expect(params[0]).toBe(VIDEO);
		expect(query).toContain(
			"not exists (select `id` from `imported_videos` where `imported_videos`.`id` = `videos`.`id`)",
		);
		expect(query).toContain("limit ?");
		expect(params.at(-1)).toBe(Video.FREE_PLAN_SHAREABLE_LINKS_PER_MONTH);
	});

	it("keeps a paused owner's video made before the pause shareable", async () => {
		videoRow = ["user-owner", "2026-10-20 12:00:00", 0, "paused", null];
		expect(await isVideoLockedByShareableLinkLimit(VIDEO)).toBe(true);

		predatesPause = true;
		expect(await isVideoLockedByShareableLinkLimit(VIDEO)).toBe(false);
		const pauseQuery = String(
			mocks.query.mock.calls.find(([query]) =>
				String(query).includes("`subscription_retention`"),
			)?.[0],
		);
		expect(pauseQuery).toContain("`users`.`stripeSubscriptionStatus` = ?");
		expect(pauseQuery).toContain(
			"`videos`.`createdAt` < `subscription_retention`.`pauseStartsAt`",
		);
	});

	it("does not look up a pause for videos under the allowance", async () => {
		earlierVideos = Video.FREE_PLAN_SHAREABLE_LINKS_PER_MONTH - 1;
		await isVideoLockedByShareableLinkLimit(VIDEO);
		expect(
			mocks.query.mock.calls.some(([query]) =>
				String(query).includes("`subscription_retention`"),
			),
		).toBe(false);
	});

	it("treats a missing video as unlocked", async () => {
		videoRow = undefined;
		expect(await isVideoLockedByShareableLinkLimit(VIDEO)).toBe(false);
	});

	it("uses an already loaded video without re-reading it", async () => {
		mocks.query.mockClear();
		expect(
			await isVideoLockedByShareableLinkLimit({
				id: VIDEO,
				ownerId: User.UserId.make("user-owner"),
				createdAt: new Date("2026-10-20T12:00:00Z"),
				isScreenshot: false,
				stripeSubscriptionStatus: "canceled",
				thirdPartyStripeSubscriptionId: null,
			}),
		).toBe(true);
		expect(
			mocks.query.mock.calls.some(([query]) =>
				String(query).includes("left join `users`"),
			),
		).toBe(false);
	});

	it("looks billing up when a loaded video carries only part of it", async () => {
		videoRow = [
			VIDEO,
			"user-owner",
			"2026-10-20 12:00:00",
			0,
			null,
			"sub_third",
		];
		mocks.query.mockClear();
		expect(
			await isVideoLockedByShareableLinkLimit({
				id: VIDEO,
				ownerId: User.UserId.make("user-owner"),
				createdAt: new Date("2026-10-20T12:00:00Z"),
				isScreenshot: false,
				stripeSubscriptionStatus: null,
			}),
		).toBe(false);
		expect(
			mocks.query.mock.calls.some(([query]) =>
				String(query).includes("from `users`"),
			),
		).toBe(true);
		expect(countQueries()).toBe(0);
	});
});
