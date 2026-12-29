// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { DrawingOverlay } from "./drawing-overlay";

class FakePath2D {
	moveTo = vi.fn();
	quadraticCurveTo = vi.fn();
	lineTo = vi.fn();
	arc = vi.fn();
}

const createPointerEvent = (
	type: string,
	clientX: number,
	clientY: number,
	coalesced?: Array<{ clientX: number; clientY: number }>,
) => {
	const event = new MouseEvent(type, {
		bubbles: true,
		cancelable: true,
		clientX,
		clientY,
	});
	Object.defineProperty(event, "pointerId", { value: 1 });
	if (coalesced) {
		Object.defineProperty(event, "getCoalescedEvents", {
			value: () => coalesced,
		});
	}
	return event;
};

describe("DrawingOverlay demand-driven rendering", () => {
	let root: Root;
	let host: HTMLDivElement;
	let nowMs: number;
	let nextRafId: number;
	let rafQueue: Map<number, FrameRequestCallback>;
	let clearRectCalls: number;
	let strokeCalls: Array<{ path: unknown; alpha: number }>;
	let quadraticCurveCalls: number;
	let origGetContext: typeof HTMLCanvasElement.prototype.getContext;
	let origSetPointerCapture: typeof HTMLCanvasElement.prototype.setPointerCapture;
	let origRaf: typeof window.requestAnimationFrame;
	let origCancelRaf: typeof window.cancelAnimationFrame;

	const flushRaf = (advanceMs = 16) => {
		nowMs += advanceMs;
		vi.advanceTimersByTime(advanceMs);
		const pending = Array.from(rafQueue.entries());
		rafQueue.clear();
		for (const [, cb] of pending) {
			cb(nowMs);
		}
		return pending.length;
	};

	beforeEach(() => {
		vi.useFakeTimers();
		vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
		vi.stubGlobal("Path2D", FakePath2D);

		nowMs = 1000;
		nextRafId = 1;
		rafQueue = new Map();
		clearRectCalls = 0;
		strokeCalls = [];
		quadraticCurveCalls = 0;

		vi.spyOn(window.performance, "now").mockImplementation(() => nowMs);

		origRaf = window.requestAnimationFrame;
		origCancelRaf = window.cancelAnimationFrame;
		window.requestAnimationFrame = (cb) => {
			const id = nextRafId++;
			rafQueue.set(id, cb);
			return id;
		};
		window.cancelAnimationFrame = (id) => {
			rafQueue.delete(id);
		};

		const fakeCtx = {
			globalAlpha: 1,
			fillStyle: "",
			strokeStyle: "",
			lineWidth: 1,
			lineCap: "butt",
			lineJoin: "miter",
			setTransform: vi.fn(),
			clearRect: () => {
				clearRectCalls += 1;
			},
			beginPath: vi.fn(),
			moveTo: vi.fn(),
			quadraticCurveTo: () => {
				quadraticCurveCalls += 1;
			},
			lineTo: vi.fn(),
			arc: vi.fn(),
			fill: vi.fn(),
			stroke: (path?: unknown) => {
				strokeCalls.push({ path, alpha: fakeCtx.globalAlpha });
			},
		};

		origGetContext = HTMLCanvasElement.prototype.getContext;
		origSetPointerCapture = HTMLCanvasElement.prototype.setPointerCapture;
		HTMLCanvasElement.prototype.getContext = (() =>
			fakeCtx) as unknown as typeof HTMLCanvasElement.prototype.getContext;
		HTMLCanvasElement.prototype.setPointerCapture = vi.fn();

		host = document.createElement("div");
		document.body.append(host);
		root = createRoot(host);
		act(() => root.render(<DrawingOverlay active onClose={vi.fn()} />));
	});

	afterEach(() => {
		act(() => root.unmount());
		host.remove();
		HTMLCanvasElement.prototype.getContext = origGetContext;
		HTMLCanvasElement.prototype.setPointerCapture = origSetPointerCapture;
		window.requestAnimationFrame = origRaf;
		window.cancelAnimationFrame = origCancelRaf;
		vi.restoreAllMocks();
		vi.unstubAllGlobals();
		vi.useRealTimers();
	});

	const getCanvas = () => {
		const canvas = host.querySelector("canvas");
		if (!canvas) throw new Error("Expected drawing canvas");
		return canvas;
	};

	const drawMultiPointStroke = (canvas: HTMLCanvasElement) => {
		act(() => {
			canvas.dispatchEvent(createPointerEvent("pointerdown", 10, 20));
			canvas.dispatchEvent(
				createPointerEvent("pointermove", 50, 60, [
					{ clientX: 20, clientY: 30 },
					{ clientX: 35, clientY: 45 },
					{ clientX: 50, clientY: 60 },
				]),
			);
			canvas.dispatchEvent(createPointerEvent("pointerup", 50, 60));
		});
	};

	const setHidden = (hidden: boolean) => {
		vi.spyOn(document, "hidden", "get").mockReturnValue(hidden);
		document.dispatchEvent(new Event("visibilitychange"));
	};

	it("stays idle with zero animation frames when active without strokes", () => {
		setHidden(true);
		setHidden(false);
		expect(rafQueue.size).toBe(0);
		expect(clearRectCalls).toBe(0);

		for (let i = 0; i < 10; i += 1) {
			expect(flushRaf(100)).toBe(0);
		}
		expect(clearRectCalls).toBe(0);
	});

	it("renders once and stops rAF for static strokes when auto-fade is off", () => {
		const autoFadeButton = host.querySelector<HTMLButtonElement>(
			'button[aria-label="Auto-fade ink"]',
		);
		expect(autoFadeButton).not.toBeNull();
		act(() => autoFadeButton?.click());
		flushRaf();

		clearRectCalls = 0;
		strokeCalls = [];
		quadraticCurveCalls = 0;

		drawMultiPointStroke(getCanvas());
		expect(flushRaf()).toBe(1);
		expect(clearRectCalls).toBe(1);
		expect(strokeCalls).toHaveLength(1);
		expect(strokeCalls[0]?.path).toBeInstanceOf(FakePath2D);
		expect(quadraticCurveCalls).toBe(0);

		setHidden(true);
		setHidden(false);
		expect(rafQueue.size).toBe(0);
		for (let i = 0; i < 20; i += 1) {
			expect(flushRaf(100)).toBe(0);
		}
		expect(clearRectCalls).toBe(1);
	});

	it("sleeps during the auto-fade hold window, animates fade-out with cached Path2D, then returns to idle", () => {
		drawMultiPointStroke(getCanvas());
		expect(flushRaf(16)).toBe(1);
		expect(strokeCalls).toHaveLength(1);
		expect(strokeCalls[0]?.alpha).toBe(1);
		expect(strokeCalls[0]?.path).toBeInstanceOf(FakePath2D);

		expect(rafQueue.size).toBe(0);
		const clearsAfterPaint = clearRectCalls;
		for (let i = 0; i < 10; i += 1) {
			expect(flushRaf(200)).toBe(0);
		}
		expect(clearRectCalls).toBe(clearsAfterPaint);

		nowMs += 600;
		vi.advanceTimersByTime(600);
		expect(rafQueue.size).toBe(1);

		expect(flushRaf(20)).toBe(1);
		expect(strokeCalls[1]?.path).toBe(strokeCalls[0]?.path);
		expect(strokeCalls[1]?.alpha).toBeGreaterThan(0);
		expect(strokeCalls[1]?.alpha).toBeLessThan(1);
		expect(flushRaf(1000)).toBe(1);
		expect(strokeCalls).toHaveLength(2);
		expect(rafQueue.size).toBe(0);
		expect(quadraticCurveCalls).toBe(0);
		expect(flushRaf(100)).toBe(0);
	});

	it("clears expired ink on return before a throttled hold timer runs", () => {
		drawMultiPointStroke(getCanvas());
		flushRaf(2400);
		setHidden(true);
		nowMs += 1100;
		expect(clearRectCalls).toBe(1);
		setHidden(false);
		expect(clearRectCalls).toBe(2);
		expect(strokeCalls).toHaveLength(1);
		expect(flushRaf(200)).toBe(0);
	});

	it("resumes at the current opacity with only one fade frame pending", () => {
		drawMultiPointStroke(getCanvas());
		flushRaf(100);
		setHidden(true);
		nowMs += 2850;
		vi.advanceTimersByTime(2850);
		expect(rafQueue.size).toBe(1);
		setHidden(false);
		expect(strokeCalls[1]?.alpha).toBeCloseTo(0.5);
		expect(flushRaf(500)).toBe(1);
		expect(rafQueue.size).toBe(0);
	});

	it("repaints restored contexts and cancels pending work on close", () => {
		drawMultiPointStroke(getCanvas());
		flushRaf();
		getCanvas().dispatchEvent(new Event("contextrestored"));
		expect(flushRaf()).toBe(1);
		expect(strokeCalls).toHaveLength(2);
		drawMultiPointStroke(getCanvas());
		act(() => root.render(<DrawingOverlay active={false} onClose={vi.fn()} />));
		expect(flushRaf(3000)).toBe(0);
	});

	it("repaints on resize and clears back to idle", () => {
		const autoFadeButton = host.querySelector<HTMLButtonElement>(
			'button[aria-label="Auto-fade ink"]',
		);
		act(() => autoFadeButton?.click());
		flushRaf();

		drawMultiPointStroke(getCanvas());
		flushRaf();
		expect(rafQueue.size).toBe(0);

		strokeCalls = [];
		act(() => {
			window.dispatchEvent(new Event("resize"));
		});
		expect(flushRaf()).toBe(1);
		expect(strokeCalls).toHaveLength(1);
		expect(rafQueue.size).toBe(0);

		strokeCalls = [];
		const clearButton = host.querySelector<HTMLButtonElement>(
			'button[aria-label="Clear drawing"]',
		);
		act(() => clearButton?.click());
		expect(flushRaf()).toBe(1);
		expect(strokeCalls).toHaveLength(0);
		expect(rafQueue.size).toBe(0);
	});
});
