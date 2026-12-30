// @vitest-environment jsdom

import React, { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	setSpaceMembers: vi.fn(),
	activeOrganizationId: "other-org",
}));

vi.mock("next/navigation", () => ({
	useRouter: () => ({ refresh: vi.fn() }),
}));
vi.mock("sonner", () => ({
	toast: { success: vi.fn(), error: vi.fn(), info: vi.fn() },
}));
vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => ({
		user: { id: "owner" },
		activeOrganization: {
			organization: { id: mocks.activeOrganizationId, ownerId: "owner" },
			members: [
				{
					id: "membership-1",
					user: {
						id: "other-org-teammate",
						name: "Other Org Teammate",
						email: "other@example.com",
						image: null,
					},
				},
			],
		},
	}),
}));
vi.mock("@/app/(org)/dashboard/spaces/[spaceId]/actions", () => ({
	setSpaceMembers: mocks.setSpaceMembers,
}));
vi.mock("@/components/FontAwesomeIcon", () => ({
	FontAwesomeIcon: () => null,
}));
vi.mock("@/components/SignedImageUrl", () => ({ SignedImageUrl: () => null }));
vi.mock("@cap/ui", async () => {
	const passthrough = ({ children }: { children?: ReactNode }) =>
		React.createElement("div", null, children);
	return {
		...(await import("../../../../packages/ui/src/components/Button")),
		...(await import("../../../../packages/ui/src/components/Dialog")),
		...(await import("../../../../packages/ui/src/components/input/Form")),
		Select: () => null,
		DropdownMenu: passthrough,
		DropdownMenuTrigger: passthrough,
		DropdownMenuContent: passthrough,
		DropdownMenuItem: ({
			children,
			onClick,
		}: {
			children?: ReactNode;
			onClick?: () => void;
		}) =>
			React.createElement(
				"button",
				{ type: "button", "data-add-option": "", onClick },
				children,
			),
	};
});

import { MembersIndicator } from "@/app/(org)/dashboard/spaces/[spaceId]/components/MembersIndicator";

const member = (userId: string, name: string) => ({
	id: `row-${userId}`,
	userId,
	name,
	email: `${userId}@example.com`,
	image: null,
	role: "member",
});

let root: Root;
let container: HTMLDivElement;

beforeEach(async () => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	mocks.setSpaceMembers.mockReset();
	mocks.activeOrganizationId = "other-org";
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});
afterEach(async () => {
	await act(async () => root.unmount());
	document.body.innerHTML = "";
	vi.unstubAllGlobals();
});

const renderDialog = async (
	organizationMembers: ReturnType<typeof member>[],
) => {
	await act(async () => {
		root.render(
			React.createElement(MembersIndicator, {
				memberCount: 1,
				members: [member("bob", "Bob")],
				organizationMembers,
				organizationId: "space-org",
				organizationOwnerId: "owner" as never,
				spaceId: "space-1" as never,
				canManageMembers: true,
			}),
		);
	});
	await click("1 member");
};
const click = async (label: string) => {
	const found = [...document.querySelectorAll("button")].find(
		(element) => element.textContent?.trim() === label,
	);
	if (!found) throw new Error(`Button not found: ${label}`);
	await act(async () => found.click());
};

describe("adding people to a space while another organization is active", () => {
	it("offers and saves teammates from the space's organization", async () => {
		await renderDialog([member("bob", "Bob"), member("carol", "Carol")]);
		expect(
			[...document.querySelectorAll("[data-add-option]")].map((option) =>
				option.textContent?.trim(),
			),
		).toEqual(["Carol"]);

		await click("Carol");
		await click("Save");

		expect(mocks.setSpaceMembers).toHaveBeenCalledWith(
			expect.objectContaining({ userIds: ["bob", "carol"] }),
		);
	});

	it.each([
		{ active: "other-org", offered: false },
		{ active: "space-org", offered: true },
	])(
		"links to invites only when the space's organization is active: $active",
		async ({ active, offered }) => {
			mocks.activeOrganizationId = active;
			await renderDialog([member("owner", "Owner")]);

			expect(document.body.textContent).toContain(
				"No members in your organization",
			);
			expect(document.body.textContent?.includes("Invite members")).toBe(
				offered,
			);
		},
	);
});
