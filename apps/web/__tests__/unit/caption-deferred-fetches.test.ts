// @vitest-environment jsdom

import type { Video } from "@cap/web-domain";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
	CaptionProvider,
	useCaptionContext,
} from "@/app/s/[videoId]/_components/CaptionContext";

const getAvailableTranslations = vi.hoisted(() => vi.fn());
const translateTranscript = vi.hoisted(() => vi.fn());

vi.mock("@/actions/videos/get-available-translations", () => ({
	getAvailableTranslations,
}));

vi.mock("@/actions/videos/translate-transcript", () => ({
	translateTranscript,
}));

let root: Root | null = null;
let container: HTMLDivElement | null = null;
let captions: ReturnType<typeof useCaptionContext>;

function Consumer() {
	captions = useCaptionContext();
	return null;
}

async function renderProvider() {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	getAvailableTranslations.mockImplementation(async () => ({
		hasOriginal: true,
		translations: [],
	}));
	const client = new QueryClient({
		defaultOptions: { queries: { retry: false } },
	});
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
	await act(async () =>
		root?.render(
			createElement(
				QueryClientProvider,
				{ client },
				createElement(
					CaptionProvider,
					{
						videoId: "video-id" as Video.VideoId,
						transcriptionStatus: "COMPLETE",
					} as Parameters<typeof CaptionProvider>[0],
					createElement(Consumer),
				),
			),
		),
	);
}

afterEach(async () => {
	if (root) {
		await act(async () => root?.unmount());
	}
	root = null;
	container?.remove();
	container = null;
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

describe("deferred caption fetches", () => {
	it("defers available translations until the fallback idle delay", async () => {
		vi.useFakeTimers();
		await renderProvider();

		expect(getAvailableTranslations).not.toHaveBeenCalled();
		await act(async () => {
			await vi.advanceTimersByTimeAsync(999);
		});
		expect(getAvailableTranslations).not.toHaveBeenCalled();

		await act(async () => {
			await vi.advanceTimersByTimeAsync(1);
		});
		expect(getAvailableTranslations).toHaveBeenCalledTimes(1);
		expect(getAvailableTranslations).toHaveBeenCalledWith("video-id");
	});

	it("uses requestIdleCallback when the browser provides it", async () => {
		vi.useFakeTimers();
		let idleCallback: (() => void) | undefined;
		const requestIdleCallback = vi.fn((callback: () => void) => {
			idleCallback = callback;
			return 7;
		});
		vi.stubGlobal("requestIdleCallback", requestIdleCallback);
		vi.stubGlobal("cancelIdleCallback", vi.fn());
		await renderProvider();

		expect(requestIdleCallback).toHaveBeenCalledOnce();
		expect(getAvailableTranslations).not.toHaveBeenCalled();
		await act(async () => idleCallback?.());
		expect(getAvailableTranslations).toHaveBeenCalledTimes(1);

		await act(async () => {
			await vi.advanceTimersByTimeAsync(2_000);
		});
		expect(getAvailableTranslations).toHaveBeenCalledTimes(1);
	});

	it("starts available translation fetches as soon as captions are marked ready", async () => {
		vi.useFakeTimers();
		await renderProvider();

		expect(captions.captionFetchesReady).toBe(false);
		await act(async () => captions.markCaptionFetchesReady());

		expect(captions.captionFetchesReady).toBe(true);
		expect(getAvailableTranslations).toHaveBeenCalledTimes(1);
	});

	it("does not delay an explicitly requested translation behind idle time", async () => {
		vi.useFakeTimers();
		translateTranscript.mockResolvedValue({
			success: true,
			translatedVtt: "WEBVTT",
		});
		await renderProvider();

		let translated: string | null | undefined;
		await act(async () => {
			translated = await captions.requestTranslation("es");
		});

		expect(translated).toBe("WEBVTT");
		expect(translateTranscript).toHaveBeenCalledWith("video-id", "es");
		expect(getAvailableTranslations).not.toHaveBeenCalled();
	});
});
