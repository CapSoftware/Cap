// @vitest-environment jsdom

import { Blob } from "node:buffer";
import {
	act,
	createElement,
	Profiler,
	type ProfilerOnRenderCallback,
} from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Transcript } from "@/app/s/[videoId]/_components/tabs/Transcript";
import { parseTranscriptVTT } from "@/app/s/[videoId]/_components/utils/parse-transcript-vtt";
import type { VideoData } from "@/app/s/[videoId]/types";

const mocks = vi.hoisted(() => ({
	content: "",
	original: undefined as string | undefined,
	rowRenders: 0,
	userId: "owner",
	language: "original",
	translating: false,
	transcriptError: null as Error | null,
	availableTranslations: [] as { code: string; name: string }[],
	selectLanguage: vi.fn(),
	edit: vi.fn(),
	invalidate: vi.fn(),
}));

vi.mock("@cap/ui", () => ({ Button: () => null }));
vi.mock("hooks/use-retry-transcription", () => ({
	useRetryTranscription: () => ({ isPending: false, isError: false }),
}));
vi.mock("hooks/use-transcript", () => ({
	useTranscript: () => ({
		data: mocks.original ?? mocks.content,
		isLoading: false,
		error: mocks.transcriptError,
	}),
	useInvalidateTranscript: () => mocks.invalidate,
}));
vi.mock("hooks/use-live-transcript", () => ({
	useLiveTranscript: () => ({ data: null }),
}));
vi.mock("@/app/Layout/AuthContext", () => ({
	useCurrentUser: () => ({ id: mocks.userId }),
}));
vi.mock("@/app/s/[videoId]/_components/CaptionContext", () => ({
	useCaptionContext: () => ({
		selectedLanguage: mocks.language,
		setSelectedLanguage: mocks.selectLanguage,
		currentVttContent: mocks.translating ? null : mocks.content,
		isTranslating: mocks.translating,
		availableTranslations: mocks.availableTranslations,
		translatedVttContent: new Map(),
	}),
}));
vi.mock("@/actions/videos/edit-transcript", () => ({
	editTranscriptEntry: mocks.edit,
}));
vi.mock("lucide-react", async (importOriginal) => {
	const icons = await importOriginal<typeof import("lucide-react")>();
	return {
		...icons,
		Edit3: (props: Parameters<typeof icons.Edit3>[0]) => {
			mocks.rowRenders++;
			return createElement(icons.Edit3, props);
		},
	};
});

const video: VideoData = {
	id: "share-transcript" as VideoData["id"],
	owner: { id: "owner" as VideoData["owner"]["id"], isPro: true },
	orgId: "organization" as VideoData["orgId"],
	name: "One-hour recording",
	source: { type: "desktopMP4" },
	duration: 3600,
	width: 1920,
	height: 1080,
	fps: 30,
	public: true,
	isScreenshot: false,
	skipProcessing: false,
	createdAt: new Date("2026-01-01"),
	updatedAt: new Date("2026-01-01"),
	effectiveCreatedAt: new Date("2026-01-01"),
	transcriptionStatus: "COMPLETE",
	bucket: null,
	storageIntegrationId: null,
	metadata: null,
	settings: null,
	folderId: null,
	password: null,
	xStreamInfo: null,
	firstViewEmailSentAt: null,
	awsRegion: null,
	awsBucket: null,
	videoStartTime: null,
	audioStartTime: null,
	jobId: null,
	jobStatus: null,
};

function transcript(cues: number) {
	const timestamp = (seconds: number) =>
		`${new Date(seconds * 1000).toISOString().slice(11, 19)}.000`;
	return `WEBVTT\n\n${Array.from(
		{ length: cues },
		(_, i) =>
			`${i + 1}\n${timestamp(i * 3)} --> ${timestamp((i + 1) * 3)}\nCue ${i + 1}: We reviewed the recording and agreed on the next steps.\n`,
	).join("\n")}`;
}

let root: Root;
let container: HTMLDivElement;
let durations: number[];
const onSeek = vi.fn();
const onRender: ProfilerOnRenderCallback = (_id, phase, actualDuration) => {
	if (phase === "update") durations.push(actualDuration);
};

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	mocks.content = transcript(1200);
	mocks.original = undefined;
	mocks.userId = "owner";
	mocks.language = "original";
	mocks.translating = false;
	mocks.transcriptError = null;
	mocks.availableTranslations = [];
	mocks.selectLanguage.mockClear();
	mocks.rowRenders = 0;
	mocks.edit.mockResolvedValue({ success: true });
	durations = [];
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	vi.unstubAllGlobals();
});

async function render(seek = onSeek, data = video) {
	await act(async () => {
		root.render(
			createElement(
				Profiler,
				{ id: video.id, onRender },
				createElement(Transcript, { data, onSeek: seek }),
			),
		);
	});
}

function cue(index: number) {
	const button = Array.from(container.querySelectorAll("button")).find(
		(button) => button.textContent?.includes(`Cue ${index}:`),
	);
	if (!button) throw new Error(`Missing cue ${index}`);
	return button;
}

async function click(button: HTMLElement) {
	await act(async () => button.click());
}

function button(text: string) {
	const button = Array.from(container.querySelectorAll("button")).find(
		(button) => button.textContent === text,
	);
	if (!button) throw new Error(`Missing button ${text}`);
	return button;
}

async function editCue(index: number) {
	const edit = cue(index).parentElement?.querySelector<HTMLButtonElement>(
		'button[title="Edit transcript entry"]',
	);
	if (!edit) throw new Error("Missing edit button");
	await click(edit);
}

async function type(text: string) {
	const textarea = container.querySelector("textarea");
	if (!textarea) throw new Error("Missing transcript editor");
	await act(async () => {
		Object.getOwnPropertyDescriptor(
			HTMLTextAreaElement.prototype,
			"value",
		)?.set?.call(textarea, text);
		textarea.dispatchEvent(new Event("input", { bubbles: true }));
	});
}

describe("share transcript rendering", () => {
	it("keeps a focused download option open when cues refresh in the same language", async () => {
		mocks.content = transcript(2);
		await render();
		const download = container.querySelector<HTMLButtonElement>(
			'button[aria-label="Download transcript"]',
		);
		if (!download) throw new Error("Missing download button");
		await click(download);
		const captions = Array.from(container.querySelectorAll("button")).find(
			(option) => option.textContent?.includes("Captions file"),
		);
		if (!captions) throw new Error("Missing captions option");
		captions.focus();

		mocks.content = transcript(2).replace("Cue 1:", "Revised cue:");
		await render();

		expect(container.textContent).toContain("Revised cue:");
		expect(document.activeElement).toBe(captions);
	});

	it("lets a viewer select a saved translation when Original fails", async () => {
		mocks.userId = "viewer";
		mocks.language = "es";
		mocks.original = "";
		mocks.transcriptError = new Error("Original not available");
		mocks.availableTranslations = [{ code: "es", name: "Spanish" }];
		mocks.content = transcript(2).replace("Cue 1:", "Buenos días");
		await render();
		await click(button("Spanish"));
		expect(container.textContent).not.toContain("French");
		await click(button("Original"));

		mocks.language = "original";
		mocks.content = "";
		await render();
		expect(container.textContent).toContain("No transcript available");
		expect(container.textContent).not.toContain("Buenos días");

		const original = button("Original");
		expect(original.disabled).toBe(false);
		await click(original);
		await click(button("Spanish"));
		expect(mocks.selectLanguage).toHaveBeenCalledWith("es");
	});

	it("does not offer the previous language for export during translation", async () => {
		mocks.content = transcript(2);
		await render();
		const actions = container.querySelectorAll<HTMLButtonElement>(
			'button[aria-label="Copy transcript"], button[aria-label="Download transcript"]',
		);
		expect(actions).toHaveLength(2);
		const download = actions[1];
		if (!download) throw new Error("Missing download button");
		await click(download);
		expect(container.textContent).toContain("Captions file");
		mocks.language = "es";
		mocks.translating = true;
		await render();
		for (const action of actions) expect(action.disabled).toBe(true);

		mocks.language = "original";
		await render();
		for (const action of actions) expect(action.disabled).toBe(false);

		expect(container.textContent).not.toContain("Captions file");
		mocks.language = "es";
		mocks.translating = false;
		mocks.content = transcript(2).replace("Cue 1:", "Buenos días");
		await render();
		expect(container.textContent).toContain("Buenos días");
		for (const action of actions) expect(action.disabled).toBe(false);
	});

	it("clears translated cues when the original transcript is missing", async () => {
		mocks.language = "es";
		mocks.content = transcript(2).replace("Cue 1:", "Buenos días");
		await render();
		expect(container.textContent).toContain("Buenos días");
		mocks.language = "original";
		mocks.content = "";
		await render();
		expect(container.textContent).not.toContain("Buenos días");
		expect(
			container.querySelector('button[title="Edit transcript entry"]'),
		).toBeNull();
	});

	it.each(["original", "ja"])(
		"preserves cue timing and text in the %s caption download",
		async (language) => {
			mocks.language = language;
			mocks.content =
				"WEBVTT\n\n1\n00:00:01.001 --> 00:00:02.125\n日本語 café مرحبا\n\n2\n01:00:05.009 --> 01:00:10.250\nSecond cue\n\n3\n01:00:06.500 --> 01:00:07.750\nOverlapping final cue\n";
			const createObjectURL = vi
				.fn<(blob: Blob) => string>()
				.mockReturnValue("blob:transcript");
			vi.stubGlobal("Blob", Blob);
			vi.stubGlobal("URL", { createObjectURL, revokeObjectURL: vi.fn() });
			const filenames: string[] = [];
			const download = vi
				.spyOn(HTMLAnchorElement.prototype, "click")
				.mockImplementation(function (this: HTMLAnchorElement) {
					filenames.push(this.download);
				});
			await render();
			const menu = container.querySelector<HTMLButtonElement>(
				'button[aria-label="Download transcript"]',
			);
			if (!menu) throw new Error("Missing download button");
			await click(menu);
			const captions = Array.from(container.querySelectorAll("button")).find(
				(button) => button.textContent?.includes("Captions file"),
			);
			if (!captions) throw new Error("Missing captions file action");
			await click(captions);
			expect(download).toHaveBeenCalledOnce();
			const blob = createObjectURL.mock.calls[0]?.[0];
			if (!(blob instanceof Blob)) throw new Error("Missing caption blob");
			expect(blob.type).toBe("text/vtt");
			const content = await blob.text();
			expect(content).toBe(mocks.content);
			expect(filenames).toEqual([
				`transcript-${video.id}${language === "original" ? "" : `.${language}`}.vtt`,
			]);
		},
	);

	it("cancels the download confirmation timer when the transcript closes", async () => {
		vi.stubGlobal("Blob", Blob);
		vi.stubGlobal("URL", {
			createObjectURL: vi.fn().mockReturnValue("blob:transcript"),
			revokeObjectURL: vi.fn(),
		});
		vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(() => {});
		const scheduled = vi.spyOn(globalThis, "setTimeout");
		const cleared = vi.spyOn(globalThis, "clearTimeout");
		await render();
		const menu = container.querySelector<HTMLButtonElement>(
			'button[aria-label="Download transcript"]',
		);
		if (!menu) throw new Error("Missing download button");
		await click(menu);
		const captions = Array.from(container.querySelectorAll("button")).find(
			(button) => button.textContent?.includes("Captions file"),
		);
		if (!captions) throw new Error("Missing captions file action");
		await click(captions);
		const index = scheduled.mock.calls.findIndex(([, delay]) => delay === 2000);
		expect(index).toBeGreaterThanOrEqual(0);
		const confirmation = scheduled.mock.results[index]?.value;

		await act(async () => root.unmount());
		root = createRoot(container);

		expect(cleared).toHaveBeenCalledWith(confirmation);
		scheduled.mockRestore();
		cleared.mockRestore();
	});

	it("only renders the changed rows when selecting a cue in a one-hour transcript", async () => {
		await render();
		expect(mocks.rowRenders).toBe(1200);
		const rows = () =>
			Array.from(
				container.querySelectorAll('button[title="Edit transcript entry"]'),
				(button) => button.parentElement?.textContent,
			);
		const expectedRows = parseTranscriptVTT(mocks.content).map(
			(entry) => `${entry.timestamp}${entry.text}`,
		);
		expect(rows()).toEqual(expectedRows);
		mocks.rowRenders = 0;
		await click(cue(300));
		expect(onSeek).toHaveBeenLastCalledWith(897);
		expect(cue(300).parentElement?.className).toContain("bg-gray-3");
		expect(mocks.rowRenders).toBe(1);
		mocks.rowRenders = 0;
		await click(cue(600));
		expect(cue(300).parentElement?.className).not.toContain("bg-gray-3");
		expect(cue(600).parentElement?.className).toContain("bg-gray-3");
		expect(mocks.rowRenders).toBe(2);
		expect(rows()).toEqual(expectedRows);
	});

	it("does not render other rows while typing and preserves save and cancel", async () => {
		await render();
		await editCue(300);
		mocks.rowRenders = 0;
		await type("Updated cue");
		expect(container.querySelector("textarea")?.value).toBe("Updated cue");
		expect(mocks.rowRenders).toBe(0);
		await click(button("Save"));
		expect(mocks.edit).toHaveBeenCalledWith(
			video.id,
			expect.objectContaining({ id: 300, startTime: 897, endTime: 900 }),
			"Updated cue",
		);
		expect(mocks.invalidate).toHaveBeenCalledWith(video.id);
		expect(container.textContent).toContain("Updated cue");
		expect(container.querySelector("textarea")).toBeNull();
		await editCue(600);
		await type("Discarded edit");
		await click(button("Cancel"));
		expect(cue(600).textContent).toContain("We reviewed the recording");
		expect(container.textContent).not.toContain("Discarded edit");
		expect(mocks.edit).toHaveBeenCalledTimes(1);
	});

	it("keeps an unsuccessful edit open without changing the other cues", async () => {
		mocks.content = transcript(3);
		mocks.edit.mockResolvedValue({ success: false, message: "Save failed" });
		vi.spyOn(console, "error").mockImplementation(() => {});
		await render();
		await editCue(2);
		await type("Unsaved edit");
		await click(button("Save"));
		expect(container.querySelector("textarea")?.value).toBe("Unsaved edit");
		expect(button("Save").disabled).toBe(false);
		expect(cue(1).textContent).toContain("We reviewed the recording");
		expect(cue(3).textContent).toContain("We reviewed the recording");
		expect(mocks.invalidate).not.toHaveBeenCalled();
	});

	it.each(["draft", "pending save"])(
		"does not apply a %s to a replacement cue with the same number",
		async (state) => {
			mocks.content = transcript(1);
			mocks.original = mocks.content;
			await render();
			await editCue(1);
			await type("Edited greeting");
			const save = Promise.withResolvers<{ success: boolean }>();
			if (state === "pending save") {
				mocks.edit.mockReturnValueOnce(save.promise);
				await click(button("Save"));
			}

			mocks.language = "es";
			mocks.content = transcript(1).replace("Cue 1:", "Buenos días.");
			await render();
			mocks.language = "original";
			mocks.original = "";
			await render(onSeek, { ...video, transcriptionStatus: "ERROR" });
			mocks.original = transcript(1).replace("Cue 1:", "Board meeting.");
			await render();
			if (state === "pending save") {
				await act(async () => save.resolve({ success: true }));
			}

			expect(container.querySelector("textarea")).toBeNull();
			expect(container.textContent).toContain("Board meeting.");
			expect(container.textContent).not.toContain("Edited greeting");
		},
	);

	it.each([true, false])(
		"keeps a pending original edit out of a selected translation, success: %s",
		async (success) => {
			const save = Promise.withResolvers<{ success: boolean }>();
			mocks.edit.mockReturnValueOnce(save.promise);
			vi.spyOn(console, "error").mockImplementation(() => {});
			mocks.content = transcript(1);
			mocks.original = mocks.content;
			await render();
			await editCue(1);
			await type("Revised morning.");
			await click(button("Save"));

			mocks.language = "es";
			mocks.content =
				"WEBVTT\n\n1\n00:00:00.000 --> 00:00:03.000\nBuenos días.\n";
			await render();
			expect(container.querySelector("textarea")).toBeNull();
			expect(container.textContent).toContain("Buenos días.");

			await act(async () => save.resolve({ success }));
			expect(container.textContent).toContain("Buenos días.");
			expect(container.textContent).not.toContain("Revised morning.");

			mocks.language = "original";
			mocks.content = transcript(1);
			await render();
			if (success) {
				expect(container.textContent).toContain("Revised morning.");
			} else {
				expect(container.querySelector("textarea")?.value).toBe(
					"Revised morning.",
				);
			}
		},
	);

	it("refreshes cue content, language, permissions and seek callbacks", async () => {
		mocks.content = transcript(3);
		await render();
		mocks.content = mocks.content.replace("Cue 2:", "Translated Cue 2:");
		mocks.language = "fr";
		await render();
		expect(container.textContent).toContain("Translated Cue 2:");
		expect(
			container.querySelector('button[title="Edit transcript entry"]'),
		).toBeNull();
		await click(cue(1));
		expect(onSeek).toHaveBeenLastCalledWith(0);
		mocks.language = "original";
		mocks.userId = "viewer";
		await render();
		expect(
			container.querySelector('button[title="Edit transcript entry"]'),
		).toBeNull();
		mocks.userId = "owner";
		await render();
		expect(
			container.querySelectorAll('button[title="Edit transcript entry"]'),
		).toHaveLength(3);
		const updatedSeek = vi.fn();
		await render(updatedSeek);
		await click(cue(2));
		expect(updatedSeek).toHaveBeenCalledWith(3);
	});

	it("starts with the new cue's text when switching editors", async () => {
		mocks.content = transcript(3);
		await render();
		await editCue(1);
		await type("Draft for cue one");
		await editCue(2);
		expect(container.querySelector("textarea")?.value).toMatch(/^Cue 2:/);
		await click(button("Cancel"));
		expect(cue(1).textContent).toContain("We reviewed the recording");
		expect(mocks.edit).not.toHaveBeenCalled();
	});

	it.each([true, false])(
		"locks transcript editing until a pending save settles, success: %s",
		async (success) => {
			mocks.content = transcript(3);
			vi.spyOn(console, "error").mockImplementation(() => {});
			let finish!: (result: { success: boolean }) => void;
			mocks.edit.mockImplementation(
				() =>
					new Promise((resolve) => {
						finish = resolve;
					}),
			);
			await render();
			await editCue(2);
			await type("Saved after waiting");
			await click(button("Save"));
			expect(button("Save").disabled).toBe(true);
			expect(button("Cancel").disabled).toBe(true);
			expect(container.querySelector("textarea")?.disabled).toBe(true);
			await editCue(3);
			expect(container.querySelector("textarea")?.value).toBe(
				"Saved after waiting",
			);
			await act(async () => finish({ success }));
			if (success) {
				expect(container.querySelector("textarea")).toBeNull();
				expect(container.textContent).toContain("Saved after waiting");
			} else {
				expect(container.querySelector("textarea")?.value).toBe(
					"Saved after waiting",
				);
				expect(container.querySelector("textarea")?.disabled).toBe(false);
				expect(button("Save").disabled).toBe(false);
				expect(button("Cancel").disabled).toBe(false);
				await click(button("Cancel"));
			}
			await editCue(3);
			expect(container.querySelector("textarea")?.value).toMatch(/^Cue 3:/);
			expect(container.querySelector("textarea")?.disabled).toBe(false);
		},
	);

	it("keeps an empty transcript empty", async () => {
		mocks.content = "WEBVTT\n\n";
		await render();
		expect(
			container.querySelector('button[title="Edit transcript entry"]'),
		).toBeNull();
		expect(container.querySelector("textarea")).toBeNull();
		expect(mocks.rowRenders).toBe(0);
	});

	it.skipIf(!process.env.CAP_TRANSCRIPT_BENCH)(
		"profiles selection and typing with 1200 three-second cues",
		async () => {
			await render();
			const median = (values: number[]) =>
				[...values].sort((a, b) => a - b)[Math.floor(values.length / 2)];
			const selection: number[] = [];
			const typing: number[] = [];
			const selectionElapsed: number[] = [];
			const typingElapsed: number[] = [];
			for (let i = 0; i < 40; i++) {
				durations = [];
				const target = cue(i % 2 ? 300 : 600);
				const start = performance.now();
				await click(target);
				if (i >= 10) {
					selectionElapsed.push(performance.now() - start);
					selection.push(...durations);
				}
			}
			await editCue(300);
			mocks.rowRenders = 0;
			for (let i = 0; i < 40; i++) {
				durations = [];
				const start = performance.now();
				await type(`Updated cue ${i}`);
				if (i >= 10) {
					typingElapsed.push(performance.now() - start);
					typing.push(...durations);
				}
			}
			expect(selection).toHaveLength(30);
			expect(typing).toHaveLength(30);
			console.log(
				JSON.stringify({
					cues: 1200,
					samples: 30,
					selectionMedianMs: median(selection),
					typingMedianMs: median(typing),
					selectionElapsedMedianMs: median(selectionElapsed),
					typingElapsedMedianMs: median(typingElapsed),
					typingRowRenders: mocks.rowRenders,
				}),
			);
		},
		60000,
	);
});
