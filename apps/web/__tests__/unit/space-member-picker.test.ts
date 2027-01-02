// @vitest-environment jsdom

import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import { MemberSelect } from "@/app/(org)/dashboard/spaces/[spaceId]/components/MemberSelect";

vi.mock("@cap/utils", async () => await import("@cap/utils/helpers"));
vi.mock(
	"@cap/ui",
	async () => await import("../../../../packages/ui/src/components/Dropdown"),
);
vi.mock("@/components/SignedImageUrl", () => ({ SignedImageUrl: () => null }));
vi.mock("@/components/FontAwesomeIcon", () => ({
	FontAwesomeIcon: () => null,
}));
vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => ({
		user: { id: "me" },
		activeOrganization: {
			members: ["me", "Lee", "Ana"].map((id) => ({ user: { id, name: id } })),
		},
	}),
}));

afterEach(() => vi.unstubAllGlobals());

it("opens from a standalone click and disables both actions during upload", async () => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	vi.stubGlobal(
		"ResizeObserver",
		class {
			observe() {}
			unobserve() {}
			disconnect() {}
		},
	);
	const container = document.createElement("div");
	document.body.append(container);
	const root = createRoot(container);
	const onSelect = vi.fn();
	const render = (disabled: boolean) =>
		act(async () =>
			root.render(
				createElement(MemberSelect, {
					disabled,
					onSelect,
					selected: [{ value: "Lee", label: "Lee" }],
					canManageMembers: true,
				}),
			),
		);
	try {
		await render(false);
		const trigger = container.querySelector<HTMLButtonElement>(
			'[aria-haspopup="menu"]',
		);
		const remove = container.querySelector<HTMLButtonElement>(
			'[aria-label="Remove Lee"]',
		);
		await act(async () => trigger?.click());
		expect(document.querySelector('[role="menu"]')?.textContent).toBe("Ana");
		await render(true);
		expect(trigger?.disabled).toBe(true);
		expect(remove?.disabled).toBe(true);
		await act(async () => {
			trigger?.click();
			remove?.click();
		});
		expect(document.querySelector('[role="menu"]')).toBeNull();
		expect(onSelect).not.toHaveBeenCalled();
		await render(false);
		expect(trigger?.getAttribute("aria-expanded")).toBe("false");
	} finally {
		await act(async () => root.unmount());
		container.remove();
	}
});
