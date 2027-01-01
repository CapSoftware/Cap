// @vitest-environment jsdom

import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({ create: vi.fn(), created: vi.fn() }));

vi.mock("@/actions/organization/create-space", () => ({
	createSpace: mocks.create,
}));
vi.mock("@/actions/organization/update-space", () => ({
	updateSpace: vi.fn(),
}));
vi.mock("next/navigation", () => ({
	useRouter: () => ({ refresh: vi.fn() }),
}));
vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => ({
		activeOrganization: { members: [], ownerIsPro: true },
		user: { isPro: true },
		setUpgradeModalOpen: vi.fn(),
	}),
}));
vi.mock("@cap/utils", async () => await import("@cap/utils/helpers"));
vi.mock("@cap/ui", async () => ({
	...(await import("../../../../packages/ui/src/components/Button")),
	...(await import("../../../../packages/ui/src/components/Card")),
	...(await import("../../../../packages/ui/src/components/Dialog")),
	...(await import("../../../../packages/ui/src/components/Switch")),
	...(await import("../../../../packages/ui/src/components/LoadingSpinner")),
	...(await import("../../../../packages/ui/src/components/input/Input")),
	...(await import("../../../../packages/ui/src/components/input/Form")),
	...(await import("../../../../packages/ui/src/components/input/Label")),
}));
vi.mock(
	"@/app/(org)/dashboard/spaces/[spaceId]/components/MemberSelect",
	() => ({ MemberSelect: () => null }),
);
vi.mock("@/app/(org)/dashboard/_components/PublicCollectionField", () => ({
	PublicCollectionField: () => null,
}));

import SpaceDialog from "@/app/(org)/dashboard/_components/Navbar/SpaceDialog";

let root: Root;
let container: HTMLDivElement;

const show = (open: boolean) =>
	act(async () =>
		root.render(createElement(SpaceDialog, { open, onClose: mocks.created })),
	);

beforeEach(async () => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	vi.stubGlobal(
		"ResizeObserver",
		class {
			observe() {}
			unobserve() {}
			disconnect() {}
		},
	);
	mocks.create.mockReset();
	mocks.created.mockReset();
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
	await show(true);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	vi.unstubAllGlobals();
});

const enterName = async (name: string) => {
	const input = document.querySelector<HTMLInputElement>("input[name=name]");
	if (!input) throw new Error("Missing name field");
	const setValue = Object.getOwnPropertyDescriptor(
		HTMLInputElement.prototype,
		"value",
	)?.set;
	await act(async () => {
		setValue?.call(input, name);
		input.dispatchEvent(new Event("input", { bubbles: true }));
	});
};

const submit = () =>
	act(async () => {
		document
			.querySelector("form")
			?.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
	});

describe("creating a space", () => {
	it("does not create a space with a blank name", async () => {
		await enterName("   ");
		await submit();

		expect(mocks.create).not.toHaveBeenCalled();
	});

	it("creates one space when submitted again before it finishes", async () => {
		const result = Promise.withResolvers<{ success: boolean }>();
		mocks.create.mockReturnValue(result.promise);
		await enterName("Design");
		await submit();
		await submit();
		await show(false);
		await show(true);
		await enterName("Design");
		await submit();

		expect(mocks.create).toHaveBeenCalledOnce();

		await act(async () => result.resolve({ success: true }));
		expect(mocks.created).toHaveBeenCalledOnce();
	});

	it("can be submitted again after a failure", async () => {
		vi.spyOn(console, "error").mockImplementation(() => {});
		mocks.create.mockResolvedValueOnce({ success: false, error: "Failed" });
		mocks.create.mockResolvedValueOnce({ success: true });
		await enterName("Design");
		await submit();
		expect(mocks.created).not.toHaveBeenCalled();

		await submit();
		expect(mocks.create).toHaveBeenCalledTimes(2);
		expect(mocks.created).toHaveBeenCalledOnce();
	});
});
