import { defaultTitleDate } from "@cap/utils/helpers";
import { describe, expect, it } from "vitest";

const evening = new Date("2026-12-27T01:30:00Z");

describe("defaultTitleDate", () => {
	it("uses the visitor's date rather than the server's", () => {
		expect(defaultTitleDate("America/New_York", evening)).toBe(
			"26 December 2026",
		);
		expect(defaultTitleDate("Asia/Kolkata", evening)).toBe("27 December 2026");
	});

	it("falls back to the server's zone when the visitor's is unknown", () => {
		const serverDate = defaultTitleDate(
			Intl.DateTimeFormat().resolvedOptions().timeZone,
			evening,
		);
		for (const timeZone of [null, undefined, "", " ", "Not/AZone"]) {
			expect(defaultTitleDate(timeZone, evening)).toBe(serverDate);
		}
	});

	it("keeps the month in the server's default language", () => {
		const month = evening.toLocaleString("default", {
			month: "long",
			timeZone: "Asia/Kolkata",
		});
		expect(defaultTitleDate("Asia/Kolkata", evening)).toBe(`27 ${month} 2026`);
	});
});
