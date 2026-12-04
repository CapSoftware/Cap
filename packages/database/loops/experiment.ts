import { createHash } from "node:crypto";

export const freeOnboardingExperiment = "free-pro-v2-2026-09";
export const activationSignalsAfter = new Date("2026-09-12T00:00:00Z");
export const behaviourExperiment = "behaviour-v1-2026-12";
export const behaviourVariants = ["holdout", "behaviour"] as const;
export const behaviourWindow = 30 * 24 * 60 * 60_000;

const bucket = (experiment: string, userId: string) =>
	createHash("sha256")
		.update(`${experiment}:${userId}`)
		.digest()
		.readUInt32BE(0) % 2;

export function freeOnboardingVariant(userId: string) {
	return bucket(freeOnboardingExperiment, userId) === 0 ? "control" : "pro-v2";
}

export function behaviourVariant(userId: string) {
	return behaviourVariants[bucket(behaviourExperiment, userId)];
}

export function inFreeExperiment(signupAt: string, after?: Date) {
	return Boolean(after && Date.parse(signupAt) >= after.getTime());
}
