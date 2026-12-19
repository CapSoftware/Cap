// @vitest-environment jsdom

import {
	act,
	type ComponentProps,
	createElement,
	type ReactNode,
	type Ref,
} from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { Share } from "@/app/s/[videoId]/Share";

const reactQueryMock = vi.hoisted(() => ({
	useQuery: vi.fn((_options: unknown) => ({ data: undefined })),
}));

vi.mock("motion/react", async () => {
	const { createElement } = await import("react");
	type MotionProps = Record<string, unknown> & { children?: ReactNode };
	const host =
		(tag: string) =>
		(props: MotionProps): ReactNode => {
			const { children, ...rest } = props;
			for (const key of [
				"layout",
				"layoutId",
				"initial",
				"animate",
				"exit",
				"transition",
				"onLayoutAnimationStart",
				"onLayoutAnimationComplete",
				"layoutDependency",
			]) {
				delete rest[key];
			}
			return createElement(tag, rest, children);
		};
	return {
		AnimatePresence: ({ children }: { children?: ReactNode }) => children,
		useReducedMotion: () => false,
		motion: { div: host("div"), span: host("span") },
	};
});

vi.mock("next/dynamic", async () => {
	const { createElement } = await import("react");
	return {
		default: () => () => createElement("div", { "data-timeline-view": "" }),
	};
});

vi.mock("next/image", async () => {
	const { createElement } = await import("react");
	return {
		default: ({ alt }: { alt?: string }) => createElement("img", { alt }),
	};
});

vi.mock("next/navigation", () => ({
	useSearchParams: () => new URLSearchParams(window.location.search),
	useRouter: () => ({ refresh: () => undefined }),
}));

vi.mock("@tanstack/react-query", () => ({
	useQuery: reactQueryMock.useQuery,
}));

vi.mock("@/actions/videos/get-status", () => ({
	getVideoStatus: async () => ({}),
}));

vi.mock("@/app/(org)/dashboard/_components/Navbar/server", () => ({
	updateActiveOrganization: vi.fn(),
}));

vi.mock("@/app/s/[videoId]/_components/CaptionContext", () => ({
	CaptionProvider: ({ children }: { children?: ReactNode }) => children,
}));

vi.mock("@/app/s/[videoId]/_components/ShareVideo", async () => {
	const { createElement } = await import("react");
	return {
		ShareVideo: ({ ref }: { ref?: Ref<HTMLVideoElement> }) =>
			createElement("video", { ref, "data-share-video": "" }),
	};
});

vi.mock("@/app/s/[videoId]/_components/Sidebar", async () => {
	const { createElement } = await import("react");
	return {
		Sidebar: () => createElement("div", { "data-sidebar": "" }),
	};
});

vi.mock("@/app/s/[videoId]/_components/Toolbar", async () => {
	const { createElement } = await import("react");
	return { Toolbar: () => createElement("div", { "data-toolbar": "" }) };
});

vi.mock("@/app/s/[videoId]/_components/SummaryChapters", async () => {
	const { createElement } = await import("react");
	return { default: () => createElement("div", { "data-summary": "" }) };
});

type ShareComponentProps = ComponentProps<typeof Share>;
type QueryOptions = {
	enabled?: boolean;
	initialDataUpdatedAt?: number;
	staleTime?: number;
	refetchInterval?: (query: {
		state: { data?: unknown; error?: unknown };
	}) => number | false;
};

const createProps = (
	overrides: Partial<ShareComponentProps> = {},
): ShareComponentProps => ({
	data: {
		id: "video-id",
		name: "Test video",
		orgId: "org-id",
		owner: { id: "owner-id", isPro: false },
		duration: 60,
		metadata: null,
		createdAt: new Date(),
		isScreenshot: false,
		transcriptionStatus: "PROCESSING",
		source: { type: "desktopMP4" },
		orgSettings: null,
	} as unknown as ShareComponentProps["data"],
	comments: [],
	views: 0,
	customDomain: null,
	domainVerified: false,
	viewerId: "owner-id",
	isEditProcessing: false,
	aiGenerationAvailable: true,
	transcriptionGenerationAvailable: true,
	...overrides,
});

const renderShare = async (props: ShareComponentProps) => {
	const container = document.createElement("div");
	document.body.append(container);
	const root = createRoot(container);
	await act(async () => {
		root.render(createElement(Share, props));
	});
	return { container, root };
};

const latestQueryOptions = () =>
	reactQueryMock.useQuery.mock.calls.at(-1)?.[0] as QueryOptions;

describe("share video status polling", () => {
	beforeAll(() => {
		(
			globalThis as typeof globalThis & {
				IS_REACT_ACT_ENVIRONMENT?: boolean;
			}
		).IS_REACT_ACT_ENVIRONMENT = true;
	});

	afterEach(() => {
		vi.useRealTimers();
		reactQueryMock.useQuery.mockClear();
		document.body.replaceChildren();
	});

	it("keeps a terminal status fresh so enabling the query does not refetch it", async () => {
		const { container, root } = await renderShare(
			createProps({
				data: {
					...createProps().data,
					transcriptionStatus: "COMPLETE",
				} as ShareComponentProps["data"],
				initialAiData: { aiGenerationStatus: "COMPLETE" },
			}),
		);

		expect(latestQueryOptions().enabled).toBe(false);

		await act(async () => {
			container.querySelector("video")?.dispatchEvent(new Event("canplay"));
		});

		const options = latestQueryOptions();
		// Enabled so invalidations (transcript retry) still refetch, but the
		// server-rendered status is fresh and terminal, so nothing fires.
		expect(options.enabled).toBe(true);
		expect(options.initialDataUpdatedAt).toEqual(expect.any(Number));
		expect(options.staleTime).toBeGreaterThanOrEqual(30_000);
		if (!options.refetchInterval) throw new Error("Missing refetchInterval");
		expect(
			options.refetchInterval({
				state: {
					data: {
						transcriptionStatus: "COMPLETE",
						aiGenerationStatus: "COMPLETE",
						summary: "done",
						chapters: null,
					},
				},
			}),
		).toBe(false);
		await act(async () => root.unmount());
	});

	it("starts polling after a fallback delay when the player never becomes ready", async () => {
		vi.useFakeTimers();
		const { root } = await renderShare(createProps());

		expect(latestQueryOptions().enabled).toBe(false);

		await act(async () => {
			vi.advanceTimersByTime(4_999);
		});
		expect(latestQueryOptions().enabled).toBe(false);

		await act(async () => {
			vi.advanceTimersByTime(1);
		});
		expect(latestQueryOptions().enabled).toBe(true);

		await act(async () => root.unmount());
	});

	it("waits for the player before enabling polling and backs off over time", async () => {
		vi.useFakeTimers();
		vi.setSystemTime(0);
		const { container, root } = await renderShare(createProps());

		expect(latestQueryOptions().enabled).toBe(false);

		await act(async () => {
			container.querySelector("video")?.dispatchEvent(new Event("canplay"));
		});

		const options = latestQueryOptions();
		expect(options.enabled).toBe(true);
		if (!options.refetchInterval) throw new Error("Missing refetchInterval");

		const processingStatus = {
			transcriptionStatus: "PROCESSING",
			aiGenerationStatus: null,
			summary: null,
			chapters: null,
		};
		const query = { state: { data: processingStatus } };

		vi.setSystemTime(10_000);
		expect(options.refetchInterval(query)).toBe(2_000);
		vi.setSystemTime(31_000);
		expect(options.refetchInterval(query)).toBe(5_000);
		vi.setSystemTime(121_000);
		expect(options.refetchInterval(query)).toBe(10_000);
		expect(
			options.refetchInterval({
				state: {
					data: {
						...processingStatus,
						transcriptionStatus: "COMPLETE",
						aiGenerationStatus: "COMPLETE",
					},
				},
			}),
		).toBe(false);

		await act(async () => root.unmount());
	});
});
