// @vitest-environment jsdom

import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// Like the real one, this drops messages sent while no toaster is mounted.
vi.mock("sonner", async () => {
	const { useEffect, useState } = await import("react");
	const toasters = new Set<(message: string) => void>();
	const send = (message: string) => {
		for (const show of toasters) show(message);
	};
	return {
		toast: { error: send, success: send },
		Toaster: () => {
			const [messages, setMessages] = useState<string[]>([]);
			useEffect(() => {
				const show = (message: string) =>
					setMessages((shown) => [...shown, message]);
				toasters.add(show);
				return () => void toasters.delete(show);
			}, []);
			return messages.join();
		},
	};
});

import { toast } from "@/components/lazy-toast";
import { SonnerToaster } from "@/components/SonnerToastProvider";

describe("lazy toast", () => {
	let container: HTMLDivElement;
	let root: Root;

	const mount = async () => {
		root = createRoot(container);
		await act(async () => root.render(createElement(SonnerToaster)));
	};
	const settle = () => act(async () => void (await vi.dynamicImportSettled()));

	beforeEach(() => {
		vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
		container = document.createElement("div");
	});

	afterEach(async () => {
		await act(async () => root.unmount());
		vi.unstubAllGlobals();
	});

	it("shows a message sent before the toaster was there", async () => {
		toast.error("Sent early");
		await settle();
		await mount();
		await settle();
		expect(container.textContent).toBe("Sent early");
	});

	it("waits again after a page change took the toaster away", async () => {
		await mount();
		await act(async () => root.unmount());
		toast.success("Sent between pages");
		await settle();
		await mount();
		await settle();
		expect(container.textContent).toBe("Sent between pages");
	});
});
