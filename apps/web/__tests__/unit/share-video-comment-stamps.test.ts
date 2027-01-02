// @vitest-environment jsdom

import {
	act,
	type ComponentProps,
	createElement,
	type Dispatch,
	type ReactNode,
	type Ref,
	type SetStateAction,
} from "react";
import { createRoot, type Root } from "react-dom/client";
import {
	afterAll,
	afterEach,
	beforeAll,
	beforeEach,
	describe,
	expect,
	it,
	vi,
} from "vitest";
import { type CommentType, Share } from "@/app/s/[videoId]/Share";

const captured = vi.hoisted(() => ({
	shareVideoComments: null as unknown,
	handleCommentSuccess: null as ((comment: CommentType) => void) | null,
	setCommentsData: null as Dispatch<SetStateAction<CommentType[]>> | null,
}));

vi.mock("motion/react", () => ({
	AnimatePresence: ({ children }: { children?: ReactNode }) => children,
	useReducedMotion: () => false,
}));

vi.mock("motion/react-m", async () => {
	const { createElement } = await import("react");
	type MotionProps = Record<string, unknown> & { children?: ReactNode };
	const host =
		(tag: string) =>
		({ children }: MotionProps): ReactNode =>
			createElement(tag, null, children);
	return { div: host("div"), span: host("span") };
});

vi.mock("next/dynamic", async () => {
	const { createElement } = await import("react");
	return {
		default: () => () => createElement("div", { "data-dynamic": "" }),
	};
});

vi.mock("next/image", async () => {
	const { createElement } = await import("react");
	return {
		default: ({ alt }: { alt?: string }) => createElement("img", { alt }),
	};
});

vi.mock("next/navigation", () => ({
	useSearchParams: () => new URLSearchParams(),
	useRouter: () => ({ refresh: () => undefined }),
}));

vi.mock("@tanstack/react-query", () => ({
	useQuery: () => ({ data: undefined }),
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
		ShareVideo: ({
			ref,
			comments,
		}: {
			ref?: Ref<HTMLVideoElement>;
			comments: unknown;
		}) => {
			captured.shareVideoComments = comments;
			return createElement("video", { ref, "data-share-video": "" });
		},
	};
});

vi.mock("@/app/s/[videoId]/_components/Sidebar", async () => {
	const { createElement } = await import("react");
	return {
		Sidebar: ({
			handleCommentSuccess,
			setCommentsData,
		}: {
			handleCommentSuccess: (comment: CommentType) => void;
			setCommentsData: Dispatch<SetStateAction<CommentType[]>>;
		}) => {
			captured.handleCommentSuccess = handleCommentSuccess;
			captured.setCommentsData = setCommentsData;
			return createElement("div", { "data-sidebar": "" });
		},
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

const makeComment = (id: string, timestamp: number): CommentType =>
	({
		id,
		type: "text",
		content: `Comment ${id}`,
		timestamp,
		authorId: "owner-id",
		authorName: "Owner",
		authorImage: null,
		videoId: "video-id",
		parentCommentId: "",
		createdAt: new Date(),
		updatedAt: new Date(),
		mediaKey: null,
		mediaMeta: null,
	}) as unknown as CommentType;

const actEnvironment = globalThis as typeof globalThis & {
	IS_REACT_ACT_ENVIRONMENT?: boolean;
};

let container: HTMLDivElement;
let root: Root;

beforeAll(() => {
	actEnvironment.IS_REACT_ACT_ENVIRONMENT = true;
});

afterAll(() => {
	actEnvironment.IS_REACT_ACT_ENVIRONMENT = false;
});

beforeEach(() => {
	captured.shareVideoComments = null;
	captured.handleCommentSuccess = null;
	captured.setCommentsData = null;
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
});

describe("ShareVideo live comment stamps", () => {
	it("passes added and deleted comments to ShareVideo instead of the frozen initial prop", async () => {
		const initial = [makeComment("c-1", 5)];
		await act(async () => {
			root.render(
				createElement(Share, {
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
					comments: initial as unknown as ShareComponentProps["comments"],
					views: 0,
					customDomain: null,
					domainVerified: false,
					viewerId: "owner-id",
					isEditProcessing: false,
					aiGenerationAvailable: false,
					transcriptionGenerationAvailable: false,
				}),
			);
		});

		expect(
			(captured.shareVideoComments as CommentType[]).map((c) => c.id),
		).toEqual(["c-1"]);

		await act(async () => {
			captured.handleCommentSuccess?.(makeComment("c-2", 12));
		});
		expect(
			(captured.shareVideoComments as CommentType[]).map((c) => c.id),
		).toEqual(["c-1", "c-2"]);

		await act(async () => {
			captured.setCommentsData?.((prev) => prev.filter((c) => c.id !== "c-1"));
		});
		expect(
			(captured.shareVideoComments as CommentType[]).map((c) => c.id),
		).toEqual(["c-2"]);

		const refreshed = [makeComment("c-2", 12), makeComment("c-3", 25)];
		await act(async () => {
			root.render(
				createElement(Share, {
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
					comments: refreshed as unknown as ShareComponentProps["comments"],
					views: 0,
					customDomain: null,
					domainVerified: false,
					viewerId: "owner-id",
					isEditProcessing: false,
					aiGenerationAvailable: false,
					transcriptionGenerationAvailable: false,
				}),
			);
		});
		expect(
			(captured.shareVideoComments as CommentType[]).map((c) => c.id),
		).toEqual(["c-2", "c-3"]);
	});
});
