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
	editDate: vi.fn(),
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
vi.mock("@/actions/videos/edit-date", () => ({ editDate: mocks.editDate }));
vi.mock("@/components/Tooltip", () => ({
	Tooltip: ({ children }: { children: unknown }) => children,
}));

import { CapCardContent } from "@/app/(org)/dashboard/caps/components/CapCard/CapCardContent";
import { SharedCapCard } from "@/app/(org)/dashboard/spaces/[spaceId]/components/SharedCapCard";

const cap = {
	id: "video-1",
	ownerId: "owner-1",
	name: "Demo",
	createdAt: new Date("2026-11-01T00:00:00.250Z"),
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

describe("CapCardContent title edit", () => {
	let container: HTMLDivElement;
	let root: Root;

	beforeEach(() => {
		(
			globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }
		).IS_REACT_ACT_ENVIRONMENT = true;
		container = document.createElement("div");
		document.body.append(container);
		root = createRoot(container);
		vi.mocked(toast.error).mockReset();
		mocks.editDate.mockReset();
		mocks.editTitle.mockReset();
		mocks.editTitle.mockResolvedValue({ success: true });
	});

	afterEach(() => {
		act(() => root.unmount());
		container.remove();
	});

	const titleButton = () =>
		container.querySelector<HTMLButtonElement>("button[title]");
	const title = () => titleButton()?.textContent;
	const editor = () => container.querySelector("textarea");

	const mount = (name = "Demo", createdAt = cap.createdAt) =>
		act(() => {
			root.render(
				createElement(CapCardContent, {
					cap: { ...cap, name, createdAt } as unknown as Parameters<
						typeof CapCardContent
					>[0]["cap"],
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
				titleButton()?.click();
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

	const press = (field: Element | null, key: string, keyCode = 0) =>
		act(async () => {
			field?.dispatchEvent(
				new KeyboardEvent("keydown", {
					key,
					keyCode,
					bubbles: true,
					cancelable: true,
				}),
			);
		});

	it("focuses and selects the title, then saves it once on Enter", async () => {
		mount();
		act(() => titleButton()?.click());

		expect(document.activeElement).toBe(editor());
		expect(editor()?.selectionStart).toBe(0);
		expect(editor()?.selectionEnd).toBe("Demo".length);

		const saved = Promise.withResolvers<{ success: boolean }>();
		mocks.editTitle.mockReturnValueOnce(saved.promise);
		await press(await type("Launch demo"), "Enter");
		expect(document.activeElement).toBe(editor());

		await press(editor(), "Enter");
		await act(async () => editor()?.blur());
		await act(async () => saved.resolve({ success: true }));

		expect(mocks.editTitle.mock.calls).toEqual([["video-1", "Launch demo"]]);
		expect(editor()).toBeNull();
		expect(title()).toBe("Launch demo");
	});

	it("doesn't save on the Enter that confirms composed text in Safari", async () => {
		mount();
		await press(await type("日本"), "Enter", 229);

		expect(mocks.editTitle).not.toHaveBeenCalled();
		expect(editor()?.value).toBe("日本");
	});

	it("restores the title on Escape without saving", async () => {
		mount();
		await press(await type("Launch demo"), "Escape");

		expect(mocks.editTitle).not.toHaveBeenCalled();
		expect(editor()).toBeNull();
		expect(title()).toBe("Demo");
	});

	it("closes an untouched title without saving it", async () => {
		mount(" Demo ");
		act(() => titleButton()?.click());
		await act(async () => editor()?.blur());

		expect(mocks.editTitle).not.toHaveBeenCalled();
		expect(editor()).toBeNull();
	});

	it("focuses the date and closes it without saving when it is untouched", async () => {
		mount();
		act(() =>
			container
				.querySelector<HTMLButtonElement>("button:not([title])")
				?.click(),
		);

		const date = container.querySelector("input");
		expect(date).not.toBeNull();
		expect(document.activeElement).toBe(date);

		mount("Demo", new Date("2026-11-02T00:00:00.250Z"));
		await act(async () => {
			date?.blur();
			await import("moment");
		});
		expect(mocks.editDate).not.toHaveBeenCalled();
		expect(toast.error).not.toHaveBeenCalled();
		expect(container.querySelector("input")).toBeNull();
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

	it("shows a title changed elsewhere once the page refreshes", async () => {
		mount();
		mount("Generated title");

		expect(title()).toBe("Generated title");

		await editTo("");

		expect(mocks.editTitle).not.toHaveBeenCalled();
		expect(title()).toBe("Generated title");
	});

	it("keeps the draft when the title changes elsewhere during an edit", async () => {
		mount();
		await type("My draft");
		mount("Generated title");

		expect(editor()?.value).toBe("My draft");
	});

	it("closes an unchanged edit on a title changed elsewhere meanwhile", async () => {
		mount();
		act(() => {
			titleButton()?.click();
		});
		mount("Generated title");
		await editTo("Demo");

		expect(mocks.editTitle).not.toHaveBeenCalled();
		expect(editor()).toBeNull();
		expect(title()).toBe("Generated title");
	});

	it("saves the old title again when typed after a save in flight", async () => {
		let finish = () => {};
		mocks.editTitle.mockReturnValueOnce(
			new Promise((resolve) => {
				finish = () => resolve({ success: true });
			}),
		);
		mount();
		await editTo("Launch demo");
		await type("Demo");
		await act(async () => finish());
		await editTo("Demo");

		expect(mocks.editTitle.mock.calls).toEqual([
			["video-1", "Launch demo"],
			["video-1", "Demo"],
		]);
	});

	it("keeps a title changed elsewhere when an edit only added spaces", async () => {
		mount();
		await type("Demo ");
		mount("Generated title");
		await editTo("Demo ");

		expect(mocks.editTitle).not.toHaveBeenCalled();
		expect(title()).toBe("Generated title");
	});

	it("saves a padded title trimmed", async () => {
		mount(" Demo ");
		await editTo("Demo");

		expect(mocks.editTitle).toHaveBeenCalledWith("video-1", "Demo");
		expect(title()).toBe("Demo");
	});

	it("restores a title changed elsewhere when an edit is cleared", async () => {
		mount();
		await type("My draft");
		mount("Generated title");
		await editTo("");

		expect(mocks.editTitle).not.toHaveBeenCalled();
		expect(title()).toBe("Generated title");
	});
});
