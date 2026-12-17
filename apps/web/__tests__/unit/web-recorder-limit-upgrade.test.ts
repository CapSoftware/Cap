import type { RecorderPhase } from "@cap/recorder-core/recorder-types";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
	COUNTDOWN_UPGRADE_WINDOW_MS,
	checkoutNeedsNewTab,
	FREE_LIMIT_STOPPED_MESSAGE,
	FREE_LIMIT_WARNING_MESSAGE,
	shouldOfferCountdownUpgrade,
	shouldShowFreeLimitNotice,
	shouldShowLimitUpgradePrompt,
	shouldWarnNearFreeLimit,
	upgradedBeforeLimit,
} from "@/app/(org)/dashboard/caps/components/web-recorder-dialog/free-limit-upgrade";
import { FREE_PLAN_MAX_RECORDING_MS } from "@/app/(org)/dashboard/caps/components/web-recorder-dialog/web-recorder-constants";

const ALL_PHASES: RecorderPhase[] = [
	"idle",
	"recording",
	"paused",
	"creating",
	"converting",
	"uploading",
	"completed",
	"error",
];

describe("free plan limit upgrade prompt", () => {
	it("shows after an auto-stop only for free owners", () => {
		for (const phase of [
			"creating",
			"uploading",
			"completed",
			"error",
		] as const) {
			expect(
				shouldShowLimitUpgradePrompt({
					isFreePlan: true,
					stoppedAtFreeLimit: true,
					phase,
				}),
			).toBe(true);
			expect(
				shouldShowLimitUpgradePrompt({
					isFreePlan: false,
					stoppedAtFreeLimit: true,
					phase,
				}),
			).toBe(false);
			expect(
				shouldShowLimitUpgradePrompt({
					isFreePlan: true,
					stoppedAtFreeLimit: false,
					phase,
				}),
			).toBe(false);
		}
	});

	it("never shows while a recording is running", () => {
		for (const phase of ["recording", "paused"] as const) {
			expect(
				shouldShowLimitUpgradePrompt({
					isFreePlan: true,
					stoppedAtFreeLimit: true,
					phase,
				}),
			).toBe(false);
		}
	});

	it("offers the countdown upgrade only in the last minute of a free recording", () => {
		const windowStart =
			FREE_PLAN_MAX_RECORDING_MS - COUNTDOWN_UPGRADE_WINDOW_MS;
		const offer = (
			isFreePlan: boolean,
			phase: RecorderPhase,
			durationMs: number,
		) => shouldOfferCountdownUpgrade({ isFreePlan, phase, durationMs });

		expect(offer(true, "recording", windowStart - 1)).toBe(false);
		expect(offer(true, "recording", windowStart)).toBe(true);
		expect(offer(true, "paused", FREE_PLAN_MAX_RECORDING_MS - 5_000)).toBe(
			true,
		);
		expect(offer(false, "recording", FREE_PLAN_MAX_RECORDING_MS - 5_000)).toBe(
			false,
		);
		for (const phase of ALL_PHASES.filter(
			(p) => p !== "recording" && p !== "paused",
		)) {
			expect(offer(true, phase, FREE_PLAN_MAX_RECORDING_MS)).toBe(false);
		}
	});

	it("tells free owners about the limit before they start", () => {
		expect(
			ALL_PHASES.filter((phase) =>
				shouldShowFreeLimitNotice({ isFreePlan: true, phase }),
			),
		).toEqual(["idle"]);
		expect(
			ALL_PHASES.some((phase) =>
				shouldShowFreeLimitNotice({ isFreePlan: false, phase }),
			),
		).toBe(false);
	});

	it("warns in the last minute until the limit is reached", () => {
		const windowStart =
			FREE_PLAN_MAX_RECORDING_MS - COUNTDOWN_UPGRADE_WINDOW_MS;
		const warn = (
			isFreePlan: boolean,
			phase: RecorderPhase,
			durationMs: number,
		) => shouldWarnNearFreeLimit({ isFreePlan, phase, durationMs });

		expect(warn(true, "recording", windowStart - 1)).toBe(false);
		expect(warn(true, "recording", windowStart)).toBe(true);
		expect(warn(true, "paused", FREE_PLAN_MAX_RECORDING_MS - 1)).toBe(true);
		expect(warn(true, "recording", FREE_PLAN_MAX_RECORDING_MS)).toBe(false);
		expect(warn(false, "recording", windowStart)).toBe(false);
		expect(warn(true, "idle", windowStart)).toBe(false);
	});

	it("names the limit from the plan constant", () => {
		const minutes = `${FREE_PLAN_MAX_RECORDING_MS / 60_000} minute`;
		expect(FREE_LIMIT_WARNING_MESSAGE).toContain(minutes);
		expect(FREE_LIMIT_STOPPED_MESSAGE).toContain(minutes);
		expect(COUNTDOWN_UPGRADE_WINDOW_MS).toBe(60_000);
		expect(FREE_LIMIT_WARNING_MESSAGE.startsWith("1 minute left.")).toBe(true);
	});

	it("opens checkout in a new tab whenever leaving the page would drop the take", () => {
		expect(ALL_PHASES.filter((phase) => checkoutNeedsNewTab(phase))).toEqual([
			"recording",
			"paused",
			"creating",
			"converting",
			"uploading",
			"error",
		]);
	});
});

describe("plan check at the limit", () => {
	afterEach(() => {
		vi.useRealTimers();
	});

	it("keeps recording only when the plan check confirms Pro", async () => {
		await expect(upgradedBeforeLimit(async () => true)).resolves.toBe(true);
		await expect(upgradedBeforeLimit(async () => false)).resolves.toBe(false);
	});

	it("stops as usual when the plan check fails", async () => {
		await expect(
			upgradedBeforeLimit(() => Promise.reject(new Error("offline"))),
		).resolves.toBe(false);
	});

	it("stops as usual when the plan check is slow", async () => {
		vi.useFakeTimers();
		const result = upgradedBeforeLimit(
			() => new Promise<boolean>(() => {}),
			3_000,
		);
		await vi.advanceTimersByTimeAsync(3_000);
		await expect(result).resolves.toBe(false);
	});
});
