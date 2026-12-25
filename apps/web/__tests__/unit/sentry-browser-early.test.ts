// @vitest-environment jsdom

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	init: vi.fn(),
	captureException: vi.fn(),
	onerror: vi.fn(),
	onunhandledrejection: vi.fn(),
}));
vi.mock("@sentry/nextjs", () => ({
	init: mocks.init,
	captureException: mocks.captureException,
}));

describe("Sentry in the browser", () => {
	let started: Promise<void>;

	const start = async (readyState: DocumentReadyState) => {
		vi.spyOn(document, "readyState", "get").mockReturnValue(readyState);
		await import("../../instrumentation-client");
	};
	const fail = (error: Error) =>
		window.dispatchEvent(
			new ErrorEvent("error", {
				message: error.message,
				filename: "https://cap.so/_next/static/chunk.js",
				lineno: 3,
				colno: 9,
				error,
			}),
		);

	beforeEach(() => {
		vi.resetModules();
		vi.useFakeTimers();
		vi.stubEnv("NEXT_PUBLIC_SENTRY_DSN", "https://public@sentry.example.com/1");
		const { promise, resolve } = Promise.withResolvers<void>();
		started = promise;
		mocks.init.mockImplementation(() => {
			window.onerror = mocks.onerror;
			window.onunhandledrejection = mocks.onunhandledrejection;
			resolve();
		});
	});

	afterEach(async () => {
		const { takeEarlyFailures } = await import("../../lib/early-failures");
		takeEarlyFailures();
		window.onerror = null;
		window.onunhandledrejection = null;
		vi.useRealTimers();
		vi.unstubAllEnvs();
		vi.restoreAllMocks();
		vi.clearAllMocks();
	});

	it("waits for the page to load", async () => {
		await start("loading");
		await vi.advanceTimersByTimeAsync(10_000);
		expect(mocks.init).not.toHaveBeenCalled();
		window.dispatchEvent(new Event("load"));
		await vi.advanceTimersByTimeAsync(4000);
		await started;
		expect(mocks.init).toHaveBeenCalledOnce();
		expect(mocks.onerror).not.toHaveBeenCalled();
	});

	it("starts at once on an early failure and hands it over", async () => {
		await start("loading");
		const error = new Error("broke while loading");
		fail(error);
		const rejection = Object.assign(new Event("unhandledrejection"), {
			reason: new Error("rejected while loading"),
		});
		window.dispatchEvent(rejection);
		await started;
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

	it("keeps early failures when a caught error starts it first", async () => {
		await start("loading");
		const early = new Error("broke while loading");
		const { reportError } = await import("../../lib/sentry-browser");
		fail(early);
		const caught = new Error("sign-in failed");
		reportError(caught, { tags: { auth_surface: "login" } });
		expect(mocks.init).toHaveBeenCalledOnce();
		expect(mocks.captureException).toHaveBeenCalledExactlyOnceWith(caught, {
			tags: { auth_surface: "login" },
		});
		expect(mocks.onerror).toHaveBeenCalledOnce();
		expect(mocks.onerror.mock.calls[0]?.[4]).toBe(early);
	});
});
