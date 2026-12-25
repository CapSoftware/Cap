import { afterEach, expect, it, vi } from "vitest";
import {
	getStartupCountdown,
	remainingCountdown,
	scheduleCountdown,
	setStartupMessages,
} from "./startup-messages";

const countdown = {
	type: "overlay-countdown",
	durationMs: 3000,
	seconds: 3,
	endsAt: 3000,
} as const;

afterEach(() => {
	vi.useRealTimers();
	setStartupMessages([]);
});

it("keeps the capture deadline when mounting partway through the countdown", () => {
	vi.useFakeTimers();
	vi.setSystemTime(1200);
	setStartupMessages([countdown, { type: "overlay-settings" }]);
	expect(getStartupCountdown()).toEqual(countdown);
	expect(remainingCountdown(countdown)).toEqual({
		seconds: 2,
		durationMs: 1800,
	});
	vi.setSystemTime(countdown.endsAt);
	expect(remainingCountdown(countdown)).toBeNull();
});

it("does not replay a countdown canceled before the overlay mounted", () => {
	setStartupMessages([countdown, { type: "overlay-hide" }]);
	expect(getStartupCountdown()).toBeNull();
});

it("keeps the original second boundaries when loading late", () => {
	vi.useFakeTimers();
	vi.setSystemTime(1200);
	const values: Array<number | null> = [];
	const cancel = scheduleCountdown(countdown, (seconds) =>
		values.push(seconds),
	);
	expect(values).toEqual([2]);
	vi.advanceTimersByTime(799);
	expect(values).toEqual([2]);
	vi.advanceTimersByTime(1);
	expect(values).toEqual([2, 1]);
	vi.advanceTimersByTime(999);
	expect(values).toEqual([2, 1]);
	vi.advanceTimersByTime(1);
	expect(values).toEqual([2, 1, null]);
	cancel();
});

it("skips elapsed numbers after a delayed timer instead of extending the countdown", () => {
	vi.useFakeTimers();
	vi.setSystemTime(0);
	const values: Array<number | null> = [];
	const cancel = scheduleCountdown(countdown, (seconds) =>
		values.push(seconds),
	);
	vi.setSystemTime(1500);
	vi.advanceTimersByTime(1000);
	expect(values).toEqual([3, 1]);
	vi.advanceTimersByTime(500);
	expect(values).toEqual([3, 1, null]);
	cancel();
});

it("clears canceled timers and ignores expired countdowns", () => {
	vi.useFakeTimers();
	vi.setSystemTime(0);
	const values: Array<number | null> = [];
	const cancel = scheduleCountdown(countdown, (seconds) =>
		values.push(seconds),
	);
	cancel();
	vi.advanceTimersByTime(3000);
	expect(values).toEqual([3]);
	const cancelExpired = scheduleCountdown(countdown, (seconds) =>
		values.push(seconds),
	);
	expect(values).toEqual([3, null]);
	expect(vi.getTimerCount()).toBe(0);
	cancelExpired();
});
