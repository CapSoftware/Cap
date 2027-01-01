import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	getPublicCollectionPageData: vi.fn(),
	pager: undefined as
		| { currentPage: number; hrefForPage: (page: number) => string }
		| undefined,
}));

vi.mock("@/lib/public-collections", () => ({
	getPublicCollectionMetadata: vi.fn(),
	getPublicCollectionPageData: mocks.getPublicCollectionPageData,
}));
vi.mock("@cap/ui", () => ({
	buttonVariants: () => "",
	Logo: () => null,
}));
vi.mock("next/link", () => ({
	default: ({ children }: { children: unknown }) => children,
}));
vi.mock("@/components/FontAwesomeIcon", () => ({
	FontAwesomeIcon: () => null,
}));
vi.mock("@/components/PublicCapCard", () => ({
	PublicCapCard: () => "[video]",
}));
vi.mock("@/app/(org)/dashboard/caps/components/CapPagination", () => ({
	CapPagination: (props: {
		currentPage: number;
		hrefForPage: (page: number) => string;
	}) => {
		mocks.pager = props;
		return "[pagination]";
	},
}));
vi.mock("@/app/c/[id]/CollectionCopyLinkButton", () => ({
	CollectionCopyLinkButton: () => null,
}));
vi.mock("@/app/c/[id]/CollectionPasswordOverlay", () => ({
	CollectionPasswordOverlay: () => null,
}));

const { default: PublicCollectionPage } = await import("@/app/c/[id]/page");

const pageData = (page: number, totalCount: number, videos: number) => ({
	collection: {
		id: "collection-1",
		name: "Collection",
		description: null,
		organizationName: "Org",
		organizationIconUrl: null,
		collectionLogoUrl: null,
		publicPage: {
			title: "",
			subtitle: "",
			layout: "grid",
			gridColumns: 3,
			logoMode: "none",
			hideTitle: false,
			hideCopyLink: true,
			hidePoweredBy: true,
			ctaLabel: "",
			ctaUrl: "",
		},
	},
	access: { state: "allowed" },
	folders: [],
	videos: Array.from({ length: videos }, (_, index) => ({ id: `v${index}` })),
	currentPage: page,
	totalCount,
	totalPages: Math.ceil(totalCount / 15),
	viewerIsSignedIn: false,
});

const render = async (page: number, totalCount: number, videos: number) => {
	mocks.getPublicCollectionPageData.mockResolvedValue(
		pageData(page, totalCount, videos),
	);
	const element = await PublicCollectionPage({
		params: Promise.resolve({ id: "collection-1" }),
		searchParams: Promise.resolve({ page: String(page) }),
	} as never);
	const html = renderToStaticMarkup(createElement(() => element));
	return {
		empty: html.includes("No public videos yet"),
		pagination: html.includes("[pagination]"),
	};
};

beforeEach(() => {
	mocks.getPublicCollectionPageData.mockReset();
	mocks.pager = undefined;
});

describe("public collection page past its last page", () => {
	it("shows the empty state for a collection with no videos", async () => {
		expect(await render(1, 0, 0)).toEqual({ empty: true, pagination: false });
	});

	it.each([
		[3, 20],
		[9, 12],
	])("keeps a way back from page %i of %i videos", async (page, totalCount) => {
		expect(await render(page, totalCount, 0)).toEqual({
			empty: false,
			pagination: true,
		});
	});

	it("points every link past the end back to the last page", async () => {
		await render(9, 12, 0);
		expect(mocks.pager?.hrefForPage(8)).toBe("/c/collection-1");
		await render(5, 20, 0);
		expect(mocks.pager?.hrefForPage(4)).toBe("/c/collection-1?page=2");
		expect(mocks.pager?.hrefForPage(1)).toBe("/c/collection-1");
	});

	it("paginates a full first page and leaves a single page alone", async () => {
		expect(await render(1, 20, 15)).toEqual({ empty: false, pagination: true });
		expect(await render(1, 12, 12)).toEqual({
			empty: false,
			pagination: false,
		});
	});
});
