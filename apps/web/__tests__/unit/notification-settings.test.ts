// @vitest-environment jsdom

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { NotificationsSettings } from "@/app/(org)/dashboard/settings/notifications/NotificationsSettings";

const mocks = vi.hoisted(() => ({
	save: vi.fn(),
	error: vi.fn(),
}));

vi.mock(
	"@cap/ui",
	() => import("../../../../packages/ui/src/components/Switch"),
);
vi.mock("@/actions/notifications/update-preferences", () => ({
	updatePreferences: mocks.save,
}));
vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => ({
		userPreferences: { notifications: { pauseReactions: true } },
	}),
}));
vi.mock("sonner", () => ({ toast: { error: mocks.error } }));

let root: Root;
let host: HTMLDivElement;
let client: QueryClient;

beforeEach(async () => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	host = document.createElement("div");
	document.body.append(host);
	root = createRoot(host);
	client = new QueryClient({ defaultOptions: { mutations: { retry: false } } });
	await act(async () => {
		root.render(
			createElement(
				QueryClientProvider,
				{ client },
				createElement(NotificationsSettings),
			),
		);
	});
});

afterEach(async () => {
	await act(async () => root.unmount());
	client.clear();
	host.remove();
	vi.unstubAllGlobals();
});

function control(key: string) {
	const button = host.querySelector<HTMLButtonElement>(
		`[role="switch"][id$="-${key}"]`,
	);
	if (!button) throw new Error(`Missing notification switch for ${key}`);
	return button;
}

const toggle = (key: string) => act(async () => control(key).click());

describe("notification settings", () => {
	it("keeps later toggles out of earlier saves and restores the last confirmed snapshot", async () => {
		const first = Promise.withResolvers<void>();
		const last = Promise.withResolvers<void>();
		mocks.save
			.mockReturnValueOnce(first.promise)
			.mockResolvedValueOnce(undefined)
			.mockReturnValueOnce(last.promise);

		await toggle("pauseComments");
		await toggle("pauseReplies");
		await toggle("pauseViews");
		expect(mocks.save).toHaveBeenCalledTimes(1);
		await act(async () => first.resolve());

		expect(mocks.save).toHaveBeenCalledTimes(3);
		expect(mocks.save.mock.calls[1]?.[0].notifications).toMatchObject({
			pauseComments: true,
			pauseReplies: true,
			pauseViews: false,
			pauseReactions: true,
		});
		expect(mocks.save.mock.calls[2]?.[0].notifications.pauseViews).toBe(true);
		expect(host.textContent).not.toContain("Saved");
		await act(async () => last.reject(new Error("offline")));

		expect(control("pauseComments").getAttribute("aria-checked")).toBe("false");
		expect(control("pauseReplies").getAttribute("aria-checked")).toBe("false");
		expect(control("pauseViews").getAttribute("aria-checked")).toBe("true");
		expect(mocks.error).toHaveBeenCalledTimes(1);
		expect(host.textContent).not.toContain("Saved");
	});

	it("keeps a newer choice on the same switch when the first save fails", async () => {
		const first = Promise.withResolvers<void>();
		mocks.save
			.mockReturnValueOnce(first.promise)
			.mockResolvedValueOnce(undefined);
		await toggle("pauseComments");
		await toggle("pauseComments");
		await act(async () => first.reject(new Error("offline")));

		expect(mocks.save.mock.calls[1]?.[0].notifications.pauseComments).toBe(
			false,
		);
		expect(control("pauseComments").getAttribute("aria-checked")).toBe("true");
		expect(host.textContent).toContain("Saved");
		expect(mocks.error).not.toHaveBeenCalled();
	});

	it("rolls back the whole failed queue before the next edit", async () => {
		const first = Promise.withResolvers<void>();
		mocks.save
			.mockReturnValueOnce(first.promise)
			.mockRejectedValueOnce(new Error("offline"));
		await toggle("pauseComments");
		await toggle("pauseReactions");
		await act(async () => first.reject(new Error("offline")));

		expect(mocks.error).toHaveBeenCalledTimes(1);
		expect(control("pauseComments").getAttribute("aria-checked")).toBe("true");
		expect(control("pauseReactions").getAttribute("aria-checked")).toBe(
			"false",
		);
		mocks.save.mockResolvedValueOnce(undefined);
		await toggle("pauseViews");
		expect(mocks.save.mock.calls[2]?.[0].notifications).toMatchObject({
			pauseComments: false,
			pauseViews: true,
			pauseReactions: true,
		});
	});
});
