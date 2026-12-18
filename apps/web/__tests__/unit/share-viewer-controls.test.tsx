// @vitest-environment jsdom

import { act, type ComponentProps } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { PlayerCommentMarkers } from "@/app/s/[videoId]/_components/PlayerCommentMarkers";
import { ShareHeader } from "@/app/s/[videoId]/_components/ShareHeader";

const state = vi.hoisted(() => ({
	viewer: null as { id: string } | null,
	download: vi.fn(),
}));

vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_IS_CAP: "true" },
	NODE_ENV: "test",
}));
vi.mock("@cap/utils", async () => import("@cap/utils/helpers"));
vi.mock("@cap/ui", async () => ({
	...(await import("../../../../packages/ui/src/components/Dropdown")),
	Logo: () => null,
}));
vi.mock("@cap/web-backend/src/Storage/custom-thumbnail", () => ({
	getCustomThumbnailMetadata: () => null,
}));
vi.mock("@cap/web-domain", () => ({ Video: {} }));
vi.mock("@tanstack/react-query", () => ({
	useQueryClient: () => ({}),
	useQuery: () => ({ data: null }),
	skipToken: Symbol(),
}));
vi.mock("next/navigation", () => ({ useRouter: () => ({}) }));
vi.mock("@/app/Layout/AuthContext", () => ({
	useCurrentUser: () => state.viewer,
}));
vi.mock("@/utils/public-env", () => ({
	usePublicEnv: () => ({ webUrl: "https://cap.so" }),
}));
vi.mock("@/app/(org)/dashboard/DashboardContext", () => ({
	useDashboardContext: () => null,
}));
vi.mock("@/components/SignedImageUrl", () => ({ SignedImageUrl: () => null }));
vi.mock("@/actions/organization/shareable-link-icon", () => ({}));
vi.mock("@/app/(org)/dashboard/_components/Navbar/server", () => ({
	updateActiveOrganization: vi.fn(),
}));
vi.mock("@/actions/videos/edit-title", () => ({}));
vi.mock("@/app/s/[videoId]/_components/use-video-download", () => ({
	useVideoDownload: () => ({ download: state.download, isDownloading: false }),
}));
let root: Root;
let host: HTMLDivElement;
const data = {
	id: "abc",
	owner: { id: "owner", isPro: true },
	name: "Roadmap",
	source: { type: "desktopMP4" },
	public: true,
	createdAt: new Date(),
} as unknown as ComponentProps<typeof ShareHeader>["data"];

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	vi.stubGlobal(
		"ResizeObserver",
		class {
			constructor(
				private callback: (
					entries: { contentRect: { width: number } }[],
				) => void,
			) {}
			observe() {
				this.callback([{ contentRect: { width: 480 } }]);
			}
			unobserve() {}
			disconnect() {}
		},
	);
	state.viewer = null;
	state.download.mockReset();
	host = document.createElement("div");
	document.body.append(host);
	root = createRoot(host);
});
afterEach(() => {
	act(() => root.unmount());
	host.remove();
	vi.unstubAllGlobals();
});

describe("share page viewer actions", () => {
	it.each([true, false])(
		"keeps signed-out navigation and respects canDownload=%s",
		async (canDownload) => {
			act(() =>
				root.render(
					<ShareHeader
						data={data}
						branding={{ type: "cap" }}
						canDownload={canDownload}
					/>,
				),
			);
			const more = host.querySelector<HTMLButtonElement>(
				'[aria-label="More options"]',
			);
			if (!more) throw new Error("Missing menu");
			expect(
				host.querySelector('a[href^="/signup"]')?.getAttribute("href"),
			).toContain("next=%2Fs%2Fabc");
			await act(async () => {
				more.dispatchEvent(
					new KeyboardEvent("keydown", { key: "Enter", bubbles: true }),
				);
			});
			const menu = document.querySelector('[role="menu"]');
			expect(menu?.querySelector('a[href^="/pricing"]')).not.toBeNull();
			const download = [
				...(menu?.querySelectorAll<HTMLElement>('[role="menuitem"]') ?? []),
			].find((e) => e.textContent === "Download");
			expect(Boolean(download)).toBe(canDownload);
			if (download) {
				act(() => download.click());
				expect(state.download).toHaveBeenCalledWith("current");
			}
		},
	);
	it("keeps direct download and hides promotions on an unbranded page", () => {
		act(() =>
			root.render(<ShareHeader data={data} branding={null} canDownload />),
		);
		expect(
			host.querySelector('[aria-label="More options"], a[href^="/signup"]'),
		).toBeNull();
		const button = host.querySelector<HTMLButtonElement>(
			'[aria-label="Download"]',
		);
		act(() => button?.click());
		expect(state.download).toHaveBeenCalledWith("current");
	});
	it.each([
		["owner", true],
		["member", true],
		["visitor", false],
		[null, false],
	] as const)("limits the analytics link for %s", (viewer, allowed) => {
		state.viewer = viewer ? { id: viewer } : null;
		act(() =>
			root.render(
				<ShareHeader
					data={data}
					part="title"
					views={43}
					canViewAnalytics={viewer !== "visitor"}
				/>,
			),
		);
		expect(host.textContent?.match(/43 views/g)).toHaveLength(1);
		expect(
			host.querySelectorAll('a[href="/dashboard/analytics?capId=abc"]'),
		).toHaveLength(allowed ? 1 : 0);
	});
	it("keeps reactions quiet until focus and lets viewers seek within a cluster", () => {
		const seek = vi.fn();
		act(() =>
			root.render(
				<PlayerCommentMarkers
					duration={60}
					visible
					onSeek={seek}
					comments={[
						{ id: "a", type: "text", content: "Please trim", timestamp: 1 },
						{ id: "b", type: "emoji", content: "🙌", timestamp: 2 },
						{ id: "c", type: "emoji", content: "👍", timestamp: 60 },
					]}
				/>,
			),
		);
		const markers = host.querySelectorAll<HTMLButtonElement>(
			"[data-comment-stamp] > button",
		);
		expect(markers).toHaveLength(2);
		expect(host.textContent).toBe("");
		const first = markers[0];
		if (!first) throw new Error("Missing first marker");
		expect(first.ariaLabel).toBe("2 comments and reactions at 0:01");
		act(() => first.focus());
		const card = document.getElementById(
			first.getAttribute("aria-describedby") ?? "",
		);
		expect(card?.textContent).toContain("🙌");
		act(() => card?.querySelectorAll("button")[1]?.click());
		expect(seek).toHaveBeenCalledWith(2);
		act(() => {
			first.dispatchEvent(
				new KeyboardEvent("keydown", { key: "End", bubbles: true }),
			);
		});
		expect(document.activeElement).toBe(markers[1]);
		expect(host.textContent).toContain("👍");
	});
});
