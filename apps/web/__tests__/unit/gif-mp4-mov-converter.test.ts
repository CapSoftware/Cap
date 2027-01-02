// @vitest-environment jsdom

import { Blob, File } from "node:buffer";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import {
	ALL_FORMATS,
	BlobSource,
	EncodedPacketSink,
	Input,
	MP4,
	QTFF,
} from "mediabunny";
import {
	type ButtonHTMLAttributes,
	createElement,
	type PropsWithChildren,
} from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MediaFormatConverter } from "@/components/tools/MediaFormatConverter";
import {
	convertMp4ToMov,
	evenDimension,
	GIF_TO_MP4_UNSUPPORTED_MESSAGE,
	gifFrameDurationUs,
} from "@/lib/media-converters";

vi.mock("@cap/ui", () => ({
	Button: (props: ButtonHTMLAttributes<HTMLButtonElement>) =>
		createElement("button", { ...props, type: "button" }),
}));
vi.mock("next/link", () => ({
	default: ({ children }: PropsWithChildren) => children,
}));
vi.mock("next/navigation", () => ({
	usePathname: () => "/tools/convert/mp4-to-mov",
	useRouter: () => ({ push: vi.fn() }),
}));
vi.mock("@/app/utils/analytics", () => ({ trackEvent: vi.fn() }));

let root: Root;
let container: HTMLDivElement;
let output: Parameters<typeof URL.createObjectURL>[0] | undefined;
let originalCreate: typeof URL.createObjectURL;
let originalRevoke: typeof URL.revokeObjectURL;

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", false);
	vi.stubGlobal("Blob", Blob);
	vi.stubGlobal("File", File);
	vi.stubGlobal("MediaRecorder", { isTypeSupported: () => false });
	vi.spyOn(console, "log").mockImplementation(() => {});
	vi.spyOn(console, "error").mockImplementation(() => {});
	output = undefined;
	originalCreate = URL.createObjectURL;
	originalRevoke = URL.revokeObjectURL;
	URL.createObjectURL = (blob) => {
		output = blob;
		return "blob:converted";
	};
	URL.revokeObjectURL = vi.fn();
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(() => {
	root.unmount();
	container.remove();
	URL.createObjectURL = originalCreate;
	URL.revokeObjectURL = originalRevoke;
	vi.unstubAllGlobals();
	vi.restoreAllMocks();
});

const convertWith = async (
	conversionPath: string,
	file: InstanceType<typeof File>,
	actionLabel: string,
) => {
	root.render(
		createElement(MediaFormatConverter, {
			initialConversionPath: conversionPath,
		}),
	);
	await vi.waitFor(() =>
		expect(container.querySelector("input[type=file]")).not.toBeNull(),
	);
	const input = container.querySelector("input[type=file]") as HTMLInputElement;
	Object.defineProperty(input, "files", { value: [file] });
	input.dispatchEvent(new Event("change", { bubbles: true }));
	await vi.waitFor(() => expect(container.textContent).toContain(file.name));
	const convert = Array.from(container.querySelectorAll("button")).find(
		(button) => button.textContent === actionLabel,
	);
	if (!convert) throw new Error(`Missing ${actionLabel} action`);
	convert.click();
};

const trackPackets = async (input: Input) => {
	const tracks = [
		await input.getPrimaryVideoTrack(),
		await input.getPrimaryAudioTrack(),
	];
	const collected = await Promise.all(
		tracks.map(async (track) => {
			if (!track) throw new Error("Missing track");
			const packets = [];
			for await (const packet of new EncodedPacketSink(track).packets()) {
				packets.push(packet);
			}
			return { track, packets };
		}),
	);
	// One time origin for every track, so a shift of audio against video fails the comparison.
	const origin = Math.min(
		...collected.map(({ packets }) => packets[0]?.timestamp ?? 0),
	);
	return collected.map(({ track, packets }) => ({
		codec: track.codec,
		data: packets.map((packet) => packet.data),
		timestamps: packets.map((packet) =>
			Math.round((packet.timestamp - origin) * 1_000_000),
		),
	}));
};

// MOV stores time on its own track scale, so copied timestamps can move by a few microseconds.
// Anything under 100 us is rounding; a real audio shift against video is thousands of times larger.
const TIMESTAMP_TOLERANCE_US = 100;

const expectSamePackets = (
	actual: Awaited<ReturnType<typeof trackPackets>>[number] | undefined,
	expected: Awaited<ReturnType<typeof trackPackets>>[number] | undefined,
) => {
	expect(actual?.codec).toBe(expected?.codec);
	expect(actual?.data).toEqual(expected?.data);
	expect(actual?.timestamps.length).toBe(expected?.timestamps.length);
	actual?.timestamps.forEach((timestamp, index) => {
		expect(
			Math.abs(timestamp - (expected?.timestamps[index] ?? Number.NaN)),
		).toBeLessThanOrEqual(TIMESTAMP_TOLERANCE_US);
	});
};

it("copies every video and audio packet from an MP4 into a MOV", async () => {
	const bytes = await readFile(
		join(__dirname, "../fixtures/mp4-with-audio.mp4"),
	);
	await convertWith(
		"mp4-to-mov",
		new File([bytes], "clip.mp4", { type: "video/mp4" }),
		"Convert to MOV",
	);

	await vi.waitFor(() =>
		expect(container.textContent).toContain("Conversion complete!"),
	);
	if (!(output instanceof globalThis.Blob)) {
		throw new Error("No converted MOV was saved");
	}
	expect(output.type).toBe("video/quicktime");

	const source = new Input({
		source: new BlobSource(new globalThis.Blob([new Uint8Array(bytes)])),
		formats: ALL_FORMATS,
	});
	const converted = new Input({
		source: new BlobSource(output),
		formats: ALL_FORMATS,
	});
	expect(await converted.getFormat()).toBe(QTFF);
	const [sourceVideo, sourceAudio] = await trackPackets(source);
	const [movVideo, movAudio] = await trackPackets(converted);
	expect(sourceVideo?.codec).toBe("avc");
	expect(sourceAudio?.codec).toBe("aac");
	expectSamePackets(movVideo, sourceVideo);
	expectSamePackets(movAudio, sourceAudio);
	expect(await converted.computeDuration()).toBeCloseTo(
		await source.computeDuration(),
		1,
	);

	let downloadedName: string | undefined;
	vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (
		this: HTMLAnchorElement,
	) {
		downloadedName = this.download;
	});
	Array.from(container.querySelectorAll("button"))
		.find((button) => button.textContent === "Download MOV")
		?.click();
	expect(downloadedName).toBe("clip.mov");
});

it("keeps every AAC packet through the last picture of an ordinary MOV", async () => {
	const bytes = await readFile(
		join(__dirname, "../fixtures/mp4-with-audio.mp4"),
	);
	const mov = await convertMp4ToMov(
		new globalThis.Blob([new Uint8Array(bytes)]),
		{
			signal: new AbortController().signal,
			onProgress: vi.fn(),
		},
	);
	await convertWith(
		"mov-to-mp4",
		new File([new Uint8Array(await mov.arrayBuffer())], "camera.mov", {
			type: "video/quicktime",
		}),
		"Convert to MP4",
	);
	await vi.waitFor(() =>
		expect(container.textContent).toContain("Conversion complete!"),
	);
	if (!(output instanceof globalThis.Blob)) throw new Error("Missing MP4");
	expect(output.type).toBe("video/mp4");
	const original = new Input({ source: new BlobSource(mov), formats: [QTFF] });
	const result = new Input({ source: new BlobSource(output), formats: [MP4] });
	try {
		const [video, audio] = await trackPackets(original);
		const [mp4Video, mp4Audio] = await trackPackets(result);
		expectSamePackets(mp4Audio, audio);
		expectSamePackets(mp4Video, video);
	} finally {
		original.dispose();
		result.dispose();
	}
});

it("explains when the browser can't convert GIFs", async () => {
	await convertWith(
		"gif-to-mp4",
		new File(["GIF89a"], "loop.gif", { type: "image/gif" }),
		"Convert to MP4",
	);

	await vi.waitFor(() =>
		expect(container.textContent).toContain(GIF_TO_MP4_UNSUPPORTED_MESSAGE),
	);
	expect(output).toBeUndefined();
});

describe("GIF frame timing", () => {
	it.each([
		[null, 100_000],
		[0, 100_000],
		[10_000, 100_000],
		[20_000, 20_000],
		[70_000, 70_000],
	])("plays a %s us delay for %s us", (delay, expected) => {
		expect(gifFrameDurationUs(delay)).toBe(expected);
	});

	it.each([
		[1, 2],
		[2, 2],
		[481, 480],
		[1920, 1920],
	])("encodes a %s px side as %s px", (size, expected) => {
		expect(evenDimension(size)).toBe(expected);
	});
});
