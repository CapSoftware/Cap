// @vitest-environment jsdom

import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { DashboardSearch } from "@/app/(org)/dashboard/_components/Navbar/DashboardSearch";
import type { DashboardVideoSearchResult } from "@/app/(org)/dashboard/_components/Navbar/search";

const mocks = vi.hoisted(() => ({
	organizationId: "org",
	push: vi.fn(),
	searchDashboardVideos: vi.fn(),
	spacesData: [] as Array<Record<string, unknown>>,
}));

vi.mock("@cap/utils", async () => await import("@cap/utils/helpers"));
vi.mock("@cap/ui", async () => ({
	...(await import("../../../../packages/ui/src/components/Cmdk")),
	...(await import("../../../../packages/ui/src/components/Dialog")),
}));
vi.mock("next/navigation", () => ({
	usePathname: () => "/dashboard/caps",
	useRouter: () => ({ push: mocks.push }),
}));
vi.mock("hooks/useDetectPlatform", () => ({
	useDetectPlatform: () => ({ platform: "macos" }),
}));
vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => ({
		activeOrganization: {
			organization: { id: mocks.organizationId, ownerId: "user" },
			members: [{ userId: "user", role: "owner" }],
		},
		spacesData: mocks.spacesData,
		user: { id: "user" },
	}),
}));
vi.mock("@/app/(org)/dashboard/_components/Navbar/search", () => ({
	searchDashboardVideos: mocks.searchDashboardVideos,
}));

const hostileText: Array<[string, string]> = [
	["double quotes", 'Say "hello" to the team'],
	["a backslash", "C:\\Users\\demo\\"],
	["a closing bracket", 'Sprint review "] done'],
	["a newline", "Line one\nLine two"],
];

const video = (id: string, name: string, ownerName = "Sam") =>
	({
		id,
		name,
		ownerName,
		createdAt: "2026-01-01T00:00:00.000Z",
		duration: 65,
		isScreenshot: false,
	}) as DashboardVideoSearchResult;

const space = (id: string, name: string) => ({
	id,
	name,
	description: name,
	privacy: "Public",
	primary: false,
	videoCount: 1,
	memberCount: 1,
});

let root: Root;
let container: HTMLDivElement;

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	vi.stubGlobal(
		"ResizeObserver",
		class {
			observe() {}
			unobserve() {}
			disconnect() {}
		},
	);
	Element.prototype.scrollIntoView = () => {};
	mocks.organizationId = "org";
	mocks.spacesData = [];
	mocks.searchDashboardVideos.mockResolvedValue({
		videos: [],
		transcripts: [],
	});
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	vi.unstubAllGlobals();
});

const settle = (ms = 0) =>
	act(async () => {
		await new Promise((resolve) => setTimeout(resolve, ms));
	});

const items = () => [...document.querySelectorAll<HTMLElement>("[cmdk-item]")];

const selectedItems = () =>
	items().filter((item) => item.getAttribute("aria-selected") === "true");

const input = () => {
	const element = document.querySelector<HTMLInputElement>("[cmdk-input]");
	if (!element) throw new Error("Search input not found");
	return element;
};

async function openSearch() {
	await act(async () => {
		root.render(createElement(DashboardSearch));
	});
	await act(async () => {
		document
			.querySelector<HTMLButtonElement>('[aria-label="Search dashboard"]')
			?.click();
	});
	await settle();
}

async function type(value: string) {
	await act(async () => {
		const setValue = Object.getOwnPropertyDescriptor(
			HTMLInputElement.prototype,
			"value",
		)?.set;
		setValue?.call(input(), value);
		input().dispatchEvent(new Event("input", { bubbles: true }));
	});
	await settle(250);
}

async function hover(row: HTMLElement | undefined) {
	if (!row) throw new Error("Result row not found");
	await act(async () => {
		row.dispatchEvent(new MouseEvent("pointermove", { bubbles: true }));
	});
	await settle();
}

async function press(key: string) {
	await act(async () => {
		input().dispatchEvent(
			new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }),
		);
	});
	await settle();
}

describe("dashboard search results", () => {
	it.each(hostileText)(
		"renders and opens a video whose title has %s",
		async (_label, name) => {
			mocks.searchDashboardVideos.mockResolvedValue({
				videos: [video("video-1", name)],
				transcripts: [],
			});
			await openSearch();
			await type("se");

			const row = items().find((item) => item.textContent?.includes("Sam"));
			await hover(row);
			expect(selectedItems()).toEqual([row]);
			expect(input().getAttribute("aria-activedescendant")).toBe(row?.id);

			await press("Enter");
			expect(mocks.push).toHaveBeenCalledWith("/s/video-1");
		},
	);

	it.each(hostileText)(
		"renders a video whose owner name has %s",
		async (_label, ownerName) => {
			mocks.searchDashboardVideos.mockResolvedValue({
				videos: [video("video-1", "Weekly sync", ownerName)],
				transcripts: [],
			});
			await openSearch();
			await type("we");

			const row = items().find((item) =>
				item.textContent?.includes("Weekly sync"),
			);
			await hover(row);
			expect(selectedItems()).toEqual([row]);
			expect(input().getAttribute("aria-activedescendant")).toBe(row?.id);
		},
	);

	it.each(hostileText)(
		"renders and opens a space whose name has %s",
		async (_label, name) => {
			mocks.spacesData = [space("space-1", name)];
			await openSearch();

			const row = items().find((item) =>
				item.textContent?.includes("1 video · 1 member"),
			);
			await hover(row);
			expect(selectedItems()).toEqual([row]);
			expect(input().getAttribute("aria-activedescendant")).toBe(row?.id);

			await press("Enter");
			expect(mocks.push).toHaveBeenCalledWith("/dashboard/spaces/space-1");
		},
	);

	it("keeps videos with identical titles and owners separately selectable", async () => {
		mocks.searchDashboardVideos.mockResolvedValue({
			videos: [video("video-1", "Untitled"), video("video-2", "Untitled")],
			transcripts: [],
		});
		await openSearch();
		await type("un");

		const rows = items().filter((item) =>
			item.textContent?.includes("Untitled"),
		);
		expect(rows).toHaveLength(2);
		await hover(rows[1]);
		expect(selectedItems()).toEqual([rows[1]]);

		await press("Enter");
		expect(mocks.push).toHaveBeenCalledWith("/s/video-2");
	});

	it("opens a transcript match at the moment the phrase was said", async () => {
		mocks.searchDashboardVideos.mockResolvedValue({
			videos: [],
			transcripts: [
				{
					id: "video-9",
					name: "Weekly sync",
					ownerName: "Sam",
					createdAt: "2026-01-01T00:00:00.000Z",
					duration: 900,
					momentCount: 4,
					moments: [
						{
							seconds: 72,
							before: "…The ",
							match: "Stripe webhook",
							after: " keeps retrying…",
						},
						{
							seconds: 605,
							before: "fix the ",
							match: "Stripe webhook",
							after: " handler",
						},
					],
				},
			],
		});
		await openSearch();
		await type("stripe webhook");

		const rows = items().filter((item) =>
			item.textContent?.includes("Stripe webhook"),
		);
		expect(rows.map((row) => row.querySelector("mark")?.textContent)).toEqual([
			"Stripe webhook",
			"Stripe webhook",
		]);
		expect(rows[0]?.textContent).toContain("1:12");
		expect(rows[1]?.textContent).toContain("10:05");
		expect(rows[1]?.textContent).toContain("2 more mentions");

		await hover(rows[1]);
		await press("Enter");
		expect(mocks.push).toHaveBeenCalledWith("/s/video-9?t=605");
	});

	it.each([
		["failed", "transcriptsFailed", "Transcripts couldn't be searched"],
		["was cut short", "transcriptsTruncated", "Too many videos mention these"],
	])(
		"says so and asks again when the transcript half %s",
		async (_label, flag, message) => {
			mocks.searchDashboardVideos.mockResolvedValue({
				videos: [video("video-1", "Stripe review")],
				transcripts: [],
			});
			mocks.searchDashboardVideos.mockResolvedValueOnce({
				videos: [],
				transcripts: [],
				[flag]: true,
			});
			await openSearch();
			await type("stripe");
			expect(document.body.textContent).toContain(message);
			expect(document.body.textContent).toContain("No titles match");

			await type("");
			await type("stripe");
			expect(document.body.textContent).toContain("Stripe review");
			expect(document.body.textContent).not.toContain(message);
		},
	);

	it("searches again after switching organization", async () => {
		mocks.searchDashboardVideos.mockResolvedValueOnce({
			videos: [video("video-1", "Stripe review")],
			transcripts: [],
		});
		await openSearch();
		await type("stripe");
		expect(document.body.textContent).toContain("Stripe review");

		mocks.organizationId = "org-2";
		await type("");
		await type("stripe");
		expect(document.body.textContent).not.toContain("Stripe review");
		expect(mocks.searchDashboardVideos).toHaveBeenLastCalledWith(
			"stripe",
			"org-2",
		);
	});

	it("skips searches that went out of date while another was running", async () => {
		let finish = (_results: unknown) => {};
		mocks.searchDashboardVideos.mockClear();
		mocks.searchDashboardVideos.mockReturnValueOnce(
			new Promise((resolve) => {
				finish = resolve;
			}),
		);
		await openSearch();
		for (const query of ["st", "stri", "stripe"]) await type(query);
		expect(mocks.searchDashboardVideos.mock.calls).toEqual([["st", "org"]]);

		finish({ videos: [], transcripts: [] });
		await settle();
		expect(mocks.searchDashboardVideos.mock.calls).toEqual([
			["st", "org"],
			["stripe", "org"],
		]);
	});
});
