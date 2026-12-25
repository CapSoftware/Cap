import { type InputVideoTrack, VideoSample } from "mediabunny";
import { afterEach, expect, it, vi } from "vitest";
import { webmToAvc } from "@/lib/webm-frames";

function track(alpha: boolean, codec = "vp9") {
	return {
		getCodec: async () => codec,
		canBeTransparent: async () => alpha,
		getCodedWidth: async () => 2,
		getCodedHeight: async () => 2,
	} as unknown as InputVideoTrack;
}

afterEach(() => {
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
});

it.each(["vp8", "vp9", "av1"])(
	"stops before encoding %s in Firefox",
	async (codec) => {
		vi.stubGlobal("navigator", { userAgent: "Mozilla/5.0 Firefox/151.0" });
		const forTrack = vi.fn();
		await expect(webmToAvc(track(false, codec), { forTrack })).rejects.toThrow(
			"Your browser can't convert this WebM to MP4. Try the latest Chrome or Edge on a computer.",
		);
		expect(forTrack).not.toHaveBeenCalled();
	},
);

it("copies H.264 packets without asking for encoder options", async () => {
	vi.stubGlobal("navigator", { userAgent: "Mozilla/5.0 Firefox/151.0" });
	const forTrack = vi.fn();
	expect(await webmToAvc(track(false, "avc"), { forTrack })).toEqual({
		codec: "avc",
	});
	expect(forTrack).not.toHaveBeenCalled();
});

it("asks for H.264 without processing ordinary VP9 recordings", async () => {
	const options = await webmToAvc(track(false), {
		forTrack: async () => undefined,
	});
	expect(options).toEqual({ codec: "avc", forceTranscode: true });
});

it("mattes hidden and translucent colours before the serial encoder sees the frame", async () => {
	const process = vi.fn((sample: VideoSample) => sample);
	const options = await webmToAvc(track(true), {
		forTrack: async () => ({
			hardwareAcceleration: "no-preference" as const,
			process,
		}),
	});
	const sample = new VideoSample(
		new Uint8Array([
			255, 255, 0, 0, 0, 100, 255, 102, 72, 98, 151, 255, 3, 9, 21, 255,
		]),
		{
			format: "BGRA",
			codedWidth: 2,
			codedHeight: 2,
			timestamp: 0.7,
			duration: 0.03,
		},
	);
	try {
		const result = "process" in options && (await options.process?.(sample));
		if (!result) throw new Error("Missing picture");
		try {
			expect(process).toHaveBeenCalledWith(result);
			expect(result.timestamp).toBe(0.7);
			expect(result.duration).toBe(0.03);
			const pixels = new Uint8Array(result.allocationSize());
			await result.copyTo(pixels);
			expect([...pixels]).toEqual([
				0, 0, 0, 255, 0, 40, 102, 255, 72, 98, 151, 255, 3, 9, 21, 255,
			]);
		} finally {
			result.close();
		}
	} finally {
		sample.close();
	}
});

it("keeps the visible planes of a padded VP9 picture aligned with alpha", async () => {
	const options = await webmToAvc(track(true), {
		forTrack: async () => undefined,
	});
	const sample = new VideoSample(
		new Uint8Array([
			81, 81, 41, 41, 90, 240, 0, 0, 0, 0, 0, 0, 255, 102, 0, 0, 0, 0, 0, 0,
		]),
		{
			format: "I420A",
			codedWidth: 4,
			codedHeight: 2,
			timestamp: 1,
			duration: 0.1,
		},
	);
	const render = vi
		.spyOn(VideoSample.prototype, "transform")
		.mockImplementation(async function (this: VideoSample) {
			return this.clone();
		});
	try {
		const result = "process" in options && (await options.process?.(sample));
		if (!result) throw new Error("Missing picture");
		try {
			expect(render).toHaveBeenCalledWith({ alpha: "discard" });
			expect(result.codedWidth).toBe(2);
			const pixels = new Uint8Array(result.allocationSize());
			await result.copyTo(pixels);
			expect([...pixels]).toEqual([81, 81, 41, 41, 90, 240, 255, 102, 0, 0]);
		} finally {
			result.close();
		}
	} finally {
		sample.close();
	}
});
