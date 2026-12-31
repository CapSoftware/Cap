// @vitest-environment jsdom

import { act, createElement, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Caps } from "@/app/(org)/dashboard/caps/Caps";

const mocks = vi.hoisted(() => ({
	search: "",
	mutate: vi.fn(),
	pending: false,
	cards: new Map<string, { onDelete: () => void }>(),
	mutations: [] as Array<Record<string, unknown>>,
	toast: {
		loading: vi.fn(() => "bulk-delete-toast"),
		success: vi.fn(),
		error: vi.fn(),
	},
}));

vi.mock("@/app/(org)/dashboard/caps/components/CapListHeader", () => ({
	CapListHeader: () => null,
	PageSizeSelect: () => null,
	SelectAllCheckbox: () => null,
	listControlClass: "",
}));
vi.mock("@cap/ui", () => ({ Button: () => null }));
vi.mock("@fortawesome/free-solid-svg-icons", () => ({
	faFolderPlus: {},
	faInfoCircle: {},
}));
vi.mock("@/components/FontAwesomeIcon", () => ({
	FontAwesomeIcon: () => null,
}));
vi.mock("next/navigation", () => ({
	useRouter: () => ({ refresh: vi.fn() }),
	useSearchParams: () => new URLSearchParams(mocks.search),
}));
vi.mock("next/link", () => ({
	default: ({ href, children }: { href: string; children: ReactNode }) =>
		createElement("a", { href }, children),
}));
vi.mock("sonner", () => ({ toast: mocks.toast }));
vi.mock("@/lib/EffectRuntime", () => ({
	useRpcClient: () => ({}),
	useEffectMutation: (options: Record<string, unknown>) => {
		mocks.mutations.push(options);
		return { mutate: mocks.mutate, isPending: mocks.pending };
	},
}));
vi.mock("@/lib/Queries/Analytics", () => ({
	useVideosAnalyticsQuery: () => ({ data: {}, isLoading: false }),
}));
vi.mock("@/components/ChromeRecorderButton", () => ({
	ChromeRecorderButton: () => null,
}));
vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => ({ user: { id: "user-1" } }),
}));
vi.mock("@/app/(org)/dashboard/caps/UploadingContext", () => ({
	useUploadingStatus: () => [false, null],
}));
vi.mock("@/app/(org)/dashboard/caps/components", () => ({
	NewFolderDialog: () => null,
	SelectedCapsBar: () => null,
	UploadCapButton: () => null,
	UploadPlaceholderCard: () => null,
	WebRecorderDialog: () => null,
}));
vi.mock("@/app/(org)/dashboard/caps/components/CapCard/CapCard", () => ({
	CapCard: ({
		cap,
		onSelectToggle,
		onDelete,
		isSelected,
	}: {
		cap: { id: string };
		onSelectToggle: () => void;
		onDelete: () => void;
		isSelected: boolean;
	}) => {
		mocks.cards.set(cap.id, { onDelete });
		return createElement("button", {
			type: "button",
			"aria-label": "Select Cap",
			"aria-pressed": isSelected,
			onClick: onSelectToggle,
		});
	},
}));
vi.mock("@/app/(org)/dashboard/caps/components/CapPagination", () => ({
	CapPagination: () => null,
}));
vi.mock("@/app/(org)/dashboard/caps/components/EmptyCapState", () => ({
	EmptyCapState: () => null,
}));
vi.mock("@/app/(org)/dashboard/caps/components/FoldersSection", () => ({
	FoldersSection: () => null,
}));
vi.mock("@/app/(org)/dashboard/caps/components/QuickActions", () => ({
	QuickActions: () => null,
}));

let root: Root;
let container: HTMLDivElement;

const showArchived = (search: string, count: number) => {
	mocks.search = search;
	return act(async () => {
		root.render(
			createElement(Caps, {
				data: [],
				count,
				pageSize: 15,
				view: "archived",
				folders: [],
				analyticsEnabled: false,
			}),
		);
	});
};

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

describe("Archived view past its last page", () => {
	it("does not say nothing is archived when earlier pages hold archived Caps", async () => {
		await showArchived("page=2", 15);

		expect(container.textContent).not.toContain("Nothing archived");
	});

	it("still says nothing is archived when there is nothing", async () => {
		await showArchived("page=1", 0);

		expect(container.textContent).toContain("Nothing archived");
	});
});
