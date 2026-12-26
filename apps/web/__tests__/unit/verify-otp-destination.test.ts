// @vitest-environment jsdom

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { VerifyOTPForm } from "@/app/(org)/verify-otp/form";

const router = vi.hoisted(() => ({ refresh: vi.fn(), replace: vi.fn() }));
vi.mock("next/navigation", () => ({ useRouter: () => router }));
vi.mock("next-auth/react", () => ({ signIn: vi.fn() }));
vi.mock("sonner", () => ({ toast: { error: vi.fn(), success: vi.fn() } }));
vi.mock("@cap/ui", async () => ({
	...(await import("../../../../packages/ui/src/components/Button")),
	...(await import("../../../../packages/ui/src/components/icons/LogoBadge")),
}));

const checkout = "/checkout?plan=yearly&seats=3";
const requests = vi.fn<typeof fetch>();
let root: Root;
let container: HTMLDivElement;

beforeEach(async () => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	vi.stubGlobal("fetch", requests);
	requests.mockImplementation(async () =>
		Response.json({ user: { id: "user-1" } }),
	);
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
	await act(async () =>
		root.render(
			createElement(
				QueryClientProvider,
				{ client: new QueryClient() },
				createElement(VerifyOTPForm, {
					email: "person@example.com",
					next: checkout,
				}),
			),
		),
	);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	vi.clearAllMocks();
	vi.unstubAllGlobals();
});

it("opens the page after sign-in once, without loading it during sign-in", async () => {
	const input = container.querySelector("input");
	if (!input) throw new Error("Missing code input");
	const paste = new Event("paste", { bubbles: true, cancelable: true });
	Object.assign(paste, { clipboardData: { getData: () => "123456" } });
	const opened = new Promise<void>((resolve) => {
		router.replace.mockImplementation(() => resolve());
	});
	await act(async () => {
		input.dispatchEvent(paste);
		await opened;
	});
	expect(router.replace).toHaveBeenCalledExactlyOnceWith(checkout);
	expect(requests).toHaveBeenCalledWith(
		expect.stringContaining("/api/auth/callback/email"),
		{ redirect: "manual" },
	);
});

it("keeps the page after sign-in when going back", () => {
	expect(container.querySelector("a")?.getAttribute("href")).toBe(
		`/login?next=${encodeURIComponent(checkout)}`,
	);
});
