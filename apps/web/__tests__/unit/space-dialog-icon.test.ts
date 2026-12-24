// @vitest-environment jsdom

import { ImageUpload } from "@cap/web-domain";
import { act, createElement, createRef } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	updateSpace: vi.fn(async (_data: FormData) => ({ success: true })),
	pickIcon: (_file: File | null) => {},
}));

vi.mock("next/navigation", () => ({
	useRouter: () => ({ refresh: vi.fn() }),
}));
vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn() } }));
vi.mock("@/actions/organization/update-space", () => ({
	updateSpace: mocks.updateSpace,
}));
vi.mock("@/app/(org)/dashboard/_components/Navbar/server", () => ({
	createSpace: vi.fn(),
}));
vi.mock("@/app/(org)/dashboard/_components/PublicCollectionField", () => ({
	PublicCollectionField: () => null,
}));
vi.mock(
	"@/app/(org)/dashboard/spaces/[spaceId]/components/MemberSelect",
	() => ({ MemberSelect: () => null }),
);
vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => ({
		activeOrganization: { ownerIsPro: true, members: [] },
		user: { isPro: true },
		setUpgradeModalOpen: vi.fn(),
	}),
}));
vi.mock("@/components/FontAwesomeIcon", () => ({
	FontAwesomeIcon: () => null,
}));
vi.mock("@/components/FileInput", () => ({
	FileInput: ({ onChange }: { onChange: (file: File | null) => void }) => {
		mocks.pickIcon = onChange;
		return null;
	},
}));
vi.mock("@cap/ui", async () => ({
	...(await import("../../../../packages/ui/src/components/Button")),
	...(await import("../../../../packages/ui/src/components/Card")),
	...(await import("../../../../packages/ui/src/components/Dialog")),
	...(await import("../../../../packages/ui/src/components/Switch")),
	...(await import("../../../../packages/ui/src/components/input/Form")),
	...(await import("../../../../packages/ui/src/components/input/Input")),
	...(await import("../../../../packages/ui/src/components/input/Label")),
}));

import { NewSpaceForm } from "@/app/(org)/dashboard/_components/Navbar/SpaceDialog";

const space = {
	id: "space-1",
	name: "Design",
	members: [],
	iconUrl: ImageUpload.ImageUrl.make("https://example.com/icon.png"),
};
const icon = new File(["icon"], "icon.png", { type: "image/png" });

describe("editing a space that has an icon", () => {
	let root: Root;
	let container: HTMLDivElement;
	const formRef = createRef<HTMLFormElement>();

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
		mocks.updateSpace.mockClear();
		container = document.createElement("div");
		document.body.append(container);
		root = createRoot(container);
		await act(async () =>
			root.render(
				createElement(NewSpaceForm, {
					edit: true,
					space,
					formRef,
					onSpaceCreated: () => {},
				}),
			),
		);
	});

	afterEach(async () => {
		await act(async () => root.unmount());
		container.remove();
		vi.unstubAllGlobals();
	});

	const save = async () => {
		await act(async () => formRef.current?.requestSubmit());
		expect(mocks.updateSpace).toHaveBeenCalledOnce();
		const data = mocks.updateSpace.mock.calls[0]?.[0];
		return { icon: data?.get("icon"), removeIcon: data?.get("removeIcon") };
	};

	it("keeps the icon when it was not touched", async () => {
		expect(await save()).toEqual({ icon: null, removeIcon: null });
	});

	it("removes the icon when it was removed", async () => {
		await act(async () => mocks.pickIcon(null));
		expect(await save()).toEqual({ icon: null, removeIcon: "true" });
	});

	it("uploads the icon that was picked after a removal", async () => {
		await act(async () => mocks.pickIcon(null));
		await act(async () => mocks.pickIcon(icon));
		expect(await save()).toEqual({ icon, removeIcon: null });
	});
});
