// @vitest-environment jsdom

import Cookies from "js-cookie";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { DashboardContexts } from "@/app/(org)/dashboard/Contexts";
import { EntrySurface } from "@/app/(org)/entry-surface";

vi.mock("@cap/env", () => ({ buildEnv: { NEXT_PUBLIC_IS_CAP: false } }));
vi.mock("next/navigation", () => ({ usePathname: () => "/dashboard/caps" }));
vi.mock("@/app/Layout/AuthContext", () => ({
	useCurrentUser: () => ({ id: "viewer" }),
}));
vi.mock("@/components/LazyUpgradeModal", () => ({
	LazyUpgradeModal: () => null,
}));
vi.mock(
	"@/app/(org)/dashboard/settings/organization/components/InviteDialog",
	() => ({
		InviteDialog: () => null,
	}),
);

let root: Root;
let meta: HTMLMetaElement;
let scheme: EventTarget & { matches: boolean };

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	scheme = Object.assign(new EventTarget(), { matches: true });
	vi.stubGlobal(
		"matchMedia",
		vi.fn(() => scheme),
	);
	meta = document.createElement("meta");
	meta.name = "theme-color";
	meta.content = "#ffffff";
	document.head.append(meta);
	document.body.className = "site-font";
	root = createRoot(document.createElement("div"));
});

afterEach(() => {
	act(() => root.unmount());
	Cookies.remove("theme");
	meta.remove();
	document.body.className = "";
	vi.unstubAllGlobals();
});

function systemTheme(dark: boolean) {
	scheme.matches = dark;
	scheme.dispatchEvent(new Event("change"));
}

describe("entry page themes", () => {
	it("preserves the dark first paint and follows System without storing a preference", () => {
		document.body.classList.add("dark");
		meta.content = "#111111";
		act(() => root.render(<EntrySurface />));
		expect(document.body.classList.contains("dark")).toBe(true);
		expect(window.matchMedia).toHaveBeenCalledWith(
			"(prefers-color-scheme: dark)",
		);

		systemTheme(false);
		expect(document.body.classList.contains("dark")).toBe(false);
		expect(meta.content).toBe("#ffffff");
		systemTheme(true);
		expect(document.body.classList.contains("light")).toBe(false);
		expect(meta.content).toBe("#111111");
		expect(Cookies.get("theme")).toBeUndefined();

		act(() => root.render(null));
		systemTheme(true);
		expect(document.body.className).toBe("site-font");
		expect(meta.content).toBe("#ffffff");
	});

	it.each(["dark", "light"])(
		"keeps an explicit %s preference when the system changes",
		(theme) => {
			Cookies.set("theme", theme);
			scheme.matches = theme !== "dark";
			act(() => root.render(<EntrySurface />));
			systemTheme(!scheme.matches);
			systemTheme(!scheme.matches);
			expect(document.body.classList.contains(theme)).toBe(true);
			expect(meta.content).toBe(theme === "dark" ? "#111111" : "#ffffff");
		},
	);

	it("uses light when the system scheme is unavailable", () => {
		vi.stubGlobal("matchMedia", undefined);
		act(() => root.render(<EntrySurface />));
		expect(document.body.classList.contains("light")).toBe(true);
	});

	it("keeps System active when navigating between sign-in and the dashboard", () => {
		act(() => root.render(<EntrySurface />));
		act(() =>
			root.render(
				<DashboardContexts
					organizationData={null}
					activeOrganization={null}
					spacesData={null}
					userCapsCount={0}
					organizationSettings={null}
					userPreferences={null}
					anyNewNotifications={false}
					initialTheme="light"
					initialSidebarCollapsed={false}
					referClicked={false}
					shareableLinkUsage={null}
					seatRequestOffer={null}
				>
					<main />
				</DashboardContexts>,
			),
		);
		expect(document.body.classList.contains("dark")).toBe(true);
		act(() => systemTheme(false));
		expect(document.body.classList.contains("light")).toBe(true);
		act(() => systemTheme(true));
		act(() => root.render(<EntrySurface />));
		expect(document.body.classList.contains("dark")).toBe(true);
		expect(meta.content).toBe("#111111");
	});
});
