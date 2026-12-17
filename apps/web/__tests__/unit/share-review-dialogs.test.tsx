// @vitest-environment jsdom

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AuthOverlay } from "@/app/s/[videoId]/_components/AuthOverlay";
import { TimelineMobileSheet } from "@/app/s/[videoId]/_components/timeline/TimelineMobileSheet";
import {
	TimelineProvider,
	useTimelineActions,
} from "@/app/s/[videoId]/_components/timeline/TimelineProvider";
import type { CommentType } from "@/app/s/[videoId]/Share";

vi.mock("@cap/ui", async () => ({
	...(await import("../../../../packages/ui/src/components/Dialog")),
	...(await import("../../../../packages/ui/src/components/Input/Input")),
	Button: (await import("../../../../packages/ui/src/components/Button"))
		.Button,
	LogoBadge: () => null,
}));
vi.mock("@/components/SignedImageUrl", () => ({ SignedImageUrl: () => null }));
vi.mock("@/app/s/[videoId]/_components/media-comment/MediaCommentBody", () => ({
	MediaCommentBody: () => null,
}));
vi.mock("@/app/utils/analytics", () => ({ trackEvent: vi.fn() }));
vi.mock("@/utils/public-env", () => ({
	usePublicEnv: () => ({ googleAuthAvailable: false }),
}));
vi.mock("next/navigation", () => ({
	useParams: () => ({ videoId: "video" }),
	useRouter: () => ({}),
}));
vi.mock("next-auth/react", () => ({
	signIn: vi.fn(async () => ({ ok: true })),
}));

let root: Root;
let host: HTMLDivElement;

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	host = document.createElement("div");
	document.body.append(host);
	root = createRoot(host);
});

afterEach(async () => {
	await act(async () => root.unmount());
	host.remove();
	vi.unstubAllGlobals();
});

const comment = {
	id: "review",
	content: "Can we trim this?",
	type: "text",
	createdAt: new Date(),
	timestamp: 12,
} as CommentType;

function Marker() {
	const { setExpandedId } = useTimelineActions();
	return (
		<button
			type="button"
			data-timeline-node=""
			data-comment-id={comment.id}
			onClick={() => setExpandedId(comment.id)}
		>
			Review
		</button>
	);
}

function Timeline({ compact }: { compact: boolean }) {
	return (
		<TimelineProvider compact={compact} hasHover={!compact} duration={60}>
			<Marker />
			<TimelineMobileSheet
				branches={[{ kind: "single", id: comment.id, lane: 0, t: 12, comment }]}
				onSeek={vi.fn()}
			/>
		</TimelineProvider>
	);
}

it.each(["Escape", "Close", "resize"])(
	"returns focus to the timeline marker after %s",
	async (action) => {
		await act(async () => root.render(<Timeline compact />));
		const marker = host.querySelector("button");
		if (!marker) throw new Error("Missing comment marker");
		await act(async () => marker.click());
		const close = document.querySelector<HTMLButtonElement>(
			'[aria-label="Close comments"]',
		);
		if (!close) throw new Error("Missing close control");
		expect(document.activeElement).toBe(close);
		await act(async () => {
			if (action === "Close") close.click();
			else if (action === "resize") root.render(<Timeline compact={false} />);
			else
				close.dispatchEvent(
					new KeyboardEvent("keydown", {
						key: "Escape",
						bubbles: true,
						cancelable: true,
					}),
				);
		});
		for (
			let attempt = 0;
			attempt < 50 && document.activeElement !== marker;
			attempt++
		) {
			await act(async () => {
				await new Promise((resolve) => setTimeout(resolve, 20));
			});
		}
		expect(document.activeElement).toBe(marker);
		expect(document.querySelector('[role="dialog"]')).toBeNull();
	},
);

it.each([
	["react", "to post your reaction."],
	["comment", "to sign in and write a comment."],
] as const)(
	"explains the %s action on the email code step",
	async (reason, instruction) => {
		const client = new QueryClient();
		await act(async () =>
			root.render(
				<QueryClientProvider client={client}>
					<AuthOverlay reason={reason} isOpen onClose={vi.fn()} />
				</QueryClientProvider>,
			),
		);
		const input = document.querySelector<HTMLInputElement>(
			'input[type="email"]',
		);
		if (!input?.form) throw new Error("Missing sign-in form");
		await act(async () => {
			const setter = Object.getOwnPropertyDescriptor(
				HTMLInputElement.prototype,
				"value",
			)?.set;
			setter?.call(input, "viewer@example.com");
			input.dispatchEvent(new Event("input", { bubbles: true }));
		});
		await act(async () => input.form?.requestSubmit());
		expect(document.querySelector('[role="dialog"]')?.textContent).toContain(
			`viewer@example.com ${instruction}`,
		);
		expect(document.activeElement?.getAttribute("autocomplete")).toBe(
			"one-time-code",
		);
		client.clear();
	},
);
