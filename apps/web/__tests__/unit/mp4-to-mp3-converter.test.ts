// @vitest-environment jsdom

import buffer from "node:buffer";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import {
	ALL_FORMATS,
	AudioSample,
	AudioSampleSource,
	BlobSource,
	BufferTarget,
	Conversion,
	Input,
	MP3,
	Mp4OutputFormat,
	Output,
} from "mediabunny";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { trackEvent } from "@/app/utils/analytics";
import { MediaFormatConverter } from "@/components/tools/MediaFormatConverter";
import { MP4_TO_MP3_NO_AUDIO_MESSAGE } from "@/lib/media-converters";
import { box } from "../fixtures/fmp4";

vi.mock("@cap/ui", () => ({
	Button: ({ children, ...props }: React.ComponentProps<"button">) =>
		createElement("button", { type: "button", ...props }, children),
}));
vi.mock("next/link", () => ({
	default: ({ children }: React.PropsWithChildren) => children,
}));
vi.mock("next/navigation", () => ({
	usePathname: () => "/tools/convert/mp4-to-mp3",
	useRouter: () => ({ push: vi.fn() }),
}));
vi.mock("@/app/utils/analytics", () => ({ trackEvent: vi.fn() }));

let root: Root;
let container: HTMLDivElement;
let output: Blob | undefined;

beforeEach(() => {
	output = undefined;
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	vi.stubGlobal("Blob", buffer.Blob);
	vi.stubGlobal("File", buffer.File);
	vi.stubGlobal("MediaRecorder", { isTypeSupported: () => false });
	vi.stubGlobal(
		"URL",
		class extends URL {
			static createObjectURL = (blob: Blob | MediaSource) => {
				if (blob instanceof Blob) output = blob;
				return "blob:converted";
			};
			static revokeObjectURL = vi.fn();
		},
	);
	vi.spyOn(console, "log").mockImplementation(() => {});
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	vi.unstubAllGlobals();
});

const readFixture = (name: string) =>
	readFile(join(__dirname, `../fixtures/${name}`));

const findButton = (label: string) => {
	const button = Array.from(container.querySelectorAll("button")).find(
		({ textContent }) => textContent === label,
	);
	if (!button) throw new Error(`Missing button: ${label}`);
	return button;
};

const convertToMp3 = async (bytes: Uint8Array<ArrayBuffer>) => {
	const ended = Promise.withResolvers<void>();
	vi.mocked(trackEvent).mockImplementation((event) => {
		if (/conversion_(completed|failed)/.test(event)) ended.resolve();
	});
	await act(async () =>
		root.render(
			createElement(MediaFormatConverter, {
				initialConversionPath: "mp4-to-mp3",
			}),
		),
	);
	const input = container.querySelector("input[type=file]") as HTMLInputElement;
	Object.defineProperty(input, "files", {
		value: [new File([bytes], "clip.mp4", { type: "video/mp4" })],
	});
	await act(async () =>
		input.dispatchEvent(new Event("change", { bubbles: true })),
	);
	await act(async () => {
		findButton("Convert to MP3").click();
		await ended.promise;
	});
};

const readMp3Duration = async () => {
	if (!output) throw new Error("No converted audio was saved");
	expect(output.type).toBe("audio/mpeg");
	const mp3 = new Input({
		source: new BlobSource(output),
		formats: ALL_FORMATS,
	});
	expect(await mp3.getFormat()).toBe(MP3);
	const audio = await mp3.getPrimaryAudioTrack();
	if (!audio) throw new Error("The MP3 has no audio");
	expect(audio.codec).toBe("mp3");
	return audio.computeDuration();
};

it("extracts an MP4's audio as an MP3", async () => {
	await convertToMp3(await readFixture("converter-audio.mp4"));

	expect(container.textContent).toContain("Conversion complete!");
	expect(await readMp3Duration()).toBeCloseTo(0.25, 1);

	let downloadedName: string | undefined;
	vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (
		this: HTMLAnchorElement,
	) {
		downloadedName = this.download;
	});
	findButton("Download MP3").click();
	expect(downloadedName).toBe("clip.mp3");
});

const playOnly = async (track: "picture" | "sound", seconds: number) => {
	const file = await readFixture("converter-audio.mp4");
	const start = file.indexOf("moov") - 4;
	const movie = Buffer.from(
		file.subarray(start, start + file.readUInt32BE(start)),
	);
	const edit = Buffer.alloc(20);
	edit.writeUInt32BE(1, 4);
	edit.writeUInt32BE(seconds * 57_600, 8);
	edit.writeUInt32BE(65_536, 16);
	const edits = box("edts", box("elst", edit));
	const end =
		4 +
		(track === "picture" ? movie.indexOf("trak") : movie.lastIndexOf("trak"));
	for (const size of [0, end - 8]) {
		movie.writeUInt32BE(movie.readUInt32BE(size) + edits.length, size);
	}
	// Moving the header to the end keeps its offsets to the audio right.
	file.write("free", start + 4);
	return Buffer.concat([
		file,
		movie.subarray(0, end),
		edits,
		movie.subarray(end),
	]);
};

it("keeps all of an MP4's audio when only its picture was cut", async () => {
	await convertToMp3(await playOnly("picture", 0.1));

	expect(await readMp3Duration()).toBeGreaterThan(0.25);
});

it("leaves out audio that an MP4 hides", async () => {
	await convertToMp3(await playOnly("sound", 0.16));

	expect(await readMp3Duration()).toBeLessThan(0.25);
});

it("keeps all audio when an MP4 only rounds its length", async () => {
	const init = vi.spyOn(Conversion, "init");
	await convertToMp3(await playOnly("sound", 0.249));

	expect(await readMp3Duration()).toBeGreaterThan(0.25);
	expect(init.mock.lastCall?.[0].trim).toBeUndefined();
});

const readWithoutSamples = async () => {
	const file = await readFixture("converter-audio.mp4");
	for (const table of ["stts", "stsc", "stsz", "stco"]) {
		const count = file.lastIndexOf(table) + (table === "stsz" ? 12 : 8);
		file.writeUInt32BE(0, count);
	}
	return file;
};

const record = async (fastStart: "fragmented" | "in-memory") => {
	const recording = new Output({
		format: new Mp4OutputFormat({ fastStart }),
		target: new BufferTarget(),
	});
	recording.setMetadataTags({ title: "Recording" });
	const sound = new AudioSampleSource({ codec: "pcm-s16" });
	recording.addAudioTrack(sound);
	await recording.start();
	for (const timestamp of [0, 1, 2, 3]) {
		await sound.add(
			new AudioSample({
				data: new Float32Array(8_000),
				format: "f32",
				numberOfChannels: 1,
				sampleRate: 8_000,
				timestamp,
			}),
		);
	}
	await recording.finalize();
	return Buffer.from(recording.target.buffer as ArrayBuffer);
};

it.each([
	["no length", 0],
	["a length that is too short", 800],
])(
	"saves what a recording that states %s has after a crash",
	async (_, length) => {
		const file = await record("fragmented");
		file.writeUInt32BE(length, file.indexOf("mdhd") + 20);
		await convertToMp3(file.subarray(0, file.length / 2));

		expect(await readMp3Duration()).toBeGreaterThan(1);
	},
);

it.each<[string, () => ReturnType<typeof record>, (file: Buffer) => number]>([
	["a stopped download", () => record("in-memory"), () => -4_000],
	[
		"a stopped download with its header at the end",
		() => playOnly("sound", 0.16),
		() => -4_000,
	],
	[
		"a crash before the first fragment",
		() => record("fragmented"),
		(file) => file.indexOf("moof") - 4,
	],
	[
		"a crash before any audio",
		() => record("fragmented"),
		(file) => file.indexOf("mdat") + 10,
	],
	[
		"a crash in the header of a fragment",
		() => record("fragmented"),
		(file) => file.indexOf("moof") + 10,
	],
])("says that an MP4 is incomplete after %s", async (_, read, end) => {
	const file = await read();
	await convertToMp3(file.subarray(0, end(file)));

	expect(container.textContent).toContain("The MP4 is incomplete.");
	expect(output).toBeUndefined();
});

it.each([
	["no audio track", () => readFixture("gif-6s.mp4")],
	["an empty audio track", readWithoutSamples],
])("says when an MP4 has %s", async (_, read) => {
	await convertToMp3(await read());

	expect(container.textContent).toContain(MP4_TO_MP3_NO_AUDIO_MESSAGE);
	expect(output).toBeUndefined();
});
