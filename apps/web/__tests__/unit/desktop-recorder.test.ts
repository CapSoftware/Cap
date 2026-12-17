// @vitest-environment jsdom

import { afterEach, beforeEach, expect, it, vi } from "vitest";
import {
	DESKTOP_HANDOFF_KEY,
	desktopStatus,
	setDesktopPreference,
	subscribeDesktopStatus,
} from "@/lib/desktop-recorder";

let storage = new Map<string, string>();

beforeEach(() => {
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
});

afterEach(() => {
	vi.restoreAllMocks();
	vi.useRealTimers();
	setDesktopPreference(false);
	vi.unstubAllGlobals();
});

it("only treats a recent, positive handoff time as a desktop preference", () => {
	expect(desktopStatus()).toBe("unknown");
	for (const value of [
		"NaN",
		"0",
		"-1",
		String(Date.now() + 60000),
		String(Date.now() - 22 * 86400000),
	]) {
		localStorage.setItem(DESKTOP_HANDOFF_KEY, value);
		expect(desktopStatus()).toBe("unknown");
	}
	setDesktopPreference(true);
	expect(desktopStatus()).toBe("preferred");
	setDesktopPreference(false);
	expect(desktopStatus()).toBe("unknown");
});

it("expires the hint on an open dashboard and cleans up subscriptions", () => {
	vi.useFakeTimers();
	localStorage.setItem(
		DESKTOP_HANDOFF_KEY,
		String(Date.now() - 21 * 86400000 + 150),
	);
	const notify = vi.fn();
	const stop = subscribeDesktopStatus(notify);
	expect(desktopStatus()).toBe("preferred");
	notify.mockClear();
	vi.advanceTimersByTime(150);
	expect(notify).toHaveBeenCalledOnce();
	expect(desktopStatus()).toBe("unknown");
	setDesktopPreference(true);
	notify.mockClear();
	stop();
	vi.advanceTimersByTime(0);
	expect(vi.getTimerCount()).toBe(0);
	setDesktopPreference(false);
	expect(notify).not.toHaveBeenCalled();
});

it("still allows choosing the desktop app if storage is unavailable", () => {
	vi.stubGlobal("localStorage", {
		getItem: () => {
			throw new Error("blocked");
		},
		setItem: () => {
			throw new Error("blocked");
		},
		removeItem: () => {
			throw new Error("blocked");
		},
	});
	vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
		throw new Error("blocked");
	});
	setDesktopPreference(true);
	expect(desktopStatus()).toBe("preferred");
	setDesktopPreference(false);
	expect(desktopStatus()).toBe("unknown");
});

it.each([
	["iPhone", 1, "unavailable"],
	["Android", 5, "unavailable"],
	["Macintosh", 5, "unavailable"],
	["Windows NT", 8, "preferred"],
] as const)(
	"handles %s without excluding touch laptops",
	(ua, touches, status) => {
		Object.defineProperty(window.navigator, "maxTouchPoints", {
			configurable: true,
			value: touches,
		});
		try {
			vi.spyOn(navigator, "userAgent", "get").mockReturnValue(ua);
			setDesktopPreference(true);
			expect(desktopStatus()).toBe(status);
		} finally {
			Reflect.deleteProperty(window.navigator, "maxTouchPoints");
		}
	},
);
