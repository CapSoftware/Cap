// @vitest-environment jsdom

import { useCapChromeExtension } from "hooks/useCapChromeExtension";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import {
	CAP_CHROME_EXTENSION_INSTALLED_ATTRIBUTE,
	CAP_CHROME_EXTENSION_OPEN_EVENT,
	CAP_CHROME_EXTENSION_PROBE_EVENT,
	CAP_CHROME_EXTENSION_READY_EVENT,
} from "@/lib/chrome-extension";

type Check = {
	src: string;
	onload: (() => void) | null;
	onerror: (() => void) | null;
};

let root: Root;
let current: ReturnType<typeof useCapChromeExtension>;
const checks: Check[] = [];
const opened = vi.fn();
const respond = (event: Event) => event.preventDefault();

function Consumer() {
	current = useCapChromeExtension();
	return null;
}

const mount = () =>
	act(async () => {
		root.render(
			createElement(
				"div",
				null,
				createElement(Consumer),
				createElement(Consumer),
			),
		);
	});

const mark = () =>
	document.documentElement.setAttribute(
		CAP_CHROME_EXTENSION_INSTALLED_ATTRIBUTE,
		"true",
	);

const signal = (name: string) =>
	act(() => {
		window.dispatchEvent(new Event(name));
	});

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	vi.stubGlobal(
		"Image",
		class implements Check {
			src = "";
			onload = null;
			onerror = null;
			constructor() {
				checks.push(this);
			}
		},
	);
	root = createRoot(document.createElement("div"));
	window.addEventListener(CAP_CHROME_EXTENSION_OPEN_EVENT, opened);
});

afterEach(() => {
	act(() => root.unmount());
	document.documentElement.removeAttribute(
		CAP_CHROME_EXTENSION_INSTALLED_ATTRIBUTE,
	);
	window.removeEventListener(CAP_CHROME_EXTENSION_PROBE_EVENT, respond);
	window.removeEventListener(CAP_CHROME_EXTENSION_OPEN_EVENT, opened);
	checks.length = 0;
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

it("never requests extension resources without a bridge marker", async () => {
	await mount();
	signal("focus");
	signal("pageshow");
	current.refreshExtension();
	expect(current.isInstalled).toBe(false);
	expect(checks).toHaveLength(0);
	expect(opened).not.toHaveBeenCalled();
});

it("recognizes a live extension in another Chromium browser without opening it", async () => {
	mark();
	window.addEventListener(CAP_CHROME_EXTENSION_PROBE_EVENT, respond);
	await mount();
	expect(current.isChromeBrowser).toBe(false);
	expect(current.isInstalled).toBe(true);
	expect(checks).toHaveLength(0);
	expect(opened).not.toHaveBeenCalled();
	current.openRecorder();
	expect(opened).toHaveBeenCalledTimes(1);
	window.removeEventListener(CAP_CHROME_EXTENSION_PROBE_EVENT, respond);
	act(() => current.refreshExtension());
	expect(current.isInstalled).toBe(false);
	expect(checks).toHaveLength(0);
});

it("supports already-installed releases and rejects stale markers after uninstall", async () => {
	mark();
	await mount();
	expect(current.isInstalled).toBe(true);
	signal("focus");
	current.refreshExtension();
	expect(checks).toHaveLength(1);
	expect(checks[0]?.src).toMatch(
		/^chrome-extension:\/\/fefjaffcodfiogbbngmjkcjpbpclbdcp\/icons\/icon-16\.png\?/,
	);
	act(() => checks[0]?.onload?.());
	signal("pageshow");
	act(() => checks[1]?.onerror?.());
	expect(current.isInstalled).toBe(false);
	signal("focus");
	expect(current.isInstalled).toBe(false);
	act(() => checks[2]?.onload?.());
	expect(current.isInstalled).toBe(true);
	expect(opened).not.toHaveBeenCalled();
});

it("ignores late failures from a previous install and detaches on unmount", async () => {
	await mount();
	mark();
	signal(CAP_CHROME_EXTENSION_READY_EVENT);
	expect(current.isInstalled).toBe(true);
	const fail = checks[0]?.onerror;
	expect(fail).toBeTypeOf("function");
	window.addEventListener(CAP_CHROME_EXTENSION_PROBE_EVENT, respond);
	signal(CAP_CHROME_EXTENSION_READY_EVENT);
	act(() => fail?.());
	expect(current.isInstalled).toBe(true);
	act(() => root.render(null));
	window.removeEventListener(CAP_CHROME_EXTENSION_PROBE_EVENT, respond);
	signal("focus");
	signal(CAP_CHROME_EXTENSION_READY_EVENT);
	expect(checks).toHaveLength(1);
});

it("rechecks on return from a hidden tab and bounds stalled checks", async () => {
	vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
	mark();
	await mount();
	const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
	document.dispatchEvent(new Event("visibilitychange"));
	expect(checks[0]?.onload).toBeNull();
	hidden.mockReturnValue(false);
	document.dispatchEvent(new Event("visibilitychange"));
	expect(checks).toHaveLength(2);
	act(() => {
		vi.advanceTimersByTime(2100);
	});
	expect(current.isInstalled).toBe(false);
	expect(checks[1]?.onload).toBeNull();
	expect(vi.getTimerCount()).toBe(0);
});
