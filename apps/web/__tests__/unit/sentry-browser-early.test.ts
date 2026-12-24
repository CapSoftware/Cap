// @vitest-environment jsdom

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	init: vi.fn(),
	onerror: vi.fn(),
	onunhandledrejection: vi.fn(),
}));
vi.mock("@sentry/nextjs", () => ({ init: mocks.init }));

const listeners: [string, EventListenerOrEventListenerObject][] = [];

describe("Sentry in the browser", () => {
	beforeEach(() => {
		vi.resetModules();
		vi.useFakeTimers();
		vi.stubEnv("NEXT_PUBLIC_SENTRY_DSN", "https://public@sentry.example.com/1");
		mocks.init.mockImplementation(() => {
			window.onerror = mocks.onerror;
			window.onunhandledrejection = mocks.onunhandledrejection;
		});
		const add = window.addEventListener.bind(window);
		vi.spyOn(window, "addEventListener").mockImplementation(
			(type: string, listener: EventListenerOrEventListenerObject) => {
				listeners.push([type, listener]);
				add(type, listener);
			},
		);
	});

	afterEach(() => {
		for (const [type, listener] of listeners.splice(0))
			window.removeEventListener(type, listener);
		window.onerror = null;
		window.onunhandledrejection = null;
		vi.useRealTimers();
		vi.unstubAllEnvs();
		vi.restoreAllMocks();
		vi.clearAllMocks();
	});

	it("starts once the page has loaded", async () => {
		await import("../../instrumentation-client");
		expect(mocks.init).not.toHaveBeenCalled();
		window.dispatchEvent(new Event("load"));
		await vi.advanceTimersByTimeAsync(5000);
		await vi.waitFor(() => expect(mocks.init).toHaveBeenCalledOnce());
		expect(mocks.onerror).not.toHaveBeenCalled();
	});

	it("starts at once on an early failure and hands it over", async () => {
		await import("../../instrumentation-client");
		const error = new Error("broke while loading");
		window.dispatchEvent(
			new ErrorEvent("error", {
				message: error.message,
				filename: "https://cap.so/_next/static/chunk.js",
				lineno: 3,
				colno: 9,
				error,
			}),
		);
		const rejection = Object.assign(new Event("unhandledrejection"), {
			reason: new Error("rejected while loading"),
		});
		window.dispatchEvent(rejection);
		await vi.waitFor(() => expect(mocks.init).toHaveBeenCalledOnce());
		expect(mocks.onerror).toHaveBeenCalledExactlyOnceWith(
			error.message,
			"https://cap.so/_next/static/chunk.js",
			3,
			9,
			error,
		);
		expect(mocks.onunhandledrejection).toHaveBeenCalledExactlyOnceWith(
			rejection,
		);
	});
});
