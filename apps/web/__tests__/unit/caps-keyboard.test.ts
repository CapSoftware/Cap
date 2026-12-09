// @vitest-environment jsdom

import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Caps, type VideoData } from "@/app/(org)/dashboard/caps/Caps";

const mocks = vi.hoisted(() => ({
	mutate: vi.fn(),
	pending: false,
	mutations: [] as Array<Record<string, unknown>>,
	toast: {
		loading: vi.fn(() => "bulk-delete-toast"),
		success: vi.fn(),
		warning: vi.fn(),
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
	useSearchParams: () => new URLSearchParams(),
}));
vi.mock("sonner", () => ({ toast: mocks.toast }));
vi.mock("@/lib/EffectRuntime", () => ({
	useRpcClient: () => ({}),
	useEffectMutation: (options: Record<string, unknown>) => {
		mocks.mutations.push(options);
		return {
			mutate: mocks.mutate,
			mutateAsync: mocks.mutate,
			isPending: mocks.pending,
		};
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
		onSelectToggle,
		isSelected,
	}: {
		onSelectToggle: () => void;
		isSelected: boolean;
	}) =>
		createElement("button", {
			type: "button",
			"aria-label": "Select Cap",
			"aria-pressed": isSelected,
			onClick: onSelectToggle,
		}),
}));
vi.mock("@/app/(org)/dashboard/_components/DeleteCapsDialog", () => ({
	DeleteCapsDialog: ({
		open,
		count,
		onConfirm,
		onCancel,
	}: {
		open: boolean;
		count: number;
		onConfirm: () => void;
		onCancel: () => void;
	}) =>
		open
			? createElement(
					"div",
					{
						role: "alertdialog",
						"data-delete-confirm": "",
						"data-count": count,
					},
					createElement(
						"button",
						{ type: "button", "data-action": "confirm", onClick: onConfirm },
						"Delete",
					),
					createElement(
						"button",
						{ type: "button", "data-action": "cancel", onClick: onCancel },
						"Cancel",
					),
				)
			: null,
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

const data: VideoData = [
	{
		id: "cap-1" as VideoData[number]["id"],
		ownerId: "user-1",
		name: "Demo",
		createdAt: new Date("2026-10-24T12:00:00Z"),
		public: false,
		totalComments: 0,
		totalReactions: 0,
		foldersData: [],
		sharedOrganizations: [],
		ownerName: "Test user",
		source: { type: "local" },
		isScreenshot: false,
		hasPassword: false,
		hasActiveUpload: false,
	},
];

let root: Root;
const render = () =>
	root.render(
		createElement(Caps, {
			data,
			count: 1,
			folders: [],
			analyticsEnabled: false,
		}),
	);
let container: HTMLDivElement;
let selection: HTMLButtonElement;

beforeEach(async () => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	mocks.mutate.mockClear();
	mocks.mutations.length = 0;
	mocks.pending = false;
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
	await act(async () => render());
	const button = container.querySelector<HTMLButtonElement>("button");
	if (!button) throw new Error("Selection button missing");
	selection = button;
	await act(async () => selection.click());
	expect(selection.getAttribute("aria-pressed")).toBe("true");
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	vi.unstubAllGlobals();
});

const confirmDialog = () =>
	container.querySelector<HTMLElement>("[data-delete-confirm]");

const press = (
	target: HTMLElement,
	key: string,
	init: KeyboardEventInit = {},
) => {
	const event = new KeyboardEvent("keydown", {
		key,
		bubbles: true,
		cancelable: true,
		...init,
	});
	act(() => {
		target.dispatchEvent(event);
	});
	return event;
};

const confirm = async () => {
	const button = confirmDialog()?.querySelector<HTMLButtonElement>(
		'[data-action="confirm"]',
	);
	if (!button) throw new Error("Delete confirmation missing");
	await act(async () => button.click());
};

describe("Cap selection keyboard shortcuts", () => {
	it.each(["input", "textarea", "select"] as const)(
		"preserves Backspace editing in a focused %s",
		(tag) => {
			const control = document.createElement(tag);
			container.append(control);
			control.focus();
			for (const init of [{}, { metaKey: true }]) {
				const event = press(control, "Backspace", init);
				expect(event.defaultPrevented).toBe(false);
			}
			expect(press(control, "Delete").defaultPrevented).toBe(false);
			expect(confirmDialog()).toBeNull();
			expect(mocks.mutate).not.toHaveBeenCalled();
		},
	);

	it.each(["dialog", "alertdialog", "menu"])(
		"ignores Delete and Backspace on a button inside a %s",
		(role) => {
			const dialog = document.createElement("div");
			dialog.setAttribute("role", role);
			const button = document.createElement("button");
			dialog.append(button);
			container.append(dialog);
			button.focus();
			for (const [key, init] of [
				["Backspace", {}],
				["Backspace", { metaKey: true }],
				["Delete", {}],
			] as const) {
				expect(press(button, key, init).defaultPrevented).toBe(false);
			}
			expect(confirmDialog()).toBeNull();
			expect(mocks.mutate).not.toHaveBeenCalled();
		},
	);

	it("ignores Backspace and Delete in a contenteditable element", () => {
		const editor = document.createElement("div");
		editor.contentEditable = "true";
		Object.defineProperty(editor, "isContentEditable", { value: true });
		editor.tabIndex = 0;
		container.append(editor);
		editor.focus();
		press(editor, "Backspace");
		press(editor, "Backspace", { metaKey: true });
		press(editor, "Delete");
		expect(confirmDialog()).toBeNull();
		expect(mocks.mutate).not.toHaveBeenCalled();
	});

	it("never deletes on a plain Backspace", () => {
		selection.focus();
		const event = press(selection, "Backspace");
		expect(event.defaultPrevented).toBe(false);
		expect(confirmDialog()).toBeNull();
		expect(mocks.mutate).not.toHaveBeenCalled();
	});

	it("asks once and deletes once when Delete is held down", async () => {
		selection.focus();
		for (const repeat of [false, true, true]) {
			press(selection, "Delete", { repeat });
		}
		expect(container.querySelectorAll("[data-delete-confirm]")).toHaveLength(1);
		expect(mocks.mutate).not.toHaveBeenCalled();
		await confirm();
		expect(mocks.mutate).toHaveBeenCalledExactlyOnceWith([data[0]?.id]);
		expect(confirmDialog()).toBeNull();
	});

	it("does not ask while a delete is running", async () => {
		mocks.pending = true;
		await act(async () => render());
		selection.focus();
		press(selection, "Delete");
		expect(confirmDialog()).toBeNull();

		mocks.pending = false;
		await act(async () => render());
		press(selection, "Delete");
		expect(confirmDialog()).not.toBeNull();
		await confirm();
		expect(mocks.mutate).toHaveBeenCalledExactlyOnceWith([data[0]?.id]);
	});

	it("deletes nothing when the confirmation is cancelled", async () => {
		selection.focus();
		press(selection, "Delete");
		const cancel = confirmDialog()?.querySelector<HTMLButtonElement>(
			'[data-action="cancel"]',
		);
		if (!cancel) throw new Error("Cancel button missing");
		await act(async () => cancel.click());
		expect(confirmDialog()).toBeNull();
		expect(mocks.mutate).not.toHaveBeenCalled();
	});

	it.each([
		["Delete", {}],
		["Backspace", { metaKey: true }],
	] as const)(
		"asks before deleting the selected Cap with %s outside editing controls",
		async (key, init) => {
			selection.focus();
			const event = press(selection, key, init);
			expect(event.defaultPrevented).toBe(true);
			expect(confirmDialog()?.getAttribute("data-count")).toBe("1");
			expect(mocks.mutate).not.toHaveBeenCalled();
			await confirm();
			expect(mocks.mutate).toHaveBeenCalledExactlyOnceWith([data[0]?.id]);
		},
	);
});

describe("bulk delete toast", () => {
	type Callback = (...args: unknown[]) => unknown;
	const bulkDelete = () => {
		const options = mocks.mutations.findLast(
			(mutation) => typeof mutation.onMutate === "function",
		);
		if (!options) throw new Error("Bulk delete mutation missing");
		return options as Record<"onMutate" | "onSuccess" | "onError", Callback>;
	};
	const ids = ["cap-1", "cap-2"];

	beforeEach(() => {
		for (const fn of Object.values(mocks.toast)) fn.mockClear();
	});

	it("replaces the loading toast with the result", async () => {
		const { onMutate, onSuccess } = bulkDelete();
		const toastId = onMutate(ids);
		expect(mocks.toast.loading).toHaveBeenCalledWith("Deleting 2 Caps");
		await act(async () => onSuccess({ success: 2 }, ids, toastId));
		expect(mocks.toast.success).toHaveBeenCalledWith("Deleted 2 Caps", {
			id: "bulk-delete-toast",
		});
	});

	it("replaces the loading toast on a partial failure", async () => {
		const { onMutate, onSuccess } = bulkDelete();
		const toastId = onMutate(ids);
		await act(async () => onSuccess({ success: 1, error: 1 }, ids, toastId));
		expect(mocks.toast.warning).toHaveBeenCalledWith(
			"1 deleted, 1 couldn't be deleted",
			{ id: "bulk-delete-toast" },
		);
		expect(mocks.toast.success).not.toHaveBeenCalled();
	});

	it("replaces the loading toast with the error", () => {
		const { onMutate, onError } = bulkDelete();
		onError(
			new Error("Couldn't delete 2 Caps. Try again."),
			ids,
			onMutate(ids),
		);
		expect(mocks.toast.error).toHaveBeenCalledWith(
			"Couldn't delete 2 Caps. Try again.",
			{ id: "bulk-delete-toast" },
		);
	});
});
