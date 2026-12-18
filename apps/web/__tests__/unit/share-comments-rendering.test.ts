// @vitest-environment jsdom

import {
	act,
	type ComponentProps,
	type ComponentType,
	createElement,
	Fragment,
	lazy,
	Profiler,
	type ProfilerOnRenderCallback,
	type ReactNode,
	Suspense,
	useOptimistic,
	useState,
} from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { PlaybackProvider } from "@/app/s/[videoId]/_components/playback/PlaybackContext";
import { Sidebar } from "@/app/s/[videoId]/_components/Sidebar";
import { Toolbar } from "@/app/s/[videoId]/_components/Toolbar";
import { Comments } from "@/app/s/[videoId]/_components/tabs/Activity/Comments";
import { CommentDraftProvider } from "@/app/s/[videoId]/_components/tabs/Activity/comment-drafts";
import type { CommentType } from "@/app/s/[videoId]/Share";

const mocks = vi.hoisted(() => ({
	user: { id: "viewer", name: "Viewer", imageUrl: null },
	rowRenders: 0,
	params: new URLSearchParams(),
	post: vi.fn(),
	remove: vi.fn(),
	showError: vi.fn(),
	showSuccess: vi.fn(),
}));

vi.mock("@/actions/videos/new-comment", () => ({ newComment: mocks.post }));
vi.mock("@/actions/videos/delete-comment", () => ({
	deleteComment: mocks.remove,
}));
vi.mock("@/app/Layout/AuthContext", () => ({
	useCurrentUser: () => mocks.user,
}));
vi.mock("next/navigation", () => ({
	useSearchParams: () => mocks.params,
}));
vi.mock("next/dynamic", () => ({
	default: (load: () => Promise<ComponentType>) => {
		const Loaded = lazy(async () => ({ default: await load() }));
		return (props: object) =>
			createElement(Suspense, null, createElement(Loaded, props));
	},
}));
vi.mock("@/app/s/[videoId]/_components/tabs/Transcript", () => ({
	Transcript: () => createElement("p", null, "Transcript content"),
}));
vi.mock("@/app/s/[videoId]/_components/tabs/Summary", () => ({
	Summary: ({
		onEditingStateChange,
	}: {
		onEditingStateChange: (state: string) => void;
	}) =>
		createElement(
			Fragment,
			null,
			...["dirty", "saving", "clean"].map((state) =>
				createElement(
					"button",
					{
						type: "button",
						key: state,
						onClick: () => onEditingStateChange(state),
					},
					state,
				),
			),
		),
}));
vi.mock("@/app/s/[videoId]/_components/DiscardSummaryDialog", () => ({
	DiscardSummaryDialog: ({
		open,
		onKeepEditing,
		onDiscard,
	}: {
		open: boolean;
		onKeepEditing: () => void;
		onDiscard: () => void;
	}) =>
		open
			? createElement(
					Fragment,
					null,
					createElement(
						"button",
						{ type: "button", onClick: onKeepEditing },
						"Keep editing",
					),
					createElement(
						"button",
						{ type: "button", onClick: onDiscard },
						"Discard",
					),
				)
			: null,
}));
vi.mock("sonner", () => ({
	toast: { error: mocks.showError, success: mocks.showSuccess },
}));
vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_WEB_URL: "http://localhost:3000" },
}));
vi.mock("@/app/s/[videoId]/_components/media-comment/record-actions", () => ({
	RecordActionButtons: () => null,
}));
vi.mock("@cap/ui", async () => {
	const { Button } = await import(
		"../../../../packages/ui/src/components/Button"
	);
	const dialog = await import("../../../../packages/ui/src/components/Dialog");
	return { Button, ...dialog };
});
vi.mock("@/components/Tooltip", () => ({
	Tooltip: ({ content, children }: { content: string; children: ReactNode }) =>
		createElement("span", { title: content }, children),
}));
vi.mock("@/components/SignedImageUrl", () => ({
	SignedImageUrl: ({ name }: { name: string }) => {
		if (name.startsWith("Reviewer")) mocks.rowRenders++;
		return createElement("span", { "data-avatar": name });
	},
}));

function comment(id: string, parent = ""): CommentType {
	return {
		id: id as CommentType["id"],
		videoId: "video" as CommentType["videoId"],
		authorId: "viewer" as CommentType["authorId"],
		authorName: "Reviewer",
		authorImage: null,
		content: `Review ${id}\nPlease check this part of the recording.`,
		type: "text",
		parentCommentId: parent as CommentType["parentCommentId"],
		timestamp: 120,
		createdAt: new Date("2026-10-25T12:00:00Z"),
		updatedAt: new Date("2026-10-25T12:00:00Z"),
		mediaKey: null,
		mediaDuration: null,
		mediaMeta: null,
	};
}

function discussion(threads: number) {
	return Array.from({ length: threads }, (_, i) => [
		{
			...comment(`root-${i}`),
			timestamp: i * 12,
			...(i % 5 === 0 ? { type: "emoji" as const, content: "🎉" } : {}),
		},
		comment(`reply-${i}`, `root-${i}`),
		comment(`nested-${i}`, `reply-${i}`),
	]).flat();
}

let root: Root;
let container: HTMLDivElement;
let video: HTMLVideoElement;
let comments: CommentType[];
let durations: number[];
const seek = vi.fn();
const optimistic = vi.fn();
const success = vi.fn();
const setComments = vi.fn();
const showAuth = vi.fn();
const onRender: ProfilerOnRenderCallback = (_id, phase, duration) => {
	if (phase !== "mount") durations.push(duration);
};

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	vi.stubGlobal(
		"IntersectionObserver",
		class {
			observe() {}
			unobserve() {}
			disconnect() {}
		},
	);
	mocks.params = new URLSearchParams();
	mocks.rowRenders = 0;
	mocks.user = { id: "viewer", name: "Viewer", imageUrl: null };
	mocks.post.mockResolvedValue(comment("saved", "root-0"));
	mocks.remove.mockResolvedValue(undefined);
	Object.defineProperty(HTMLElement.prototype, "scrollIntoView", {
		configurable: true,
		value: vi.fn(),
	});
	Object.defineProperty(HTMLElement.prototype, "scrollTo", {
		configurable: true,
		value: vi.fn(),
	});
	comments = discussion(100);
	durations = [];
	container = document.createElement("div");
	video = document.createElement("video");
	video.currentTime = 42;
	document.body.append(video, container);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	video.remove();
	vi.unstubAllGlobals();
});

async function render(onSeek = seek, disabled = false) {
	await act(async () => {
		const props = {
			videoRef: { current: video },
			stageRef: { current: null },
			children: createElement(
				Profiler,
				{ id: comments[0]?.videoId ?? "comments", onRender },
				createElement(Comments, {
					videoId: "video" as CommentType["videoId"],
					optimisticComments: comments,
					setOptimisticComments: optimistic,
					handleCommentSuccess: success,
					setComments,
					setShowAuthOverlay: showAuth,
					commentsDisabled: disabled,
					onSeek,
				}),
			),
		};
		root.render(createElement(PlaybackProvider, props));
	});
}

function row(id: string) {
	const element = container.querySelector<HTMLElement>(`#comment-${id}`);
	if (!element) throw new Error(`Missing comment ${id}`);
	return element;
}

async function click(element: HTMLElement | null) {
	if (!element) throw new Error("Missing button");
	await act(async () => element.click());
}

async function reply(id: string) {
	await click(
		row(id).querySelector<HTMLButtonElement>('[title="Reply"] button'),
	);
}

async function type(input: HTMLTextAreaElement | null, text: string) {
	if (!input) throw new Error("Missing comment editor");
	await act(async () => {
		Object.getOwnPropertyDescriptor(
			HTMLTextAreaElement.prototype,
			"value",
		)?.set?.call(input, text);
		input.dispatchEvent(new Event("input", { bubbles: true }));
	});
}

function button(text: string) {
	return (
		Array.from(container.querySelectorAll("button")).find(
			(element) => element.textContent === text,
		) ?? null
	);
}

async function confirmDelete() {
	const dialog = document.body.querySelector('[role="dialog"]');
	expect(dialog?.textContent).toContain("Delete comment?");
	await click(
		Array.from(dialog?.querySelectorAll("button") ?? []).find(
			(element) => element.textContent === "Delete",
		) ?? null,
	);
}

function contents() {
	return Array.from(
		container.querySelectorAll('article[id^="comment-"]'),
		(element) => ({
			id: element.id,
			text: element.querySelector("[data-comment-text]")?.textContent,
		}),
	);
}

interface DiscussionProps {
	timeline?: boolean;
	mediaUnavailable?: boolean;
	gates?: Partial<ComponentProps<typeof Toolbar>["data"]>;
}

function Discussion({ timeline, mediaUnavailable, gates }: DiscussionProps) {
	const [list, setList] = useState([comment("first")]);
	const [target, setTarget] = useState<string | null>(null);
	const data = {
		id: "video",
		owner: { id: "viewer", name: "Viewer", isPro: true },
		...gates,
	} as ComponentProps<typeof Sidebar>["data"];
	const save = (entry: CommentType) => setList((prev) => [...prev, entry]);
	const content = createElement(
		Fragment,
		null,
		!timeline &&
			createElement(Toolbar, {
				data,
				mediaUnavailable,
				onCommentSuccess: save,
				onViewComment: setTarget,
				disableReactions: true,
			}),
		createElement(Sidebar, {
			data,
			isOwner: true,
			videoId: data.id,
			visibleTabs: [
				...(timeline ? [] : [{ id: "activity", label: "Comments" } as const]),
				{ id: "summary", label: "Summary" },
				{ id: "transcript", label: "Transcript" },
			],
			requestedCommentId: target,
			clearRequestedComment: () => setTarget(null),
			optimisticComments: list,
			handleCommentSuccess: save,
			setCommentsData: setList,
			setOptimisticComments: optimistic,
		}),
	);
	const props = { children: content };
	return createElement(CommentDraftProvider, props);
}

async function renderDiscussion(props: DiscussionProps = {}) {
	vi.stubGlobal("matchMedia", () => ({
		matches: false,
		addEventListener: vi.fn(),
		removeEventListener: vi.fn(),
	}));
	vi.spyOn(video, "pause").mockImplementation(() => {});
	mocks.post.mockResolvedValue(comment("saved"));
	await act(async () => root.render(createElement(Discussion, props)));
}

function toolbarField() {
	const field = container.querySelector<HTMLTextAreaElement>(
		"[data-share-toolbar] textarea",
	);
	if (!field) throw new Error("Missing toolbar draft");
	return field;
}

async function openToolbar() {
	await click(
		container.querySelector("[data-share-toolbar] button[aria-keyshortcuts]"),
	);
}

async function postFromToolbar() {
	await openToolbar();
	await type(toolbarField(), "A note");
	await act(async () => {
		toolbarField().dispatchEvent(
			new KeyboardEvent("keydown", {
				key: "Enter",
				bubbles: true,
				cancelable: true,
			}),
		);
	});
	const options = mocks.showSuccess.mock.calls.at(-1)?.[1];
	expect(options?.action?.label).toBe("View");
	return options.action;
}

async function postThenView() {
	const action = await postFromToolbar();
	await act(async () => {
		action.onClick();
		await vi.dynamicImportSettled();
	});
}

describe("share discussion navigation", () => {
	it("uses one draft from both comment shortcuts and restores a reply after switching", async () => {
		await renderDiscussion();
		await click(button("Add a comment"));
		await type(toolbarField(), "A draft\nwith two lines");
		await act(async () => {
			toolbarField().dispatchEvent(
				new KeyboardEvent("keydown", { key: "Escape", bubbles: true }),
			);
		});
		await openToolbar();
		expect(toolbarField().value).toBe("A draft\nwith two lines");
		await reply("first");
		expect(container.querySelector("[data-share-toolbar] textarea")).toBeNull();
		await type(row("first").querySelector("textarea"), "A reply");
		await openToolbar();
		expect(row("first").querySelector("textarea")).toBeNull();
		expect(toolbarField().value).toBe("A draft\nwith two lines");
		await reply("first");
		expect(row("first").querySelector("textarea")?.value).toBe("A reply");
	});

	it.each(["success", "failure", "another editor"])(
		"keeps a remounted reply locked until save settles (%s)",
		async (outcome) => {
			await renderDiscussion();
			const save = Promise.withResolvers<CommentType>();
			mocks.post.mockReturnValueOnce(save.promise);
			await reply("first");
			await type(row("first").querySelector("textarea"), "Only once");
			await click(button("Reply"));
			await openToolbar();
			await reply("first");
			const restored = row("first").querySelector("textarea");
			if (!restored) throw new Error("No restored reply");
			expect(restored.disabled).toBe(true);
			expect(restored.value).toBe("Only once");
			await act(async () => {
				restored.dispatchEvent(
					new KeyboardEvent("keydown", {
						key: "Enter",
						bubbles: true,
						cancelable: true,
					}),
				);
			});
			await click(button("Reply"));
			expect(mocks.post).toHaveBeenCalledOnce();
			if (outcome === "another editor") {
				await openToolbar();
				await type(toolbarField(), "Keep this draft");
			}
			if (outcome === "failure") {
				await act(async () => save.reject(new Error("Offline")));
				expect(restored.disabled).toBe(false);
				expect(restored.value).toBe("Only once");
				await click(button("Reply"));
				expect(mocks.post).toHaveBeenCalledTimes(2);
			} else {
				await act(async () => save.resolve(comment("saved", "first")));
				expect(row("first").querySelector("textarea")).toBeNull();
				if (outcome === "another editor")
					expect(toolbarField().value).toBe("Keep this draft");
			}
		},
	);

	it.each([
		{ case: "processing", gates: { playbackPending: true } },
		{ case: "share limit", gates: { ownerIsOverShareLimit: true } },
		{ case: "duration limit", gates: { ownerIsOverDurationLimit: true } },
		{ case: "unavailable", mediaUnavailable: true },
	])(
		"disables both comment launchers while playback is blocked ($case)",
		async (props) => {
			await renderDiscussion(props);
			expect(button("Add a comment")?.disabled).toBe(true);
			expect(
				container.querySelector<HTMLButtonElement>(
					"[data-share-toolbar] button[aria-keyshortcuts]",
				)?.disabled,
			).toBe(true);
			await click(button("Add a comment"));
			expect(
				container.querySelector("[data-share-toolbar] textarea"),
			).toBeNull();
			await act(async () => root.render(createElement(Discussion)));
			expect(button("Add a comment")?.disabled).toBe(false);
		},
	);

	it("guards edits made in the fallback Summary when View restores Comments", async () => {
		await renderDiscussion();
		const save = Promise.withResolvers<CommentType>();
		mocks.post.mockReturnValueOnce(save.promise);
		await openToolbar();
		await type(toolbarField(), "Posted before switching to Timeline");
		await act(async () => {
			toolbarField().dispatchEvent(
				new KeyboardEvent("keydown", { key: "Enter", bubbles: true }),
			);
		});
		await act(async () =>
			root.render(createElement(Discussion, { timeline: true })),
		);
		await click(button("dirty"));
		await act(async () => save.resolve(comment("saved")));
		const action = mocks.showSuccess.mock.calls.at(-1)?.[1]?.action;
		expect(action?.label).toBe("View");
		await act(async () => {
			action.onClick();
			root.render(createElement(Discussion));
			await vi.dynamicImportSettled();
		});
		expect(button("Keep editing")).not.toBeNull();
		expect(container.querySelector("#comment-saved")).toBeNull();
		await click(button("Keep editing"));
		expect(button("dirty")).not.toBeNull();
		expect(container.querySelector("#comment-saved")).toBeNull();
	});

	it("restores the mobile comment action when its reply target is deleted", async () => {
		await renderDiscussion();
		await reply("first");
		expect(button("Add a comment")).toBeNull();
		await click(row("first").querySelector('[title="Delete comment"] button'));
		await confirmDelete();
		expect(container.querySelector("#comment-first")).toBeNull();
		await click(button("Add a comment"));
		expect(toolbarField().value).toBe("");
	});

	it("lets viewers leave Comments after opening a deleted post from its toast", async () => {
		await renderDiscussion();
		const action = await postFromToolbar();
		await click(row("saved").querySelector('[title="Delete comment"] button'));
		await confirmDelete();
		expect(container.querySelector("#comment-saved")).toBeNull();
		await act(async () => action.onClick());
		await click(button("Transcript"));
		expect(button("Transcript")?.getAttribute("aria-selected")).toBe("true");
		await act(async () =>
			root.render(createElement(Discussion, { timeline: true })),
		);
		await act(async () => root.render(createElement(Discussion)));
		expect(button("Transcript")?.getAttribute("aria-selected")).toBe("true");
	});

	it("opens Comments from Transcript and scrolls to the saved comment", async () => {
		await renderDiscussion();
		await click(button("Transcript"));
		await postThenView();
		expect(row("saved").textContent).toContain("Review saved");
		expect(
			vi.mocked(HTMLElement.prototype.scrollIntoView).mock.contexts.at(-1),
		).toBe(row("saved"));
	});

	it.each(["Keep editing", "Discard", "Finish saving"])(
		"honors a Summary edit before revealing a comment (%s)",
		async (choice) => {
			await renderDiscussion();
			await click(button("Summary"));
			await click(button(choice === "Finish saving" ? "saving" : "dirty"));
			await postThenView();
			expect(container.querySelector("#comment-saved")).toBeNull();
			await click(button(choice === "Finish saving" ? "clean" : choice));
			if (choice === "Keep editing") {
				expect(button("dirty")).not.toBeNull();
				expect(container.querySelector("#comment-saved")).toBeNull();
			} else {
				expect(
					vi.mocked(HTMLElement.prototype.scrollIntoView).mock.contexts.at(-1),
				).toBe(row("saved"));
			}
		},
	);
});

describe("share comments rendering", () => {
	it("counts reactors by person, not by first name", async () => {
		const emoji = (id: string, authorId: string, authorName: string) =>
			({
				...comment(id),
				type: "emoji",
				content: "🎉",
				authorId,
				authorName,
			}) as CommentType;
		comments = [
			emoji("a", "alex-1", "Alex Kim"),
			emoji("b", "alex-2", "Alex Moreno"),
			emoji("c", "alex-1", "Alex Kim"),
		];
		await render();
		expect(
			container
				.querySelector('[aria-label$="Show all 3 reactions"]')
				?.getAttribute("aria-label"),
		).toBe("Alex and Alex reacted. Show all 3 reactions");
	});

	it("keeps long-name reactions reachable with separate jump, reply and remove actions", async () => {
		const reaction: CommentType = {
			...comment("long"),
			type: "emoji",
			content: "👍",
			authorName: "Alexandra Montgomery Fernandez",
			timestamp: 3605,
		};
		comments = [
			reaction,
			{ ...reaction, id: comment("second").id, timestamp: 35 },
		];
		await render();
		await click(
			container.querySelector('[aria-label$="Show all 2 reactions"]'),
		);
		await click(row("long").querySelector('[aria-label="Jump to 1:00:05"]'));
		expect(seek).toHaveBeenCalledExactlyOnceWith(3605);
		expect(row("long").querySelector("textarea")).toBeNull();
		expect(
			row("long").querySelector('[aria-label="Remove reaction at 1:00:05"]'),
		).not.toBeNull();
		expect(
			row("second").querySelector('[aria-label="Remove reaction at 0:35"]'),
		).not.toBeNull();
		await reply("long");
		expect(row("long").querySelector("textarea")).not.toBeNull();
		expect(seek).toHaveBeenCalledOnce();
	});

	it("keeps later comment cards mounted when reactions fold in front of them", async () => {
		const emoji = (id: string): CommentType => ({
			...comment(id),
			type: "emoji",
			content: "🎉",
		});
		comments = [
			comment("first"),
			emoji("wave-1"),
			emoji("wave-2"),
			comment("answer", "wave-1"),
			comment("later"),
		];
		await render();
		const before = row("later");
		expect(container.textContent).not.toContain("reacted. Show all");

		// The only reply on the first reaction goes away, so both reactions
		// become foldable and turn into one run ahead of the later card.
		comments = comments.filter((entry) => entry.id !== "answer");
		await render();
		expect(
			container.querySelector('[aria-label$="Show all 2 reactions"]'),
		).not.toBeNull();
		expect(row("later")).toBe(before);
	});

	it("only renders the affected threads when opening and switching replies", async () => {
		await render();
		expect(mocks.rowRenders).toBe(300);
		const initialContents = contents();
		mocks.rowRenders = 0;
		await reply("root-20");
		expect(row("root-20").querySelector("textarea")).not.toBeNull();
		expect(mocks.rowRenders).toBeLessThanOrEqual(3);
		mocks.rowRenders = 0;
		await reply("nested-40");
		expect(row("root-20").querySelector("textarea")).toBeNull();
		expect(row("nested-40").querySelector("textarea")).not.toBeNull();
		expect(mocks.rowRenders).toBeLessThanOrEqual(6);
		expect(contents()).toEqual(initialContents);
	});

	it("keeps typing and playback updates out of the comment rows", async () => {
		await render();
		await reply("reply-20");
		mocks.rowRenders = 0;
		await type(row("reply-20").querySelector("textarea"), "A reply draft");
		await type(
			container.querySelector('textarea[placeholder="Add a comment"]'),
			"A comment draft",
		);
		await act(async () => {
			video.currentTime = 84;
			video.dispatchEvent(new Event("timeupdate"));
		});
		expect(row("reply-20").querySelector("textarea")?.value).toBe(
			"A reply draft",
		);
		expect(mocks.rowRenders).toBe(0);
	});

	it("skips unchanged rows on parent renders and refreshes changed content and permissions", async () => {
		comments = discussion(2);
		await render();
		mocks.rowRenders = 0;
		await render();
		expect(mocks.rowRenders).toBe(0);
		comments = comments.map((entry) =>
			entry.id === "reply-1" ? { ...entry, content: "Updated reply" } : entry,
		);
		await render();
		expect(row("reply-1").textContent).toContain("Updated reply");
		mocks.user = { id: "other-viewer", name: "Another viewer", imageUrl: null };
		await render();
		expect(container.querySelector('[title="Delete comment"]')).toBeNull();
		await reply("root-1");
		await type(
			row("root-1").querySelector("textarea"),
			"Reply as another viewer",
		);
		await click(button("Reply"));
		expect(optimistic).toHaveBeenCalledWith(
			expect.objectContaining({
				authorId: "other-viewer",
				parentCommentId: "root-1",
			}),
		);
	});

	it("preserves direct and legacy nested replies, order, emoji and multiline content", async () => {
		comments = discussion(3);
		comments.unshift(comment("orphan", "missing"));
		comments.push(comment("too-deep", "nested-0"));
		await render();
		const expected = comments
			.filter((entry) => !entry.parentCommentId)
			.flatMap((entry) => [
				entry,
				...comments.filter(
					(reply) =>
						reply.parentCommentId === entry.id ||
						comments.find((parent) => parent.id === reply.parentCommentId)
							?.parentCommentId === entry.id,
				),
			]);
		expect(contents()).toEqual(
			expected.map((entry) => ({
				id: `comment-${entry.id}`,
				text: entry.content,
			})),
		);
		expect(
			row("root-1").querySelector("[data-comment-text]")?.className,
		).toContain("whitespace-pre-wrap");
	});

	it("uses the current reply target and callbacks when submitting or cancelling", async () => {
		comments = discussion(2);
		await render();
		await reply("root-0");
		await type(row("root-0").querySelector("textarea"), "Discarded");
		await click(button("Cancel"));
		expect(mocks.post).not.toHaveBeenCalled();
		await reply("nested-1");
		await type(row("nested-1").querySelector("textarea"), "Nested response");
		await click(button("Reply"));
		expect(mocks.post).toHaveBeenCalledWith(
			expect.objectContaining({
				content: "Nested response",
				parentCommentId: "reply-1",
				timestamp: 42,
			}),
		);
		expect(optimistic).toHaveBeenCalledWith(
			expect.objectContaining({
				content: "Nested response",
				parentCommentId: "reply-1",
				sending: true,
			}),
		);
		expect(success).toHaveBeenCalledWith(comment("saved", "root-0"));
		expect(row("nested-1").querySelector("textarea")).toBeNull();
		const updatedSeek = vi.fn();
		await render(updatedSeek);
		await click(
			row("root-1").querySelector('button[aria-label="Jump to 0:12"]'),
		);
		expect(updatedSeek).toHaveBeenCalledWith(12);
	});

	it("refreshes replies after optimistic additions, settlement and deletion", async () => {
		comments = discussion(2);
		await render();
		const pending = { ...comment("pending", "root-0"), sending: true };
		comments = [...comments, pending];
		await render();
		const mounted = row("pending");
		expect(mounted.className).toContain("opacity-40");
		comments = comments.map((entry) =>
			entry === pending
				? {
						...entry,
						id: "saved" as CommentType["id"],
						clientKey: "pending",
						sending: false,
					}
				: entry,
		);
		await render();
		expect(row("saved")).toBe(mounted);
		expect(row("saved").className).toContain("opacity-100");
		await click(row("saved").querySelector('[title="Delete comment"] button'));
		expect(mocks.remove).not.toHaveBeenCalled();
		await confirmDelete();
		expect(mocks.remove).toHaveBeenCalledWith({
			commentId: "saved",
			parentId: "root-0",
			videoId: "video",
		});
		comments = comments.filter((entry) => entry.id !== "saved");
		await render();
		expect(container.querySelector("#comment-saved")).toBeNull();
	});

	it("offers delete only once your comment is saved, and says so when deleting fails", async () => {
		comments = [
			...discussion(1),
			{ ...comment("pending", "root-0"), sending: true },
		];
		await render();
		expect(row("pending").querySelector('[title="Delete comment"]')).toBeNull();

		mocks.remove.mockRejectedValueOnce(new Error("Offline"));
		mocks.showError.mockReset();
		setComments.mockReset();
		vi.spyOn(console, "error").mockImplementation(() => {});
		await click(
			row("reply-0").querySelector('[title="Delete comment"] button'),
		);
		await confirmDelete();

		expect(mocks.remove).toHaveBeenCalledWith({
			commentId: "reply-0",
			parentId: "root-0",
			videoId: "video",
		});
		expect(mocks.showError).toHaveBeenCalledExactlyOnceWith(
			"Couldn't delete the comment. Please try again.",
		);
		expect(setComments).not.toHaveBeenCalled();
	});

	it.each(["comment", "reply"] as const)(
		"keeps a failed %s draft for retry and clears it only after saving",
		async (kind) => {
			comments = discussion(1);
			const firstSave = Promise.withResolvers<ReturnType<typeof comment>>();
			mocks.post.mockReturnValueOnce(firstSave.promise);
			vi.spyOn(console, "error").mockImplementation(() => {});
			await render();
			if (kind === "reply") await reply("root-0");
			const input = container.querySelector("textarea");
			if (!input) throw new Error("Missing comment editor");
			const label = kind === "reply" ? "Reply" : "Comment";
			await type(input, "Please check the last frame.");
			await click(button(label));
			expect(mocks.post).toHaveBeenCalledOnce();
			expect(input.value).toBe("Please check the last frame.");
			expect(input.disabled).toBe(true);
			await act(async () => {
				input.dispatchEvent(
					new KeyboardEvent("keydown", { key: "Enter", bubbles: true }),
				);
			});
			expect(mocks.post).toHaveBeenCalledOnce();
			await act(async () => {
				firstSave.reject(new Error("Offline"));
			});
			expect(input.isConnected).toBe(true);
			expect(input.value).toBe("Please check the last frame.");
			expect(input.disabled).toBe(false);
			expect(mocks.showError).toHaveBeenCalledWith(
				"Couldn't post your comment. Please try again.",
			);
			expect(success).not.toHaveBeenCalled();
			const retry = Promise.withResolvers<ReturnType<typeof comment>>();
			mocks.post.mockReturnValueOnce(retry.promise);
			await click(button(label));
			expect(mocks.post).toHaveBeenLastCalledWith(
				expect.objectContaining({
					content: "Please check the last frame.",
					parentCommentId: kind === "reply" ? "root-0" : "",
					timestamp: 42,
				}),
			);
			const saved = comment("saved", kind === "reply" ? "root-0" : "");
			await act(async () => retry.resolve(saved));
			expect(success).toHaveBeenCalledExactlyOnceWith(saved);
			if (kind === "comment") expect(input.value).toBe("");
			else expect(input.isConnected).toBe(false);
		},
	);

	it.each(["success", "failure"])(
		"keeps the optimistic comment visible until save %s",
		async (outcome) => {
			const save = Promise.withResolvers<ReturnType<typeof comment>>();
			mocks.post.mockReturnValueOnce(save.promise);
			vi.spyOn(console, "error").mockImplementation(() => {});
			function LiveComments() {
				const [saved, setSaved] = useState([comment("root")]);
				const [pending, addPending] = useOptimistic(
					saved,
					(state, entry: CommentType) => [...state, entry],
				);
				return createElement(Comments, {
					videoId: "video" as CommentType["videoId"],
					optimisticComments: pending,
					setOptimisticComments: addPending,
					handleCommentSuccess: (entry) => setSaved((prev) => [...prev, entry]),
					setComments: setSaved,
					setShowAuthOverlay: showAuth,
					commentsDisabled: false,
				});
			}
			await act(async () => root.render(createElement(LiveComments)));
			const input = container.querySelector("textarea");
			if (!input) throw new Error("Missing comment editor");
			await type(input, "Unsent draft");
			await click(button("Comment"));
			expect(contents().map((entry) => entry.text)).toContain("Unsent draft");
			if (outcome === "success") {
				await act(async () =>
					save.resolve({ ...comment("saved"), content: "Unsent draft" }),
				);
				expect(contents()).toEqual([
					{ id: "comment-root", text: comment("root").content },
					{ id: "comment-saved", text: "Unsent draft" },
				]);
				expect(input.value).toBe("");
			} else {
				await act(async () => save.reject(new Error("Offline")));
				expect(contents().map((entry) => entry.text)).not.toContain(
					"Unsent draft",
				);
				expect(input.value).toBe("Unsent draft");
			}
		},
	);

	it("keeps failed replies open and handles empty and disabled discussions", async () => {
		comments = discussion(1);
		mocks.post.mockRejectedValue(new Error("Offline"));
		vi.spyOn(console, "error").mockImplementation(() => {});
		await render();
		await reply("root-0");
		await type(row("root-0").querySelector("textarea"), "Unsent");
		await click(button("Reply"));
		expect(row("root-0").querySelector("textarea")).not.toBeNull();
		expect(success).not.toHaveBeenCalled();
		comments = [];
		await render();
		expect(contents()).toEqual([]);
		await render(seek, true);
		expect(container.querySelector("textarea")).toBeNull();
	});

	it.skipIf(!process.env.CAP_COMMENTS_BENCH)(
		"profiles 100 threads with 300 comments",
		async () => {
			await render();
			const switching: number[] = [];
			const elapsed: number[] = [];
			const typing: number[] = [];
			let switchingRowRenders = 0;
			for (let i = 0; i < 40; i++) {
				durations = [];
				mocks.rowRenders = 0;
				const start = performance.now();
				await reply(i % 2 ? "root-20" : "nested-40");
				if (i >= 10) {
					switching.push(
						durations.reduce((sum, duration) => sum + duration, 0),
					);
					elapsed.push(performance.now() - start);
					switchingRowRenders += mocks.rowRenders;
				}
			}
			mocks.rowRenders = 0;
			for (let i = 0; i < 40; i++) {
				durations = [];
				await type(
					row("root-20").querySelector("textarea"),
					`Reply draft ${i}`,
				);
				if (i >= 10)
					typing.push(durations.reduce((sum, duration) => sum + duration, 0));
			}
			expect(switching).toHaveLength(30);
			expect(typing).toHaveLength(30);
			const median = (values: number[]) =>
				[...values].sort((a, b) => a - b)[Math.floor(values.length / 2)];
			console.log(
				JSON.stringify({
					comments: 300,
					samples: 30,
					switchingMedianMs: median(switching),
					switchingElapsedMedianMs: median(elapsed),
					switchingRowRenders,
					typingMedianMs: median(typing),
					typingRowRenders: mocks.rowRenders,
				}),
			);
		},
		120000,
	);
});
