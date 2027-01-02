// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	setSpaceMembers: vi.fn(),
	refresh: vi.fn(),
	activeOrganization: {
		organization: { id: "org-a" },
		members: [] as Array<{
			id: string;
			user: { id: string; name: string | null; email: string; image: null };
		}>,
	},
}));

vi.mock("next/navigation", () => ({
	useRouter: () => ({ refresh: mocks.refresh }),
}));
vi.mock("sonner", () => ({
	toast: { success: vi.fn(), error: vi.fn(), info: vi.fn() },
}));
vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => ({
		user: { id: "owner" },
		activeOrganization: mocks.activeOrganization,
	}),
}));
vi.mock("@/app/(org)/dashboard/spaces/[spaceId]/actions", () => ({
	setSpaceMembers: mocks.setSpaceMembers,
}));
vi.mock("@/components/FontAwesomeIcon", () => ({
	FontAwesomeIcon: () => null,
}));
vi.mock("@/components/SignedImageUrl", () => ({ SignedImageUrl: () => null }));
vi.mock("@cap/ui", async () => ({
	...(await import("../../../../packages/ui/src/components/Button")),
	...(await import("../../../../packages/ui/src/components/Dialog")),
	...(await import("../../../../packages/ui/src/components/input/Form")),
	DropdownMenu: ({ children }: { children: React.ReactNode }) =>
		React.createElement("div", { "data-dropdown": "" }, children),
	DropdownMenuTrigger: ({ children }: { children: React.ReactNode }) =>
		React.createElement(React.Fragment, null, children),
	DropdownMenuContent: ({ children }: { children: React.ReactNode }) =>
		React.createElement("div", { "data-dropdown-content": "" }, children),
	DropdownMenuItem: ({
		children,
		onClick,
	}: {
		children: React.ReactNode;
		onClick?: () => void;
	}) =>
		React.createElement(
			"button",
			{ type: "button", "data-member-option": "", onClick },
			children,
		),
	Select: ({ value }: { value: string }) =>
		React.createElement("span", null, `role:${value}`),
}));

import { MembersIndicator } from "@/app/(org)/dashboard/spaces/[spaceId]/components/MembersIndicator";

const member = (userId: string, name: string) => ({
	userId,
	name,
	email: `${userId}@example.com`,
	image: null,
	role: "member",
});

let root: Root;
let container: HTMLDivElement;

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	mocks.setSpaceMembers.mockReset();
	mocks.setSpaceMembers.mockResolvedValue({ success: true });
	mocks.refresh.mockReset();
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	document.body.innerHTML = "";
});

async function renderIndicator(
	organizationMembers: ReturnType<typeof member>[],
	spaceMembers: ReturnType<typeof member>[],
	organizationId = "org-b",
) {
	await act(async () => {
		root.render(
			React.createElement(MembersIndicator, {
				memberCount: spaceMembers.length,
				members: spaceMembers as never,
				organizationMembers: organizationMembers as never,
				organizationId: organizationId as never,
				spaceId: "space-org-b" as never,
				canManageMembers: true,
			}),
		);
	});
	const trigger = [...document.querySelectorAll("button")].find((el) =>
		el.textContent?.includes("member"),
	);
	if (!trigger) throw new Error("Members trigger not found");
	await act(async () => trigger.click());
}

const dropdownOptions = () =>
	[...document.querySelectorAll<HTMLButtonElement>("[data-member-option]")].map(
		(el) => el.textContent?.trim(),
	);

describe("space members picker organization scoping", () => {
	it("lists the viewed space's organization members when the active organization is solo", async () => {
		mocks.activeOrganization = {
			organization: { id: "org-a" },
			members: [
				{
					id: "m-owner",
					user: {
						id: "owner",
						name: "Owner",
						email: "owner@example.com",
						image: null,
					},
				},
			],
		};

		await renderIndicator(
			[member("owner", "Owner"), member("bob", "Bob Org B")],
			[member("owner", "Owner")],
		);

		expect(dropdownOptions()).toEqual(["Bob Org B"]);
		expect(document.body.textContent).not.toContain(
			"No members in your organization",
		);
	});

	it("offers members of the viewed space's organization instead of the active organization and submits valid IDs", async () => {
		mocks.activeOrganization = {
			organization: { id: "org-a" },
			members: [
				{
					id: "m-owner",
					user: {
						id: "owner",
						name: "Owner",
						email: "owner@example.com",
						image: null,
					},
				},
				{
					id: "m-alice",
					user: {
						id: "alice",
						name: "Alice Org A",
						email: "alice@example.com",
						image: null,
					},
				},
			],
		};

		await renderIndicator(
			[member("owner", "Owner"), member("bob", "Bob Org B")],
			[member("owner", "Owner")],
		);

		expect(dropdownOptions()).toEqual(["Bob Org B"]);

		const bobOption = [
			...document.querySelectorAll<HTMLButtonElement>("[data-member-option]"),
		].find((el) => el.textContent?.trim() === "Bob Org B");
		if (!bobOption) throw new Error("Bob option missing");
		await act(async () => bobOption.click());

		const saveButton = [...document.querySelectorAll("button")].find(
			(el) => el.textContent?.trim() === "Save",
		);
		if (!saveButton) throw new Error("Save button missing");
		await act(async () => saveButton.click());

		expect(mocks.setSpaceMembers).toHaveBeenCalledWith({
			spaceId: "space-org-b",
			userIds: ["owner", "bob"],
			members: [
				{ userId: "owner", role: "member" },
				{ userId: "bob", role: "member" },
			],
			role: "member",
		});
	});

	it("hides the active-organization invite link when viewing a solo space in a different organization", async () => {
		mocks.activeOrganization = {
			organization: { id: "org-a" },
			members: [
				{
					id: "m-owner",
					user: {
						id: "owner",
						name: "Owner",
						email: "owner@example.com",
						image: null,
					},
				},
			],
		};

		await renderIndicator(
			[member("owner", "Owner")],
			[member("owner", "Owner")],
			"org-b",
		);

		expect(document.body.textContent).toContain(
			"No members in your organization",
		);
		expect(document.body.textContent).not.toContain("Invite members");
	});
});
