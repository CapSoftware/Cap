// @vitest-environment jsdom

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import Notifications from "@/app/(org)/dashboard/_components/Notifications";

const mocks = vi.hoisted(() => ({
	markAsRead: vi.fn(),
	onMarkedRead: vi.fn(),
	onClose: vi.fn(),
	error: vi.fn(),
}));

vi.mock("sonner", () => ({ toast: { error: mocks.error } }));
vi.mock("@cap/ui", () => ({ Button: () => null, SkeletonPage: () => null }));
vi.mock("@/utils/web-api", () => ({ useApiClient: () => ({}) }));
vi.mock("@/actions/notifications/mark-as-read", () => ({
	markAsRead: mocks.markAsRead,
}));
vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => ({
		activeOrganization: { organization: { id: "org" } },
	}),
}));
vi.mock(
	"@/app/(org)/dashboard/_components/Notifications/NotificationItem",
	() => ({
		NotificationItem: () => null,
	}),
);
vi.mock(
	"@/app/(org)/dashboard/_components/Notifications/NotificationFooter",
	() => ({
		NotificationFooter: () => null,
	}),
);

let root: Root;
let opener: HTMLButtonElement;
let container: HTMLDivElement;
let queryClient: QueryClient;
const key = ["notifications", "org"];
const cached = { notifications: [{ id: "n1", type: "view", readAt: null }] };

beforeEach(async () => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	vi.stubGlobal("matchMedia", () =>
		Object.assign(new EventTarget(), {
			matches: false,
			addListener: vi.fn(),
			removeListener: vi.fn(),
		}),
	);
	vi.stubGlobal(
		"ResizeObserver",
		class {
			observe() {}
			disconnect() {}
		},
	);
	queryClient = new QueryClient({
		defaultOptions: { queries: { staleTime: Infinity } },
	});
	queryClient.setQueryData(key, cached);
	container = document.createElement("div");
	opener = document.createElement("button");
	document.body.append(opener, container);
	opener.focus();
	root = createRoot(container);
	await act(async () => {
		root.render(
			<QueryClientProvider client={queryClient}>
				<Notifications
					onClose={mocks.onClose}
					onMarkedRead={mocks.onMarkedRead}
				/>
			</QueryClientProvider>,
		);
	});
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	opener.remove();
	queryClient.clear();
	vi.unstubAllGlobals();
});

describe("closing notifications", () => {
	it("returns focus to the opener when the sheet is dismissed", async () => {
		mocks.markAsRead.mockResolvedValueOnce(undefined);
		const close = container.querySelector<HTMLButtonElement>(
			'button[aria-label="Close notifications"]',
		);
		expect(close).not.toBeNull();
		close?.focus();
		await act(async () => close?.click());
		expect(mocks.onClose).toHaveBeenCalledOnce();
		expect(document.activeElement).toBe(opener);
		expect(mocks.markAsRead).not.toHaveBeenCalled();
		await act(async () => root.render(null));
		expect(mocks.markAsRead).toHaveBeenCalledOnce();
	});

	it("reports a failed save and preserves unread rows and the bell", async () => {
		vi.spyOn(console, "error").mockImplementation(() => {});
		mocks.markAsRead.mockRejectedValueOnce(new Error("Offline"));
		await act(async () => root.render(null));

		expect(mocks.markAsRead).toHaveBeenCalledOnce();
		expect(mocks.error).toHaveBeenCalledWith(
			"Couldn't mark notifications as read",
			{ id: "notification-read-error" },
		);
		expect(mocks.onMarkedRead).not.toHaveBeenCalled();
		expect(queryClient.getQueryData(key)).toEqual(cached);
	});

	it("updates both the cached rows and the bell after a successful save", async () => {
		mocks.markAsRead.mockResolvedValueOnce(undefined);
		await act(async () => root.render(null));

		expect(mocks.onMarkedRead).toHaveBeenCalledOnce();
		expect(mocks.error).not.toHaveBeenCalled();
		expect(queryClient.getQueryData(key)).toMatchObject({
			notifications: [{ id: "n1", readAt: expect.any(Date) }],
		});
	});
});
