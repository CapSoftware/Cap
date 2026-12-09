// @vitest-environment jsdom

import type { Comment, Organisation, User, Video } from "@cap/web-domain";
import type { ComponentProps } from "react";
import { act, createElement } from "react";
import type { Root } from "react-dom/client";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { newComment } from "@/actions/videos/new-comment";
import { PlaybackProvider } from "@/app/s/[videoId]/_components/playback/PlaybackContext";
import { Toolbar } from "@/app/s/[videoId]/_components/Toolbar";
import CommentInput from "@/app/s/[videoId]/_components/tabs/Activity/CommentInput";
import { CommentDraftProvider } from "@/app/s/[videoId]/_components/tabs/Activity/comment-drafts";
import { TimelineComposer } from "@/app/s/[videoId]/_components/timeline/TimelineComposer";
import {
	TimelineProvider,
	useTimelineActions,
} from "@/app/s/[videoId]/_components/timeline/TimelineProvider";
import TimelineView from "@/app/s/[videoId]/_components/timeline/TimelineView";
import { REACTIONS } from "@/app/s/[videoId]/_components/toolbar-reactions";

vi.mock("hooks/use-transcript", () => ({
	useTranscript: () => ({ data: null }),
}));
vi.mock("@/actions/videos/new-comment", () => ({ newComment: vi.fn() }));
const showError = vi.hoisted(() => vi.fn());
const showSuccess = vi.hoisted(() => vi.fn());
vi.mock("sonner", () => ({
	toast: { error: showError, success: showSuccess },
}));
vi.mock("@/app/Layout/AuthContext", () => ({
	useCurrentUser: () => ({ id: "viewer", name: "Viewer", imageUrl: null }),
}));
vi.mock("next/dynamic", () => ({ default: () => () => null }));
vi.mock("@/app/s/[videoId]/_components/AuthOverlayLazy", () => ({
	AuthOverlay: () => null,
}));
vi.mock("@/app/s/[videoId]/_components/media-comment/record-actions", () => ({
	RecordActionButtons: () => null,
}));
vi.mock("@/app/s/[videoId]/_components/timeline/TimelineBranch", () => ({
	MicGlyph: () => null,
}));
vi.mock("@cap/ui", async () => {
	const { Button } = await import(
		"../../../../packages/ui/src/components/Button"
	);
	const { Avatar } = await import(
		"../../../../packages/ui/src/components/Avatar"
	);
	return { Avatar, Button };
});

const videoId = "video" as Video.VideoId;
const video = {
	id: videoId,
	orgId: "organization" as Organisation.OrganisationId,
	owner: { id: "owner" as User.UserId, isPro: false },
	name: "Test screenshot",
	bucket: null,
	storageIntegrationId: null,
	duration: null,
	width: null,
	height: null,
	fps: null,
	metadata: null,
	public: true,
	settings: null,
	transcriptionStatus: null,
	source: { type: "local" },
	folderId: null,
	createdAt: new Date(),
	effectiveCreatedAt: null,
	updatedAt: new Date(),
	password: null,
	xStreamInfo: null,
	firstViewEmailSentAt: null,
	isScreenshot: true,
	awsRegion: null,
	awsBucket: null,
	videoStartTime: null,
	audioStartTime: null,
	jobId: null,
	jobStatus: null,
	skipProcessing: false,
} satisfies ComponentProps<typeof Toolbar>["data"];
let root: Root;
let container: HTMLDivElement;

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	vi.mocked(newComment)
		.mockReset()
		.mockImplementation(async (data) => ({
			...data,
			id: "comment" as Comment.CommentId,
			authorId: "viewer" as User.UserId,
			authorName: "Viewer",
			createdAt: new Date(),
			updatedAt: new Date(),
			mediaKey: null,
			mediaDuration: null,
			mediaMeta: null,
			sending: false,
		}));
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => {
		root.unmount();
	});
	container.remove();
	vi.unstubAllGlobals();
});

function TimelineHarness() {
	const actions = useTimelineActions();
	return createElement(
		"div",
		null,
		createElement(
			"button",
			{ type: "button", onClick: () => actions.openComposer(12) },
			"Open composer",
		),
		createElement(TimelineComposer, {
			videoId,
			trackWidth: 800,
			windowStart: 0,
			windowEnd: 60,
			viewerSignedIn: true,
		}),
	);
}

async function renderComposer(
	kind: "comment" | "reply" | "timeline" | "toolbar",
) {
	const submit = vi.fn();
	await act(async () => {
		if (kind === "timeline") {
			const props = {
				duration: 60,
				compact: false,
				hasHover: true,
				children: createElement(TimelineHarness),
			};
			root.render(createElement(TimelineProvider, props));
			return;
		}
		if (kind === "toolbar") {
			root.render(
				createElement(Toolbar, {
					data: video,
					disableReactions: true,
				}),
			);
			return;
		}
		root.render(
			createElement(CommentInput, {
				onSubmit: submit,
				buttonLabel: kind === "comment" ? "Comment" : "Reply",
				collapsible: kind === "comment",
				showCancelButton: kind === "reply",
				onCancel: vi.fn(),
			}),
		);
	});
	if (kind === "timeline" || kind === "toolbar") {
		const open = container.querySelector("button");
		if (!open) throw new Error("Composer trigger is missing");
		await act(async () => {
			open.click();
		});
	}
	const input = container.querySelector("textarea, input");
	if (
		!(input instanceof HTMLTextAreaElement || input instanceof HTMLInputElement)
	) {
		throw new Error("Comment field is missing");
	}
	return {
		input,
		submit:
			kind === "timeline" || kind === "toolbar"
				? vi.mocked(newComment)
				: submit,
	};
}

async function change(
	input: HTMLInputElement | HTMLTextAreaElement,
	value: string,
) {
	await act(async () => {
		const prototype =
			input instanceof HTMLTextAreaElement
				? HTMLTextAreaElement.prototype
				: HTMLInputElement.prototype;
		const setter = Object.getOwnPropertyDescriptor(prototype, "value")?.set;
		if (!setter) throw new Error("Field value setter is missing");
		setter.call(input, value);
		input.dispatchEvent(new Event("input", { bubbles: true }));
	});
}

describe.each(["comment", "reply", "timeline", "toolbar"] as const)(
	"%s text composer",
	(kind) => {
		it("keeps the draft when Enter confirms an input method composition", async () => {
			const { input, submit } = await renderComposer(kind);
			await act(async () => {
				input.dispatchEvent(
					new CompositionEvent("compositionstart", { bubbles: true }),
				);
			});
			await change(input, "日本語");
			const confirm = new KeyboardEvent("keydown", {
				key: "Enter",
				isComposing: true,
				bubbles: true,
				cancelable: true,
			});
			await act(async () => {
				input.dispatchEvent(confirm);
			});

			expect(submit).not.toHaveBeenCalled();
			expect(input.isConnected).toBe(true);
			expect(input.value).toBe("日本語");
			expect(confirm.defaultPrevented).toBe(false);

			await act(async () => {
				input.dispatchEvent(
					new CompositionEvent("compositionend", {
						data: "日本語",
						bubbles: true,
					}),
				);
			});
			await act(async () => {
				input.dispatchEvent(
					new KeyboardEvent("keydown", {
						key: "Enter",
						bubbles: true,
						cancelable: true,
					}),
				);
			});
			expect(submit).toHaveBeenCalledOnce();
			if (kind === "comment" || kind === "reply")
				expect(submit).toHaveBeenCalledWith("日本語");
			else
				expect(submit).toHaveBeenCalledWith(
					expect.objectContaining({ content: "日本語", videoId }),
				);
		});
	},
);

it("leaves Shift+Enter available for multiline replies", async () => {
	const { input, submit } = await renderComposer("reply");
	await change(input, "First line");
	const newline = new KeyboardEvent("keydown", {
		key: "Enter",
		shiftKey: true,
		bubbles: true,
		cancelable: true,
	});
	await act(async () => {
		input.dispatchEvent(newline);
	});
	expect(newline.defaultPrevented).toBe(false);
	expect(submit).not.toHaveBeenCalled();
	expect(input.value).toBe("First line");
});

it.each(["success", "failure"])(
	"keeps a new toolbar draft when an earlier reaction finishes with %s",
	async (outcome) => {
		const respond = vi.mocked(newComment).getMockImplementation();
		if (!respond) throw new Error("Missing comment response");
		const reactionSave = Promise.withResolvers<void>();
		vi.mocked(newComment).mockImplementationOnce(async (data) => {
			await reactionSave.promise;
			return respond(data);
		});
		vi.spyOn(console, "error").mockImplementation(() => {});
		const success = vi.fn();
		await act(async () => {
			root.render(
				createElement(Toolbar, { data: video, onCommentSuccess: success }),
			);
		});
		const reaction = container.querySelector<HTMLButtonElement>(
			'button[aria-label="Like"]',
		);
		if (!reaction) throw new Error("Missing reaction button");
		await act(async () => reaction.click());
		expect(newComment).toHaveBeenCalledExactlyOnceWith(
			expect.objectContaining({ content: "👍", type: "emoji" }),
		);
		const open = Array.from(container.querySelectorAll("button")).find(
			(button) => button.textContent?.includes("Comment"),
		);
		if (!open) throw new Error("Missing comment button");
		await act(async () => open.click());
		const input = container.querySelector("textarea");
		if (!input) throw new Error("Missing comment field");
		await change(input, "A new draft after reacting");
		await act(async () => {
			if (outcome === "success") reactionSave.resolve();
			else reactionSave.reject(new Error("Offline"));
		});
		expect(input.value).toBe("A new draft after reacting");
		expect(container.querySelector("textarea")).toBe(input);
		expect(success).toHaveBeenCalledTimes(outcome === "success" ? 1 : 0);
	},
);

it("keeps the toolbar draft open and says so when the comment fails to post", async () => {
	vi.mocked(newComment).mockRejectedValueOnce(
		new Error("Feedback is disabled on this video"),
	);
	vi.spyOn(console, "error").mockImplementation(() => {});
	showError.mockReset();
	const success = vi.fn();
	await act(async () => {
		root.render(
			createElement(Toolbar, {
				data: video,
				disableReactions: true,
				onCommentSuccess: success,
			}),
		);
	});
	const open = container.querySelector("button");
	if (!open) throw new Error("Missing comment button");
	await act(async () => open.click());
	const input = container.querySelector("textarea");
	if (!input) throw new Error("Missing comment field");
	await change(input, "Worth keeping");
	await act(async () => {
		input.dispatchEvent(
			new KeyboardEvent("keydown", {
				key: "Enter",
				bubbles: true,
				cancelable: true,
			}),
		);
	});

	expect(newComment).toHaveBeenCalledOnce();
	expect(success).not.toHaveBeenCalled();
	expect(showError).toHaveBeenCalledExactlyOnceWith(
		"Couldn't post your comment. Please try again.",
	);
	expect(container.querySelector("textarea")).toBe(input);
	expect(input.value).toBe("Worth keeping");
});

it.each(["unsent", "failed in Player", "failed on return", "newer draft"])(
	"restores Timeline text and time across a toolbar View action (%s)",
	async (scenario) => {
		vi.stubGlobal("matchMedia", () => ({
			matches: false,
			addEventListener: vi.fn(),
			removeEventListener: vi.fn(),
		}));
		const respond = vi.mocked(newComment).getMockImplementation();
		if (!respond) throw new Error("Missing comment response");
		const save = Promise.withResolvers<void>();
		vi.mocked(newComment).mockImplementationOnce(async (data) => {
			await save.promise;
			return respond(data);
		});
		const renderPlayer = () => {
			const props = {
				children: createElement(Toolbar, {
					data: { ...video, isScreenshot: false },
					disableReactions: true,
					onViewComment: renderPlayer,
				}),
			};
			root.render(createElement(CommentDraftProvider, props));
		};
		const renderTimeline = () => {
			const timeline = {
				duration: 60,
				compact: true,
				hasHover: false,
				children: createElement(TimelineHarness),
			};
			const props = { children: createElement(TimelineProvider, timeline) };
			root.render(createElement(CommentDraftProvider, props));
		};
		const open = async () => {
			const button = container.querySelector("button");
			if (!button) throw new Error("Missing composer trigger");
			await act(async () => button.click());
		};
		const send = async (field: HTMLElement) => {
			await act(async () => {
				field.dispatchEvent(
					new KeyboardEvent("keydown", { key: "Enter", bubbles: true }),
				);
			});
		};
		await act(async () => renderPlayer());
		await open();
		const field = container.querySelector("textarea");
		if (!field) throw new Error("Missing toolbar field");
		await change(field, "Slow note");
		await send(field);
		await act(async () => renderTimeline());
		await open();
		const draft = container.querySelector("input");
		if (!draft) throw new Error("Missing timeline field");
		await change(draft, "Keep this moment");
		const pending = Promise.withResolvers<never>();
		if (scenario !== "unsent") {
			vi.spyOn(console, "error").mockImplementation(() => {});
			vi.mocked(newComment).mockReturnValueOnce(pending.promise);
			await send(draft);
		}
		await act(async () => save.resolve());
		const action = showSuccess.mock.calls.at(-1)?.[1]?.action;
		expect(action?.label).toBe("View");
		await act(async () => action.onClick());
		expect(container.querySelector("[data-share-toolbar]")).not.toBeNull();
		const fail = async () =>
			act(async () => {
				pending.reject(new Error("Offline"));
			});
		if (scenario === "failed in Player") await fail();
		await act(async () => renderTimeline());
		if (scenario === "newer draft") {
			await open();
			const next = container.querySelector("input");
			if (!next) throw new Error("Missing new draft");
			await change(next, "A later thought");
		}
		if (scenario === "failed on return" || scenario === "newer draft")
			await fail();
		const expected =
			scenario === "newer draft" ? "A later thought" : "Keep this moment";
		const restored = container.querySelector("input");
		if (!restored) throw new Error("Missing restored timeline field");
		expect(restored.value).toBe(expected);
		expect(restored.getAttribute("aria-label")).toBe("Comment at 0:12");
		await send(restored);
		expect(newComment).toHaveBeenLastCalledWith(
			expect.objectContaining({
				content: expected,
				timestamp: 12,
			}),
		);
		await act(async () => renderPlayer());
		await act(async () => renderTimeline());
		expect(container.querySelector("input")).toBeNull();
	},
);

it("brings the timeline draft back and says so when the comment fails to post", async () => {
	vi.mocked(newComment).mockRejectedValueOnce(
		new Error("Feedback is disabled on this video"),
	);
	vi.spyOn(console, "error").mockImplementation(() => {});
	showError.mockReset();
	const { input } = await renderComposer("timeline");
	await change(input, "Worth keeping");
	await act(async () => {
		input.dispatchEvent(
			new KeyboardEvent("keydown", {
				key: "Enter",
				bubbles: true,
				cancelable: true,
			}),
		);
	});

	expect(newComment).toHaveBeenCalledOnce();
	expect(showError).toHaveBeenCalledExactlyOnceWith(
		"Couldn't post your comment. Please try again.",
	);
	const restored = container.querySelector("input");
	expect(restored?.value).toBe("Worth keeping");
	expect(restored?.getAttribute("aria-label")).toBe(
		input.getAttribute("aria-label"),
	);
});

it("leaves a newer timeline draft alone when an earlier comment fails", async () => {
	const save = Promise.withResolvers<Awaited<ReturnType<typeof newComment>>>();
	vi.mocked(newComment).mockImplementationOnce(() => save.promise);
	vi.spyOn(console, "error").mockImplementation(() => {});
	showError.mockReset();
	const { input } = await renderComposer("timeline");
	await change(input, "First draft");
	await act(async () => {
		input.dispatchEvent(
			new KeyboardEvent("keydown", {
				key: "Enter",
				bubbles: true,
				cancelable: true,
			}),
		);
	});
	const open = container.querySelector("button");
	if (!open) throw new Error("Composer trigger is missing");
	await act(async () => open.click());
	const newer = container.querySelector("input");
	if (!newer) throw new Error("Missing comment field");
	await change(newer, "Newer draft");
	await act(async () => {
		save.reject(new Error("Offline"));
	});

	expect(showError).toHaveBeenCalledExactlyOnceWith(
		"Couldn't post your comment. Please try again.",
	);
	expect(container.querySelector("input")).toBe(newer);
	expect(newer.value).toBe("Newer draft");
});

it.each(["success", "failure"])(
	"posts a toolbar comment once while the first save is still in flight, then allows a new one after %s",
	async (outcome) => {
		const respond = vi.mocked(newComment).getMockImplementation();
		if (!respond) throw new Error("Missing comment response");
		const save = Promise.withResolvers<void>();
		vi.mocked(newComment).mockImplementationOnce(async (data) => {
			await save.promise;
			if (outcome === "failure") throw new Error("Offline");
			return respond(data);
		});
		vi.spyOn(console, "error").mockImplementation(() => {});
		await act(async () => {
			root.render(
				createElement(Toolbar, { data: video, disableReactions: true }),
			);
		});
		const open = container.querySelector("button");
		if (!open) throw new Error("Missing comment button");
		await act(async () => open.click());
		const input = container.querySelector("textarea");
		if (!input) throw new Error("Missing comment field");
		await change(input, "Only once");
		const pressEnter = () =>
			act(async () => {
				input.dispatchEvent(
					new KeyboardEvent("keydown", {
						key: "Enter",
						bubbles: true,
						cancelable: true,
					}),
				);
			});
		await pressEnter();
		await pressEnter();
		const submitButton = Array.from(container.querySelectorAll("button")).find(
			(button) => button.textContent === "Comment",
		);
		if (!submitButton) throw new Error("Missing submit button");
		expect(submitButton.disabled).toBe(true);
		await act(async () => submitButton.click());
		expect(newComment).toHaveBeenCalledOnce();

		await act(async () => save.resolve());

		if (outcome === "failure") {
			expect(input.value).toBe("Only once");
			await pressEnter();
			expect(newComment).toHaveBeenCalledTimes(2);
		} else {
			expect(container.querySelector("textarea")).toBeNull();
		}
	},
);

it("says so when a toolbar reaction fails to post", async () => {
	vi.mocked(newComment).mockRejectedValueOnce(new Error("Offline"));
	vi.spyOn(console, "error").mockImplementation(() => {});
	showError.mockReset();
	await act(async () => {
		root.render(createElement(Toolbar, { data: video }));
	});
	const reaction = container.querySelector<HTMLButtonElement>(
		'button[aria-label="Like"]',
	);
	if (!reaction) throw new Error("Missing reaction button");
	await act(async () => reaction.click());

	expect(newComment).toHaveBeenCalledOnce();
	expect(showError).toHaveBeenCalledExactlyOnceWith(
		"Couldn't add your reaction.",
		{ action: { label: "Retry", onClick: expect.any(Function) } },
	);

	const [, options] = showError.mock.calls[0] ?? [];
	await act(async () => options.action.onClick());
	expect(newComment).toHaveBeenCalledTimes(2);
	expect(vi.mocked(newComment).mock.calls[1]?.[0]).toEqual(
		vi.mocked(newComment).mock.calls[0]?.[0],
	);
});

it("leaves Space to each Timeline reaction button and handles playback only on the seek slider", async () => {
	const media = document.createElement("video");
	document.body.append(media);
	const play = vi.spyOn(media, "play").mockResolvedValue();
	const props = {
		videoRef: { current: media },
		stageRef: { current: null },
		fallbackDuration: 60,
		children: createElement(TimelineView, {
			videoId,
			comments: [],
			viewerSignedIn: true,
		}),
	};
	await act(async () => root.render(createElement(PlaybackProvider, props)));
	media.remove();
	const press = (element: HTMLElement, key: string) => {
		element.focus();
		const event = new KeyboardEvent("keydown", {
			key,
			cancelable: true,
			bubbles: true,
		});
		element.dispatchEvent(event);
		return event.defaultPrevented;
	};
	for (const { label } of REACTIONS) {
		const button = container.querySelector<HTMLButtonElement>(
			`button[aria-label="${label}"]`,
		);
		if (!button) throw new Error(`Missing ${label} reaction`);
		expect(press(button, " ")).toBe(false);
		expect(press(button, "ArrowRight")).toBe(false);
	}
	expect(play).not.toHaveBeenCalled();
	expect(media.currentTime).toBe(0);
	const slider = container.querySelector<HTMLElement>(
		'[role="slider"][aria-label="Seek"]',
	);
	if (!slider) throw new Error("Missing seek slider");
	await act(async () => {
		expect(press(slider, " ")).toBe(true);
		expect(press(slider, "ArrowRight")).toBe(true);
	});
	expect(play).toHaveBeenCalledOnce();
	expect(media.currentTime).toBeGreaterThan(0);
});
