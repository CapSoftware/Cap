// @vitest-environment jsdom

import {
	notifyManager,
	QueryClient,
	QueryClientProvider,
} from "@tanstack/react-query";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	verifyVideoPassword: vi.fn(),
	refresh: vi.fn(),
}));

vi.mock("@/actions/videos/password", () => ({
	verifyVideoPassword: mocks.verifyVideoPassword,
}));
vi.mock("next/navigation", () => ({
	useRouter: () => ({ refresh: mocks.refresh }),
}));
vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn() } }));
vi.mock("@cap/ui", async () => ({
	...(await import("../../../../packages/ui/src/components/Button")),
	...(await import("../../../../packages/ui/src/components/Dialog")),
	...(await import("../../../../packages/ui/src/components/input/Input")),
	Logo: () => null,
}));

import { PasswordOverlay } from "@/app/embed/[videoId]/_components/PasswordOverlay";

let root: Root;
let container: HTMLDivElement;
let queryClient: QueryClient;

beforeEach(async () => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
	queryClient = new QueryClient();
	notifyManager.setScheduler(queueMicrotask);
	await act(async () => {
		root.render(
			createElement(
				QueryClientProvider,
				{ client: queryClient },
				createElement(PasswordOverlay, {
					isOpen: true,
					videoId: "video-1" as never,
				}),
			),
		);
	});
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	queryClient.clear();
	vi.unstubAllGlobals();
});

it("submits the embed password once with Enter", async () => {
	const checked = Promise.withResolvers<{ success: true; value: string }>();
	const refreshed = Promise.withResolvers<void>();
	mocks.verifyVideoPassword.mockReturnValue(checked.promise);
	mocks.refresh.mockImplementation(() => refreshed.resolve());
	const input = document.querySelector<HTMLInputElement>(
		"input[type='password']",
	);
	if (!input) throw new Error("Missing password input");
	const pressEnter = (init?: KeyboardEventInit) =>
		act(async () => {
			input.dispatchEvent(
				new KeyboardEvent("keydown", { key: "Enter", bubbles: true, ...init }),
			);
		});

	await pressEnter();
	expect(mocks.verifyVideoPassword).not.toHaveBeenCalled();

	const setValue = Object.getOwnPropertyDescriptor(
		HTMLInputElement.prototype,
		"value",
	)?.set;
	await act(async () => {
		setValue?.call(input, "open sesame");
		input.dispatchEvent(new Event("input", { bubbles: true }));
	});
	await pressEnter({ isComposing: true });
	await pressEnter({ repeat: true });
	expect(mocks.verifyVideoPassword).not.toHaveBeenCalled();
	await pressEnter();
	await pressEnter();
	expect(mocks.verifyVideoPassword).toHaveBeenCalledExactlyOnceWith(
		"video-1",
		"open sesame",
	);

	await act(async () => {
		checked.resolve({ success: true, value: "OK" });
		await refreshed.promise;
	});
	expect(mocks.refresh).toHaveBeenCalledOnce();
});
