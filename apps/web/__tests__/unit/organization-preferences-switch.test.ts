// @vitest-environment jsdom

import { act, createElement, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import CapSettingsCard from "@/app/(org)/dashboard/settings/organization/components/CapSettingsCard";

const mocks = vi.hoisted(() => ({
	organizationId: "org-a",
	organizationSettings: {} as Record<string, unknown>,
	updateSettings: vi.fn(),
}));

vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => ({
		activeOrganization: { organization: { id: mocks.organizationId } },
		organizationSettings: mocks.organizationSettings,
		user: { isPro: true },
	}),
}));
vi.mock("@/actions/organization/settings", () => ({
	updateOrganizationSettings: mocks.updateSettings,
}));
vi.mock("@uidotdev/usehooks", async () => {
	const { useEffect, useState } = await import("react");
	return {
		useDebounce: <T>(value: T, delay: number) => {
			const [debounced, setDebounced] = useState(value);
			useEffect(() => {
				const timeout = setTimeout(() => setDebounced(value), delay);
				return () => clearTimeout(timeout);
			}, [value, delay]);
			return debounced;
		},
	};
});
vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn() } }));
vi.mock("@cap/ui", () => {
	const container = ({ children }: { children?: ReactNode }) =>
		createElement("div", null, children);
	return {
		Card: container,
		CardDescription: container,
		CardHeader: container,
		CardTitle: container,
		Switch: () => null,
	};
});

let root: Root;
let host: HTMLDivElement;
const render = async () => {
	await act(async () => {
		root.render(createElement(CapSettingsCard));
	});
};
const pickSpeed = async (label: string) => {
	const button = Array.from(host.querySelectorAll("button")).find(
		(element) => element.textContent === label,
	);
	if (!button) throw new Error(`Expected a ${label} speed button`);
	await act(async () => button.click());
};
const waitForDebounce = () =>
	act(async () => {
		await vi.advanceTimersByTimeAsync(1000);
	});

beforeEach(() => {
	vi.useFakeTimers();
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	mocks.organizationId = "org-a";
	mocks.organizationSettings = {};
	mocks.updateSettings.mockReset().mockResolvedValue({ success: true });
	host = document.createElement("div");
	document.body.append(host);
	root = createRoot(host);
});
afterEach(() => {
	act(() => root.unmount());
	host.remove();
	vi.unstubAllGlobals();
	vi.useRealTimers();
});

describe("organization preferences after switching organizations", () => {
	it("saves an edit to the organization it was made in and never replays it into the next one", async () => {
		await render();
		await pickSpeed("2×");
		await waitForDebounce();

		mocks.organizationId = "org-b";
		mocks.organizationSettings = { disableComments: true };
		await render();
		await waitForDebounce();

		expect(mocks.updateSettings).toHaveBeenCalledTimes(1);
		expect(mocks.updateSettings).toHaveBeenCalledWith(
			expect.objectContaining({ defaultPlaybackSpeed: 2 }),
			"org-a",
		);
	});

	it("saves nothing when the organization changes while an edit waits on the debounce", async () => {
		await render();
		await pickSpeed("2×");
		await act(async () => {
			await vi.advanceTimersByTimeAsync(500);
		});

		mocks.organizationId = "org-b";
		mocks.organizationSettings = { disableComments: true };
		await render();
		await waitForDebounce();
		await waitForDebounce();

		expect(mocks.updateSettings).not.toHaveBeenCalled();
	});
});

const speedPressed = (label: string) =>
	Array.from(host.querySelectorAll("button"))
		.find((element) => element.textContent === label)
		?.getAttribute("aria-pressed");

describe("organization preferences while a save is in flight", () => {
	it("keeps and saves an edit made before the page refreshes", async () => {
		let finish = (_value: { success: boolean }) => {};
		mocks.updateSettings.mockReturnValueOnce(
			new Promise((resolve) => {
				finish = resolve;
			}),
		);
		await render();
		await pickSpeed("2×");
		await waitForDebounce();
		expect(mocks.updateSettings).toHaveBeenCalledTimes(1);

		await pickSpeed("1.5×");
		await act(async () => finish({ success: true }));
		mocks.organizationSettings = { defaultPlaybackSpeed: 2 };
		await render();
		await waitForDebounce();

		expect(
			Array.from(host.querySelectorAll("button"))
				.find((element) => element.textContent === "1.5×")
				?.getAttribute("aria-pressed"),
		).toBe("true");
		expect(mocks.updateSettings).toHaveBeenCalledTimes(2);
		expect(mocks.updateSettings).toHaveBeenLastCalledWith(
			expect.objectContaining({ defaultPlaybackSpeed: 1.5 }),
			"org-a",
		);
	});

	it("keeps a return to the saved speed when the refresh shows the pending one", async () => {
		let finish = (_value: { success: boolean }) => {};
		mocks.updateSettings.mockReturnValueOnce(
			new Promise((resolve) => {
				finish = resolve;
			}),
		);
		await render();
		await pickSpeed("2×");
		await waitForDebounce();

		await pickSpeed("1.2×");
		mocks.organizationSettings = { defaultPlaybackSpeed: 2 };
		await render();
		await act(async () => finish({ success: true }));
		await waitForDebounce();

		expect(speedPressed("1.2×")).toBe("true");
		expect(mocks.updateSettings).toHaveBeenLastCalledWith(
			expect.objectContaining({ defaultPlaybackSpeed: 1.2 }),
			"org-a",
		);
	});

	it("keeps a newer choice when an older save fails", async () => {
		let fail = (_error: Error) => {};
		mocks.updateSettings.mockReturnValueOnce(
			new Promise((_resolve, reject) => {
				fail = reject;
			}),
		);
		await render();
		await pickSpeed("2×");
		await waitForDebounce();

		await pickSpeed("1.5×");
		await act(async () => fail(new Error("Network down")));
		expect(speedPressed("1.5×")).toBe("true");

		await waitForDebounce();
		expect(mocks.updateSettings).toHaveBeenLastCalledWith(
			expect.objectContaining({ defaultPlaybackSpeed: 1.5 }),
			"org-a",
		);
	});

	it("keeps the speed being saved when a refresh still shows the old one", async () => {
		let finish = (_value: { success: boolean }) => {};
		mocks.updateSettings.mockReturnValueOnce(
			new Promise((resolve) => {
				finish = resolve;
			}),
		);
		await render();
		await pickSpeed("2×");
		await waitForDebounce();

		mocks.organizationSettings = {};
		await render();
		await waitForDebounce();
		expect(speedPressed("2×")).toBe("true");
		expect(mocks.updateSettings).toHaveBeenCalledTimes(1);

		await act(async () => finish({ success: true }));
		mocks.organizationSettings = { defaultPlaybackSpeed: 2 };
		await render();
		await waitForDebounce();

		expect(speedPressed("2×")).toBe("true");
		expect(mocks.updateSettings).toHaveBeenCalledTimes(1);
	});

	it("keeps a pending speed when a refresh shows one older than the last save", async () => {
		await render();
		await pickSpeed("1.5×");
		await waitForDebounce();
		mocks.organizationSettings = { defaultPlaybackSpeed: 1.5 };
		await render();

		let finish = (_value: { success: boolean }) => {};
		mocks.updateSettings.mockReturnValueOnce(
			new Promise((resolve) => {
				finish = resolve;
			}),
		);
		await pickSpeed("2×");
		await waitForDebounce();
		mocks.organizationSettings = { defaultPlaybackSpeed: 1.2 };
		await render();
		await waitForDebounce();
		await act(async () => finish({ success: true }));
		await waitForDebounce();

		expect(speedPressed("2×")).toBe("true");
		expect(
			mocks.updateSettings.mock.calls.map(
				([settings]) => settings.defaultPlaybackSpeed,
			),
		).toEqual([1.5, 2]);
	});

	it("reverts a failed save to the newest refresh without saving it again", async () => {
		let fail = (_error: Error) => {};
		mocks.updateSettings.mockReturnValueOnce(
			new Promise((_resolve, reject) => {
				fail = reject;
			}),
		);
		mocks.organizationSettings = { defaultPlaybackSpeed: 1.5 };
		await render();
		await pickSpeed("2×");
		await waitForDebounce();
		mocks.organizationSettings = { defaultPlaybackSpeed: 1.75 };
		await render();
		await act(async () => fail(new Error("Network down")));
		await waitForDebounce();

		expect(speedPressed("1.75×")).toBe("true");
		expect(mocks.updateSettings).toHaveBeenCalledTimes(1);
	});
});
