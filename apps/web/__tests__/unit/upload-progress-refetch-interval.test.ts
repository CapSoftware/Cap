import { describe, expect, it } from "vitest";
import {
	DAY,
	getUploadProgressRefetchInterval,
	HOUR,
	MINUTE,
	SECOND,
} from "@/app/s/[videoId]/_components/upload-progress";

const now = 1_790_000_000_000;
const ages = [0, 6 * MINUTE, 2 * HOUR, 2 * DAY];

function interval(phase: string, age: number) {
	return getUploadProgressRefetchInterval(
		{ phase, updatedAt: new Date(now - age) },
		now,
	);
}

describe("getUploadProgressRefetchInterval", () => {
	it("polls a failed upload once a minute however old it is", () => {
		for (const age of ages) expect(interval("error", age)).toBe(MINUTE);
	});

	it.each(["uploading", "processing", "generating_thumbnail", "complete"])(
		"backs off by age for %s",
		(phase) => {
			expect(ages.map((age) => interval(phase, age))).toEqual([
				SECOND,
				5 * SECOND,
				15 * SECOND,
				30 * SECOND,
			]);
		},
	);
});
