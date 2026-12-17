import type { RecorderPhase } from "@cap/recorder-core/recorder-types";
import { FREE_PLAN_MAX_RECORDING_MS } from "./web-recorder-constants";

export const COUNTDOWN_UPGRADE_WINDOW_MS = 60_000;
export const LIMIT_PLAN_CHECK_TIMEOUT_MS = 3_000;

export type LimitUpgradePlacement = "pre_start" | "countdown" | "auto_stop";

export const FREE_PLAN_MAX_RECORDING_MINUTES =
	FREE_PLAN_MAX_RECORDING_MS / 60_000;

export const FREE_LIMIT_WARNING_MESSAGE = `1 minute left. Free recordings in the browser stop at ${FREE_PLAN_MAX_RECORDING_MINUTES} minutes.`;

export const FREE_LIMIT_STOPPED_MESSAGE = `You reached the ${FREE_PLAN_MAX_RECORDING_MINUTES} minute limit for free recordings. Your recording stopped and is being saved.`;

const isRecordingPhase = (phase: RecorderPhase) =>
	phase === "recording" || phase === "paused";

export const shouldShowFreeLimitNotice = ({
	isFreePlan,
	phase,
}: {
	isFreePlan: boolean;
	phase: RecorderPhase;
}) => isFreePlan && phase === "idle";

export const shouldWarnNearFreeLimit = ({
	isFreePlan,
	phase,
	durationMs,
}: {
	isFreePlan: boolean;
	phase: RecorderPhase;
	durationMs: number;
}) =>
	shouldOfferCountdownUpgrade({ isFreePlan, phase, durationMs }) &&
	durationMs < FREE_PLAN_MAX_RECORDING_MS;

export const shouldOfferCountdownUpgrade = ({
	isFreePlan,
	phase,
	durationMs,
}: {
	isFreePlan: boolean;
	phase: RecorderPhase;
	durationMs: number;
}) =>
	isFreePlan &&
	isRecordingPhase(phase) &&
	durationMs >= FREE_PLAN_MAX_RECORDING_MS - COUNTDOWN_UPGRADE_WINDOW_MS;

export const shouldShowLimitUpgradePrompt = ({
	isFreePlan,
	stoppedAtFreeLimit,
	phase,
}: {
	isFreePlan: boolean;
	stoppedAtFreeLimit: boolean;
	phase: RecorderPhase;
}) => isFreePlan && stoppedAtFreeLimit && !isRecordingPhase(phase);

export const checkoutNeedsNewTab = (phase: RecorderPhase) =>
	phase !== "idle" && phase !== "completed";

export const upgradedBeforeLimit = async (
	checkIsPro: () => Promise<boolean>,
	timeoutMs = LIMIT_PLAN_CHECK_TIMEOUT_MS,
) => {
	let timer: ReturnType<typeof setTimeout> | undefined;
	try {
		return await Promise.race([
			checkIsPro().catch(() => false),
			new Promise<boolean>((resolve) => {
				timer = setTimeout(() => resolve(false), timeoutMs);
			}),
		]);
	} finally {
		clearTimeout(timer);
	}
};
