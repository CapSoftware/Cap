// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import Top from "@/app/(org)/dashboard/_components/Navbar/Top";
import { OPEN_MESSENGER_EVENT } from "@/app/Layout/messenger-events";

const state = vi.hoisted(() => ({
	pathname: "/dashboard/import/file",
	upgrade: vi.fn(),
}));

vi.mock("@cap/env", () => ({ buildEnv: { NEXT_PUBLIC_IS_CAP: "true" } }));
vi.mock("@uidotdev/usehooks", () => ({
	useClickAway: () => ({ current: null }),
}));
vi.mock("@cap/utils", async () => await import("@cap/utils/helpers"));
vi.mock(
	"@cap/ui",
	async () => await import("../../../../packages/ui/src/components/Dropdown"),
);
vi.mock("next/navigation", () => ({ usePathname: () => state.pathname }));
vi.mock("next-auth/react", () => ({ signOut: vi.fn() }));
vi.mock("@/app/utils/analytics", () => ({ resetUser: vi.fn() }));
vi.mock("@/components/SignedImageUrl", () => ({ SignedImageUrl: () => null }));
vi.mock("@/app/(org)/dashboard/_components/Navbar/Items", () => ({
	default: () => null,
}));
vi.mock("@/app/(org)/dashboard/_components/Navbar/DashboardSearch", () => ({
	DashboardSearch: () => <button type="button">Search</button>,
}));
vi.mock("@/app/(org)/dashboard/_components/Notifications", () => ({
	default: () => null,
}));
vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => ({
		user: { name: "Sam", email: "sam@example.com", isPro: false },
		anyNewNotifications: true,
		setUpgradeModalOpen: state.upgrade,
	}),
	useThemePreference: () => ({ preference: "system" }),
}));

let root: Root;
let container: HTMLDivElement;
let rail: EventTarget & { matches: boolean };

beforeEach(() => {
	vi.useFakeTimers();
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	rail = Object.assign(new EventTarget(), { matches: false });
	const wide = Object.assign(new EventTarget(), { matches: false });
	vi.stubGlobal("matchMedia", (query: string) =>
		query === "(min-width: 768px)" ? rail : wide,
	);
	vi.stubGlobal(
		"ResizeObserver",
		class {
			observe() {}
			unobserve() {}
			disconnect() {}
		},
	);
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(() => {
	act(() => root.unmount());
	container.remove();
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

const drawer = () => document.querySelector('[role="dialog"]');

function openDrawer() {
	act(() => root.render(<Top />));
	const trigger = container.querySelector<HTMLButtonElement>(
		'[aria-label="Open navigation"]',
	);
	if (!trigger) throw new Error("Missing navigation trigger");
	act(() => trigger.click());
	expect(drawer()).not.toBeNull();
	return trigger;
}

describe("dashboard phone navigation", () => {
	it("releases focus, scrolling and the page when the rail replaces the drawer", async () => {
		const main = container;
		main.id = "dashboard-main";
		main.tabIndex = -1;
		const trigger = openDrawer();
		expect(container.getAttribute("aria-hidden")).toBe("true");
		expect(document.body.style.pointerEvents).toBe("none");
		expect(document.body.hasAttribute("data-scroll-locked")).toBe(true);

		act(() => {
			rail.matches = true;
			rail.dispatchEvent(new Event("change"));
		});
		await act(async () => {
			await vi.runOnlyPendingTimersAsync();
		});
		expect(drawer()).toBeNull();
		expect(document.body.style.pointerEvents).toBe("");
		expect(document.body.hasAttribute("data-scroll-locked")).toBe(false);
		expect(container.hasAttribute("aria-hidden")).toBe(false);
		expect(document.activeElement).toBe(main);
		act(() => {
			rail.matches = false;
			rail.dispatchEvent(new Event("change"));
		});
		expect(drawer()).toBeNull();
		act(() => trigger.click());
		expect(drawer()).not.toBeNull();
	});

	it("closes the desktop account menu and focuses the drawer trigger on rotation", async () => {
		rail.matches = true;
		act(() => root.render(<Top />));
		const account = container.querySelector<HTMLButtonElement>(
			'[aria-label="Account menu for Sam"]',
		);
		if (!account) throw new Error("Missing desktop account menu");
		await act(async () => {
			account.dispatchEvent(
				new KeyboardEvent("keydown", { key: "Enter", bubbles: true }),
			);
		});
		expect(document.querySelector('[role="menu"]')).not.toBeNull();
		act(() => {
			rail.matches = false;
			rail.dispatchEvent(new Event("change"));
		});
		await act(async () => {
			await vi.runOnlyPendingTimersAsync();
		});
		expect(document.querySelector('[role="menu"]')).toBeNull();
		expect(document.activeElement).toBe(
			container.querySelector('[aria-label="Open navigation"]'),
		);
	});

	it.each([
		[
			"/dashboard/import/file",
			"Upload a file",
			"Upload or import",
			"/dashboard/import",
		],
		["/dashboard/import/loom", "Loom", "Upload or import", "/dashboard/import"],
		["/dashboard/caps/archived", "Archived", "My Caps", "/dashboard/caps"],
	])(
		"keeps a named back action, Upgrade and unread activity on %s",
		(pathname, page, parent, href) => {
			state.pathname = pathname;
			act(() => root.render(<Top />));
			expect(container.querySelector("h1")?.textContent).toContain(page);
			expect(
				container
					.querySelector(`a[aria-label="Back to ${parent}"]`)
					?.getAttribute("href"),
			).toBe(href);
			expect(
				container.querySelector('[aria-label="Notifications, new activity"]'),
			).not.toBeNull();
			const upgrade = [...container.querySelectorAll("button")].find(
				(button) => button.textContent === "Upgrade",
			);
			act(() => upgrade?.click());
			expect(state.upgrade).toHaveBeenCalledWith(true);
		},
	);

	it("closes the drawer before opening chat from the account menu", async () => {
		openDrawer();
		const account = drawer()?.querySelector<HTMLButtonElement>(
			'[aria-label="Account menu for Sam"]',
		);
		if (!account) throw new Error("Missing account menu");
		await act(async () => {
			account.dispatchEvent(
				new KeyboardEvent("keydown", { key: "Enter", bubbles: true }),
			);
		});
		expect(
			document.querySelectorAll('a[href="/dashboard/refer"]'),
		).toHaveLength(1);
		const themes = document.querySelector('[aria-label="Theme"]');
		expect(
			[...(themes?.querySelectorAll('[role="menuitemradio"]') ?? [])].map(
				(item) => item.textContent,
			),
		).toEqual(["Light", "Dark", "System"]);
		const support = [
			...document.querySelectorAll<HTMLElement>('[role="menuitem"]'),
		].find((item) => item.textContent === "Chat support");
		const chat = vi.fn();
		window.addEventListener(OPEN_MESSENGER_EVENT, chat, { once: true });
		act(() => support?.click());
		expect(chat).toHaveBeenCalledOnce();
		expect(drawer()).toBeNull();
	});
});
