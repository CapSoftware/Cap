import { afterEach, expect, it, vi } from "vitest";
import {
	createCountdownClock,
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
	vi.restoreAllMocks();
	vi.useRealTimers();
	setStartupMessages([]);
});

it("keeps the capture deadline when mounting partway through the countdown", () => {
	vi.useFakeTimers();
	vi.setSystemTime(1200);
	setStartupMessages([countdown, { type: "overlay-settings" }]);
	expect(getStartupCountdown()).toEqual(countdown);
	const clock = createCountdownClock(countdown);
	expect(remainingCountdown(clock)).toEqual({
		seconds: 2,
		durationMs: 1800,
	});
	vi.advanceTimersByTime(1800);
	expect(remainingCountdown(clock)).toBeNull();
});

it("does not replay a countdown canceled before the overlay mounted", () => {
	setStartupMessages([countdown, { type: "overlay-hide" }]);
	expect(getStartupCountdown()).toBeNull();
});

it("keeps the original second boundaries when loading late", () => {
	vi.useFakeTimers();
	vi.setSystemTime(1200);
	const values: Array<number | null> = [];
	const cancel = scheduleCountdown(createCountdownClock(countdown), (seconds) =>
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
	const cancel = scheduleCountdown(createCountdownClock(countdown), (seconds) =>
		values.push(seconds),
	);
	const originalNow = performance.now.bind(performance);
	vi.spyOn(performance, "now").mockImplementation(() => originalNow() + 1500);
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
	const cancel = scheduleCountdown(createCountdownClock(countdown), (seconds) =>
		values.push(seconds),
	);
	cancel();
	vi.advanceTimersByTime(3000);
	expect(values).toEqual([3]);
	const cancelExpired = scheduleCountdown(
		createCountdownClock(countdown),
		(seconds) => values.push(seconds),
	);
	expect(values).toEqual([3, null]);
	expect(vi.getTimerCount()).toBe(0);
	cancelExpired();
});

it.each([1096.1, 0.3, 1096.2])(
	"keeps each second boundary with fractional clock offset %f",
	(offset) => {
		vi.useFakeTimers();
		vi.setSystemTime(0);
		const originalNow = performance.now.bind(performance);
		vi.spyOn(performance, "now").mockImplementation(
			() => originalNow() + offset,
		);
		const values: Array<number | null> = [];
		const cancel = scheduleCountdown(
			createCountdownClock(countdown),
			(seconds) => values.push(seconds),
		);
		expect(values).toEqual([3]);
		vi.advanceTimersByTime(999);
		expect(values).toEqual([3]);
		vi.advanceTimersByTime(1);
		expect(values).toEqual([3, 2]);
		vi.advanceTimersByTime(1000);
		expect(values).toEqual([3, 2, 1]);
		vi.advanceTimersByTime(999);
		expect(values).toEqual([3, 2, 1]);
		vi.advanceTimersByTime(1);
		expect(values).toEqual([3, 2, 1, null]);
		cancel();
	},
);

it("keeps fractional milliseconds until the countdown actually expires", () => {
	vi.useFakeTimers();
	vi.setSystemTime(0);
	let now = 1096.1;
	vi.spyOn(performance, "now").mockImplementation(() => now);
	const clock = createCountdownClock(countdown);
	now += 2999.9;
	expect(remainingCountdown(clock)?.seconds).toBe(1);
	expect(remainingCountdown(clock)?.durationMs).toBeCloseTo(0.1, 6);
	now = 4096.1;
	expect(remainingCountdown(clock)).toBeNull();
});
