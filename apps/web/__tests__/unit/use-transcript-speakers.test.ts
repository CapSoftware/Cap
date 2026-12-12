// @vitest-environment jsdom

import {
	notifyManager,
	QueryClient,
	QueryClientProvider,
} from "@tanstack/react-query";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	getTranscriptSpeakers: vi.fn(),
}));

vi.mock("@/actions/videos/get-transcript-speakers", () => ({
	getTranscriptSpeakers: mocks.getTranscriptSpeakers,
}));

import { useTranscriptSpeakers } from "hooks/use-transcript-speakers";

notifyManager.setScheduler((callback) => callback());

const first = { speakers: ["A", "B"], turns: [], names: { A: "Ada" } };
const second = { speakers: ["A", "B"], turns: [], names: {} };

let root: Root;
let container: HTMLDivElement;
let queryClient: QueryClient;
let latest: unknown;

function Probe({ status }: { status: string | null }) {
	latest = useTranscriptSpeakers("video-1" as never, status).data;
	return null;
}

async function render(status: string | null, response?: unknown) {
	const deferred = Promise.withResolvers<unknown>();
	if (response !== undefined) {
		mocks.getTranscriptSpeakers.mockReturnValueOnce(deferred.promise);
	}
	await act(async () => {
		root.render(
			createElement(
				QueryClientProvider,
				{ client: queryClient },
				createElement(Probe, { status }),
			),
		);
	});
	if (response !== undefined) {
		await act(async () => {
			deferred.resolve(response);
			await deferred.promise;
		});
	}
}

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	queryClient = new QueryClient();
	latest = undefined;
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	queryClient.clear();
	vi.unstubAllGlobals();
});

describe("useTranscriptSpeakers", () => {
	it("refetches speakers when a retranscription completes", async () => {
		await render("COMPLETE", first);
		expect(latest).toEqual(first);

		await render("PROCESSING");
		await render("COMPLETE", second);

		expect(mocks.getTranscriptSpeakers).toHaveBeenCalledTimes(2);
		expect(latest).toEqual(second);
	});
});
