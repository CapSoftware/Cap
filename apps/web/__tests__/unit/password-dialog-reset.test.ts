// @vitest-environment jsdom

import { Video } from "@cap/web-domain";
import {
	onlineManager,
	QueryClient,
	QueryClientProvider,
} from "@tanstack/react-query";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { PasswordDialog } from "@/app/(org)/dashboard/caps/components/PasswordDialog";

type Saved = { success: true; value: string };

const mocks = vi.hoisted(() => ({
	setVideoPassword: vi.fn(),
	removeVideoPassword: vi.fn(),
	toast: { error: vi.fn(), success: vi.fn(), info: vi.fn(), warning: vi.fn() },
}));

vi.mock("@/actions/videos/password", () => ({
	setVideoPassword: mocks.setVideoPassword,
	removeVideoPassword: mocks.removeVideoPassword,
}));
vi.mock("@/components/lazy-toast", () => ({ toast: mocks.toast }));
vi.mock("@cap/ui", async () => ({
	...(await import("../../../../packages/ui/src/components/Button")),
	...(await import("../../../../packages/ui/src/components/Dialog")),
	...(await import("../../../../packages/ui/src/components/input/Input")),
}));

let root: Root;
let container: HTMLDivElement;
let queryClient: QueryClient;

const videoId = Video.VideoId.make("video-id");

function show(isOpen: boolean, onPasswordUpdated: (on: boolean) => void) {
	return act(async () => {
		root.render(
			createElement(
				QueryClientProvider,
				{ client: queryClient },
				createElement(PasswordDialog, {
					isOpen,
					onClose: vi.fn(),
					videoId,
					hasPassword: false,
					onPasswordUpdated,
				}),
			),
		);
	});
}

function passwordInput() {
	const input = document.querySelector<HTMLInputElement>(
		"input[type=password]",
	);
	if (!input) throw new Error("Missing password input");
	return input;
}

async function typePassword(value: string) {
	const setter = Object.getOwnPropertyDescriptor(
		HTMLInputElement.prototype,
		"value",
	)?.set;
	if (!setter) throw new Error("Missing input setter");
	await act(async () => {
		setter.call(passwordInput(), value);
		passwordInput().dispatchEvent(new Event("input", { bubbles: true }));
	});
}

function saveButton() {
	const button = Array.from(document.querySelectorAll("button")).find(
		(candidate) => candidate.textContent === "Save",
	);
	if (!button) throw new Error("Missing Save button");
	return button;
}

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	mocks.setVideoPassword.mockReset();
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
	queryClient = new QueryClient({
		defaultOptions: { mutations: { retry: false } },
	});
});

afterEach(async () => {
	onlineManager.setOnline(true);
	await act(async () => root.unmount());
	container.remove();
	queryClient.clear();
	vi.unstubAllGlobals();
});

describe("password dialog", () => {
	it("opens empty after a password was saved", async () => {
		const reply = Promise.withResolvers<Saved>();
		const updated = Promise.withResolvers<boolean>();
		mocks.setVideoPassword.mockReturnValue(reply.promise);
		await show(true, updated.resolve);
		await typePassword("secret1");
		await act(async () => saveButton().click());
		expect(mocks.setVideoPassword).toHaveBeenCalledWith(videoId, "secret1");

		await act(async () => {
			reply.resolve({ success: true, value: "Password updated" });
			await updated.promise;
		});
		await show(false, updated.resolve);
		await show(true, updated.resolve);

		expect(passwordInput().value).toBe("");
	});

	it("opens empty after it was closed without saving", async () => {
		await show(true, vi.fn());
		await typePassword("half typed");
		await show(false, vi.fn());
		await show(true, vi.fn());

		expect(passwordInput().value).toBe("");
		expect(mocks.setVideoPassword).not.toHaveBeenCalled();
	});

	it("sends the password typed for a save that waited to reconnect", async () => {
		const sent = Promise.withResolvers<string>();
		const reply = Promise.withResolvers<Saved>();
		const updated = Promise.withResolvers<boolean>();
		mocks.setVideoPassword.mockImplementation((_, value: string) => {
			sent.resolve(value);
			return reply.promise;
		});
		onlineManager.setOnline(false);
		await show(true, updated.resolve);
		await typePassword("secret1");
		await act(async () => saveButton().click());
		expect(mocks.setVideoPassword).not.toHaveBeenCalled();

		await show(false, updated.resolve);
		await show(true, updated.resolve);
		expect(passwordInput().value).toBe("");

		await act(async () => {
			onlineManager.setOnline(true);
			expect(await sent.promise).toBe("secret1");
			reply.resolve({ success: true, value: "Password updated" });
			await updated.promise;
		});
	});
});
