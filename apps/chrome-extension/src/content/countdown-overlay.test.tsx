// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { CountdownOverlay } from "./countdown-overlay";
import { setStartupMessages } from "./startup-messages";

type MessageListener = Parameters<
	typeof chrome.runtime.onMessage.addListener
>[0];

let root: Root;
let host: HTMLDivElement;
let onMessage: MessageListener;
const countdown = {
	type: "overlay-countdown",
	durationMs: 3000,
	seconds: 3,
	endsAt: 3000,
} as const;

beforeEach(() => {
	vi.useFakeTimers();
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	vi.stubGlobal(
		"ResizeObserver",
		class {
			observe() {}
			disconnect() {}
		},
	);
	const getStorage = (_keys: string[], callback: (value: object) => void) =>
		callback({});
	vi.stubGlobal("chrome", {
		runtime: {
			getURL: (path: string) => path,
			sendMessage: (_message: unknown, callback: (value: object) => void) =>
				callback({ ok: true }),
			onMessage: {
				addListener: (listener: MessageListener) => {
					onMessage = listener;
				},
				removeListener: vi.fn(),
			},
		},
		storage: {
			local: { get: getStorage },
			session: { get: getStorage },
			onChanged: {
				addListener: vi.fn(),
				removeListener: vi.fn(),
			},
		},
	});
	host = document.createElement("div");
	document.body.append(host);
	root = createRoot(host);
});

afterEach(() => {
	act(() => root.unmount());
	host.remove();
	setStartupMessages([]);
	vi.restoreAllMocks();
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

it("shows the same number as the recorder deadline and removes the overlay before recording", () => {
	vi.setSystemTime(1200);
	setStartupMessages([countdown]);
	act(() => root.render(<CountdownOverlay />));
	const number = () =>
		host.querySelector(".cap-extension-countdown-number")?.textContent;
	expect(number()).toBe("2");
	act(() => {
		vi.advanceTimersByTime(799);
	});
	expect(number()).toBe("2");
	act(() => {
		vi.advanceTimersByTime(1);
	});
	expect(number()).toBe("1");
	act(() => {
		vi.advanceTimersByTime(640);
	});
	expect(host.querySelector(".is-leaving")).not.toBeNull();
	act(() => {
		vi.advanceTimersByTime(220);
	});
	expect(number()).toBeUndefined();
});

it("does not resume a canceled countdown", () => {
	vi.setSystemTime(0);
	act(() => root.render(<CountdownOverlay />));
	act(() => {
		onMessage(countdown, {}, vi.fn());
	});
	expect(
		host.querySelector(".cap-extension-countdown-number")?.textContent,
	).toBe("3");
	act(() => {
		onMessage({ type: "overlay-hide" }, {}, vi.fn());
	});
	act(() => {
		vi.advanceTimersByTime(3000);
	});
	expect(host.querySelector(".cap-extension-countdown")).toBeNull();
});

it("clears the recording badge's stale countdown after a throttled tab resumes", async () => {
	const { RecordingBarOverlay } = await import("./recording-bar");
	vi.setSystemTime(0);
	await act(async () => {
		root.render(<RecordingBarOverlay recorderPanelOpen={false} />);
	});
	act(() => {
		onMessage(countdown, {}, vi.fn());
	});
	const number = () =>
		host.querySelector(".cap-extension-badge-countdown-number")?.textContent;
	expect(number()).toBe("3");
	const originalNow = performance.now.bind(performance);
	vi.spyOn(performance, "now").mockImplementation(() => originalNow() + 3000);
	act(() => {
		vi.advanceTimersByTime(1000);
	});
	expect(number()).toBeUndefined();
});

it.each([5000, -5000])(
	"keeps the overlay on the recorder timeline after a %i ms wall-clock jump",
	(jumpMs) => {
		vi.setSystemTime(0);
		setStartupMessages([countdown]);
		act(() => root.render(<CountdownOverlay />));
		const number = () =>
			host.querySelector(".cap-extension-countdown-number")?.textContent;
		act(() => {
			vi.advanceTimersByTime(1500);
		});
		expect(number()).toBe("2");
		vi.setSystemTime(1500 + jumpMs);
		act(() => {
			vi.advanceTimersByTime(500);
		});
		expect(number()).toBe("1");
		act(() => {
			vi.advanceTimersByTime(640);
		});
		expect(host.querySelector(".is-leaving")).not.toBeNull();
		act(() => {
			vi.advanceTimersByTime(220);
		});
		expect(number()).toBeUndefined();
	},
);

it("clears a stale badge countdown immediately when recording starts", async () => {
	const { RecordingBarOverlay } = await import("./recording-bar");
	vi.setSystemTime(0);
	await act(async () => {
		root.render(<RecordingBarOverlay recorderPanelOpen={false} />);
	});
	act(() => {
		onMessage(countdown, {}, vi.fn());
	});
	const number = () =>
		host.querySelector(".cap-extension-badge-countdown-number")?.textContent;
	expect(number()).toBe("3");
	await act(async () => {
		onMessage(
			{
				target: "recording-status",
				type: "recording-status-changed",
				status: {
					phase: "recording",
					startedAt: 3000,
					updatedAt: 3000,
					durationMs: 0,
				},
			},
			{},
			vi.fn(),
		);
	});
	expect(number()).toBeUndefined();
	act(() => {
		vi.advanceTimersByTime(1000);
	});
	expect(number()).toBeUndefined();
});

it("dismisses a full-screen countdown if capture starts before its timers run", () => {
	vi.setSystemTime(0);
	setStartupMessages([countdown]);
	act(() => root.render(<CountdownOverlay />));
	expect(host.querySelector(".cap-extension-countdown")).not.toBeNull();
	act(() => {
		onMessage(
			{
				target: "recording-status",
				type: "recording-status-changed",
				status: {
					phase: "recording",
					startedAt: 3000,
					updatedAt: 3000,
					durationMs: 0,
				},
			},
			{},
			vi.fn(),
		);
	});
	expect(host.querySelector(".cap-extension-countdown")).toBeNull();
});

it.each([5000, -5000])(
	"keeps the badge on the recorder timeline after a %i ms wall-clock jump",
	async (jumpMs) => {
		const { RecordingBarOverlay } = await import("./recording-bar");
		vi.setSystemTime(0);
		await act(async () => {
			root.render(<RecordingBarOverlay recorderPanelOpen={false} />);
		});
		act(() => {
			onMessage(countdown, {}, vi.fn());
			vi.advanceTimersByTime(1500);
		});
		const number = () =>
			host.querySelector(".cap-extension-badge-countdown-number")?.textContent;
		expect(number()).toBe("2");
		vi.setSystemTime(1500 + jumpMs);
		act(() => {
			vi.advanceTimersByTime(500);
		});
		expect(number()).toBe("1");
		act(() => {
			vi.advanceTimersByTime(1000);
		});
		expect(number()).toBeUndefined();
	},
);

it("never renders a fourth second when the overlay receives a three-second countdown", () => {
	vi.setSystemTime(0);
	const originalNow = performance.now.bind(performance);
	vi.spyOn(performance, "now").mockImplementation(() => originalNow() + 1096.1);
	setStartupMessages([countdown]);
	act(() => root.render(<CountdownOverlay />));
	const number = () =>
		host.querySelector(".cap-extension-countdown-number")?.textContent;
	expect(number()).toBe("3");
	act(() => {
		vi.advanceTimersByTime(1000);
	});
	expect(number()).toBe("2");
	act(() => {
		vi.advanceTimersByTime(1000);
	});
	expect(number()).toBe("1");
	act(() => {
		vi.advanceTimersByTime(640);
	});
	expect(host.querySelector(".is-leaving")).not.toBeNull();
	act(() => {
		vi.advanceTimersByTime(220);
	});
	expect(number()).toBeUndefined();
});

it("changes the badge at subsequent fractional clock boundaries", async () => {
	const { RecordingBarOverlay } = await import("./recording-bar");
	vi.setSystemTime(0);
	const originalNow = performance.now.bind(performance);
	vi.spyOn(performance, "now").mockImplementation(() => originalNow() + 0.3);
	await act(async () => {
		root.render(<RecordingBarOverlay recorderPanelOpen={false} />);
	});
	act(() => {
		onMessage(countdown, {}, vi.fn());
	});
	const number = () =>
		host.querySelector(".cap-extension-badge-countdown-number")?.textContent;
	expect(number()).toBe("3");
	act(() => {
		vi.advanceTimersByTime(1000);
	});
	expect(number()).toBe("2");
	act(() => {
		vi.advanceTimersByTime(1000);
	});
	expect(number()).toBe("1");
	act(() => {
		vi.advanceTimersByTime(1000);
	});
	expect(number()).toBeUndefined();
});
