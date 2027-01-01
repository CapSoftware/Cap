// @vitest-environment jsdom

import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	importMedia: vi.fn(async () => true),
	push: vi.fn(),
	requireFolder: vi.fn(async () => {}),
}));

vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => ({
		user: { id: "owner", isPro: true },
		activeOrganization: { organization: { id: "org-1" } },
	}),
}));
vi.mock("@tanstack/react-store", () => ({ useStore: () => false }));
vi.mock("@/app/(org)/dashboard/caps/UploadingContext", () => ({
	useUploadingContext: () => ({
		uploadingStore: {},
		setUploadStatus: vi.fn(),
	}),
}));
vi.mock("next/navigation", () => ({
	useRouter: () => ({ push: mocks.push }),
}));
vi.mock("@/app/(org)/dashboard/import/import-media", () => ({
	importMediaFile: mocks.importMedia,
}));
vi.mock("@/components/UpgradeModal", () => ({ UpgradeModal: () => null }));
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => ({ id: "owner", activeOrganizationId: "org-1" }),
}));
vi.mock("@/actions/folders/require-personal-folder", () => ({
	requirePersonalFolder: mocks.requireFolder,
}));

import { ImportFilePage } from "@/app/(org)/dashboard/import/file/ImportFilePage";
import FilePage from "@/app/(org)/dashboard/import/file/page";
import { ImportPage } from "@/app/(org)/dashboard/import/ImportPage";

let root: Root;
let container: HTMLDivElement;

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
	mocks.importMedia.mockClear();
	mocks.push.mockClear();
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	vi.unstubAllGlobals();
});

const uploadLink = () =>
	Array.from(container.querySelectorAll("a")).find((link) =>
		link.textContent?.includes("Upload file"),
	);

async function pick(file: File) {
	const input = container.querySelector<HTMLInputElement>('input[type="file"]');
	if (!input) throw new Error("Missing file input");
	Object.defineProperty(input, "files", { value: [file], configurable: true });
	await act(async () => {
		input.dispatchEvent(new Event("change", { bubbles: true }));
	});
}

describe("uploading a file from a folder", () => {
	it("keeps a personal folder on the Upload file link, and leaves a space out", async () => {
		await act(async () =>
			root.render(
				createElement(ImportPage, {
					initialDestination: { folderId: "folder-1" as never },
				}),
			),
		);
		expect(uploadLink()?.getAttribute("href")).toBe(
			"/dashboard/import/file?folderId=folder-1",
		);

		await act(async () =>
			root.render(
				createElement(ImportPage, {
					initialDestination: {
						folderId: "folder-1" as never,
						spaceId: "space-1" as never,
					},
				}),
			),
		);
		expect(uploadLink()?.getAttribute("href")).toBe("/dashboard/import/file");
	});

	it("uploads into the folder and goes back to it", async () => {
		await act(async () =>
			root.render(
				createElement(ImportFilePage, { folderId: "folder-1" as never }),
			),
		);
		await pick(new File(["video"], "clip.mp4", { type: "video/mp4" }));

		expect(mocks.importMedia).toHaveBeenCalledWith(
			expect.objectContaining({ folderId: "folder-1" }),
		);
		expect(mocks.push).toHaveBeenCalledWith("/dashboard/folder/folder-1");
	});

	it("only uploads into a personal folder of the active workspace", async () => {
		const open = async () =>
			(
				await FilePage({
					searchParams: Promise.resolve({ folderId: "folder-1" }),
				})
			).props.folderId;

		expect(await open()).toBe("folder-1");
		expect(mocks.requireFolder).toHaveBeenCalledWith(
			"owner",
			"org-1",
			"folder-1",
		);
		mocks.requireFolder.mockRejectedValueOnce(new Error("Folder not found"));
		expect(await open()).toBeUndefined();
	});

	it("uploads to My Caps without a folder", async () => {
		await act(async () => root.render(createElement(ImportFilePage, {})));
		await pick(new File(["video"], "clip.mp4", { type: "video/mp4" }));

		expect(mocks.importMedia).toHaveBeenCalledWith(
			expect.objectContaining({ folderId: undefined }),
		);
		expect(mocks.push).toHaveBeenCalledWith("/dashboard/caps");
	});
});
