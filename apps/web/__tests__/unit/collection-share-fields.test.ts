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
let queryClient: QueryClient;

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
	mocks.save.mockReset();
	queryClient = new QueryClient();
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

async function showSettings(settings: { title?: string; subtitle?: string }) {
	await act(async () =>
		root.render(
			createElement(
				PublicEnvContext,
				{ value: publicEnv },
				createElement(
					QueryClientProvider,
					{ client: queryClient },
					createElement(CollectionShareControl, {
						kind: "space",
						collectionId: "space",
						isPublic: true,
						canManage: true,
						isPro: true,
						settings,
					}),
				),
			),
		),
	);
}

async function openDialog() {
	await showSettings({});
	await act(async () =>
		Array.from(document.querySelectorAll("button"))
			.find((element) => element.textContent === "Customize")
			?.click(),
	);
}

async function edit(name: string, text: string) {
	await act(async () => field(name).focus());
	await type(field(name), text);
}

const savedSettings = () =>
	mocks.save.mock.calls.map(([patch]) => patch.settings);

it("keeps what you type in the next field while the previous one saves", async () => {
	const titleSave = Promise.withResolvers<{ success: boolean }>();
	const subtitleSave = Promise.withResolvers<{ success: boolean }>();
	mocks.save.mockReturnValueOnce(titleSave.promise);
	mocks.save.mockReturnValueOnce(subtitleSave.promise);
	await openDialog();

	await edit("Title", "Launch videos");
	await act(async () => field("Subtitle").focus());
	expect(savedSettings()).toEqual([{ title: "Launch videos" }]);
	expect(field("Subtitle").disabled).toBe(false);

	await edit("Subtitle", "Everything we shipped");
	await act(async () => field("Button label").focus());
	await act(async () => titleSave.resolve({ success: true }));
	await showSettings({ title: "Launch videos" });
	expect(field("Subtitle").value).toBe("Everything we shipped");

	await act(async () => subtitleSave.resolve({ success: true }));
	expect(savedSettings()).toEqual([
		{ title: "Launch videos" },
		{ subtitle: "Everything we shipped" },
	]);
});

it("saves two quick changes to one field in the order they were made", async () => {
	const firstSave = Promise.withResolvers<{ success: boolean }>();
	mocks.save.mockReturnValueOnce(firstSave.promise);
	mocks.save.mockResolvedValue({ success: true });
	await openDialog();

	await edit("Title", "Draft");
	await act(async () => field("Subtitle").focus());
	await edit("Title", "Final");
	await act(async () => field("Subtitle").focus());
	expect(savedSettings()).toEqual([{ title: "Draft" }]);

	await act(async () => firstSave.resolve({ success: true }));
	expect(savedSettings()).toEqual([{ title: "Draft" }, { title: "Final" }]);
});

it("lets you retry a rejected field while another one is still saving", async () => {
	const titleSave = Promise.withResolvers<{ success: boolean }>();
	const subtitleSave = Promise.withResolvers<{ success: boolean }>();
	mocks.save.mockReturnValueOnce(titleSave.promise);
	mocks.save.mockReturnValueOnce(subtitleSave.promise);
	mocks.save.mockResolvedValue({ success: true });
	await openDialog();

	await edit("Title", "Launch videos");
	await edit("Subtitle", "Everything we shipped");
	await act(async () => field("Button label").focus());
	await act(async () => titleSave.resolve({ success: false }));
	expect(field("Title").value).toBe("");
	expect(field("Subtitle").value).toBe("Everything we shipped");

	await edit("Title", "Launch videos");
	await act(async () => field("Button label").focus());
	await act(async () => subtitleSave.resolve({ success: true }));
	expect(savedSettings()).toEqual([
		{ title: "Launch videos" },
		{ subtitle: "Everything we shipped" },
		{ title: "Launch videos" },
	]);
});

it("keeps a newer change to a field when the older one is rejected", async () => {
	const firstSave = Promise.withResolvers<{ success: boolean }>();
	const secondSave = Promise.withResolvers<{ success: boolean }>();
	mocks.save.mockReturnValueOnce(firstSave.promise);
	mocks.save.mockReturnValueOnce(secondSave.promise);
	await openDialog();

	await edit("Title", "Draft");
	await act(async () => field("Subtitle").focus());
	await edit("Title", "Final");
	await act(async () => field("Subtitle").focus());
	await act(async () => firstSave.resolve({ success: false }));
	expect(field("Title").value).toBe("Final");
	await act(async () => secondSave.resolve({ success: true }));
});
