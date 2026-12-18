// @vitest-environment jsdom

import { Video } from "@cap/web-domain";
import {
	focusManager,
	QueryClient,
	QueryClientProvider,
} from "@tanstack/react-query";
import { Effect, Layer, ManagedRuntime, RequestResolver } from "effect";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ThumbnailRequest } from "@/lib/Requests/ThumbnailRequest";

const resolverCalls = vi.hoisted(() => ({ count: 0 }));

vi.mock("@cap/ui", async () => ({
	...(await import("../../../../packages/ui/src/components/LogoSpinner")),
}));
vi.mock("@/lib/EffectRuntime", async () => {
	const { makeUseEffectQuery } = await import("@/lib/effect-react-query");
	const resolver = RequestResolver.fromEffect(
		(_request: ThumbnailRequest.ThumbnailRequest) =>
			Effect.sync(() => {
				resolverCalls.count += 1;
				return "https://example.com/thumbnail.jpg";
			}),
	);
	const runtime = ManagedRuntime.make(
		Layer.succeed(
			ThumbnailRequest.DataLoaderResolver,
			resolver as unknown as ThumbnailRequest.DataLoaderResolver,
		),
	);
	return { useEffectQuery: makeUseEffectQuery(() => runtime) };
});

const { useThumnailQuery } = await import("@/components/VideoThumbnail");

let root: Root;
let container: HTMLDivElement;
let queryClient: QueryClient;

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	resolverCalls.count = 0;
	queryClient = new QueryClient();
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(() => {
	act(() => root.unmount());
	container.remove();
	queryClient.clear();
	focusManager.setFocused(undefined);
	vi.unstubAllGlobals();
	vi.restoreAllMocks();
});

function waitForFetches(count: number) {
	const done = Promise.withResolvers<void>();
	const unsubscribe = queryClient.getQueryCache().subscribe((event) => {
		if (event.query.state.dataUpdateCount >= count) done.resolve();
		if (event.query.state.status === "error")
			done.reject(event.query.state.error);
	});
	return done.promise.finally(unsubscribe);
}

async function renderThumbnail(videoId: Video.VideoId) {
	function Thumbnail() {
		useThumnailQuery(videoId);
		return null;
	}

	const loaded = waitForFetches(1);
	act(() => {
		root.render(
			createElement(
				QueryClientProvider,
				{ client: queryClient },
				createElement(Thumbnail),
			),
		);
	});
	await act(() => loaded);
}

async function regainFocus() {
	const focusHandled = Promise.withResolvers<void>();
	// QueryClient refetches on focus after awaiting resumePausedMutations, so a
	// later listener that awaits the same call runs after that refetch starts.
	const unsubscribe = focusManager.subscribe(async (focused) => {
		if (!focused) return;
		await queryClient.resumePausedMutations();
		focusHandled.resolve();
	});
	await act(async () => {
		focusManager.setFocused(false);
		focusManager.setFocused(true);
		await focusHandled.promise;
	});
	unsubscribe();
}

it("keeps a fresh thumbnail URL when the window regains focus", async () => {
	await renderThumbnail(Video.VideoId.make("focus-video"));
	expect(resolverCalls.count).toBe(1);

	await regainFocus();

	expect(queryClient.isFetching()).toBe(0);
	expect(resolverCalls.count).toBe(1);
});

it("re-signs a thumbnail URL on focus before it expires", async () => {
	await renderThumbnail(Video.VideoId.make("expiring-video"));
	expect(resolverCalls.count).toBe(1);

	const refetched = waitForFetches(2);
	vi.spyOn(Date, "now").mockReturnValue(Date.now() + 51 * 60 * 1000);
	await regainFocus();
	await act(() => refetched);

	expect(resolverCalls.count).toBe(2);
});

it("keeps a thumbnail URL cached after its page unmounts", async () => {
	await renderThumbnail(Video.VideoId.make("remount-video"));
	expect(resolverCalls.count).toBe(1);

	vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
	act(() => root.render(null));
	vi.advanceTimersByTime(6 * 60 * 1000);
	vi.useRealTimers();

	await renderThumbnail(Video.VideoId.make("remount-video"));

	expect(queryClient.isFetching()).toBe(0);
	expect(resolverCalls.count).toBe(1);
});
