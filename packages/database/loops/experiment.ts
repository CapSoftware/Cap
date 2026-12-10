import { createHash } from "node:crypto";

export const freeOnboardingExperiment = "free-pro-v2-2026-09";
export const activationSignalsAfter = new Date("2026-09-12T00:00:00Z");
export const behaviourExperiment = "behaviour-v1-2026-12";
export const behaviourVariants = ["holdout", "behaviour"] as const;
export const behaviourWindow = 30 * 24 * 60 * 60_000;
export const payerExperiment = "payer-v1-2026-12";
export const payerVariants = ["holdout", "journey"] as const;

const hashBucket = (experiment: string, userId: string, buckets: number) =>
	createHash("sha256")
		.update(`${experiment}:${userId}`)
		.digest()
		.readUInt32BE(0) % buckets;

const bucket = (experiment: string, userId: string) =>
	hashBucket(experiment, userId, 2);

export function freeOnboardingVariant(userId: string) {
	return bucket(freeOnboardingExperiment, userId) === 0 ? "control" : "pro-v2";
}

export function behaviourVariant(userId: string) {
	return behaviourVariants[bucket(behaviourExperiment, userId)];
}

export function payerVariant(userId: string) {
	return payerVariants[hashBucket(payerExperiment, userId, 10) === 0 ? 0 : 1];
}

export function inFreeExperiment(signupAt: string, after?: Date) {
	return Boolean(after && Date.parse(signupAt) >= after.getTime());
}
