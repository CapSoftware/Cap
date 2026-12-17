// @vitest-environment jsdom

import { act, createElement, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
	NeedsReply,
	type NeedsReplyItem,
} from "@/app/(org)/dashboard/caps/components/NeedsReply";

const mocks = vi.hoisted(() => ({
	markAsRead: vi.fn(),
	showError: vi.fn(),
}));

vi.mock("@/actions/notifications/mark-as-read", () => ({
	markAsRead: mocks.markAsRead,
}));
vi.mock("sonner", () => ({ toast: { error: mocks.showError } }));
vi.mock("next/link", () => ({
	default: ({ href, children }: { href: string; children: ReactNode }) =>
		createElement("a", { href }, children),
}));
// Exit animations never finish under jsdom, which would leave removed cards
// in the DOM.
vi.mock("motion/react", () => ({
	AnimatePresence: ({ children }: { children?: ReactNode }) => children,
	useReducedMotion: () => false,
	motion: {
		li: ({
			layout: _layout,
			exit: _exit,
			transition: _transition,
			...props
		}: Record<string, unknown> & { children?: ReactNode }) =>
			createElement("li", props),
	},
}));
vi.mock("@/components/SignedImageUrl", () => ({
	SignedImageUrl: () => null,
}));

let root: Root;
let container: HTMLDivElement;

const item = (id: string): NeedsReplyItem => ({
	id,
	href: `/s/video?comment=${id}`,
	authorName: `Author ${id}`,
	authorImage: null,
	videoTitle: "Q1 roadmap",
	content: `Comment ${id}`,
	ago: "2h ago",
});

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	mocks.markAsRead.mockReset();
	mocks.showError.mockReset();
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	vi.unstubAllGlobals();
});

async function render(items: NeedsReplyItem[]) {
	await act(async () => {
		root.render(createElement(NeedsReply, { items }));
	});
}

const shown = () =>
	Array.from(container.querySelectorAll("li > p"), (p) =>
		p.textContent?.trim(),
	);

async function done(id: string) {
	const button = container.querySelector<HTMLButtonElement>(
		`[aria-label="Mark Author ${id}'s comment as done"]`,
	);
	if (!button) throw new Error(`Missing Done for ${id}`);
	await act(async () => button.click());
}

describe("needs your reply", () => {
	it("follows a fresh server list instead of keeping the first one", async () => {
		await render([item("a"), item("b")]);
		expect(shown()).toEqual(["Comment a", "Comment b"]);
		await render([item("c")]);
		expect(shown()).toEqual(["Comment c"]);
	});

	it("hides a card on Done and keeps it hidden when the list refreshes", async () => {
		mocks.markAsRead.mockResolvedValue(undefined);
		await render([item("a"), item("b")]);
		await done("a");
		expect(mocks.markAsRead).toHaveBeenCalledWith("a");
		expect(shown()).toEqual(["Comment b"]);
		await render([item("a"), item("b")]);
		expect(shown()).toEqual(["Comment b"]);
	});

	it("moves focus to the next reply and then back to the library", async () => {
		mocks.markAsRead.mockResolvedValue(undefined);
		container.id = "dashboard-main";
		container.tabIndex = -1;
		await render([item("a"), item("b")]);
		container.querySelector<HTMLButtonElement>("button")?.focus();
		await done("a");
		expect(document.activeElement?.getAttribute("href")).toBe(item("b").href);
		container.querySelector<HTMLButtonElement>("button")?.focus();
		await done("b");
		expect(document.activeElement).toBe(container);
	});

	it("brings the card back when marking it done fails", async () => {
		mocks.markAsRead.mockRejectedValue(new Error("offline"));
		await render([item("a")]);
		await done("a");
		expect(shown()).toEqual(["Comment a"]);
		expect(mocks.showError).toHaveBeenCalled();
	});
});
