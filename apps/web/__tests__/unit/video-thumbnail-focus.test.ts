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
});

it("keeps an unseeded thumbnail URL when the window regains focus", async () => {
	const videoId = Video.VideoId.make("focus-video");
	const loaded = Promise.withResolvers<void>();
	const unsubscribe = queryClient.getQueryCache().subscribe((event) => {
		if (event.query.state.status === "success") loaded.resolve();
		if (event.query.state.status === "error")
			loaded.reject(event.query.state.error);
	});

	function Thumbnail() {
		useThumnailQuery(videoId);
		return null;
	}

	act(() => {
		root.render(
			createElement(
				QueryClientProvider,
				{ client: queryClient },
				createElement(Thumbnail),
			),
		);
	});
	await act(() => loaded.promise);
	unsubscribe();
	expect(resolverCalls.count).toBe(1);

	const focusHandled = Promise.withResolvers<void>();
	// QueryClient refetches on focus after awaiting resumePausedMutations, so a
	// later listener that awaits the same call runs after that refetch starts.
	const unsubscribeFocus = focusManager.subscribe(async (focused) => {
		if (!focused) return;
		await queryClient.resumePausedMutations();
		focusHandled.resolve();
	});
	await act(async () => {
		focusManager.setFocused(false);
		focusManager.setFocused(true);
		await focusHandled.promise;
	});
	unsubscribeFocus();

	expect(queryClient.isFetching()).toBe(0);
	expect(resolverCalls.count).toBe(1);
});
