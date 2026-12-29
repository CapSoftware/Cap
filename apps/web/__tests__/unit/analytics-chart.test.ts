import { expect, it } from "vitest";
import { buildChart } from "@/app/(org)/dashboard/analytics/chart";

it("keeps the first match per bucket while counting all series rows", () => {
	expect(
		buildChart(
			["a", "b", "c"],
			[
				{ bucket: "c", count: 4 },
				{ bucket: "a", count: 3 },
			],
			[
				{ bucket: "a", views: 9 },
				{ bucket: "a", views: 7 },
			],
			[],
			[
				{ bucket: "c", count: 2 },
				{ bucket: "outside", count: 1 },
			],
		),
	).toEqual({
		counts: { caps: 7, views: 16, comments: 0, reactions: 3 },
		chart: [
			{ bucket: "a", caps: 3, views: 9, comments: 0, reactions: 0 },
			{ bucket: "b", caps: 0, views: 0, comments: 0, reactions: 0 },
			{ bucket: "c", caps: 4, views: 0, comments: 0, reactions: 2 },
		],
	});
});
