// @vitest-environment jsdom

import { act, createElement, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { VideoData } from "@/app/(org)/dashboard/caps/Caps";
import FolderVideosSection from "@/app/(org)/dashboard/folder/[id]/components/FolderVideosSection";

const mocks = vi.hoisted(() => ({
	mutate: vi.fn(),
	mutateAsync: vi.fn(),
	pending: false,
	cards: new Map<string, { onDelete?: () => unknown }>(),
}));

vi.mock("next/navigation", () => ({
	useRouter: () => ({ refresh: vi.fn() }),
}));
vi.mock("sonner", () => ({
	toast: { success: vi.fn(), error: vi.fn(), promise: vi.fn() },
}));
vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => ({ user: { id: "user-1" } }),
}));
vi.mock("@/app/(org)/dashboard/caps/UploadingContext", () => ({
	useUploadingStatus: () => [false, null],
}));
vi.mock("@/lib/Queries/Analytics", () => ({
	useVideosAnalyticsQuery: () => ({ data: {}, isLoading: false }),
}));
vi.mock("@/lib/EffectRuntime", () => ({
	useRpcClient: () => ({}),
	useEffectMutation: () => ({
		mutate: (...args: unknown[]) => {
			mocks.mutate(...args);
		},
		mutateAsync: mocks.mutateAsync,
		isPending: mocks.pending,
	}),
}));
vi.mock("@/app/(org)/dashboard/caps/components/useArchiveCaps", () => ({
	useArchiveCaps: () => ({ mutate: vi.fn(), isPending: false }),
	useLeavingCaps: (videos: unknown[]) => ({
		present: videos,
		leaving: new Set<string>(),
		returning: new Set<string>(),
		leave: vi.fn(),
		restore: vi.fn(),
	}),
}));
vi.mock("@/app/(org)/dashboard/caps/components/useCapSelection", () => ({
	useCapSelection: () => ({
		selected: [],
		setSelected: vi.fn(),
		toggle: vi.fn(),
		pageState: "none",
		togglePage: vi.fn(),
	}),
}));
vi.mock("@/app/(org)/dashboard/caps/components/CapListHeader", () => ({
	CapListHeader: () => null,
}));
vi.mock("@/app/(org)/dashboard/caps/components/CapGridItem", () => ({
	CapGridItem: ({ children }: { children: ReactNode }) => children,
}));
vi.mock("@/app/(org)/dashboard/caps/components/SelectedCapsBar", () => ({
	SelectedCapsBar: () => null,
}));
vi.mock("@/app/(org)/dashboard/caps/components/UploadPlaceholderCard", () => ({
	UploadPlaceholderCard: () => null,
}));
vi.mock("@/app/(org)/dashboard/_components/library-doodles", () => ({
	EmptyFolderDoodle: () => null,
	libraryDoodleHost: "",
}));
vi.mock("framer-motion", () => ({
	AnimatePresence: ({ children }: { children: ReactNode }) => children,
}));
vi.mock("@/app/(org)/dashboard/caps/components/CapCard/CapCard", () => ({
	CapCard: ({
		cap,
		onDelete,
	}: {
		cap: { id: string };
		onDelete?: () => unknown;
	}) => {
		mocks.cards.set(cap.id, { onDelete });
		return null;
	},
}));

const data = [
	{
		id: "cap-1",
		ownerId: "user-1",
		name: "Demo",
		createdAt: new Date("2026-10-24T12:00:00Z"),
		public: false,
		totalComments: 0,
		totalReactions: 0,
		sharedOrganizations: [],
		ownerName: "Test user",
		source: { type: "local" },
		isScreenshot: false,
		hasPassword: false,
		hasActiveUpload: false,
	},
] as unknown as VideoData;

let root: Root;
let container: HTMLDivElement;

const render = () =>
	root.render(
		createElement(FolderVideosSection, {
			initialVideos: data,
			analyticsEnabled: false,
			location: { type: "personal" },
			rootLabel: "My Caps",
			currentFolderId: "folder-1" as never,
			canMove: false,
			allowBulkDelete: true,
		}),
	);

beforeEach(async () => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	mocks.mutate.mockClear();
	mocks.mutateAsync.mockReset();
	mocks.cards.clear();
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
	await act(async () => render());
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	vi.unstubAllGlobals();
});

describe("Delete Cap on one card in a folder", () => {
	it("keeps the card's delete dialog pending until the Cap is deleted", async () => {
		const deleting = Promise.withResolvers<void>();
		mocks.mutateAsync.mockReturnValueOnce(deleting.promise);

		const result = mocks.cards.get("cap-1")?.onDelete?.();

		expect(result).toBe(deleting.promise);
		expect(mocks.mutateAsync).toHaveBeenCalledExactlyOnceWith("cap-1");
		await act(async () => deleting.resolve());
	});
});
