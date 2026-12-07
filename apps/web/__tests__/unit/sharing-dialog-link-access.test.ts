// @vitest-environment jsdom

import { Video } from "@cap/web-domain";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { SharingDialog } from "@/app/(org)/dashboard/caps/components/SharingDialog";

const mocks = vi.hoisted(() => ({
	share: vi.fn(),
	setPassword: vi.fn(),
	toast: { error: vi.fn(), success: vi.fn(), info: vi.fn(), warning: vi.fn() },
}));

vi.mock("@/actions/caps/share", () => ({ shareCap: mocks.share }));
vi.mock("@/actions/videos/password", () => ({
	setVideoPassword: mocks.setPassword,
	removeVideoPassword: vi.fn(),
}));
vi.mock("@/actions/videos/viewer-invites", () => ({
	getVideoViewerGrants: async () => [],
	inviteVideoViewer: vi.fn(),
	revokeVideoViewer: vi.fn(),
}));
vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => undefined,
}));
vi.mock("next/navigation", () => ({
	useRouter: () => ({ refresh: vi.fn() }),
}));
vi.mock("sonner", () => ({ toast: mocks.toast }));
vi.mock("@/utils/public-env", () => ({
	usePublicEnv: () => ({ webUrl: "https://cap.example" }),
}));
vi.mock("@cap/utils", async () => await import("@cap/utils/helpers"));
vi.mock("@cap/ui", async () => ({
	...(await import("../../../../packages/ui/src/components/Button")),
	...(await import("../../../../packages/ui/src/components/Dialog")),
	...(await import("../../../../packages/ui/src/components/Switch")),
	...(await import("../../../../packages/ui/src/components/input/Input")),
}));

let root: Root;
let container: HTMLDivElement;
let queryClient: QueryClient;

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	mocks.share.mockReset();
	mocks.share.mockResolvedValue({ success: true });
	mocks.setPassword.mockReset();
	mocks.setPassword.mockResolvedValue({ success: true });
	mocks.toast.success.mockReset();
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
	queryClient = new QueryClient({
		defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
	});
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	queryClient.clear();
	vi.unstubAllGlobals();
});

async function flushUpdates() {
	await act(async () => {
		await new Promise((resolve) => setTimeout(resolve, 0));
	});
}

async function render(props: {
	isPublic?: boolean;
	allowedEmailDomain?: string | null;
	allowLinkOverride?: boolean;
	linkOpenToAnyone?: boolean;
}) {
	await act(async () => {
		root.render(
			createElement(
				QueryClientProvider,
				{ client: queryClient },
				createElement(SharingDialog, {
					isOpen: true,
					onClose: vi.fn(),
					capId: Video.VideoId.make("video-id"),
					capName: "Test video",
					sharedSpaces: [],
					onSharingUpdated: vi.fn(),
					isPublic: true,
					...props,
				}),
			),
		);
	});
	await flushUpdates();
}

const button = (label: string) =>
	Array.from(document.querySelectorAll("button")).find(
		(element) => element.textContent === label,
	);

// Link access is one radio per choice; its first line is the label.
const option = (label: string) =>
	Array.from(
		document.querySelectorAll<HTMLButtonElement>("[role='radio']"),
	).find(
		(element) =>
			element.firstElementChild?.nextElementSibling?.firstElementChild
				?.textContent === label,
	);

async function choose(label: string) {
	const target = option(label);
	if (!target) throw new Error(`Missing ${label} option`);
	await act(async () => target.click());
	await flushUpdates();
}

const text = () => document.body.textContent ?? "";

async function click(label: string) {
	const target = button(label);
	if (!target) throw new Error(`Missing ${label} button`);
	await act(async () => target.click());
	await flushUpdates();
}

describe("sharing dialog link access", () => {
	it("offers no choice in a restricted organization that has not allowed it", async () => {
		await render({ allowedEmailDomain: "company.com" });
		expect(text()).toContain("Only users with matching email can view");
		expect(
			option("People with a matching email")?.getAttribute("aria-checked"),
		).toBe("true");
		expect(option("Anyone with the link")).toBeUndefined();

		// Nothing changed yet, so there is nothing to save.
		expect(button("Save")?.disabled).toBe(true);
		await click("Save");
		expect(mocks.share).not.toHaveBeenCalled();
	});

	it("offers no choice when the organization has no restriction", async () => {
		await render({ allowedEmailDomain: null, allowLinkOverride: true });
		expect(text()).toContain("Anyone on the internet with the link can view");
		expect(option("People with a matching email")).toBeUndefined();
	});

	it("hides the choice while the link is private", async () => {
		await render({
			isPublic: false,
			allowedEmailDomain: "company.com",
			allowLinkOverride: true,
		});
		expect(
			option("Only people with access")?.getAttribute("aria-checked"),
		).toBe("true");
		expect(option("Anyone with the link")?.getAttribute("aria-checked")).toBe(
			"false",
		);
	});

	it("opens one link to anyone and saves only that change", async () => {
		await render({
			allowedEmailDomain: "company.com",
			allowLinkOverride: true,
		});
		expect(
			option("People with a matching email")?.getAttribute("aria-checked"),
		).toBe("true");

		await choose("Anyone with the link");
		expect(
			option("People with a matching email")?.getAttribute("aria-checked"),
		).toBe("false");
		expect(option("Anyone with the link")?.getAttribute("aria-checked")).toBe(
			"true",
		);

		await click("Save");
		expect(mocks.share.mock.calls[0]?.[0]).toEqual({
			capId: "video-id",
			spaceIds: [],
			public: true,
			linkAccess: "anyone",
		});
		expect(mocks.toast.success).toHaveBeenCalledWith(
			"Anyone with the link can now view",
		);
	});

	it("restores the restriction on an opened link", async () => {
		await render({
			allowedEmailDomain: "company.com",
			allowLinkOverride: true,
			linkOpenToAnyone: true,
		});
		expect(option("Anyone with the link")?.getAttribute("aria-checked")).toBe(
			"true",
		);

		await choose("People with a matching email");
		await click("Save");
		expect(mocks.share.mock.calls[0]?.[0]).toMatchObject({
			linkAccess: "restricted",
		});
		expect(mocks.toast.success).toHaveBeenCalledWith(
			"Link limited to matching emails",
		);
	});

	it("moves the access choice with arrow keys from one tab stop", async () => {
		await render({ allowedEmailDomain: null, allowLinkOverride: true });
		const radios = () =>
			Array.from(
				document.querySelectorAll<HTMLButtonElement>("[role='radio']"),
			);
		expect(radios().map((radio) => radio.tabIndex)).toEqual([0, -1]);

		const group = document.querySelector<HTMLElement>("[role='radiogroup']");
		if (!group) throw new Error("Missing link access group");
		await act(async () => {
			group.dispatchEvent(
				new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }),
			);
		});
		await flushUpdates();
		expect(
			option("Only people with access")?.getAttribute("aria-checked"),
		).toBe("true");
		expect(document.activeElement).toBe(option("Only people with access"));
		expect(radios().map((radio) => radio.tabIndex)).toEqual([-1, 0]);
	});

	it("sends no link access when an opened link is left untouched", async () => {
		await render({
			allowedEmailDomain: "company.com",
			allowLinkOverride: true,
			linkOpenToAnyone: true,
		});
		expect(button("Save")?.disabled).toBe(true);
		await click("Save");
		expect(mocks.share).not.toHaveBeenCalled();
	});

	it("keeps unsaved link and password edits through a page refresh", async () => {
		const props = {
			allowedEmailDomain: "company.com",
			allowLinkOverride: true,
		};
		await render(props);
		await choose("Anyone with the link");

		const passwordSwitch = Array.from(
			document.querySelectorAll<HTMLButtonElement>("button[role='switch']"),
		).find((element) =>
			element.parentElement?.textContent?.includes(
				"Restrict access with a password",
			),
		);
		if (!passwordSwitch) throw new Error("Missing password switch");
		await act(async () => passwordSwitch.click());
		const passwordInput = () => {
			const input = document.querySelector<HTMLInputElement>(
				"input[type='password']",
			);
			if (!input) throw new Error("Missing password input");
			return input;
		};
		const setter = Object.getOwnPropertyDescriptor(
			HTMLInputElement.prototype,
			"value",
		)?.set;
		await act(async () => {
			setter?.call(passwordInput(), "secret-pass");
			passwordInput().dispatchEvent(new Event("input", { bubbles: true }));
		});

		// Inviting or removing a viewer refreshes the page, which renders the
		// dialog again with a new sharedSpaces array.
		await render(props);
		expect(option("Anyone with the link")?.getAttribute("aria-checked")).toBe(
			"true",
		);
		expect(passwordInput().value).toBe("secret-pass");

		await click("Save");
		expect(mocks.share.mock.calls[0]?.[0]).toEqual({
			capId: "video-id",
			spaceIds: [],
			public: true,
			linkAccess: "anyone",
		});
		expect(mocks.setPassword).toHaveBeenCalledWith("video-id", "secret-pass");
	});
});
