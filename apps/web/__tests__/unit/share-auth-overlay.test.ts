// @vitest-environment jsdom

import { act, createElement, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AuthOverlay } from "@/app/s/[videoId]/_components/AuthOverlay";
import { PublicEnvContext } from "@/utils/public-env";

const mocks = vi.hoisted(() => ({ signIn: vi.fn(), trackEvent: vi.fn() }));

vi.mock("next-auth/react", () => ({ signIn: mocks.signIn }));
vi.mock("next/navigation", () => ({
	useParams: () => ({ videoId: "video-1" }),
}));
vi.mock("@/app/utils/analytics", () => ({ trackEvent: mocks.trackEvent }));
vi.mock("@/components/lazy-toast", () => ({ toast: {} }));
vi.mock("@cap/env", () => ({ NODE_ENV: "test" }));
vi.mock("@/app/s/[videoId]/_components/OtpForm", () => ({
	default: () => null,
}));
vi.mock("@cap/ui", async () => {
	const { Button } = await import(
		"../../../../packages/ui/src/components/Button"
	);
	const passthrough = ({ children }: { children?: ReactNode }) =>
		createElement("div", null, children);
	return {
		Button,
		Dialog: passthrough,
		DialogContent: passthrough,
		Input: () => createElement("input"),
		LogoBadge: () => null,
	};
});

let root: Root;
let container: HTMLDivElement;

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	mocks.signIn.mockReset();
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	vi.unstubAllGlobals();
});

async function renderOverlay(oidcAuthAvailable: boolean) {
	await act(async () => {
		root.render(
			createElement(
				PublicEnvContext,
				{
					value: {
						webUrl: "https://cap.example",
						googleAuthAvailable: false,
						googleOneTapClientId: null,
						workosAuthAvailable: false,
						oidcAuthAvailable,
						oidcName: "Example",
					},
				},
				createElement(AuthOverlay, { isOpen: true, onClose: () => {} }),
			),
		);
	});
	return [...container.querySelectorAll("button")].find(
		(button) => button.textContent?.trim() === "Login with Example",
	);
}

describe("share page sign-in overlay", () => {
	it("signs in with OIDC and returns to the same video", async () => {
		const button = await renderOverlay(true);
		expect(button).toBeDefined();
		await act(async () => button?.click());
		expect(mocks.signIn).toHaveBeenCalledExactlyOnceWith("oidc", {
			callbackUrl: `${window.location.origin}/s/video-1`,
		});
	});

	it("offers no OIDC button when OIDC is not configured", async () => {
		expect(await renderOverlay(false)).toBeUndefined();
	});
});
