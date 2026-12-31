import { afterEach, describe, expect, it, vi } from "vitest";
import { applyPlaybackColor } from "@/lib/playback-color";

const playback = {
	matrix: "smpte170m",
	transfer: "smpte170m",
	primaries: "smpte170m",
	fullRange: false,
} as const;
const decoded = {
	matrix: "bt709",
	transfer: "bt709",
	primaries: "bt709",
	fullRange: false,
} as const;
const file = new Blob(["mp4"]);

function makeTrack(count = 1) {
	const config: VideoDecoderConfig = {
		codec: "avc1.64001f",
		codedWidth: 720,
		codedHeight: 576,
		displayAspectWidth: 768,
		displayAspectHeight: 576,
		description: new Uint8Array([1, 2]),
	};
	const track = {
		input: { getVideoTracks: async () => Array.from({ length: count }) },
		getColorSpace: async () => ({}),
		getDecoderConfig: async (): Promise<VideoDecoderConfig | null> => config,
	};
	return { track, config };
}

async function probe(space: unknown = playback) {
	vi.useFakeTimers();
	const video = {
		onloadeddata: null as (() => void) | null,
		onerror: null as (() => void) | null,
		removeAttribute: vi.fn(),
		load: vi.fn(),
		play: vi.fn(),
	};
	const close = vi.fn();
	vi.stubGlobal("document", { createElement: () => video });
	vi.stubGlobal(
		"VideoFrame",
		class {
			colorSpace = { toJSON: () => space };
			close = close;
		},
	);
	const revoke = vi.spyOn(URL, "revokeObjectURL");
	vi.spyOn(URL, "createObjectURL").mockReturnValue("blob:local");
	const controller = new AbortController();
	const { track, config } = makeTrack();
	const result = applyPlaybackColor(track, file, controller.signal);
	await vi.advanceTimersByTimeAsync(0);
	function released() {
		expect(video.play).not.toHaveBeenCalled();
		expect(video.load).toHaveBeenCalledOnce();
		expect(video.removeAttribute).toHaveBeenCalledWith("src");
		expect(video.onloadeddata).toBeNull();
		expect(video.onerror).toBeNull();
		expect(revoke).toHaveBeenCalledExactlyOnceWith("blob:local");
		expect(vi.getTimerCount()).toBe(0);
	}
	return { video, close, controller, result, released, track, config };
}

afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
	vi.restoreAllMocks();
});

describe("WebM playback color", () => {
	it.each([
		decoded,
		{ matrix: "bt709" },
		{ transfer: "bt709" },
		{ fullRange: false },
	] as const)(
		"does not probe tracks with any declared color field",
		async (color) => {
			const create = vi.spyOn(URL, "createObjectURL");
			await expect(
				applyPlaybackColor(
					{ ...makeTrack().track, getColorSpace: async () => color },
					file,
					new AbortController().signal,
				),
			).resolves.toBeUndefined();
			expect(create).not.toHaveBeenCalled();
		},
	);

	it("does not probe a file with two video tracks", async () => {
		const create = vi.spyOn(URL, "createObjectURL");
		const { track } = makeTrack(2);
		const original = track.getDecoderConfig;
		const element = vi.fn(() => ({ removeAttribute: vi.fn(), load: vi.fn() }));
		vi.stubGlobal("document", { createElement: element });
		vi.stubGlobal("VideoFrame", class {});
		await applyPlaybackColor(track, file, new AbortController().signal);
		expect(element).not.toHaveBeenCalled();
		expect(create).not.toHaveBeenCalled();
		expect(track.getDecoderConfig).toBe(original);
	});

	it("probes a file with one untagged video track", async () => {
		const { result, video, released } = await probe();
		expect(URL.createObjectURL).toHaveBeenCalledExactlyOnceWith(file);
		video.onloadeddata?.();
		await result;
		released();
	});

	it("sets the playback space on this decoder before any geometry change", async () => {
		const { video, close, result, released, track, config } = await probe();
		const other = makeTrack().track;
		video.onloadeddata?.();
		await result;
		released();
		expect(close).toHaveBeenCalledOnce();
		expect(await track.getDecoderConfig()).toEqual({
			...config,
			colorSpace: playback,
		});
		expect(config).not.toHaveProperty("colorSpace");
		expect(await other.getDecoderConfig()).toEqual(config);
	});

	it.each([
		{ ...decoded, transfer: "pq" },
		{ ...decoded, primaries: "bt2020" },
		{ ...decoded, matrix: "rgb" },
		{ ...decoded, fullRange: null },
	] as const)(
		"keeps the decoder unchanged for non-SDR or incomplete playback metadata",
		async (space) => {
			const { video, result, track, released, close } = await probe(space);
			const original = track.getDecoderConfig;
			video.onloadeddata?.();
			await result;
			expect(track.getDecoderConfig).toBe(original);
			expect(close).toHaveBeenCalledOnce();
			released();
		},
	);

	it("leaves a track without a decoder configuration alone", async () => {
		const { video, result, track, released } = await probe();
		track.getDecoderConfig = async () => null;
		video.onloadeddata?.();
		await result;
		expect(await track.getDecoderConfig()).toBeNull();
		released();
	});

	it("continues without a correction after three seconds", async () => {
		const { result, released, video, close } = await probe();
		await vi.advanceTimersByTimeAsync(2999);
		expect(video.load).not.toHaveBeenCalled();
		await vi.advanceTimersByTimeAsync(1);
		await expect(result).resolves.toBeUndefined();
		expect(close).not.toHaveBeenCalled();
		released();
	});
	it("releases the probe immediately on cancellation", async () => {
		const { result, controller, released, close } = await probe();
		controller.abort();
		await expect(result).rejects.toMatchObject({ name: "AbortError" });
		expect(close).not.toHaveBeenCalled();
		released();
	});
	it("continues after a player error and frees the player", async () => {
		const { result, video, released } = await probe();
		video.onerror?.();
		await expect(result).resolves.toBeUndefined();
		released();
	});
	it("closes the frame even when color metadata cannot be read", async () => {
		const { result, video, released, close } = await probe();
		vi.stubGlobal(
			"VideoFrame",
			class {
				close = close;
				colorSpace = {
					toJSON() {
						throw new Error("Unavailable");
					},
				};
			},
		);
		video.onloadeddata?.();
		await expect(result).resolves.toBeUndefined();
		expect(close).toHaveBeenCalledOnce();
		released();
	});
});
