import { describe, expect, test } from "bun:test";
import {
	isCapShareUrl,
	parseJxaDisplayName,
	parseSystemProfilerPrimaryDisplay,
} from "./macos";

describe("macOS display detection and Cap share URL matching", () => {
	test("parses JXA localizedName output", () => {
		expect(parseJxaDisplayName("Built-in Retina Display\n")).toBe(
			"Built-in Retina Display",
		);
		expect(parseJxaDisplayName("   \n")).toBeNull();
	});

	test("extracts main display from system_profiler JSON output", () => {
		const json = JSON.stringify({
			SPDisplaysDataType: [
				{
					spdisplays_ndrvs: [
						{ _name: "Dell U2723QE" },
						{
							_name: "Built-in Retina Display",
							spdisplays_main: "spdisplays_yes",
						},
					],
				},
			],
		});

		expect(parseSystemProfilerPrimaryDisplay(json)).toBe(
			"Built-in Retina Display",
		);
	});

	test("falls back to first display if spdisplays_main is absent", () => {
		const json = JSON.stringify({
			SPDisplaysDataType: [
				{
					spdisplays_ndrvs: [{ _name: "Studio Display" }],
				},
			],
		});

		expect(parseSystemProfilerPrimaryDisplay(json)).toBe("Studio Display");
		expect(parseSystemProfilerPrimaryDisplay("invalid json")).toBeNull();
	});

	test("identifies valid Cap share URLs across cap.link, cap.so, and self-hosted domains", () => {
		expect(isCapShareUrl("https://cap.link/xyz123")).toBe(true);
		expect(isCapShareUrl("https://team.cap.link/abc")).toBe(true);
		expect(isCapShareUrl("https://cap.so/s/my-video-id")).toBe(true);
		expect(
			isCapShareUrl(
				"https://cap.internal.acme.com/s/rec-42",
				"https://cap.internal.acme.com",
			),
		).toBe(true);

		expect(isCapShareUrl("https://cap.so/dashboard")).toBe(false);
		expect(isCapShareUrl("https://example.com/s/not-cap")).toBe(false);
		expect(isCapShareUrl("ftp://cap.link/abc")).toBe(false);
		expect(isCapShareUrl("not-a-url")).toBe(false);
	});
});
