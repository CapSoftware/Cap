// @vitest-environment jsdom

import { act, createElement, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { WelcomePage } from "@/app/(org)/onboarding/components/WelcomePage";

const mocks = vi.hoisted(() => ({ mutate: vi.fn() }));

vi.mock("next/navigation", () => ({
	useRouter: () => ({ push: vi.fn(), refresh: vi.fn() }),
}));
vi.mock("sonner", () => ({ toast: { error: vi.fn() } }));
vi.mock("@/lib/EffectRuntime", () => ({
	useRpcClient: () => ({}),
	useEffectMutation: () => ({ mutate: mocks.mutate, isPending: false }),
}));
vi.mock("@/app/(org)/onboarding/components/Base", () => ({
	Base: ({ children }: { children: ReactNode }) =>
		createElement("div", null, children),
}));
vi.mock("@cap/ui", async () => ({
	...(await import("../../../../packages/ui/src/components/Button")),
	...(await import("../../../../packages/ui/src/components/input/Input")),
}));

let root: Root;
let container: HTMLDivElement;

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	vi.unstubAllGlobals();
});

const typeFirstName = async (value: string) => {
	const input = container.querySelector<HTMLInputElement>(
		'input[name="firstName"]',
	);
	if (!input) throw new Error("Missing first name input");
	await act(async () => {
		Object.getOwnPropertyDescriptor(
			HTMLInputElement.prototype,
			"value",
		)?.set?.call(input, value);
		input.dispatchEvent(new Event("input", { bubbles: true }));
	});
};

const continueButton = () =>
	Array.from(container.querySelectorAll("button")).find(
		(button) => button.textContent?.trim() === "Continue",
	);

it.each([
	["   ", true],
	[" Ada ", false],
])("Continue is disabled for the first name %j: %s", async (name, disabled) => {
	await act(async () => root.render(createElement(WelcomePage)));
	await typeFirstName(name);
	expect(continueButton()?.disabled).toBe(disabled);
});
