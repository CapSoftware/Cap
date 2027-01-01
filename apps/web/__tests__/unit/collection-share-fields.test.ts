// @vitest-environment jsdom

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, createElement, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { CollectionShareControl } from "@/app/(org)/dashboard/_components/CollectionShareControl";
import { PublicEnvContext } from "@/utils/public-env";

const mocks = vi.hoisted(() => ({ save: vi.fn() }));

vi.mock("@/actions/collections/visibility", () => ({
	setSpaceCollectionVisibility: mocks.save,
}));
vi.mock("@/actions/collections/logo", () => ({ setCollectionLogo: vi.fn() }));
vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => ({ setUpgradeModalOpen: vi.fn() }),
}));
vi.mock("@/lib/EffectRuntime", () => ({
	useRpcClient: () => ({}),
	useEffectMutation: () => ({ isPending: false, mutate: vi.fn() }),
}));
vi.mock("@/components/Tooltip", () => ({
	Tooltip: ({ children }: { children: ReactNode }) => children,
}));
vi.mock("next/navigation", () => ({ useRouter: () => ({ refresh: vi.fn() }) }));

let root: Root;
let container: HTMLDivElement;

const publicEnv = {
	webUrl: "https://cap.so",
	googleAuthAvailable: false,
	googleOneTapClientId: null,
	workosAuthAvailable: false,
	oidcAuthAvailable: false,
	oidcName: "SSO",
};

function field(name: string) {
	const label = Array.from(document.querySelectorAll("label")).find(
		(element) => element.textContent === name,
	);
	const input = document.getElementById(label?.htmlFor ?? "");
	if (!(input instanceof HTMLInputElement)) throw new Error(`Missing ${name}`);
	return input;
}

async function type(input: HTMLInputElement, text: string) {
	await act(async () => {
		Object.getOwnPropertyDescriptor(
			HTMLInputElement.prototype,
			"value",
		)?.set?.call(input, text);
		input.dispatchEvent(new Event("input", { bubbles: true }));
	});
}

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
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	vi.unstubAllGlobals();
});

it("keeps the next field typeable while the previous one saves", async () => {
	const firstSave = Promise.withResolvers<{ success: boolean }>();
	mocks.save.mockReturnValueOnce(firstSave.promise);
	mocks.save.mockResolvedValue({ success: true });
	await act(async () =>
		root.render(
			createElement(
				PublicEnvContext,
				{ value: publicEnv },
				createElement(
					QueryClientProvider,
					{ client: new QueryClient() },
					createElement(CollectionShareControl, {
						kind: "space",
						collectionId: "space",
						isPublic: true,
						canManage: true,
						isPro: true,
						settings: null,
					}),
				),
			),
		),
	);
	await act(async () =>
		Array.from(document.querySelectorAll("button"))
			.find((element) => element.textContent === "Customize")
			?.click(),
	);

	await act(async () => field("Title").focus());
	await type(field("Title"), "Launch videos");
	await act(async () => field("Subtitle").focus());
	expect(mocks.save).toHaveBeenCalledTimes(1);
	expect(field("Subtitle").disabled).toBe(false);

	await type(field("Subtitle"), "Everything we shipped");
	await act(async () => firstSave.resolve({ success: true }));
	await act(async () => field("Button label").focus());
	expect(mocks.save.mock.calls.map(([patch]) => patch.settings)).toEqual([
		{ title: "Launch videos" },
		{ subtitle: "Everything we shipped" },
	]);
	expect(field("Title").value).toBe("Launch videos");
	expect(field("Subtitle").value).toBe("Everything we shipped");
});
