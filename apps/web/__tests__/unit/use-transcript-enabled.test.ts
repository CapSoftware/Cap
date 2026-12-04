// @vitest-environment jsdom

import type { Video } from "@cap/web-domain";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { useTranscript } from "hooks/use-transcript";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const getTranscript = vi.hoisted(() => vi.fn());

vi.mock("@/actions/videos/get-transcript", () => ({ getTranscript }));

const videoId = "video-id" as Video.VideoId;

let root: Root | null = null;
let container: HTMLDivElement | null = null;
let client: QueryClient;
let transcript: string | undefined;
let onTranscriptRendered: ((rendered: string | undefined) => void) | undefined;

function Consumer({
	status,
	enabled,
}: {
	status: string | null;
	enabled?: boolean;
}) {
	transcript = useTranscript(videoId, status, { enabled }).data;
	onTranscriptRendered?.(transcript);
	return null;
}

async function render(status: string | null, enabled?: boolean) {
	await act(async () =>
		root?.render(
			createElement(
				QueryClientProvider,
				{ client },
				createElement(Consumer, { status, enabled }),
			),
		),
	);
}

// Resolves once the hook renders `content`, signalled from the consumer's
// render rather than by waiting a fixed amount of time.
async function settleTranscript(content: string) {
	const settled = Promise.withResolvers<void>();
	onTranscriptRendered = (rendered) => {
		if (rendered === content) settled.resolve();
	};
	if (transcript === content) settled.resolve();
	await act(async () => {
		await settled.promise;
	});
	onTranscriptRendered = undefined;
}

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	getTranscript.mockReset();
	getTranscript.mockResolvedValue({ success: true, content: "WEBVTT fresh" });
	client = new QueryClient();
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
	transcript = undefined;
});

afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
	root = null;
	container = null;
	client.clear();
	vi.unstubAllGlobals();
});

describe("useTranscript enabled flag", () => {
	it("does not fetch while disabled", async () => {
		await render("COMPLETE", false);

		expect(getTranscript).not.toHaveBeenCalled();
		expect(transcript).toBeUndefined();
	});

	it("reuses a fresh cached transcript when the fetch gate opens", async () => {
		client.setQueryData(["transcript", videoId], "WEBVTT cached");

		await render("COMPLETE", false);
		await render("COMPLETE", true);

		expect(getTranscript).not.toHaveBeenCalled();
		expect(transcript).toBe("WEBVTT cached");
	});

	it("fetches once the gate opens when nothing is cached", async () => {
		await render("COMPLETE", false);
		await render("COMPLETE", true);
		await settleTranscript("WEBVTT fresh");

		expect(getTranscript).toHaveBeenCalledTimes(1);
		expect(transcript).toBe("WEBVTT fresh");
	});

	it("still refetches when the transcription status becomes complete", async () => {
		client.setQueryData(["transcript", videoId], "WEBVTT stale");

		await render("PROCESSING");
		await render("COMPLETE");
		await settleTranscript("WEBVTT fresh");

		expect(getTranscript).toHaveBeenCalledTimes(1);
		expect(transcript).toBe("WEBVTT fresh");
	});
});
