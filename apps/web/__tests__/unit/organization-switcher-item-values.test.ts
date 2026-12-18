// @vitest-environment jsdom

import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import AdminNavItems from "@/app/(org)/dashboard/_components/Navbar/Items";

const mocks = vi.hoisted(() => ({
	push: vi.fn(),
	pathname: "/dashboard/caps",
	collapsed: false,
	updateActiveOrganization: vi.fn(async (_organizationId: string) => {}),
	organizations: [] as Array<{ id: string; name: string }>,
}));

vi.mock("@cap/env", () => ({ buildEnv: { NEXT_PUBLIC_IS_CAP: false } }));
vi.mock("@cap/utils", async () => await import("@cap/utils/helpers"));
vi.mock("@cap/ui", async () => ({
	...(await import("../../../../packages/ui/src/components/Button")),
	...(await import("../../../../packages/ui/src/components/Cmdk")),
	...(await import("../../../../packages/ui/src/components/Dialog")),
	...(await import("../../../../packages/ui/src/components/Dropdown")),
	...(await import("../../../../packages/ui/src/components/Popover")),
}));
vi.mock("next/navigation", () => ({
	usePathname: () => mocks.pathname,
	useRouter: () => ({ push: mocks.push }),
}));
vi.mock("@/components/forms/NewOrganization", () => ({
	NewOrganization: () => null,
}));
vi.mock("@/components/SignedImageUrl", () => ({
	SignedImageUrl: () => null,
}));
vi.mock("@/components/Tooltip", () => ({
	Tooltip: ({ children }: { children: unknown }) => children,
}));
vi.mock("@/components/UsageButton", () => ({ UsageButton: () => null }));
vi.mock("@/app/(org)/dashboard/_components/AnimatedIcons", () => ({
	CapIcon: () => null,
	ChartLineIcon: () => null,
	CodeIcon: () => null,
	SettingsGearIcon: () => null,
	ImportIcon: () => null,
	RecordIcon: () => null,
}));
vi.mock("@/app/(org)/dashboard/_components/Navbar/SpacesList", () => ({
	default: () => null,
}));
vi.mock("@/app/(org)/dashboard/_components/Navbar/server", () => ({
	updateActiveOrganization: mocks.updateActiveOrganization,
}));
vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => {
		const organizationData = mocks.organizations.map((organization) => ({
			organization: {
				...organization,
				ownerId: "user",
				iconUrl: null,
				customDomain: null,
				domainVerified: null,
			},
			members: [
				{ id: `member-${organization.id}`, userId: "user", role: "owner" },
			],
		}));
		return {
			user: { id: "user", email: "user@example.com" },
			sidebarCollapsed: mocks.collapsed,
			userCapsCount: 1,
			organizationData,
			activeOrganization: organizationData[0],
		};
	},
}));

const hostileText: Array<[string, string]> = [
	["double quotes", 'The "A" Team'],
	["a backslash", "Ops\\"],
	["a closing bracket", 'Design "] Guild'],
	["a newline", "Line one\nLine two"],
];

let root: Root;
let container: HTMLDivElement;

beforeEach(() => {
	mocks.pathname = "/dashboard/caps";
	mocks.collapsed = false;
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
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	vi.unstubAllGlobals();
});

const settle = () =>
	act(async () => {
		await new Promise((resolve) => setTimeout(resolve, 0));
	});

const items = () => [...document.querySelectorAll<HTMLElement>("[cmdk-item]")];

const visibleItems = () => items().filter((item) => !item.hidden);

const selectedItems = () =>
	items().filter((item) => item.getAttribute("aria-selected") === "true");

const input = () => {
	const element = document.querySelector<HTMLInputElement>("[cmdk-input]");
	if (!element) throw new Error("Organization search input not found");
	return element;
};

async function openSwitcher() {
	await act(async () => {
		root.render(createElement(AdminNavItems));
	});
	await act(async () => {
		document
			.querySelector<HTMLElement>('button[aria-label^="Switch organization"]')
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
	await settle();
}

describe("organization switcher", () => {
	it.each(hostileText)(
		"opens and switches to an organization whose name has %s",
		async (_label, name) => {
			mocks.organizations = [
				{ id: "org-1", name: "Acme" },
				{ id: "org-2", name },
			];
			await openSwitcher();

			const row = items().find((item) => item.textContent === name);
			if (!row) throw new Error("Organization row not found");
			await act(async () => {
				row.dispatchEvent(new MouseEvent("pointermove", { bubbles: true }));
			});
			await settle();
			expect(selectedItems()).toEqual([row]);
			expect(input().getAttribute("aria-activedescendant")).toBe(row.id);

			await act(async () => {
				input().dispatchEvent(
					new KeyboardEvent("keydown", {
						key: "Enter",
						bubbles: true,
						cancelable: true,
					}),
				);
			});
			await settle();
			expect(mocks.updateActiveOrganization).toHaveBeenCalledWith("org-2");
		},
	);

	it("keeps the filtered list available to retry a failed switch", async () => {
		mocks.organizations = [
			{ id: "org-1", name: "Acme" },
			{ id: "org-2", name: "Globex" },
		];
		mocks.updateActiveOrganization.mockRejectedValueOnce(new Error("Offline"));
		await openSwitcher();
		await type("glob");
		const row = visibleItems()[0];
		if (!row) throw new Error("Organization row not found");
		await act(async () => row.click());

		expect(document.querySelector('[role="alert"]')?.textContent).toContain(
			"Couldn't switch to Globex",
		);
		expect(input().value).toBe("glob");
		expect(mocks.push).not.toHaveBeenCalled();

		await act(async () => row.click());
		expect(mocks.updateActiveOrganization).toHaveBeenCalledTimes(2);
		expect(mocks.push).toHaveBeenCalledWith("/dashboard/caps");
		expect(document.querySelector('[role="alert"]')).toBeNull();
	});

	it("still filters organizations by name", async () => {
		mocks.organizations = [
			{ id: "org-1", name: "Acme" },
			{ id: "org-2", name: 'The "A" Team' },
			{ id: "org-3", name: "Globex" },
		];
		await openSwitcher();

		await type("glo");
		expect(visibleItems().map((item) => item.textContent)).toEqual(["Globex"]);

		await type("glx");
		expect(visibleItems().map((item) => item.textContent)).toEqual(["Globex"]);

		await type("team");
		expect(visibleItems().map((item) => item.textContent)).toEqual([
			'The "A" Team',
		]);

		await type("org-3");
		expect(visibleItems()).toEqual([]);
	});

	it("keeps organizations with identical names separately selectable", async () => {
		mocks.organizations = [
			{ id: "org-1", name: "Acme" },
			{ id: "org-2", name: "Acme" },
		];
		await openSwitcher();

		expect(selectedItems()).toHaveLength(1);
	});
});

describe("sidebar import navigation", () => {
	it.each([
		["/dashboard/caps", "/dashboard/import", false],
		[
			"/dashboard/spaces/space/folder/nested",
			"/dashboard/import?folderId=nested&spaceId=space",
			false,
		],
		["/dashboard/import", "/dashboard/import", true],
		["/dashboard/import/file", "/dashboard/import", true],
		["/dashboard/import/loom", "/dashboard/import", true],
		["/dashboard/imported", "/dashboard/import", false],
	] as const)(
		"links to the import picker from %s",
		async (pathname, href, active) => {
			mocks.pathname = pathname;
			mocks.collapsed = pathname === "/dashboard/import/file";
			mocks.organizations = [];
			const closeDrawer = vi.fn();
			await act(async () => {
				root.render(
					createElement(AdminNavItems, { toggleMobileNav: closeDrawer }),
				);
			});
			const links = container.querySelectorAll<HTMLAnchorElement>(
				'nav[aria-label="Sidebar"] a[href^="/dashboard/import"]',
			);
			expect(links).toHaveLength(1);
			const link = links.item(0);
			expect(link.textContent).toBe("Import");
			expect(link.getAttribute("href")).toBe(href);
			expect(link.getAttribute("aria-current")).toBe(active ? "page" : null);
			link.addEventListener("click", (event) => event.preventDefault(), {
				once: true,
			});
			await act(async () => link.click());
			expect(closeDrawer).toHaveBeenCalledTimes(1);
		},
	);
});
