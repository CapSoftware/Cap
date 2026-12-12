import { describe, expect, it } from "vitest";
import {
	formatQualityLevel,
	getQualityLevelSelectionLabel,
	isAutoQualityLevel,
} from "@/app/s/[videoId]/_components/video/media-player";

const levels = [
	{ id: 0, height: 360 },
	{ id: 1, height: 720, active: true },
	{ id: 2, width: 1920 },
	{ id: 3, bitrate: 2_500_000 },
	{ id: "custom", label: "Source" },
];

describe("quality level labels", () => {
	it("formats a level from its label, height, width, bitrate, then id", () => {
		expect(levels.map(formatQualityLevel)).toEqual([
			"360p",
			"720p",
			"1920p",
			"2500 kbps",
			"Source",
		]);
		expect(formatQualityLevel({ id: 7 })).toBe("7");
	});

	it("shows the level ABR picked while in auto", () => {
		expect(getQualityLevelSelectionLabel(levels, "auto")).toBe("Auto (720p)");
		expect(getQualityLevelSelectionLabel(levels, null)).toBe("Auto (720p)");
		expect(
			getQualityLevelSelectionLabel([{ id: 0, height: 360 }], "auto"),
		).toBe("Auto");
	});

	it("treats level 0 as a real locked level, not auto", () => {
		expect(isAutoQualityLevel(0)).toBe(false);
		expect(getQualityLevelSelectionLabel(levels, 0)).toBe("360p");
	});

	it("falls back to Auto for an unknown locked level", () => {
		expect(getQualityLevelSelectionLabel(levels, 99)).toBe("Auto");
	});
});
