// @vitest-environment jsdom

import {
	act,
	type ComponentProps,
	createElement,
	type ReactNode,
	type Ref,
} from "react";
import { createRoot } from "react-dom/client";
import {
	afterAll,
	afterEach,
	beforeAll,
	describe,
	expect,
	it,
	vi,
} from "vitest";
import { Share } from "@/app/s/[videoId]/Share";

vi.mock("motion/react", async () => {
	const { createElement } = await import("react");
	type MotionProps = Record<string, unknown> & { children?: ReactNode };
	const strip = (props: MotionProps) => {
		const {
			layout: _layout,
			layoutId: _layoutId,
			initial: _initial,
			animate: _animate,
			exit: _exit,
			transition: _transition,
			onLayoutAnimationStart: _onLayoutAnimationStart,
			onLayoutAnimationComplete: _onLayoutAnimationComplete,
			children,
			...rest
		} = props;
		return { children, rest };
	};
	const host =
		(tag: string) =>
		(props: MotionProps): ReactNode => {
			const { children, rest } = strip(props);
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
	useQuery: ({ initialData }: { initialData: object }) => ({
		data: initialData,
	}),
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
		Sidebar: ({
			onCollapse,
			visibleTabs,
		}: {
			onCollapse?: () => void;
			visibleTabs: { id: string }[];
		}) =>
			createElement(
				"div",
				{
					"data-sidebar": "",
					"data-comments": visibleTabs.some((tab) => tab.id === "activity")
						? "on"
						: "off",
				},
				createElement(
					"button",
					{ type: "button", onClick: onCollapse },
					"Hide sidebar",
				),
			),
	};
});

vi.mock("@/components/Tooltip", () => ({
	Tooltip: ({ children }: { children?: ReactNode }) => children,
}));

vi.mock("@/app/s/[videoId]/_components/Toolbar", async () => {
	const { createElement } = await import("react");
	return { Toolbar: () => createElement("div", { "data-toolbar": "" }) };
});

vi.mock("@/app/s/[videoId]/_components/SummaryChapters", async () => {
	const { createElement } = await import("react");
	return { default: () => createElement("div", { "data-summary": "" }) };
});

const actEnvironment = globalThis as typeof globalThis & {
	IS_REACT_ACT_ENVIRONMENT?: boolean;
};

type ShareComponentProps = ComponentProps<typeof Share>;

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
		transcriptionStatus: null,
		source: { type: "desktopMP4" },
		orgSettings: null,
	} as unknown as ShareComponentProps["data"],
	comments: [],
	customDomain: null,
	domainVerified: false,
	// Matching the owner short-circuits the view-tracking beacon, which has no
	// business firing from a layout test.
	viewerId: "owner-id",
	isEditProcessing: false,
	aiGenerationAvailable: false,
	transcriptionGenerationAvailable: false,
	...overrides,
});

const findButton = (container: HTMLElement, label: string) =>
	Array.from(container.querySelectorAll("button")).find((button) =>
		button.textContent?.endsWith(label),
	);

/** The stage wrapper is three levels above the `<video>`: player -> inset box -> card -> stage. */
const stageOf = (video: Element | null) =>
	video?.parentElement?.parentElement?.parentElement ?? null;

describe("Share", () => {
	beforeAll(() => {
		actEnvironment.IS_REACT_ACT_ENVIRONMENT = true;
	});

	afterEach(() => {
		vi.useRealTimers();
		document.body.replaceChildren();
		window.localStorage.clear();
		window.history.replaceState(window.history.state, "", "/s/video-id");
	});

	afterAll(() => {
		delete actEnvironment.IS_REACT_ACT_ENVIRONMENT;
	});

	it.each(["loadedmetadata", "canplay"])(
		"seeks a timestamp link when %s arrives after five seconds",
		async (readyEvent) => {
			vi.useFakeTimers();
			window.history.replaceState(null, "", "/s/video-id?t=42");
			const container = document.createElement("div");
			document.body.append(container);
			const root = createRoot(container);

			try {
				await act(async () => {
					root.render(createElement(Share, createProps()));
				});

				const video = container.querySelector("video");
				if (!video) throw new Error("Share video did not mount");
				expect(video.currentTime).toBe(0);

				await act(async () => {
					vi.advanceTimersByTime(5000);
					Object.defineProperty(video, "duration", { value: 60 });
					video.dispatchEvent(new Event(readyEvent));
				});

				expect(video.currentTime).toBe(42);
				video.currentTime = 50;
				video.dispatchEvent(new Event("loadedmetadata"));
				video.dispatchEvent(new Event("canplay"));
				expect(video.currentTime).toBe(50);
			} finally {
				await act(async () => root.unmount());
			}
		},
	);

	it("keeps the sidebar open after mounting with an old collapsed preference", async () => {
		window.localStorage.setItem("cap_share_rail_collapsed", "true");
		const container = document.createElement("div");
		document.body.append(container);
		const root = createRoot(container);

		await act(async () => {
			root.render(createElement(Share, createProps()));
		});

		expect(container.querySelector("aside")?.classList.contains("lg:w-0")).toBe(
			false,
		);
		expect(
			container
				.querySelector("aside > div")
				?.classList.contains("lg:invisible"),
		).toBe(false);
		expect(findButton(container, "Show sidebar")).toBeUndefined();

		await act(async () => {
			root.unmount();
		});
	});

	it("preserves the sidebar and player while collapsing, without persisting to another visit", async () => {
		const container = document.createElement("div");
		document.body.append(container);
		let root = createRoot(container);

		await act(async () => {
			root.render(createElement(Share, createProps()));
		});

		const sidebar = container.querySelector("[data-sidebar]");
		const video = container.querySelector("[data-share-video]");
		expect(sidebar).not.toBeNull();
		expect(video).not.toBeNull();

		await act(async () => {
			findButton(container, "Hide sidebar")?.click();
		});

		expect(container.querySelector("aside")?.classList.contains("lg:w-0")).toBe(
			true,
		);
		expect(
			container
				.querySelector("aside > div")
				?.classList.contains("lg:invisible"),
		).toBe(true);
		expect(container.querySelector("[data-sidebar]")).toBe(sidebar);
		expect(container.querySelector("[data-share-video]")).toBe(video);
		const reopen = findButton(container, "Show sidebar");
		expect(reopen).toBeDefined();
		expect(reopen?.getAttribute("aria-controls")).toBe(
			container.querySelector("aside")?.id,
		);
		expect(reopen?.getAttribute("aria-expanded")).toBe("false");
		expect(window.localStorage.getItem("cap_share_rail_collapsed")).toBeNull();

		await act(async () => {
			reopen?.click();
		});

		expect(container.querySelector("aside")?.classList.contains("lg:w-0")).toBe(
			false,
		);
		expect(container.querySelector("[data-sidebar]")).toBe(sidebar);
		expect(container.querySelector("[data-share-video]")).toBe(video);

		await act(async () => {
			findButton(container, "Hide sidebar")?.click();
		});
		await act(async () => {
			root.unmount();
		});
		root = createRoot(container);
		await act(async () => {
			root.render(createElement(Share, createProps()));
		});

		expect(container.querySelector("aside")?.classList.contains("lg:w-0")).toBe(
			false,
		);
		expect(findButton(container, "Show sidebar")).toBeUndefined();

		await act(async () => {
			root.unmount();
		});
	});

	it("keeps the same stage and video element across view changes", async () => {
		const container = document.createElement("div");
		document.body.append(container);
		const root = createRoot(container);

		await act(async () => {
			root.render(createElement(Share, createProps()));
		});

		const video = container.querySelector("[data-share-video]");
		const stage = stageOf(video);
		expect(video).not.toBeNull();
		expect(stage).not.toBeNull();
		expect(container.querySelector("[data-sidebar]")).not.toBeNull();
		expect(container.querySelector("[data-toolbar]")).not.toBeNull();

		await act(async () => {
			findButton(container, "Timeline")?.click();
		});

		// The whole point of the grid refactor: the player is moved, never rebuilt.
		expect(container.querySelector("[data-share-video]")).toBe(video);
		expect(stageOf(container.querySelector("[data-share-video]"))).toBe(stage);
		expect(container.querySelector("[data-timeline-view]")).not.toBeNull();
		expect(
			container.querySelector("[data-sidebar]")?.getAttribute("data-comments"),
		).toBe("off");
		expect(container.querySelector("[data-toolbar]")).toBeNull();
		expect(window.location.search).toBe("?view=timeline");

		await act(async () => {
			findButton(container, "Player")?.click();
		});

		expect(container.querySelector("[data-share-video]")).toBe(video);
		expect(stageOf(container.querySelector("[data-share-video]"))).toBe(stage);
		expect(
			container.querySelector("[data-sidebar]")?.getAttribute("data-comments"),
		).toBe("on");
		expect(container.querySelector("[data-timeline-view]")).toBeNull();
		expect(window.location.search).toBe("");

		await act(async () => {
			root.unmount();
		});
	});

	it("starts on the timeline when the server resolves ?view=timeline", async () => {
		const container = document.createElement("div");
		document.body.append(container);
		const root = createRoot(container);

		await act(async () => {
			root.render(
				createElement(Share, createProps({ initialView: "timeline" })),
			);
		});

		expect(container.querySelector("[data-timeline-view]")).not.toBeNull();
		expect(container.querySelector("[data-share-video]")).not.toBeNull();
		expect(
			container.querySelector("[data-sidebar]")?.getAttribute("data-comments"),
		).toBe("off");

		await act(async () => {
			root.unmount();
		});
	});

	it.each([
		{ case: "empty", ai: null, chaptersHidden: false, visible: false },
		{
			case: "failed",
			ai: { aiGenerationStatus: "ERROR" },
			chaptersHidden: false,
			visible: false,
		},
		{
			case: "in progress",
			ai: { aiGenerationStatus: "PROCESSING" },
			chaptersHidden: false,
			visible: true,
		},
		{
			case: "written",
			ai: { summary: "Summary" },
			chaptersHidden: false,
			visible: true,
		},
		{
			case: "visible chapters",
			ai: { chapters: [{ title: "Intro", start: 0 }] },
			chaptersHidden: false,
			visible: true,
		},
		{
			case: "hidden chapters",
			ai: { chapters: [{ title: "Intro", start: 0 }] },
			chaptersHidden: true,
			visible: false,
		},
	] as const)(
		"only reserves a Timeline sidebar for a viewer with readable details ($case)",
		async ({ ai, chaptersHidden, visible }) => {
			const container = document.createElement("div");
			document.body.append(container);
			const root = createRoot(container);
			const base = createProps();
			const props = createProps({
				viewerId: "reader",
				data: { ...base.data, owner: { ...base.data.owner, isPro: true } },
				videoSettings: {
					disableTranscript: true,
					disableChapters: chaptersHidden,
				},
				initialAiData:
					ai && "chapters" in ai ? { chapters: [...(ai.chapters ?? [])] } : ai,
			});
			vi.stubGlobal("fetch", vi.fn().mockResolvedValue(new Response()));
			try {
				await act(async () => root.render(createElement(Share, props)));
				expect(
					container
						.querySelector("[data-sidebar]")
						?.getAttribute("data-comments"),
				).toBe("on");
				await act(async () => findButton(container, "Timeline")?.click());
				expect(Boolean(container.querySelector("aside"))).toBe(visible);
				expect(container.querySelector("[data-timeline-view]")).not.toBeNull();
				await act(async () => findButton(container, "Player")?.click());
				expect(
					container
						.querySelector("[data-sidebar]")
						?.getAttribute("data-comments"),
				).toBe("on");
			} finally {
				await act(async () => root.unmount());
				vi.unstubAllGlobals();
			}
		},
	);

	it("persists a secure session when randomUUID is unavailable", async () => {
		const getRandomValues = vi.fn((bytes: Uint8Array) => bytes.fill(12));
		vi.stubGlobal("crypto", { getRandomValues });
		vi.stubGlobal("fetch", vi.fn().mockResolvedValue(new Response()));
		const node = document.createElement("div");
		const root = createRoot(node);
		try {
			for (const viewerId of ["visitor", "another-visit"]) {
				await act(async () =>
					root.render(createElement(Share, createProps({ viewerId }))),
				);
			}
			const stored = JSON.parse(
				window.localStorage.getItem("cap_tb_session_id") ?? "null",
			);
			expect(stored.value).toBe("0c".repeat(16));
			expect(getRandomValues).toHaveBeenCalledOnce();
		} finally {
			await act(async () => root.unmount());
			vi.unstubAllGlobals();
		}
	});

	it("allows landscape screenshots to fill the player below desktop width", async () => {
		const container = document.createElement("div");
		document.body.append(container);
		const root = createRoot(container);

		await act(async () => {
			root.render(
				createElement(
					Share,
					createProps({
						data: {
							id: "video-id",
							name: "Test screenshot",
							width: 1920,
							height: 1080,
							orgId: "org-id",
							owner: { id: "owner-id", isPro: false },
							duration: null,
							metadata: null,
							createdAt: new Date(),
							isScreenshot: true,
							transcriptionStatus: null,
							source: { type: "desktopMP4" },
							orgSettings: null,
						} as unknown as ShareComponentProps["data"],
						initialView: "timeline",
						screenshotImageUrl: "https://example.com/shot.png",
					}),
				),
			);
		});

		const frame = container.querySelector<HTMLElement>(
			'[aria-label="View full size"]',
		);
		expect(frame?.style.width).toBe("min(100%, 960px)");
		expect(frame?.style.aspectRatio).toBe("1920 / 1080");
		expect(
			frame?.classList.contains("lg:max-w-[var(--capture-max-width)]"),
		).toBe(true);
		expect(findButton(container, "Timeline")).toBeUndefined();
		expect(container.querySelector("[data-timeline-view]")).toBeNull();

		await act(async () => {
			root.unmount();
		});
	});
});
