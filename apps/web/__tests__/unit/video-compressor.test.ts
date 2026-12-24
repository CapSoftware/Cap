import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import {
	formatFileSize,
	getCompressedFileName,
	getCompressionPreset,
	getOutputDimensions,
	getSizeReduction,
	getTargetBitrates,
	isSupportedCompressorFile,
} from "@/lib/video-compressor";

const pageSource = readFileSync(
	join(process.cwd(), "app/(site)/tools/video-compressor/page.tsx"),
	"utf-8",
);

describe("getOutputDimensions", () => {
	it("keeps the source size when no limit is set", () => {
		expect(getOutputDimensions(1920, 1080, "original")).toEqual({
			width: 1920,
			height: 1080,
		});
	});

	it("scales landscape video down by its short side", () => {
		expect(getOutputDimensions(1920, 1080, "720")).toEqual({
			width: 1280,
			height: 720,
		});
	});

	it("scales portrait video down by its short side", () => {
		expect(getOutputDimensions(1080, 1920, "720")).toEqual({
			width: 720,
			height: 1280,
		});
	});

	it("never scales up", () => {
		expect(getOutputDimensions(1280, 720, "1080")).toEqual({
			width: 1280,
			height: 720,
		});
	});

	it("rounds to even dimensions for H.264", () => {
		const { width, height } = getOutputDimensions(1917, 1079, "original");
		expect(width % 2).toBe(0);
		expect(height % 2).toBe(0);
		const scaled = getOutputDimensions(2560, 1081, "480");
		expect(scaled.width % 2).toBe(0);
		expect(scaled.height).toBe(480);
	});
});

describe("getTargetBitrates", () => {
	const base = {
		durationSeconds: 60,
		width: 1920,
		height: 1080,
		frameRate: 30,
	};

	it("orders presets from smallest to largest", () => {
		const fileSize = 300 * 1024 * 1024;
		const smaller = getTargetBitrates({
			...base,
			fileSize,
			preset: getCompressionPreset("smaller"),
		});
		const balanced = getTargetBitrates({
			...base,
			fileSize,
			preset: getCompressionPreset("balanced"),
		});
		const quality = getTargetBitrates({
			...base,
			fileSize,
			preset: getCompressionPreset("quality"),
		});
		expect(smaller.video).toBeLessThan(balanced.video);
		expect(balanced.video).toBeLessThan(quality.video);
	});

	it("stays below the source bitrate", () => {
		const fileSize = 15 * 1024 * 1024;
		const sourceBitrate = (fileSize * 8) / base.durationSeconds;
		for (const id of ["smaller", "balanced", "quality"] as const) {
			const { video, audio } = getTargetBitrates({
				...base,
				fileSize,
				preset: getCompressionPreset(id),
			});
			expect(video + audio).toBeLessThan(sourceBitrate);
		}
	});

	it("uses a lower bitrate for a lower resolution", () => {
		const fileSize = 300 * 1024 * 1024;
		const preset = getCompressionPreset("balanced");
		const full = getTargetBitrates({ ...base, fileSize, preset });
		const small = getTargetBitrates({
			...base,
			width: 1280,
			height: 720,
			fileSize,
			preset,
		});
		expect(small.video).toBeLessThan(full.video);
	});

	it("falls back to 30 fps when the frame rate is unknown", () => {
		const fileSize = 300 * 1024 * 1024;
		const preset = getCompressionPreset("balanced");
		expect(
			getTargetBitrates({ ...base, frameRate: null, fileSize, preset }),
		).toEqual(getTargetBitrates({ ...base, fileSize, preset }));
	});
});

describe("file helpers", () => {
	it("accepts MP4, MOV and WebM", () => {
		expect(isSupportedCompressorFile({ name: "a.mp4", type: "" })).toBe(true);
		expect(isSupportedCompressorFile({ name: "a.MOV", type: "" })).toBe(true);
		expect(
			isSupportedCompressorFile({ name: "clip", type: "video/webm" }),
		).toBe(true);
		expect(
			isSupportedCompressorFile({ name: "notes.pdf", type: "application/pdf" }),
		).toBe(false);
	});

	it("names the output as an MP4", () => {
		expect(getCompressedFileName("My recording.mov")).toBe(
			"My recording-compressed.mp4",
		);
		expect(getCompressedFileName("clip")).toBe("clip-compressed.mp4");
	});

	it("formats sizes and savings", () => {
		expect(formatFileSize(512 * 1024)).toBe("512 KB");
		expect(formatFileSize(48.25 * 1024 * 1024)).toBe("48.3 MB");
		expect(getSizeReduction(100, 25)).toBe(75);
		expect(getSizeReduction(100, 120)).toBe(-20);
	});
});

describe("Video compressor page", () => {
	it("declares its canonical path and dynamic OG image", () => {
		expect(pageSource).toContain('path: "/tools/video-compressor"');
		expect(pageSource).toContain("buildMarketingMetadata(");
	});

	it("includes FAQ, HowTo and breadcrumb structured data", () => {
		expect(pageSource).toContain("createFAQSchema(faqs)");
		expect(pageSource).toContain("createHowToSchema(");
		expect(pageSource).toContain("https://cap.so/tools/video-compressor");
	});

	it("does not promise lossless output", () => {
		expect(pageSource.toLowerCase()).not.toContain("no quality loss");
		expect(pageSource.toLowerCase()).not.toContain("without losing quality");
	});

	it("points to the Cap download page", () => {
		expect(pageSource).toContain("Download Cap Free");
	});
});
