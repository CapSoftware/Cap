// @vitest-environment jsdom

import { act, createElement, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	update: vi.fn(),
	created: vi.fn(),
	refresh: vi.fn(),
	memberSelect: undefined as
		| undefined
		| { onSelect: (selected: { value: string; label: string }[]) => void },
}));

vi.mock("@/actions/organization/update-space", () => ({
	updateSpace: mocks.update,
}));
vi.mock("@/actions/organization/create-space", () => ({
	createSpace: vi.fn(),
}));
vi.mock("next/navigation", () => ({
	useRouter: () => ({ refresh: mocks.refresh }),
}));
vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => ({
		activeOrganization: {
			members: [
				{ user: { id: "kept", name: "Kept", email: "kept@team.test" } },
				{
					user: { id: "removed", name: "Removed", email: "removed@team.test" },
				},
			],
			ownerIsPro: true,
		},
		user: { isPro: true },
		setUpgradeModalOpen: vi.fn(),
	}),
}));
vi.mock("@cap/utils", async () => await import("@cap/utils/helpers"));
vi.mock("@cap/ui", async () => ({
	...(await import("../../../../packages/ui/src/components/Button")),
	...(await import("../../../../packages/ui/src/components/Card")),
	...(await import("../../../../packages/ui/src/components/Switch")),
	...(await import("../../../../packages/ui/src/components/LoadingSpinner")),
	...(await import("../../../../packages/ui/src/components/input/Input")),
	...(await import("../../../../packages/ui/src/components/input/Form")),
	...(await import("../../../../packages/ui/src/components/input/Label")),
}));
vi.mock("@/components/SignedImageUrl", () => ({
	SignedImageUrl: ({ image }: { image: string }) =>
		createElement("span", { "data-preview-url": image }),
}));
vi.mock("@/components/Tooltip", () => ({
	Tooltip: ({ children, content }: { children: ReactNode; content: string }) =>
		createElement("span", { title: content }, children),
}));
vi.mock(
	"@/app/(org)/dashboard/spaces/[spaceId]/components/MemberSelect",
	() => ({
		MemberSelect: (props: NonNullable<typeof mocks.memberSelect>) => {
			mocks.memberSelect = props;
			return null;
		},
	}),
);
vi.mock("@/app/(org)/dashboard/_components/PublicCollectionField", () => ({
	PublicCollectionField: () => null,
}));

import { NewSpaceForm } from "@/app/(org)/dashboard/_components/Navbar/SpaceDialog";

let root: Root;
let container: HTMLDivElement;

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	vi.stubGlobal(
		"ResizeObserver",
		class {
			observe() {}
			unobserve() {}
			disconnect() {}
		},
	);
	mocks.update.mockResolvedValue({ success: true });
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	vi.unstubAllGlobals();
});

describe("editing a space's members", () => {
	it("keeps members the active organization does not list", async () => {
		await act(async () => {
			root.render(
				createElement(NewSpaceForm, {
					edit: true,
					space: {
						id: "space-1",
						name: "Design",
						members: ["kept", "removed", "elsewhere"],
					},
					onSpaceCreated: mocks.created,
				}),
			);
		});
		await act(async () => {
			mocks.memberSelect?.onSelect([{ value: "kept", label: "Kept" }]);
		});
		const form = container.querySelector("form");
		if (!form) throw new Error("Missing space form");
		await act(async () => {
			form.dispatchEvent(
				new Event("submit", { bubbles: true, cancelable: true }),
			);
		});

		expect(mocks.update).toHaveBeenCalledOnce();
		const data = mocks.update.mock.calls[0]?.[0] as FormData;
		expect(data.getAll("members[]").sort()).toEqual(["elsewhere", "kept"]);
	});
});
