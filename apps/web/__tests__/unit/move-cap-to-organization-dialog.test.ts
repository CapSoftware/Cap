// @vitest-environment jsdom

import { Organisation, Video } from "@cap/web-domain";
import {
	notifyManager,
	QueryClient,
	QueryClientProvider,
} from "@tanstack/react-query";
import { act, type ComponentProps, createElement, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
	CapOrganizationMoveOptions,
	MoveCapToOrganizationResult,
} from "@/actions/videos/move-to-organization";

const mocks = vi.hoisted(() => ({
	getOptions: vi.fn(),
	move: vi.fn(),
	toastSuccess: vi.fn(),
	toastError: vi.fn(),
}));

vi.mock("@/actions/videos/move-to-organization", () => ({
	getCapOrganizationMoveOptions: mocks.getOptions,
	moveCapToOrganization: mocks.move,
}));
vi.mock("sonner", () => ({
	toast: { success: mocks.toastSuccess, error: mocks.toastError },
}));
vi.mock("@cap/ui", async () => {
	const { createElement } = await import("react");
	const container = ({ children }: { children?: ReactNode }) =>
		createElement("div", null, children);
	return {
		Avatar: ({ name }: { name: string }) =>
			createElement("span", { "data-avatar": name }),
		Button: ({
			children,
			disabled,
			onClick,
			spinner,
		}: ComponentProps<"button"> & { spinner?: boolean }) =>
			createElement(
				"button",
				{ disabled, onClick, type: "button", "data-spinner": Boolean(spinner) },
				children,
			),
		Dialog: ({ open, children }: { open: boolean; children?: ReactNode }) =>
			open ? createElement("div", { role: "dialog" }, children) : null,
		DialogContent: container,
		DialogFooter: container,
		DialogHeader: ({
			children,
			description,
		}: {
			children?: ReactNode;
			description?: string;
		}) => createElement("header", null, children, description),
		DialogTitle: container,
		DropdownMenuItem: ({
			children,
			onClick,
		}: {
			children?: ReactNode;
			onClick?: () => void;
		}) =>
			createElement(
				"button",
				{ type: "button", "data-menu-item": true, onClick },
				children,
			),
	};
});

const { default: MoveCapToOrganizationDialog } = await import(
	"@/components/move-cap-to-organization/MoveCapToOrganizationDialog"
);
const { default: MoveCapToOrganizationMenuItem } = await import(
	"@/components/move-cap-to-organization/MoveCapToOrganizationMenuItem"
);

const videoId = Video.VideoId.make("cap-1");
const studioA = Organisation.OrganisationId.make("org-a");
const studioB = Organisation.OrganisationId.make("org-b");
const studioC = Organisation.OrganisationId.make("org-c");

function options(
	overrides: Partial<CapOrganizationMoveOptions> = {},
): CapOrganizationMoveOptions {
	return {
		currentOrganizationId: studioA,
		currentOrganizationName: "Studio A",
		blockedReason: null,
		destinations: [{ id: studioB, name: "Studio B", blockedReason: null }],
		...overrides,
	};
}

let root: Root | null = null;
let container: HTMLDivElement;

async function render(node: ReactNode, loaded: CapOrganizationMoveOptions) {
	const response = Promise.resolve(loaded);
	mocks.getOptions.mockReturnValue(response);
	const client = new QueryClient({
		defaultOptions: { queries: { retry: false } },
	});
	container = document.createElement("div");
	document.body.appendChild(container);
	root = createRoot(container);
	const rerender = (next: ReactNode) =>
		root?.render(createElement(QueryClientProvider, { client }, next));
	await act(async () => {
		rerender(node);
		await response;
	});
	return rerender;
}

function buttonNamed(name: string) {
	return [...container.querySelectorAll("button")].find(
		(button) => button.textContent?.trim() === name,
	);
}

beforeEach(() => {
	Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
	notifyManager.setScheduler((callback) => callback());
	mocks.getOptions.mockReset();
	mocks.move.mockReset();
	mocks.toastSuccess.mockReset();
	mocks.toastError.mockReset();
});

afterEach(() => {
	act(() => root?.unmount());
	root = null;
	container.remove();
});

describe("MoveCapToOrganizationDialog", () => {
	it("picks the only other organization and moves the Cap there", async () => {
		const onOpenChange = vi.fn();
		const onMoved = vi.fn();
		const moved: MoveCapToOrganizationResult = {
			success: true,
			organizationName: "Studio B",
		};
		const result = Promise.resolve(moved);
		mocks.move.mockReturnValue(result);

		await render(
			createElement(MoveCapToOrganizationDialog, {
				open: true,
				onOpenChange,
				videoId,
				onMoved,
			}),
			options(),
		);

		const confirm = buttonNamed("Move to Studio B");
		expect(confirm?.disabled).toBe(false);
		expect(container.textContent).toContain(
			"Views so far stay in Studio A's analytics",
		);
		expect(container.textContent).not.toContain("password");

		await act(async () => {
			confirm?.click();
			await result;
		});

		expect(mocks.move).toHaveBeenCalledWith({
			videoId,
			organizationId: studioB,
		});
		expect(mocks.toastSuccess).toHaveBeenCalledWith("Moved to Studio B");
		expect(onOpenChange).toHaveBeenCalledWith(false);
		expect(onMoved).toHaveBeenCalledTimes(1);
	});

	it("waits for a choice when there is more than one organization", async () => {
		await render(
			createElement(MoveCapToOrganizationDialog, {
				open: true,
				onOpenChange: vi.fn(),
				videoId,
			}),
			options({
				destinations: [
					{ id: studioB, name: "Studio B", blockedReason: null },
					{ id: studioC, name: "Studio C", blockedReason: null },
				],
			}),
		);

		expect(buttonNamed("Move")?.disabled).toBe(true);

		act(() => buttonNamed("Studio C")?.click());

		expect(buttonNamed("Move to Studio C")?.disabled).toBe(false);
	});

	it("says why an organization can't take the Cap and won't select it", async () => {
		await render(
			createElement(MoveCapToOrganizationDialog, {
				open: true,
				onOpenChange: vi.fn(),
				videoId,
			}),
			options({
				destinations: [
					{
						id: studioB,
						name: "Studio B",
						blockedReason:
							"This Cap is longer than the free plan allows, and Studio B isn't on Cap Pro",
					},
				],
			}),
		);

		const destination = [...container.querySelectorAll("button")].find(
			(button) => button.textContent?.startsWith("Studio B"),
		);
		expect(destination?.disabled).toBe(true);
		expect(destination?.textContent).toContain("isn't on Cap Pro");
		expect(buttonNamed("Move")?.disabled).toBe(true);
	});

	it("explains a pending upload once and blocks every organization", async () => {
		await render(
			createElement(MoveCapToOrganizationDialog, {
				open: true,
				onOpenChange: vi.fn(),
				videoId,
			}),
			options({
				blockedReason: "Wait for this Cap to finish uploading and processing",
			}),
		);

		expect(container.textContent).toContain(
			"Wait for this Cap to finish uploading and processing.",
		);
		expect(buttonNamed("Studio B")?.disabled).toBe(true);
		expect(buttonNamed("Move")?.disabled).toBe(true);
	});

	it("asks again when it reopens, so a finished upload stops blocking the move", async () => {
		const dialog = (open: boolean) =>
			createElement(MoveCapToOrganizationDialog, {
				open,
				onOpenChange: vi.fn(),
				videoId,
			});
		const rerender = await render(
			dialog(true),
			options({
				blockedReason: "Wait for this Cap to finish uploading and processing",
			}),
		);
		expect(buttonNamed("Move")?.disabled).toBe(true);

		act(() => rerender(dialog(false)));
		const uploaded = Promise.resolve(options());
		mocks.getOptions.mockReturnValue(uploaded);
		await act(async () => {
			rerender(dialog(true));
			await uploaded;
		});

		expect(mocks.getOptions).toHaveBeenCalledTimes(2);
		expect(buttonNamed("Move to Studio B")?.disabled).toBe(false);
	});

	it("warns that a password from a space or folder stops applying", async () => {
		await render(
			createElement(MoveCapToOrganizationDialog, {
				open: true,
				onOpenChange: vi.fn(),
				videoId,
				hasInheritedPassword: true,
			}),
			options(),
		);

		expect(container.textContent).toContain(
			"A password it gets from a space or folder in Studio A stops applying.",
		);
	});

	it("keeps the dialog open and shows the server's reason when the move is refused", async () => {
		const onOpenChange = vi.fn();
		const refused: MoveCapToOrganizationResult = {
			success: false,
			error: "This Cap changed while it was being moved. Try again.",
		};
		const result = Promise.resolve(refused);
		mocks.move.mockReturnValue(result);

		await render(
			createElement(MoveCapToOrganizationDialog, {
				open: true,
				onOpenChange,
				videoId,
			}),
			options(),
		);

		await act(async () => {
			buttonNamed("Move to Studio B")?.click();
			await result;
		});

		expect(mocks.toastError).toHaveBeenCalledWith(
			"This Cap changed while it was being moved. Try again.",
		);
		expect(onOpenChange).not.toHaveBeenCalled();
	});
});

describe("MoveCapToOrganizationMenuItem", () => {
	it("shows up when the owner has another organization", async () => {
		const onSelect = vi.fn();
		await render(
			createElement(MoveCapToOrganizationMenuItem, { videoId, onSelect }),
			options(),
		);

		const item = container.querySelector("[data-menu-item]");
		expect(item?.textContent).toBe("Move to organization");
		act(() => (item as HTMLButtonElement | null)?.click());
		expect(onSelect).toHaveBeenCalledTimes(1);
	});

	it("stays hidden for an owner in a single organization", async () => {
		await render(
			createElement(MoveCapToOrganizationMenuItem, {
				videoId,
				onSelect: vi.fn(),
			}),
			options({ destinations: [] }),
		);

		expect(container.querySelector("[data-menu-item]")).toBeNull();
	});
});
