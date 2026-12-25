// @vitest-environment jsdom

import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const writeText = vi.hoisted(() => vi.fn<(text: string) => Promise<void>>());

vi.mock("@/components/lazy-toast", () => ({
	toast: { error: vi.fn(), success: vi.fn() },
}));
vi.mock("@/utils/public-env", () => ({
	usePublicEnv: () => ({ webUrl: "https://cap.so" }),
}));
vi.mock("@/app/s/[videoId]/_components/playback/PlaybackContext", () => {
	const playback = { getCurrentTime: () => 42 };
	return { useOptionalPlayback: () => playback };
});
vi.mock("@cap/ui", async () => ({
	...(await import("../../../../packages/ui/src/components/Button")),
	...(await import("../../../../packages/ui/src/components/Dialog")),
	...(await import("../../../../packages/ui/src/components/Switch")),
	...(await import("../../../../packages/ui/src/components/input/Input")),
}));

import { ShareLinkDialog } from "@/app/s/[videoId]/_components/ShareLinkDialog";

let root: Root;
let container: HTMLDivElement;

beforeEach(async () => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	writeText.mockReset();
	writeText.mockResolvedValue();
	Object.defineProperty(navigator, "clipboard", {
		configurable: true,
		value: { writeText },
	});
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
	await act(async () =>
		root.render(
			createElement(ShareLinkDialog, {
				open: true,
				onOpenChange: vi.fn(),
				videoId: "abc123",
				videoTitle: "Demo",
				shareUrl: "https://cap.so/s/abc123",
				isPublic: true,
			}),
		),
	);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	vi.unstubAllGlobals();
});

const labels = () =>
	[...document.querySelectorAll("button")].map((button) =>
		button.textContent?.trim(),
	);
const click = async (label: string) => {
	const button = [...document.querySelectorAll("button")].find(
		(element) => element.textContent?.trim() === label,
	);
	if (!button) throw new Error(`${label} button is missing`);
	await act(async () => button.click());
};
const shareAtMoment = () =>
	act(async () => {
		const box = document.querySelector<HTMLInputElement>(
			'input[type="checkbox"]',
		);
		if (!box) throw new Error("The timestamp checkbox is missing");
		box.click();
	});

describe("share dialog copy buttons", () => {
	it("confirms only the button that copied", async () => {
		await click("Copy plain link");

		expect(writeText).toHaveBeenCalledExactlyOnceWith(
			"https://cap.so/s/abc123",
		);
		expect(labels()).toContain("Copied");
		expect(labels()).toContain("Copy link");
		expect(labels()).not.toContain("Copy plain link");
	});

	it("stops saying Copied once the link changes", async () => {
		await click("Copy plain link");
		await shareAtMoment();

		expect(labels()).not.toContain("Copied");
		await click("Copy plain link");
		expect(writeText).toHaveBeenLastCalledWith("https://cap.so/s/abc123?t=42");
		expect(labels()).toContain("Copied");
	});

	it("does not confirm an old copy that finishes after the link changes", async () => {
		const copy = Promise.withResolvers<void>();
		writeText.mockReturnValue(copy.promise);
		await click("Copy plain link");
		await shareAtMoment();
		await act(async () => copy.resolve());

		expect(labels()).not.toContain("Copied");
	});
});
