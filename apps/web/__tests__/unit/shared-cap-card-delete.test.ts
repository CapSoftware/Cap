// @vitest-environment jsdom

import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { toast } from "sonner";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	mutateAsync: vi.fn(),
	videoDelete: vi.fn(),
	mutationOptions: undefined as
		| { mutationFn: (id: string) => unknown }
		| undefined,
	capCardProps: undefined as { onDelete?: () => void } | undefined,
	editTitle: vi.fn(),
}));

vi.mock("@fortawesome/free-solid-svg-icons", () => ({
	faBuilding: {},
	faUser: {},
}));
vi.mock("@/components/FontAwesomeIcon", () => ({
	FontAwesomeIcon: () => null,
}));
vi.mock("next/navigation", () => ({
	useRouter: () => ({ refresh: vi.fn() }),
}));
vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn() } }));
vi.mock("@/lib/EffectRuntime", () => ({
	useRpcClient: () => ({ VideoDelete: mocks.videoDelete }),
	useEffectMutation: (options: { mutationFn: (id: string) => unknown }) => {
		mocks.mutationOptions = options;
		return { mutateAsync: mocks.mutateAsync, isPending: false };
	},
}));
vi.mock("@/app/(org)/dashboard/caps/components/CapCard/CapCard", () => ({
	CapCard: (props: { onDelete?: () => void }) => {
		mocks.capCardProps = props;
		return null;
	},
}));

vi.mock("@/actions/videos/edit-title", () => ({ editTitle: mocks.editTitle }));
vi.mock("@/actions/videos/edit-date", () => ({ editDate: vi.fn() }));
vi.mock("@/components/Tooltip", () => ({
	Tooltip: ({ children }: { children: unknown }) => children,
}));

import { CapCardAnalytics } from "@/app/(org)/dashboard/caps/components/CapCard/CapCardAnalytics";
import { CapCardContent } from "@/app/(org)/dashboard/caps/components/CapCard/CapCardContent";
import { SharedCapCard } from "@/app/(org)/dashboard/spaces/[spaceId]/components/SharedCapCard";
import { formatDateTime } from "@/lib/date-format";

const cap = {
	id: "video-1",
	ownerId: "owner-1",
	name: "Demo",
	createdAt: new Date("2026-11-01T00:00:00Z"),
	totalComments: 0,
	totalReactions: 0,
	ownerName: "Owner",
	isScreenshot: false,
	hasActiveUpload: false,
} as unknown as Parameters<typeof SharedCapCard>[0]["cap"];

describe("SharedCapCard delete", () => {
	let container: HTMLDivElement;
	let root: Root;

	beforeEach(() => {
		(
			globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }
		).IS_REACT_ACT_ENVIRONMENT = true;
		container = document.createElement("div");
		document.body.append(container);
		root = createRoot(container);
		mocks.mutateAsync.mockReset();
		mocks.videoDelete.mockReset();
		mocks.capCardProps = undefined;
		mocks.mutationOptions = undefined;
	});

	afterEach(() => {
		act(() => root.unmount());
		container.remove();
	});

	const render = (userId: string) =>
		act(() => {
			root.render(
				createElement(SharedCapCard, {
					cap,
					analytics: 0,
					isLoadingAnalytics: false,
					organizationName: "Org",
					userId,
				}),
			);
		});

	it("gives the owner a Delete Cap that deletes the video", () => {
		const request = new Promise<void>(() => {});
		mocks.mutateAsync.mockReturnValue(request);
		render("owner-1");

		const onDelete = mocks.capCardProps?.onDelete as
			| (() => Promise<void>)
			| undefined;
		expect(onDelete).toBeTypeOf("function");
		// CapCard keeps its confirm dialog pending until this settles.
		expect(onDelete?.()).toBe(request);
		expect(mocks.mutateAsync).toHaveBeenCalledWith("video-1");

		mocks.mutationOptions?.mutationFn("video-1");
		expect(mocks.videoDelete).toHaveBeenCalledWith("video-1");
	});

	it("gives other members no delete action", () => {
		render("member-2");

		expect(mocks.capCardProps).toBeDefined();
		expect(mocks.capCardProps?.onDelete).toBeUndefined();
	});
});

describe("CapCardContent", () => {
	let container: HTMLDivElement;
	let root: Root;

	beforeEach(() => {
		(
			globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }
		).IS_REACT_ACT_ENVIRONMENT = true;
		container = document.createElement("div");
		document.body.append(container);
		root = createRoot(container);
		mocks.editTitle.mockReset();
		mocks.editTitle.mockResolvedValue({ success: true });
	});

	afterEach(() => {
		act(() => root.unmount());
		container.remove();
	});

	const renameButton = () =>
		container.querySelector<HTMLButtonElement>('button[aria-label^="Rename"]');
	const title = () => renameButton()?.textContent;
	const editor = () => container.querySelector("textarea");

	it("expands a teammate's date without replacing the relative time or activity links", () => {
		act(() =>
			root.render(
				createElement(CapCardContent, {
					cap: cap as unknown as Parameters<typeof CapCardContent>[0]["cap"],
					userId: "member-2",
					isOwner: false,
					setIsSharingDialogOpen: () => {},
					metaEnd: createElement(CapCardAnalytics, {
						capId: cap.id,
						displayCount: 113,
						totalComments: 11,
						totalReactions: 19,
						isLoadingAnalytics: false,
					}),
				}),
			),
		);
		const date = container.querySelector<HTMLButtonElement>(
			"button[aria-expanded=false]",
		);
		if (!date) throw new Error("Missing recording date");
		const relative = date.textContent;
		const fullDate = formatDateTime(cap.createdAt);
		expect(container.textContent).not.toContain(fullDate);
		act(() => date.click());
		expect(date.getAttribute("aria-expanded")).toBe("true");
		expect(date.textContent).toBe(relative);
		expect(container.textContent).toContain(fullDate);
		expect(
			[...container.querySelectorAll("a")].map((link) => [
				link.getAttribute("aria-label"),
				link.getAttribute("href"),
			]),
		).toEqual([
			["113 views, view analytics", "/dashboard/analytics?capId=video-1"],
			["11 comments, open the conversation", "/s/video-1"],
			["19 reactions, open the conversation", "/s/video-1"],
		]);
		act(() => date.click());
		expect(container.textContent).not.toContain(fullDate);
	});

	const mount = () =>
		act(() => {
			root.render(
				createElement(CapCardContent, {
					cap: cap as unknown as Parameters<typeof CapCardContent>[0]["cap"],
					userId: "owner-1",
					isOwner: true,
					hideSharedStatus: true,
					setIsSharingDialogOpen: () => {},
				}),
			);
		});

	const type = async (value: string) => {
		if (!editor()) {
			act(() => {
				renameButton()?.click();
			});
		}
		const textarea = editor();
		if (!textarea) throw new Error("title editor did not open");
		const setValue = Object.getOwnPropertyDescriptor(
			HTMLTextAreaElement.prototype,
			"value",
		)?.set;
		await act(async () => {
			setValue?.call(textarea, value);
			textarea.dispatchEvent(new Event("input", { bubbles: true }));
		});
		return textarea;
	};

	const editTo = async (value: string) => {
		const textarea = await type(value);
		await act(async () => {
			textarea.focus();
			textarea.blur();
		});
	};

	it.each(["", "   "])(
		"keeps the current title when cleared to %j",
		async (value) => {
			mount();
			await editTo(value);

			expect(mocks.editTitle).not.toHaveBeenCalled();
			expect(title()).toBe("Demo");
		},
	);

	it("saves the trimmed title", async () => {
		mount();
		await editTo("  Launch demo ");

		expect(mocks.editTitle).toHaveBeenCalledWith("video-1", "Launch demo");
		expect(title()).toBe("Launch demo");
	});

	it("keeps the draft and hides a masked title save error", async () => {
		mocks.editTitle.mockRejectedValueOnce(
			new Error("Minified React error #441"),
		);
		mount();
		await editTo("Launch demo");

		expect(toast.error).toHaveBeenCalledExactlyOnceWith(
			"Could not update the video title.",
		);
		expect(editor()?.value).toBe("Launch demo");
	});

	it("compares and restores against the last saved title", async () => {
		mount();
		await editTo("Launch demo");
		await editTo("");

		expect(title()).toBe("Launch demo");

		await editTo("Demo");

		expect(mocks.editTitle.mock.calls).toEqual([
			["video-1", "Launch demo"],
			["video-1", "Demo"],
		]);
		expect(title()).toBe("Demo");
	});

	it("keeps text typed while a save is in flight", async () => {
		let finish = () => {};
		mocks.editTitle.mockReturnValueOnce(
			new Promise((resolve) => {
				finish = () => resolve({ success: true });
			}),
		);
		mount();
		await editTo("Launch demo");
		await type("Launch demo v2");
		await act(async () => finish());

		expect(editor()?.value).toBe("Launch demo v2");
	});

	it("shows the saved title when the field is cleared while it saves", async () => {
		let finish = () => {};
		mocks.editTitle.mockReturnValueOnce(
			new Promise((resolve) => {
				finish = () => resolve({ success: true });
			}),
		);
		mount();
		await editTo("Launch demo");
		await editTo("");

		expect(editor()).toBeNull();
		expect(title()).toBe("Demo");

		await act(async () => finish());

		expect(mocks.editTitle.mock.calls).toEqual([["video-1", "Launch demo"]]);
		expect(title()).toBe("Launch demo");
	});
});
