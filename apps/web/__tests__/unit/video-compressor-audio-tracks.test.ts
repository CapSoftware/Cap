// @vitest-environment jsdom

import { Blob, File } from "node:buffer";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import {
	ALL_FORMATS,
	BlobSource,
	BufferTarget,
	EncodedAudioPacketSource,
	type EncodedPacket,
	EncodedPacketSink,
	EncodedVideoPacketSource,
	Input,
	type InputTrack,
	MovOutputFormat,
	Output,
} from "mediabunny";
import {
	act,
	type ButtonHTMLAttributes,
	createElement,
	type PropsWithChildren,
} from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { trackEvent } from "@/app/utils/analytics";
import { VideoCompressor } from "@/components/tools/VideoCompressor";

vi.mock("@cap/ui", () => ({
	Button: (props: ButtonHTMLAttributes<HTMLButtonElement>) =>
		createElement("button", { ...props, type: "button" }),
}));
vi.mock("next/link", () => ({
	default: ({ children }: PropsWithChildren) => children,
}));
vi.mock("@/app/utils/analytics", () => ({ trackEvent: vi.fn() }));
// Node has no video encoder, so the picture is copied. Tracks are still read and picked by mediabunny.
vi.mock("mediabunny", async (importOriginal) => {
	const actual = await importOriginal<typeof import("mediabunny")>();
	return {
		...actual,
		canEncodeVideo: async () => true,
		Conversion: {
			init: (options: Parameters<typeof actual.Conversion.init>[0]) =>
				actual.Conversion.init({ ...options, video: {}, showWarnings: false }),
		},
	};
});

type AudioTrack = { format: string; enabled: boolean };

const openMedia = (data: BlobPart) =>
	new Input({
		source: new BlobSource(new globalThis.Blob([data])),
		formats: ALL_FORMATS,
	});

const readPackets = async (track: InputTrack) => {
	const packets: EncodedPacket[] = [];
	for await (const packet of new EncodedPacketSink(track).packets()) {
		packets.push(packet);
	}
	const start = packets[0]?.timestamp ?? 0;
	return packets.map((packet) =>
		packet.clone({ timestamp: packet.timestamp - start }),
	);
};

const createMov = async (audioTracks: AudioTrack[]) => {
	const source = openMedia(
		new Uint8Array(
			await readFile(join(__dirname, "../fixtures/mp4-with-audio.mp4")),
		),
	);
	const video = await source.getPrimaryVideoTrack();
	const audio = await source.getPrimaryAudioTrack();
	if (!video || !audio) throw new Error("Missing fixture track");

	const output = new Output({
		format: new MovOutputFormat({ fastStart: "in-memory" }),
		target: new BufferTarget(),
	});
	const videoSource = new EncodedVideoPacketSource("avc");
	output.addVideoTrack(videoSource);
	const audioSources = audioTracks.map(({ enabled }) => {
		const audioSource = new EncodedAudioPacketSource("aac");
		output.addAudioTrack(audioSource, { disposition: { default: enabled } });
		return audioSource;
	});
	await output.start();
	const videoConfig = (await video.getDecoderConfig()) ?? undefined;
	const audioConfig = (await audio.getDecoderConfig()) ?? undefined;
	const videoPackets = await readPackets(video);
	const audioPackets = await readPackets(audio);
	await Promise.all([
		(async () => {
			for (const packet of videoPackets) {
				await videoSource.add(packet, { decoderConfig: videoConfig });
			}
			videoSource.close();
		})(),
		...audioSources.map(async (audioSource) => {
			for (const packet of audioPackets) {
				await audioSource.add(packet, { decoderConfig: audioConfig });
			}
			audioSource.close();
		}),
	]);
	await output.finalize();

	const file = Buffer.from(output.target.buffer ?? new ArrayBuffer(0));
	let trackStart = file.indexOf("soun");
	for (const { format } of audioTracks) {
		if (format !== "mp4a") {
			file.write(format, file.indexOf("mp4a", trackStart), "latin1");
			file.write("dapa", file.indexOf("esds", trackStart), "latin1");
		}
		trackStart = file.indexOf("soun", trackStart + 4);
	}
	return new File([file], "IMG_0001.MOV", { type: "video/quicktime" });
};

let root: Root;
let container: HTMLDivElement;
let output: Parameters<typeof URL.createObjectURL>[0] | undefined;
let originalCreate: typeof URL.createObjectURL;
let originalRevoke: typeof URL.revokeObjectURL;

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	vi.stubGlobal("Blob", Blob);
	for (const codec of [
		"VideoDecoder",
		"VideoEncoder",
		"AudioDecoder",
		"AudioEncoder",
	]) {
		vi.stubGlobal(codec, {
			isConfigSupported: async () => ({ supported: false }),
		});
	}
	vi.spyOn(console, "warn").mockImplementation(() => {});
	vi.spyOn(console, "error").mockImplementation(() => {});
	output = undefined;
	originalCreate = URL.createObjectURL;
	originalRevoke = URL.revokeObjectURL;
	URL.createObjectURL = (blob) => {
		output = blob;
		return "blob:compressed";
	};
	URL.revokeObjectURL = vi.fn();
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(() => {
	act(() => root.unmount());
	container.remove();
	URL.createObjectURL = originalCreate;
	URL.revokeObjectURL = originalRevoke;
	vi.unstubAllGlobals();
	vi.restoreAllMocks();
});

const compress = async (audioTracks: AudioTrack[]) => {
	const file = await createMov(audioTracks);
	await act(async () => root.render(createElement(VideoCompressor)));
	const input = container.querySelector("input[type=file]") as HTMLInputElement;
	expect(input).not.toBeNull();
	Object.defineProperty(input, "files", { value: [file] });
	await act(async () => {
		input.dispatchEvent(new Event("change", { bubbles: true }));
	});
	expect(container.textContent).toContain(file.name);

	const finished = Promise.withResolvers<void>();
	vi.mocked(trackEvent).mockImplementation((name) => {
		if (/^video_compressor_(completed|failed)$/.test(name)) finished.resolve();
	});
	await act(async () => {
		Array.from(container.querySelectorAll("button"))
			.find((button) => button.textContent === "Compress video")
			?.click();
		await finished.promise;
	});
	expect(container.textContent).toMatch(/Download MP4|Compression failed/);
};

const compressedAudio = async () => {
	if (!(output instanceof globalThis.Blob)) {
		throw new Error(container.textContent ?? "No compressed video was saved");
	}
	const tracks = await openMedia(output).getAudioTracks();
	return Promise.all(
		tracks.map(async (track) => ({
			codec: await track.getCodec(),
			enabled: (await track.getDisposition()).default,
			packets: (await readPackets(track)).length > 0,
		})),
	);
};

const stereo = { format: "mp4a", enabled: true };
const spatial = { format: "apac", enabled: false };

it.each([
	["an iPhone recording", [stereo, spatial]],
	["a file with both tracks enabled", [stereo, { ...spatial, enabled: true }]],
	[
		"a file that defaults to the spatial track",
		[
			{ ...spatial, enabled: true },
			{ ...stereo, enabled: false },
		],
	],
])("keeps the stereo sound of %s", async (_name, audioTracks) => {
	await compress(audioTracks);

	expect(await compressedAudio()).toEqual([
		{ codec: "aac", enabled: true, packets: true },
	]);
});

it("keeps both tracks when a video has two readable ones", async () => {
	await compress([stereo, { ...stereo, enabled: false }]);

	expect(await compressedAudio()).toEqual([
		{ codec: "aac", enabled: true, packets: true },
		{ codec: "aac", enabled: false, packets: true },
	]);
});

it.each([
	["its only sound is spatial", [{ ...spatial, enabled: true }]],
	["another unreadable track", [stereo, { format: "zzzz", enabled: false }]],
])("refuses a video that would lose sound: %s", async (_name, audioTracks) => {
	await compress(audioTracks);

	expect(container.textContent).toContain(
		"Your browser can't encode this video's audio as MP4.",
	);
	expect(output).toBeUndefined();
});
