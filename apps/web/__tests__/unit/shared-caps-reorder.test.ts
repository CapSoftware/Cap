// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	search: "",
	reorder: vi.fn(),
}));

vi.mock("@/app/(org)/dashboard/caps/components/CapListHeader", () => ({
	CapListHeader: () => null,
	PageSizeSelect: () => null,
	SelectAllCheckbox: () => null,
	listControlClass: "",
}));
const router = vi.hoisted(() => ({ push: vi.fn(), refresh: vi.fn() }));
vi.mock("next/navigation", () => ({
	usePathname: () => "/dashboard/spaces/space-1",
	useRouter: () => router,
	useSearchParams: () => new URLSearchParams(mocks.search),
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
			organization: { id: "org-1", name: "Org", ownerId: "owner-1" },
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
	() => ({ MembersIndicator: () => null }),
);
vi.mock(
	"@/app/(org)/dashboard/spaces/[spaceId]/components/OrganizationIndicator",
	() => ({ OrganizationIndicator: () => null }),
);
vi.mock(
	"@/app/(org)/dashboard/spaces/[spaceId]/components/SharedCapCard",
	() => ({ SharedCapCard: ({ cap }: { cap: { name: string } }) => cap.name }),
);

vi.mock(
	"@/app/(org)/dashboard/spaces/[spaceId]/components/SpaceOrderSelect",
	() => ({ SpaceOrderSelect: () => null }),
);
vi.mock("@/actions/spaces/video-order", () => ({
	reorderSpaceVideos: mocks.reorder,
}));
vi.mock("sonner", () => ({ toast: { error: vi.fn() } }));

import { SharedCaps } from "@/app/(org)/dashboard/spaces/[spaceId]/SharedCaps";

let root: Root;
let container: HTMLDivElement;

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});
afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	vi.unstubAllGlobals();
});

const page = (number: number) =>
	["a", "b"].map((name) => ({
		id: `video-${number}${name}`,
		ownerId: "owner-1",
		name: `${number}${name}`,
		createdAt: new Date(0),
		totalComments: 0,
		totalReactions: 0,
		ownerName: "Owner",
	}));

const open = async (number: number, data = page(number)) => {
	mocks.search = `page=${number}`;
	const props = {
		data,
		count: 4,
		pageSize: 2,
		spaceId: "space-1",
		spaceData: { id: "space-1", name: "Space", organizationId: "org-1" },
		currentUserId: "owner-1",
		analyticsEnabled: false,
		videoOrder: "custom",
	} as unknown as Parameters<typeof SharedCaps>[0];
	await act(async () => root.render(React.createElement(SharedCaps, props)));
};

const caps = () =>
	[...container.querySelectorAll("fieldset")].map((card) => card.textContent);

const moveFirstLaterAndFail = async () => {
	let fail = () => {};
	mocks.reorder.mockReturnValueOnce(
		new Promise((_, reject) => {
			fail = () => reject(new Error("offline"));
		}),
	);
	await act(async () => {
		container.querySelector("fieldset")?.dispatchEvent(
			new KeyboardEvent("keydown", {
				key: "ArrowRight",
				altKey: true,
				bubbles: true,
			}),
		);
	});
	return () => act(async () => fail());
};

it("puts the old order back when saving it fails", async () => {
	await open(1);
	const fail = await moveFirstLaterAndFail();
	expect(caps()).toEqual(["1b", "1a"]);
	await fail();
	expect(caps()).toEqual(["1a", "1b"]);
});

it("keeps the Caps of the page that was opened while the order was saving", async () => {
	await open(1);
	const fail = await moveFirstLaterAndFail();
	await open(2);
	await fail();
	expect(caps()).toEqual(["2a", "2b"]);
});
