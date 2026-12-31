import { afterEach, expect, it, vi } from "vitest";
import {
	getStartupCountdown,
	remainingCountdown,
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
