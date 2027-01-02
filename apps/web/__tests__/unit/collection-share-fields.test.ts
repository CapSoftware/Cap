// @vitest-environment jsdom

import type { PublicCollection } from "@cap/web-domain";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, createElement, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { CollectionShareControl } from "@/app/(org)/dashboard/_components/CollectionShareControl";
import { PublicEnvContext } from "@/utils/public-env";

const mocks = vi.hoisted(() => ({ save: vi.fn(), logo: vi.fn() }));

vi.mock("@/actions/collections/visibility", () => ({
	setSpaceCollectionVisibility: mocks.save,
}));
vi.mock("@/actions/collections/logo", () => ({
	setCollectionLogo: mocks.logo,
}));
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
	mocks.logo.mockReset();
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

async function showSettings(settings: PublicCollection.PublicPageSettings) {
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

it("shows the newest change to a field that has not been rejected", async () => {
	const saves = Array.from({ length: 4 }, () =>
		Promise.withResolvers<{ success: boolean }>(),
	);
	for (const save of saves) mocks.save.mockReturnValueOnce(save.promise);
	const finish = (index: number, success: boolean) =>
		act(async () => saves[index]?.resolve({ success }));
	await openDialog();

	for (const title of ["First", "Second", "First"]) {
		await edit("Title", title);
		await act(async () => field("Subtitle").focus());
	}
	await edit("Subtitle", "Everything we shipped");
	await act(async () => field("Button label").focus());

	await finish(0, false);
	expect(field("Title").value).toBe("First");
	await finish(1, true);
	expect(field("Title").value).toBe("First");
	await finish(2, false);
	expect(field("Title").value).toBe("Second");
	await finish(3, true);
	expect(field("Subtitle").value).toBe("Everything we shipped");
});

it("keeps a refreshed title after an edit is undone in the field", async () => {
	await openDialog();
	await showSettings({ title: "Original" });
	await edit("Title", "Draft");
	await edit("Title", "Original");
	await showSettings({ title: "Refreshed" });

	expect(field("Title").value).toBe("Refreshed");
	await act(async () => field("Subtitle").focus());
	expect(savedSettings()).toEqual([]);
});

it("keeps a refreshed title when the edit is undone after the refresh", async () => {
	await openDialog();
	await showSettings({ title: "Original" });
	await edit("Title", "Draft");
	await showSettings({ title: "Refreshed" });
	await edit("Title", "Original");
	await act(async () => field("Subtitle").focus());

	expect(field("Title").value).toBe("Refreshed");
	expect(savedSettings()).toEqual([]);
});

it("saves a cleared title that was refreshed while you were typing", async () => {
	mocks.save.mockResolvedValue({ success: true });
	await openDialog();
	await edit("Title", "Draft");
	await showSettings({ title: "Published" });
	await edit("Title", "");
	expect(field("Title").value).toBe("");

	await act(async () => field("Subtitle").focus());
	expect(field("Title").value).toBe("");
	expect(savedSettings()).toEqual([{ title: "" }]);
});

it("keeps a refreshed title when only a space was typed", async () => {
	await openDialog();
	await edit("Title", " ");
	await showSettings({ title: "Published" });
	await act(async () => field("Subtitle").focus());

	expect(field("Title").value).toBe("Published");
	expect(savedSettings()).toEqual([]);
});

it("removes the logo after the changes made before it are saved", async () => {
	const titleSave = Promise.withResolvers<{ success: boolean }>();
	mocks.save.mockReturnValueOnce(titleSave.promise);
	mocks.logo.mockResolvedValue({ success: true });
	await openDialog();
	await showSettings({ logoMode: "custom", logoUrl: "logo.png" });
	await edit("Title", "Launch videos");
	await act(async () => field("Subtitle").focus());
	await act(async () =>
		Array.from(document.querySelectorAll("button"))
			.find((element) => element.textContent === "Remove")
			?.click(),
	);
	expect(mocks.logo).not.toHaveBeenCalled();

	await act(async () => titleSave.resolve({ success: true }));
	expect(mocks.logo).toHaveBeenCalledOnce();
});

it("saves a title when only the space at its end is removed", async () => {
	mocks.save.mockResolvedValue({ success: true });
	await openDialog();
	await showSettings({ title: "Launch " });
	await edit("Title", "Launch");
	await act(async () => field("Subtitle").focus());

	expect(field("Title").value).toBe("Launch");
	expect(savedSettings()).toEqual([{ title: "Launch" }]);
});

it("keeps what you are typing when an earlier save of that field is rejected", async () => {
	const titleSave = Promise.withResolvers<{ success: boolean }>();
	mocks.save.mockReturnValueOnce(titleSave.promise);
	await openDialog();

	await edit("Title", "Launch videos");
	await act(async () => field("Subtitle").focus());
	await edit("Title", "Launch videos 2027");
	await act(async () => titleSave.resolve({ success: false }));
	expect(field("Title").value).toBe("Launch videos 2027");
});
