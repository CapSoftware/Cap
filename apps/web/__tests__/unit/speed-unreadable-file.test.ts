// @vitest-environment jsdom

import { act, type ButtonHTMLAttributes, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { trackEvent } from "@/app/utils/analytics";
import { SpeedController } from "@/components/tools/SpeedController";

vi.mock("@cap/ui", () => ({
	Button: (props: ButtonHTMLAttributes<HTMLButtonElement>) =>
		createElement("button", { ...props, type: "button" }),
}));
vi.mock("@/app/utils/analytics", () => ({ trackEvent: vi.fn() }));

const LOST = "This video can't be read any more. Choose it again.";
const LOST_ON_ANDROID =
	"Chrome couldn't read this video from your phone. Choose it again from your files.";
const FORMAT = "This browser can't open this video's format.";
const ANDROID =
	"Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Mobile Safari/537.36";

let root: Root;
let container: HTMLDivElement;
let videos: HTMLVideoElement[];
let urls: typeof URL;

beforeEach(async () => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	vi.stubGlobal("MediaRecorder", { isTypeSupported: () => true });
	vi.spyOn(console, "log").mockImplementation(() => {});
	vi.spyOn(console, "error").mockImplementation(() => {});
	vi.mocked(trackEvent).mockClear();
	urls = URL;
	vi.stubGlobal(
		"URL",
		class extends urls {
			static createObjectURL = () => "blob:film";
			static revokeObjectURL = () => {};
		},
	);
	videos = [];
	const create = document.createElement.bind(document);
	vi.spyOn(document, "createElement").mockImplementation((tag, options) => {
		const element = create(tag, options);
		if (element instanceof HTMLVideoElement) videos.push(element);
		return element;
	});
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
	await act(async () => root.render(createElement(SpeedController)));
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
});

const readable = async () => new ArrayBuffer(16);
const fails = (name: string) => async () => {
	throw new DOMException("", name);
};

function film(
	reads: (() => Promise<ArrayBuffer>)[],
	{ name = "clip.mp4", type = "video/mp4" } = {},
) {
	const file = new File(["video"], name, { type });
	const slice = vi.fn(() => {
		const read = reads.shift();
		if (!read) throw new Error("Unexpected read");
		return { arrayBuffer: read } as unknown as Blob;
	});
	file.slice = slice;
	return { file, slice };
}

const inputs = () => [
	...container.querySelectorAll<HTMLInputElement>("input[type=file]"),
];
const button = (text: string) =>
	[...container.querySelectorAll("button")].find((item) =>
		item.textContent?.includes(text),
	);

async function choose(file: File, input = inputs()[0]) {
	if (!input) throw new Error("Missing input");
	Object.defineProperty(input, "files", { configurable: true, value: [file] });
	await act(async () =>
		input.dispatchEvent(new Event("change", { bubbles: true })),
	);
}

const openPreview = () =>
	act(async () => {
		const preview = videos.findLast((video) => video.preload === "metadata");
		if (!preview) throw new Error("Missing preview");
		Object.defineProperties(preview, {
			duration: { value: 12 },
			videoWidth: { value: 640 },
			videoHeight: { value: 360 },
		});
		preview.dispatchEvent(new Event("loadedmetadata"));
	});

async function failToLoad(message: string) {
	await act(async () => button("Speed Up Video")?.click());
	const video = videos.at(-1);
	if (!video) throw new Error("Missing video");
	Object.defineProperty(video, "error", { value: { code: 4, message } });
	await act(async () => video.dispatchEvent(new Event("error")));
}

const sent = (event: string) =>
	vi
		.mocked(trackEvent)
		.mock.calls.filter(([name]) => name === `speed_controller_${event}`)
		.map(([, properties]) => properties);

it.each(["NotReadableError", "NotFoundError", "AbortError"])(
	"asks for the film again when its first bytes give %s",
	async (name) => {
		const reset = vi.spyOn(inputs()[0] as HTMLInputElement, "value", "set");
		await choose(film([fails(name)]).file);
		expect(container.textContent).toContain(LOST);
		expect(button("Speed Up Video")).toBeUndefined();
		expect(button("Choose from files")).toBeUndefined();
		expect(reset).toHaveBeenCalledWith("");
		expect(sent("file_unreadable")).toEqual([
			expect.objectContaining({ fileReadWhenChosen: name }),
		]);

		await choose(film([readable]).file);
		expect(container.textContent).not.toContain(LOST);
		expect(button("Speed Up Video")).toBeDefined();
	},
);

it("asks for the film again when it can't be read later", async () => {
	await choose(film([readable, fails("NotReadableError")]).file);
	await openPreview();
	await failToLoad("MEDIA_ELEMENT_ERROR: Format error");
	expect(container.textContent).toContain(LOST);
	expect(container.textContent).not.toContain(FORMAT);
	expect(button("Speed Up Video")).toBeUndefined();
	expect(sent("action_failed")).toEqual([
		expect.objectContaining({
			fileReadWhenChosen: "ok",
			fileRead: "NotReadableError",
			previewOpened: true,
			mediaErrorCode: 4,
		}),
	]);
});

it("keeps the format message for a film it can read", async () => {
	await choose(film([readable, readable]).file);
	await failToLoad("DEMUXER_ERROR_NO_SUPPORTED_STREAMS");
	expect(container.textContent).toContain(FORMAT);
	expect(container.textContent).not.toContain(LOST);
	expect(button("Speed Up Video")).toBeDefined();
	expect(sent("action_failed")).toEqual([
		expect.objectContaining({ fileRead: "ok" }),
	]);
});

it("shows the format message when the second read never ends", async () => {
	await choose(film([readable, () => new Promise(() => {})]).file);
	vi.useFakeTimers();
	try {
		await failToLoad("MEDIA_ELEMENT_ERROR: Format error");
		await act(async () => vi.advanceTimersByTimeAsync(2_000));
	} finally {
		vi.useRealTimers();
	}
	expect(container.textContent).toContain(FORMAT);
	expect(button("Speed Up Video")?.disabled).toBe(false);
	expect(sent("action_failed")).toEqual([
		expect.objectContaining({ fileRead: "timeout" }),
	]);
});

it("still notices a first read that fails after a while", async () => {
	vi.useFakeTimers();
	try {
		const late = Promise.withResolvers<ArrayBuffer>();
		await choose(film([() => late.promise]).file);
		await act(async () => vi.advanceTimersByTimeAsync(20_000));
		expect(button("Speed Up Video")?.disabled).toBe(false);
		await act(async () =>
			late.reject(new DOMException("", "NotReadableError")),
		);
	} finally {
		vi.useRealTimers();
	}
	expect(container.textContent).toContain(LOST);
	expect(button("Speed Up Video")).toBeUndefined();
});

it("reads 16 bytes of a normal film and waits for nothing", async () => {
	const { file, slice } = film([() => new Promise(() => {})]);
	await choose(file);
	await openPreview();
	expect(container.textContent).toContain("Duration: 0:12");
	expect(button("Speed Up Video")?.disabled).toBe(false);
	expect(slice.mock.calls).toEqual([[0, 16]]);
	expect(inputs()).toHaveLength(1);
	expect(sent("file_unreadable")).toEqual([]);
});

it.each([
	["another film is chosen", "second.mp4"],
	["processing has failed", FORMAT],
	["a reset", "Drag and drop your video file here"],
])("ignores a first read that fails late, after %s", async (after, shown) => {
	const late = Promise.withResolvers<ArrayBuffer>();
	await choose(film([() => late.promise, readable]).file);
	if (shown === "second.mp4")
		await choose(film([readable], { name: shown }).file);
	else if (shown === FORMAT) await failToLoad("no supported streams");
	else await act(async () => button("Reset")?.click());
	await act(async () => late.reject(new DOMException("", "NotReadableError")));
	expect(container.textContent).toContain(shown);
	expect(container.textContent).not.toContain(LOST);
	expect(sent("file_unreadable"), after).toEqual([]);
});

describe("on Android", () => {
	beforeEach(() => {
		vi.spyOn(navigator, "userAgent", "get").mockReturnValue(ANDROID);
	});

	it("offers the files after a film can't be read", async () => {
		await choose(film([fails("NotReadableError")]).file);
		expect(container.textContent).toContain(LOST_ON_ANDROID);
		const files = inputs()[1];
		if (!files) throw new Error("Missing files input");
		expect(files.hasAttribute("accept")).toBe(false);
		const open = vi.spyOn(files, "click");
		await act(async () => button("Choose from files")?.click());
		expect(open).toHaveBeenCalledOnce();

		await choose(
			new File(["text"], "notes.txt", { type: "text/plain" }),
			files,
		);
		expect(container.textContent).toContain(
			"Please select a valid video file.",
		);
		const reset = vi.spyOn(files, "value", "set");
		await act(async () => button("Choose from files")?.click());
		expect(reset).toHaveBeenCalledWith("");

		await choose(film([readable], { type: "" }).file, files);
		expect(container.textContent).toContain("clip.mp4");
		expect(button("Speed Up Video")).toBeDefined();
		expect(button("Choose from files")).toBeUndefined();
		expect(inputs()).toHaveLength(1);
		expect(sent("file_selected")).toEqual([
			expect.objectContaining({ picker: "photos" }),
			expect.objectContaining({ picker: "files" }),
		]);
	});

	it("doesn't name Chrome in another browser", async () => {
		vi.spyOn(navigator, "userAgent", "get").mockReturnValue(
			"Mozilla/5.0 (Android 16; Mobile; rv:159.0) Gecko/159.0 Firefox/159.0",
		);
		await choose(film([fails("NotReadableError")]).file);
		expect(container.textContent).toContain(
			"Your browser couldn't read this video from your phone.",
		);
	});
});
