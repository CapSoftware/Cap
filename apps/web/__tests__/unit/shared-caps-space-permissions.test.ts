// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	membersIndicatorProps: null as {
		canManageMembers: boolean;
		organizationId?: string;
	} | null,
}));

vi.mock("@/app/(org)/dashboard/caps/components/CapListHeader", () => ({
	CapListHeader: () => null,
	PageSizeSelect: () => null,
	SelectAllCheckbox: () => null,
	listControlClass: "",
}));
vi.mock("next/navigation", () => ({
	usePathname: () => "/dashboard/spaces/space-b",
	useRouter: () => ({ push: vi.fn(), refresh: vi.fn() }),
	useSearchParams: () => new URLSearchParams(),
}));
vi.mock("@cap/ui", () => ({ Button: () => null }));
vi.mock("@/components/FontAwesomeIcon", () => ({
	FontAwesomeIcon: () => null,
}));
vi.mock("@/components/VideoThumbnail", () => ({
	SeededThumbnailsProvider: ({ children }: { children: React.ReactNode }) =>
		React.createElement(React.Fragment, null, children),
}));
vi.mock("@/lib/Queries/Analytics", () => ({
	useVideosAnalyticsQuery: () => ({ data: {}, isLoading: false }),
}));
vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => ({
		activeOrganization: {
			organization: {
				id: "org-solo",
				name: "Solo Org",
				ownerId: "user-member",
			},
			ownerIsPro: true,
		},
	}),
}));
vi.mock("@/app/(org)/dashboard/_components/CollectionShareControl", () => ({
	CollectionShareControl: () => null,
}));
vi.mock("@/app/(org)/dashboard/_components/Navbar/SpaceDialog", () => ({
	default: () => null,
}));
vi.mock("@/app/(org)/dashboard/caps/components/CapPagination", () => ({
	CapPagination: () => null,
}));
vi.mock("@/app/(org)/dashboard/caps/components/FoldersSection", () => ({
	FoldersSection: () => null,
}));
vi.mock("@/app/(org)/dashboard/caps/components/NewFolderDialog", () => ({
	NewFolderDialog: () => null,
}));
vi.mock("@/app/(org)/dashboard/caps/components/SelectedCapsBar", () => ({
	SelectedCapsBar: () => null,
}));
vi.mock(
	"@/app/(org)/dashboard/spaces/[spaceId]/components/AddVideosDialog",
	() => ({ AddVideosDialog: () => null }),
);
vi.mock(
	"@/app/(org)/dashboard/spaces/[spaceId]/components/AddVideosToOrganizationDialog",
	() => ({ AddVideosToOrganizationDialog: () => null }),
);
vi.mock(
	"@/app/(org)/dashboard/spaces/[spaceId]/components/EmptySharedCapState",
	() => ({ EmptySharedCapState: () => null }),
);
vi.mock(
	"@/app/(org)/dashboard/spaces/[spaceId]/components/MembersIndicator",
	() => ({
		MembersIndicator: (props: {
			canManageMembers: boolean;
			organizationId?: string;
		}) => {
			mocks.membersIndicatorProps = props;
			return null;
		},
	}),
);
vi.mock(
	"@/app/(org)/dashboard/spaces/[spaceId]/components/OrganizationIndicator",
	() => ({ OrganizationIndicator: () => null }),
);
vi.mock(
	"@/app/(org)/dashboard/spaces/[spaceId]/components/SharedCapCard",
	() => ({ SharedCapCard: () => null }),
);

import { SharedCaps } from "@/app/(org)/dashboard/spaces/[spaceId]/SharedCaps";

let root: Root;
let container: HTMLDivElement;

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	mocks.membersIndicatorProps = null;
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	document.body.innerHTML = "";
});

describe("SharedCaps space manager permissions across organizations", () => {
	it("does not grant space management to a regular member who owns a different active organization", async () => {
		await act(async () => {
			root.render(
				React.createElement(SharedCaps, {
					data: [],
					count: 0,
					analyticsEnabled: false,
					spaceId: "space-b" as never,
					spaceData: {
						id: "space-b" as never,
						name: "Team Space",
						organizationId: "org-team" as never,
						createdById: "other-owner" as never,
					},
					spaceMembers: [
						{
							id: "sm-1",
							userId: "user-member",
							role: "member",
							name: "Regular Member",
							email: "member@example.com",
						},
					],
					organizationMembers: [
						{
							id: "om-1",
							userId: "user-member",
							role: "member",
							name: "Regular Member",
							email: "member@example.com",
						},
						{
							id: "om-2",
							userId: "other-owner",
							role: "owner",
							name: "Other Owner",
							email: "owner@example.com",
						},
					],
					currentUserId: "user-member" as never,
					folders: [],
				}),
			);
		});

		expect(mocks.membersIndicatorProps).toMatchObject({
			canManageMembers: false,
			organizationId: "org-team",
		});
	});

	it("lets the viewed space's organization owner manage space members while another organization is active", async () => {
		await act(async () => {
			root.render(
				React.createElement(SharedCaps, {
					data: [],
					count: 0,
					analyticsEnabled: false,
					spaceId: "space-b" as never,
					spaceData: {
						id: "space-b" as never,
						name: "Team Space",
						organizationId: "org-team" as never,
						createdById: "other-creator" as never,
					},
					spaceOrganizationOwnerId: "user-member" as never,
					spaceMembers: [
						{
							id: "sm-1",
							userId: "user-member",
							role: "member",
							name: "Org Owner",
							email: "owner@example.com",
						},
					],
					organizationMembers: [
						{
							id: "om-1",
							userId: "user-member",
							role: "member",
							name: "Org Owner",
							email: "owner@example.com",
						},
						{
							id: "om-2",
							userId: "bob",
							role: "member",
							name: "Bob",
							email: "bob@example.com",
						},
					],
					currentUserId: "user-member" as never,
					folders: [],
				}),
			);
		});

		expect(mocks.membersIndicatorProps).toMatchObject({
			canManageMembers: true,
			organizationId: "org-team",
		});
	});
});
