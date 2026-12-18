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
				return `https://example.com/thumbnail-${resolverCalls.count}.jpg`;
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

const { useThumnailQuery, VideoThumbnail } = await import(
	"@/components/VideoThumbnail"
);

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
	vi.useRealTimers();
});

const MINUTE = 60 * 1000;

function waitForFetches(count: number) {
	const done = Promise.withResolvers<void>();
	const unsubscribe = queryClient.getQueryCache().subscribe((event) => {
		if (event.query.state.dataUpdateCount >= count) done.resolve();
		if (event.query.state.status === "error")
			done.reject(event.query.state.error);
	});
	return done.promise.finally(unsubscribe);
}

// Fails at once, rather than hanging, when no refetch was started.
async function expectRefetch(refetched: Promise<void>) {
	const [query] = queryClient.getQueryCache().getAll();
	expect(
		query?.state.fetchStatus === "fetching" ||
			query?.state.dataUpdateCount === 2,
	).toBe(true);
	await act(() => refetched);
}

function renderWithClient(element: ReturnType<typeof createElement>) {
	act(() => {
		root.render(
			createElement(QueryClientProvider, { client: queryClient }, element),
		);
	});
}

async function renderThumbnail(
	videoId: Video.VideoId,
	seeded?: { url: string; signedAt: number },
) {
	const shown: (string | undefined)[] = [];
	function Thumbnail() {
		shown.push(useThumnailQuery(videoId, true, seeded).data);
		return null;
	}

	const loaded = waitForFetches(1);
	renderWithClient(createElement(Thumbnail));
	if (!seeded) await act(() => loaded);
	return { shown, loaded };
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

function leaveFor(ms: number) {
	vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
	act(() => root.render(null));
	vi.advanceTimersByTime(ms);
	vi.useRealTimers();
}

it("keeps a fresh thumbnail URL when the window regains focus", async () => {
	await renderThumbnail(Video.VideoId.make("focus-video"));
	expect(resolverCalls.count).toBe(1);

	await regainFocus();

	expect(queryClient.isFetching()).toBe(0);
	expect(resolverCalls.count).toBe(1);
});

it("re-signs a thumbnail URL on focus once it is stale", async () => {
	await renderThumbnail(Video.VideoId.make("stale-focus-video"));

	const refetched = waitForFetches(2);
	vi.spyOn(Date, "now").mockReturnValue(Date.now() + 46 * MINUTE);
	await regainFocus();
	await expectRefetch(refetched);

	expect(resolverCalls.count).toBe(2);
});

it("re-signs a mounted thumbnail before its URL expires", async () => {
	vi.useFakeTimers({
		shouldAdvanceTime: true,
		toFake: [
			"setTimeout",
			"clearTimeout",
			"setInterval",
			"clearInterval",
			"Date",
		],
	});
	await renderThumbnail(Video.VideoId.make("mounted-video"));
	expect(resolverCalls.count).toBe(1);

	const refetched = waitForFetches(2);
	vi.advanceTimersByTime(45 * MINUTE);
	await expectRefetch(refetched);

	expect(resolverCalls.count).toBe(2);
});

it("reuses an unused thumbnail URL within ten minutes", async () => {
	await renderThumbnail(Video.VideoId.make("remount-video"));
	leaveFor(6 * MINUTE);

	await renderThumbnail(Video.VideoId.make("remount-video"));

	expect(queryClient.isFetching()).toBe(0);
	expect(resolverCalls.count).toBe(1);
});

it("drops an unused thumbnail URL before it can expire", async () => {
	await renderThumbnail(Video.VideoId.make("dropped-video"));
	leaveFor(11 * MINUTE);

	const { shown } = await renderThumbnail(Video.VideoId.make("dropped-video"));

	expect(resolverCalls.count).toBe(2);
	expect(shown).not.toContain("https://example.com/thumbnail-1.jpg");
});

it("uses a fresh seeded URL without fetching", async () => {
	const { shown } = await renderThumbnail(Video.VideoId.make("seeded-video"), {
		url: "https://example.com/seeded.jpg",
		signedAt: Date.now() - 10 * MINUTE,
	});

	expect(shown).toEqual(["https://example.com/seeded.jpg"]);
	expect(queryClient.isFetching()).toBe(0);
	expect(resolverCalls.count).toBe(0);
});

it("fetches a new URL instead of showing a seeded one near expiry", async () => {
	const { shown, loaded } = await renderThumbnail(
		Video.VideoId.make("old-seed-video"),
		{
			url: "https://example.com/seeded.jpg",
			signedAt: Date.now() - 50 * MINUTE,
		},
	);
	await act(() => loaded);

	expect(resolverCalls.count).toBe(1);
	expect(shown).not.toContain("https://example.com/seeded.jpg");
});

async function renderThumbnailImage(videoId: Video.VideoId) {
	const rendered = Promise.withResolvers<HTMLImageElement>();
	const observer = new MutationObserver(() => {
		const image = container.querySelector("img");
		if (image) rendered.resolve(image);
	});
	observer.observe(container, { childList: true, subtree: true });
	renderWithClient(
		createElement(VideoThumbnail, {
			videoId,
			alt: "",
			imageStatus: "loading",
			setImageStatus: () => {},
		}),
	);
	const image = await act(() => rendered.promise);
	observer.disconnect();
	return image;
}

it("re-signs a stale thumbnail whose image fails to load", async () => {
	const image = await renderThumbnailImage(Video.VideoId.make("slept-video"));

	const refetched = waitForFetches(2);
	vi.spyOn(Date, "now").mockReturnValue(Date.now() + 70 * MINUTE);
	act(() => {
		image.dispatchEvent(new Event("error"));
	});
	await expectRefetch(refetched);

	expect(resolverCalls.count).toBe(2);
});

it("does not refetch a fresh thumbnail whose image fails to load", async () => {
	const image = await renderThumbnailImage(Video.VideoId.make("broken-video"));

	act(() => {
		image.dispatchEvent(new Event("error"));
	});

	expect(queryClient.isFetching()).toBe(0);
	expect(resolverCalls.count).toBe(1);
});
