// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { NewCapMenu } from "@/app/(org)/dashboard/_components/Navbar/NewCapMenu";
import { RecorderActions } from "@/app/(org)/dashboard/_components/recorder-actions";
import {
	CAP_CHROME_EXTENSION_OPEN_EVENT,
	CAP_CHROME_EXTENSION_PROBE_EVENT,
	CAP_CHROME_EXTENSION_READY_EVENT,
} from "@/lib/chrome-extension";
import {
	DESKTOP_HANDOFF_KEY,
	setDesktopPreference,
} from "@/lib/desktop-recorder";

const recorder = vi.hoisted(() => ({
	loadWebRecorder: vi.fn(async () => {}),
	openWebRecorder: vi.fn(),
}));

vi.mock("@/app/(org)/dashboard/_components/web-recorder-host", () => recorder);
vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => ({ user: { isPro: true } }),
}));
vi.mock("next/navigation", () => ({
	usePathname: () => "/dashboard/folder/demo",
}));
const signalChrome = (event: Event) => event.preventDefault();
const menuItems = () =>
	Array.from(document.querySelectorAll<HTMLElement>('[role="menuitem"]'));
const announceChrome = async () => {
	window.addEventListener(CAP_CHROME_EXTENSION_PROBE_EVENT, signalChrome);
	await act(async () => {
		window.dispatchEvent(new Event(CAP_CHROME_EXTENSION_READY_EVENT));
	});
};

let container: HTMLDivElement;
let root: Root;
let storage = new Map<string, string>();

beforeEach(async () => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	storage = new Map();
	vi.stubGlobal("localStorage", {
		getItem: (key: string) => storage.get(key) ?? null,
		setItem: (key: string, value: string) => {
			storage.set(key, value);
		},
		removeItem: (key: string) => {
			storage.delete(key);
		},
	});
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
	await act(async () => {
		root.render(
			<NewCapMenu
				collapsed={false}
				importHref="/dashboard/import?folderId=demo"
			/>,
		);
	});
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	window.removeEventListener(CAP_CHROME_EXTENSION_PROBE_EVENT, signalChrome);
	localStorage.removeItem(DESKTOP_HANDOFF_KEY);
	setDesktopPreference(false);
	vi.clearAllMocks();
	vi.unstubAllGlobals();
});

async function press(key: string) {
	await act(async () => {
		document.activeElement?.dispatchEvent(
			new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }),
		);
	});
	await act(async () => {
		await new Promise((resolve) => setTimeout(resolve, 0));
	});
}

describe("New Cap", () => {
	it("checks for an extension on open before starting a browser download", async () => {
		window.addEventListener(CAP_CHROME_EXTENSION_PROBE_EVENT, signalChrome);
		container.querySelector("button")?.focus();
		await press("ArrowDown");
		expect(menuItems()[0]?.textContent).toBe("Record with Chrome");
		expect(document.activeElement).toBe(menuItems()[0]);
		expect(recorder.loadWebRecorder).not.toHaveBeenCalled();
	});

	it("uses a live extension by default, even outside Google Chrome", async () => {
		const open = vi.fn();
		window.addEventListener(CAP_CHROME_EXTENSION_OPEN_EVENT, open, {
			once: true,
		});
		await announceChrome();
		container.querySelector("button")?.focus();
		await press("ArrowDown");
		const items = menuItems();
		expect(items[0]?.textContent).toBe("Record with Chrome");
		expect(document.activeElement).toBe(items[0]);
		expect(items[1]?.textContent).toBe("Record in browser");
		expect(items.some((item) => item.textContent === "Add to Chrome")).toBe(
			false,
		);
		expect(recorder.loadWebRecorder).not.toHaveBeenCalled();
		expect(open).not.toHaveBeenCalled();
		await press("Enter");
		expect(open).toHaveBeenCalledOnce();
		expect(recorder.openWebRecorder).not.toHaveBeenCalled();
	});

	it("prioritises a desktop handoff and follows cross-tab changes", async () => {
		localStorage.setItem(DESKTOP_HANDOFF_KEY, String(Date.now()));
		await act(async () => {
			window.dispatchEvent(
				new StorageEvent("storage", { key: DESKTOP_HANDOFF_KEY }),
			);
		});
		container.querySelector("button")?.focus();
		await press("ArrowDown");
		const items = menuItems();
		expect(items[0]?.textContent).toBe("Open Cap Desktop");
		expect(document.activeElement).toBe(items[0]);
		expect(items.some((item) => item.textContent === "Get desktop app")).toBe(
			false,
		);
		expect(recorder.loadWebRecorder).not.toHaveBeenCalled();
		await press("ArrowDown");
		await press("Enter");
		expect(recorder.openWebRecorder).toHaveBeenCalledOnce();
		await act(async () => setDesktopPreference(false));
		await act(async () => container.querySelector("button")?.click());
		expect(menuItems()[0]?.textContent).toBe("Record in browser");
		expect(
			menuItems().some((item) => item.textContent === "Get desktop app"),
		).toBe(true);
	});

	it("keeps Chrome first with both recorders, without duplicate install actions", async () => {
		await announceChrome();
		await act(async () => setDesktopPreference(true));
		container.querySelector("button")?.focus();
		await press("ArrowDown");
		expect(menuItems().map((item) => item.textContent)).toEqual([
			"Record with Chrome",
			"Open Cap Desktop",
			"Record in browser",
			"Import or upload",
		]);
		expect(document.querySelector('[role="separator"]')).toBeNull();
		expect(recorder.loadWebRecorder).not.toHaveBeenCalled();
		await press("Escape");
		window.removeEventListener(CAP_CHROME_EXTENSION_PROBE_EVENT, signalChrome);
		await press("ArrowDown");
		expect(menuItems()[0]?.textContent).toBe("Open Cap Desktop");
		expect(document.activeElement).toBe(menuItems()[0]);
	});

	it("uses the same priority on the record page and the first recording screen", async () => {
		await act(async () => root.render(<RecorderActions />));
		const first = () => container.querySelector("button");
		expect(first()?.textContent).toBe("Record in browser");
		await act(async () => setDesktopPreference(true));
		expect(first()?.textContent).toBe("Open Cap Desktop");
		await announceChrome();
		expect(first()?.textContent).toBe("Record with Chrome");
		expect(first()?.className).toContain("bg-app-accent-fill");
	});

	it("moves between the primary actions and keeps the import destination", async () => {
		const trigger = container.querySelector("button");
		trigger?.focus();
		await press("ArrowDown");
		const [record, upload] = document.querySelectorAll('[role="menuitem"]');
		expect(document.activeElement).toBe(record);
		await press("ArrowDown");
		expect(document.activeElement).toBe(upload);
		expect(upload?.getAttribute("href")).toBe(
			"/dashboard/import?folderId=demo",
		);
		await press("ArrowUp");
		expect(document.activeElement).toBe(record);
		await press("Escape");
		expect(document.activeElement).toBe(trigger);
		expect(recorder.openWebRecorder).not.toHaveBeenCalled();
	});

	it("keeps focus in a menu reopened before the last close restores focus", async () => {
		const trigger = container.querySelector("button");
		vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
		try {
			for (let i = 0; i < 3; i++) await act(async () => trigger?.click());
			await act(async () => {
				await vi.advanceTimersByTimeAsync(20);
			});
			const menu = document.querySelector('[role="menu"]');
			expect(trigger?.getAttribute("aria-expanded")).toBe("true");
			expect(menu?.contains(document.activeElement)).toBe(true);
		} finally {
			vi.useRealTimers();
		}
	});
	it("waits for a completed press before opening", async () => {
		const trigger = container.querySelector("button");
		await act(async () => {
			trigger?.dispatchEvent(
				new MouseEvent("pointerdown", {
					bubbles: true,
					cancelable: true,
					button: 0,
				}),
			);
		});
		expect(recorder.loadWebRecorder).not.toHaveBeenCalled();
		expect(document.querySelector('[role="menu"]')).toBeNull();
		await act(async () => trigger?.click());
		expect(recorder.loadWebRecorder).toHaveBeenCalledOnce();
		expect(document.querySelector('[role="menu"]')).not.toBeNull();
	});

	it("warms the recorder on open and starts it only on selection", async () => {
		container.querySelector("button")?.focus();
		await press("ArrowDown");
		expect(recorder.loadWebRecorder).toHaveBeenCalledOnce();
		expect(recorder.openWebRecorder).not.toHaveBeenCalled();
		await press("Enter");
		expect(recorder.openWebRecorder).toHaveBeenCalledOnce();
		expect(document.querySelector('[role="menu"]')).toBeNull();
	});
});
