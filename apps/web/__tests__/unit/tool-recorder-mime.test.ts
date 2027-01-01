import { describe, expect, it } from "vitest";
import {
	detectVideoInputMimeType,
	selectToolRecorderConfig,
} from "@/lib/tool-recorder-mime";

describe("detectVideoInputMimeType", () => {
	it("prefers an explicit file MIME type over the filename extension", () => {
		expect(
			detectVideoInputMimeType({ name: "clip.webm", type: "video/mp4" }),
		).toBe("video/mp4");
	});

	it("infers MIME types from supported extensions and falls back to webm", () => {
		expect(detectVideoInputMimeType({ name: "demo.mp4", type: "" })).toBe(
			"video/mp4",
		);
		expect(detectVideoInputMimeType({ name: "demo.MOV", type: "" })).toBe(
			"video/quicktime",
		);
		expect(detectVideoInputMimeType({ name: "demo.mkv", type: "" })).toBe(
			"video/webm",
		);
	});
});

describe("selectToolRecorderConfig", () => {
	it.each(["video/webm", "video/mp4"])(
		"omits audio codecs for silent %s",
		(type) => {
			const config = selectToolRecorderConfig(type, false, () => true);
			expect(config.includeAudio).toBe(false);
			expect(config.selectedMimeType).toBe(
				type === "video/mp4" ? type : "video/webm;codecs=vp9",
			);
		},
	);

	it("uses MP4 audio when WebM only supports video", () => {
		const config = selectToolRecorderConfig(
			"video/webm",
			true,
			(type) => type === "video/webm;codecs=vp9" || type === "video/mp4",
		);
		expect(config).toEqual({
			selectedMimeType: "video/mp4",
			includeAudio: true,
		});
	});

	it("preserves audio for MP4 when only bare video/mp4 is supported", () => {
		const probed: string[] = [];
		const config = selectToolRecorderConfig("video/mp4", true, (type) => {
			probed.push(type);
			return type === "video/mp4";
		});

		expect(config).toEqual({
			selectedMimeType: "video/mp4",
			includeAudio: true,
		});
		expect(probed).not.toContain("video/mp4;codecs=opus");
	});

	it("preserves audio for WebM vp9,opus without probing duplicate ,opus", () => {
		const probed: string[] = [];
		const config = selectToolRecorderConfig("video/webm", true, (type) => {
			probed.push(type);
			return type === "video/webm;codecs=vp9,opus" || type === "video/webm";
		});

		expect(config).toEqual({
			selectedMimeType: "video/webm;codecs=vp9,opus",
			includeAudio: true,
		});
		expect(probed).not.toContain("video/webm;codecs=vp9,opus,opus");
	});

	it("marks audio unsupported when a codecs=vp9 selection lacks opus support", () => {
		const config = selectToolRecorderConfig(
			"video/webm",
			true,
			(type) => type === "video/webm;codecs=vp9",
		);

		expect(config).toEqual({
			selectedMimeType: "video/webm;codecs=vp9",
			includeAudio: false,
		});
	});

	it("returns an empty selection when no recorder MIME type is supported", () => {
		expect(selectToolRecorderConfig("video/mp4", true, () => false)).toEqual({
			selectedMimeType: "",
			includeAudio: false,
		});
	});
});
