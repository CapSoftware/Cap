// @vitest-environment jsdom

import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { toast } from "@/components/lazy-toast";
import { SonnerToaster } from "@/components/SonnerToastProvider";

// The real sonner: it drops messages sent while no toaster is mounted.
describe("lazy toast", () => {
	let container: HTMLDivElement;
	let root: Root;

	const mount = async () => {
		root = createRoot(container);
		await act(async () => root.render(createElement(SonnerToaster)));
	};
	const settle = () =>
		act(async () => {
			await vi.dynamicImportSettled();
			await new Promise((resolve) => setTimeout(resolve, 50));
		});

	beforeEach(() => {
		vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
		vi.stubGlobal("matchMedia", () => ({
			matches: false,
			addEventListener: () => {},
			removeEventListener: () => {},
		}));
		container = document.createElement("div");
		document.body.append(container);
	});

	afterEach(async () => {
		await act(async () => root.unmount());
		container.remove();
		vi.unstubAllGlobals();
	});

	it("shows a message sent before the toaster was there", async () => {
		toast.error("Sent early");
		await settle();
		expect(document.body.textContent).not.toContain("Sent early");
		await mount();
		await settle();
		expect(document.body.textContent).toContain("Sent early");
	});

	it("waits again after a page change took the toaster away", async () => {
		await mount();
		await act(async () => root.unmount());
		toast.success("Sent between pages");
		await settle();
		await mount();
		await settle();
		expect(document.body.textContent).toContain("Sent between pages");
	});
});
