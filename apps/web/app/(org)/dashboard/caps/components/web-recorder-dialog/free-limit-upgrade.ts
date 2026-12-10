import type { RecorderPhase } from "@cap/recorder-core/recorder-types";
import { FREE_PLAN_MAX_RECORDING_MS } from "./web-recorder-constants";

export const COUNTDOWN_UPGRADE_WINDOW_MS = 60_000;
export const LIMIT_PLAN_CHECK_TIMEOUT_MS = 3_000;

const isRecordingPhase = (phase: RecorderPhase) =>
	phase === "recording" || phase === "paused";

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
