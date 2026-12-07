import {
	activationSignalsAfter,
	behaviourExperiment,
	behaviourVariant,
	behaviourVariants,
	behaviourWindow,
	freeOnboardingExperiment,
	freeOnboardingVariant,
	inFreeExperiment,
	payerExperiment,
	payerVariants,
} from "./experiment";
import {
	type PayerFlags,
	type PayerState,
	payerFlags,
	payerSignals,
	payerWindow,
} from "./payer";
import {
	type ContactProfile,
	type CustomerCopy,
	classifyProfile,
	isoDate,
} from "./profile";
import type { LoopsProfileSource } from "./sources";
import type { RemoteContact } from "./sync-policy";

export type LifecycleContact = RemoteContact & {
	capImportedAt?: string;
	capConsent?: string;
	capLifecycleEnabled?: boolean;
	capSignupAt?: string;
	capFreeOnboardingVariant?: string;
	capFreeOnboardingExperiment?: string;
	capFreeOnboardingAssignedAt?: string;
	capBehaviourExperiment?: string;
	capBehaviourVariant?: string;
	capBehaviourAssignedAt?: string;
	capPayerExperiment?: string;
	capPayerVariant?: string;
	capPayerAssignedAt?: string;
} & Partial<PayerFlags>;

export type LoopsRuntimeConfig = {
	listId: string;
	enrollmentAfter: Date;
	enrollmentEnabled: boolean;
	allowedEmails: Set<string> | null;
	teammateJoinedAt?: string | null;
	freeExperimentAfter?: Date;
	freeExperimentEnrollmentEnabled?: boolean;
	behaviourExperimentAfter?: Date;
	behaviourExperimentEnrollmentEnabled?: boolean;
	payerJourneyAfter?: Date;
	payerJourneyEnabled?: boolean;
};

export function enrollmentWindow(signupAt: string, config: LoopsRuntimeConfig) {
	return {
		recentSignup:
			config.enrollmentEnabled &&
			Date.parse(signupAt) >= config.enrollmentAfter.getTime(),
		recentJoin:
			config.enrollmentEnabled &&
			Boolean(config.teammateJoinedAt) &&
			Date.parse(isoDate(config.teammateJoinedAt ?? "")) >=
				config.enrollmentAfter.getTime(),
	};
}

export function activationFollowUps(input: LoopsProfileSource["input"]) {
	const recentlyNotified = Boolean(
		input.lastActivationNotificationAt &&
			input.now.getTime() -
				Date.parse(isoDate(input.lastActivationNotificationAt)) <
				24 * 60 * 60_000,
	);
	const ready = input.hasVideo && !input.hasPendingUpload && !recentlyNotified;
	return {
		capReadyForPro: ready,
		capNeedsSharingHelp: ready && !input.hasSharedVideo,
		capNeedsRecordingHelp: !input.hasVideo && !recentlyNotified,
	};
}

const hour = 60 * 60_000;
export const firstViewerDelay = 48 * hour;
export const teammateDelay = 24 * hour;

export function inBehaviourWindow(
	signupAt: string,
	config: LoopsRuntimeConfig,
) {
	return inFreeExperiment(signupAt, config.behaviourExperimentAfter);
}

export function behaviourEnrollmentOpen(
	signupAt: string,
	config: LoopsRuntimeConfig,
) {
	return (
		config.behaviourExperimentEnrollmentEnabled === true &&
		inBehaviourWindow(signupAt, config)
	);
}

export function behaviourSignals(
	input: LoopsProfileSource["input"],
	signupAt: string,
) {
	const now = input.now.getTime();
	const firstVideoAt = input.firstVideoAt
		? Date.parse(isoDate(input.firstVideoAt))
		: Number.NaN;
	const recorded =
		input.hasVideo &&
		Number.isFinite(firstVideoAt) &&
		now - Date.parse(isoDate(signupAt)) < behaviourWindow;
	const needsFirstViewer =
		recorded &&
		!input.hasOutsideView &&
		Boolean(input.latestVideoId) &&
		now - firstVideoAt >= firstViewerDelay;
	return {
		capNeedsFirstViewer: needsFirstViewer,
		capNeedsTeammate:
			recorded &&
			input.hasTeammate === false &&
			now - firstVideoAt >= teammateDelay,
		capFirstViewerCapId: needsFirstViewer ? (input.latestVideoId ?? "") : "",
	};
}

const noPayerFlags = Object.fromEntries(
	payerFlags.map((flag) => [flag, false]),
) as PayerFlags;

type PayerUpdate = Partial<
	PayerFlags & {
		capPaidAt: string;
		capRenewsAt: string;
		capLastRecordingAt: string;
		capRecordingsSincePaid: number;
		capViewedSincePaid: number;
		capPayerExperiment: string;
		capPayerVariant: string;
		capPayerAssignedAt: string;
	}
>;

export function payerUpdate(
	source: LoopsProfileSource,
	remote: LifecycleContact,
	config: LoopsRuntimeConfig,
	userId: string,
	eligible: boolean,
): PayerUpdate {
	if (!config.payerJourneyEnabled) return {};
	const signals = payerSignals(
		source.payer,
		userId,
		config.payerJourneyAfter,
		source.input.now,
	);
	if (!signals)
		return payerFlags.some((flag) => remote[flag] === true) ? noPayerFlags : {};
	const flags = Object.fromEntries(
		payerFlags.map((flag) => [flag, eligible && signals.flags[flag]]),
	) as PayerFlags;
	return {
		...signals.attributes,
		...flags,
		...(signals.arm && eligible && !remote.capPayerExperiment
			? {
					capPayerExperiment: payerExperiment,
					capPayerVariant: signals.arm,
					capPayerAssignedAt: source.input.now.toISOString(),
				}
			: {}),
	};
}

const noBehaviourSignals = {
	capNeedsFirstViewer: false,
	capNeedsTeammate: false,
	capFirstViewerCapId: "",
};

export function lifecycleUpdate(
	source: LoopsProfileSource,
	remote: LifecycleContact,
	config: LoopsRuntimeConfig,
	customerCopy: CustomerCopy,
) {
	const profile = classifyProfile(source.input, customerCopy);
	if (
		remote.userId &&
		remote.userId !== profile.userId &&
		!remote.userId.startsWith("bento:")
	)
		throw new Error("identity_conflict");
	const teammate = profile.capTeammate || remote.capTeammate === true;
	const audience = teammate ? "teammate" : profile.capAudience;
	const globallySubscribed =
		remote.subscribed &&
		!["unsubscribed", "suppressed"].includes(remote.capConsent ?? "");
	const subscribed =
		globallySubscribed && remote.mailingLists[config.listId] === true;
	const enrollment = enrollmentWindow(profile.capSignupAt, config);
	const imported = Boolean(remote.capImportedAt);
	const eligible =
		config.enrollmentEnabled &&
		source.signedUp &&
		subscribed &&
		!source.pendingInvite &&
		((!imported && enrollment.recentSignup) ||
			(teammate && enrollment.recentJoin)) &&
		audience !== "unknown";
	const {
		subscribed: _subscribed,
		capImportedAt: _imported,
		source: _source,
		capSourceTags: _tags,
		capSourceGroup: _group,
		...attributes
	} = profile;
	const assigned =
		remote.capFreeOnboardingExperiment === freeOnboardingExperiment;
	const behaviourOpen = behaviourEnrollmentOpen(profile.capSignupAt, config);
	const canAssign =
		config.freeExperimentEnrollmentEnabled === true &&
		!inBehaviourWindow(profile.capSignupAt, config) &&
		eligible &&
		audience === "free" &&
		!teammate &&
		!remote.capFreeOnboardingExperiment &&
		!remote.capBehaviourExperiment &&
		(!remote.capLifecycleStage || remote.capLifecycleStage === "idle") &&
		inFreeExperiment(profile.capSignupAt, config.freeExperimentAfter);
	const assignment = canAssign
		? {
				capFreeOnboardingVariant: freeOnboardingVariant(profile.userId),
				capFreeOnboardingExperiment: freeOnboardingExperiment,
				capFreeOnboardingAssignedAt: source.input.now.toISOString(),
			}
		: {};
	const variant = canAssign
		? assignment.capFreeOnboardingVariant
		: assigned
			? remote.capFreeOnboardingVariant
			: undefined;
	if (
		assigned &&
		(!["control", "pro-v2"].includes(remote.capFreeOnboardingVariant ?? "") ||
			!Number.isFinite(Date.parse(remote.capFreeOnboardingAssignedAt ?? "")))
	)
		throw new Error("invalid_free_experiment_assignment");
	const behaviourAssigned =
		remote.capBehaviourExperiment === behaviourExperiment;
	const canAssignBehaviour =
		behaviourOpen &&
		eligible &&
		audience === "free" &&
		!teammate &&
		!remote.capFreeOnboardingExperiment &&
		!remote.capBehaviourExperiment &&
		(!remote.capLifecycleStage || remote.capLifecycleStage === "idle");
	const behaviourAssignment = canAssignBehaviour
		? {
				capBehaviourVariant: behaviourVariant(profile.userId),
				capBehaviourExperiment: behaviourExperiment,
				capBehaviourAssignedAt: source.input.now.toISOString(),
			}
		: {};
	const behaviourArm = canAssignBehaviour
		? behaviourAssignment.capBehaviourVariant
		: behaviourAssigned
			? remote.capBehaviourVariant
			: undefined;
	if (
		behaviourAssigned &&
		(!behaviourVariants.some(
			(variant) => variant === remote.capBehaviourVariant,
		) ||
			!Number.isFinite(Date.parse(remote.capBehaviourAssignedAt ?? "")))
	)
		throw new Error("invalid_behaviour_experiment_assignment");
	const payerAssigned = remote.capPayerExperiment === payerExperiment;
	if (
		payerAssigned &&
		(!payerVariants.some((variant) => variant === remote.capPayerVariant) ||
			!Number.isFinite(Date.parse(remote.capPayerAssignedAt ?? "")))
	)
		throw new Error("invalid_payer_experiment_assignment");
	const payer = payerUpdate(
		source,
		remote,
		config,
		profile.userId,
		subscribed && audience === "customer" && !teammate,
	);
	const payerArm = payerAssigned
		? remote.capPayerVariant
		: payer.capPayerVariant;
	return {
		...attributes,
		...(inFreeExperiment(profile.capSignupAt, activationSignalsAfter)
			? activationFollowUps(source.input)
			: {}),
		...(inBehaviourWindow(profile.capSignupAt, config)
			? audience === "free"
				? behaviourSignals(source.input, profile.capSignupAt)
				: noBehaviourSignals
			: {}),
		...assignment,
		...behaviourAssignment,
		...payer,
		capTeammate: teammate,
		capAudience: audience,
		capOrigin: teammate ? "teammate" : profile.capOrigin,
		capConsent: globallySubscribed
			? "subscribed"
			: remote.capConsent === "suppressed"
				? "suppressed"
				: "unsubscribed",
		capPromotionalEligible:
			subscribed && !teammate && profile.capPromotionalEligible,
		capLifecycleEnabled: eligible,
		capOnboardingEligible: eligible,
		capLifecycleStage: eligible
			? audience === "free" && variant === "pro-v2"
				? "free-v2"
				: audience === "free" && behaviourArm === "behaviour"
					? "free-behaviour"
					: audience === "customer" && payerArm === "journey"
						? "customer-journey"
						: audience
			: "idle",
	};
}

export function nextProfileCheck(
	profile: Pick<ContactProfile, "capSignupAt">,
	now: Date,
	payer?: PayerState,
) {
	const age = now.getTime() - Date.parse(isoDate(profile.capSignupAt));
	const newPayer =
		payer?.status === "fresh" &&
		now.getTime() - Date.parse(payer.paidAt) < payerWindow;
	return new Date(
		now.getTime() +
			(age < 16 * 24 * 60 * 60_000 || newPayer
				? 60 * 60_000
				: 24 * 60 * 60_000),
	);
}

export function retryDelay(failures: number) {
	return Math.min(60 * 60_000, 30_000 * 2 ** Math.min(failures, 7));
}

// A changed address stays held until it is reconciled in Loops, so retrying
// it hourly only spends API calls; any new profile change still re-queues it.
const heldIdentityRecheckMs = 30 * 24 * 60 * 60_000;
// A contact owned by another user id waits for someone to fix the contact, so
// recheck it daily instead of on the normal retry schedule.
const identityConflictRecheckMs = 24 * 60 * 60_000;

export function deferDelay(reason: string, failures: number) {
	if (reason === "identity_change_held") return heldIdentityRecheckMs;
	if (reason === "identity_conflict") return identityConflictRecheckMs;
	return retryDelay(failures);
}
