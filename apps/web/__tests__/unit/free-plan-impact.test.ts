import { Video } from "@cap/web-domain";
import { describe, expect, it, vi } from "vitest";

const env = vi.hoisted(() => ({
	CAP_FREE_PLAN_DESKTOP_LIMIT_FROM: undefined as string | undefined,
}));

vi.mock("server-only", () => ({}));
vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_IS_CAP: "true" },
	serverEnv: () => env,
}));
vi.mock("@cap/database", () => ({ db: () => ({}) }));

import { FREE_PLAN_MEASURED_DURATION_ENFORCED_FROM } from "@/lib/free-plan-duration";
import {
	type FreePlanImpactVideo,
	videosLockedOnFreePlan,
} from "@/lib/free-plan-impact";

const OWNER = "owner-1";

const video = (
	index: number,
	createdAt: Date,
	overrides: Partial<FreePlanImpactVideo> = {},
): FreePlanImpactVideo => ({
	id: `video-${index.toString().padStart(4, "0")}`,
	ownerId: OWNER,
	createdAt,
	isScreenshot: false,
	isNote: false,
	imported: false,
	source: { type: "webMP4" },
	seconds: 60,
	organizationOwnerIsPro: false,
	...overrides,
});

const month = (count: number, start: Date, overrides = {}) =>
	Array.from({ length: count }, (_, index) =>
		video(index, new Date(start.getTime() + index * 1000), overrides),
	);

describe("videosLockedOnFreePlan", () => {
	const october = new Date("2026-10-02T00:00:00Z");

	it("counts every video past the monthly allowance", () => {
		const limit = Video.FREE_PLAN_SHAREABLE_LINKS_PER_MONTH;
		expect(videosLockedOnFreePlan(month(limit, october))).toBe(0);
		expect(videosLockedOnFreePlan(month(limit + 3, october))).toBe(3);
	});

	it("starts the allowance again each month", () => {
		const rows = [
			...month(20, october),
			...month(20, new Date("2026-11-02T00:00:00Z")),
		];
		expect(videosLockedOnFreePlan(rows)).toBe(0);
	});

	it("leaves screenshots and imports out of the count and the lock", () => {
		const rows = [
			...month(30, october, { isScreenshot: true }),
			...month(30, new Date("2026-10-10T00:00:00Z"), { imported: true }),
		];
		expect(videosLockedOnFreePlan(rows)).toBe(0);
	});

	it("counts long videos made since length enforcement unless a Pro workspace owner lifts the limit", () => {
		const after = new Date(
			FREE_PLAN_MEASURED_DURATION_ENFORCED_FROM.getTime() + 1000,
		);
		const rows = [
			video(1, after, { seconds: 400 }),
			video(2, new Date(after.getTime() + 1000), {
				seconds: 400,
				organizationOwnerIsPro: true,
			}),
			video(5, new Date(after.getTime() + 1500), { seconds: 400 }),
			video(3, new Date(after.getTime() + 2000), { seconds: 300 }),
			video(4, new Date("2026-10-05T00:00:00Z"), { seconds: 4000 }),
		];
		expect(videosLockedOnFreePlan(rows)).toBe(2);
	});

	it("counts a long shared note toward the allowance but never as too long", () => {
		const after = new Date(
			FREE_PLAN_MEASURED_DURATION_ENFORCED_FROM.getTime() + 1000,
		);
		expect(
			videosLockedOnFreePlan([
				video(1, after, {
					isNote: true,
					source: { type: "local" },
					seconds: 3600,
				}),
			]),
		).toBe(0);
		const limit = Video.FREE_PLAN_SHAREABLE_LINKS_PER_MONTH;
		expect(
			videosLockedOnFreePlan(
				month(limit + 2, after, { isNote: true, seconds: 3600 }),
			),
		).toBe(2);
	});

	it("never counts a video twice", () => {
		const after = new Date(
			FREE_PLAN_MEASURED_DURATION_ENFORCED_FROM.getTime() + 1000,
		);
		const rows = month(Video.FREE_PLAN_SHAREABLE_LINKS_PER_MONTH + 1, after, {
			seconds: 400,
		});
		expect(videosLockedOnFreePlan(rows)).toBe(rows.length);
	});

	it("counts a long desktop recording only when its build stopped at the limit", () => {
		const start = new Date(FREE_PLAN_MEASURED_DURATION_ENFORCED_FROM.getTime());
		const long = (index: number, stopsAtFreeLimit: boolean) =>
			video(index, new Date(start.getTime() + index * 1000), {
				source: { type: "desktopSegments" },
				seconds: 400,
				metadata: stopsAtFreeLimit
					? { desktopClient: { stopsAtFreeLimit: true } }
					: null,
			});
		const rows = [long(0, true), long(1, false)];
		expect(videosLockedOnFreePlan(rows)).toBe(0);
		env.CAP_FREE_PLAN_DESKTOP_LIMIT_FROM = start.toISOString();
		expect(videosLockedOnFreePlan(rows)).toBe(1);
		env.CAP_FREE_PLAN_DESKTOP_LIMIT_FROM = undefined;
	});
});
