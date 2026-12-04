import { describe, expect, test } from "bun:test";
import { latestVideoId } from "../../packages/database/loops/activation";
import { customerCopy } from "../../packages/database/loops/customer-copy";
import {
	behaviourExperiment,
	behaviourVariant,
	freeOnboardingExperiment,
} from "../../packages/database/loops/experiment";
import {
	behaviourSignals,
	type LifecycleContact,
	type LoopsRuntimeConfig,
	lifecycleUpdate,
} from "../../packages/database/loops/lifecycle";
import type { LoopsProfileSource } from "../../packages/database/loops/sources";
import { loopsRuntimeConfig } from "../../packages/database/loops/worker";
import { isWorkEmail } from "../../packages/database/public-email-domains";

const email = "owner@example-company.com";
const launch = new Date("2026-12-10T00:00:00Z");
const config: LoopsRuntimeConfig = {
	listId: "test-list",
	enrollmentAfter: new Date("2026-09-11T00:00:00Z"),
	enrollmentEnabled: true,
	allowedEmails: new Set([email]),
	freeExperimentAfter: new Date("2026-09-12T01:00:00Z"),
	freeExperimentEnrollmentEnabled: true,
	behaviourExperimentAfter: launch,
	behaviourExperimentEnrollmentEnabled: true,
};

const at = (hours: number) =>
	new Date(Date.parse("2026-12-10T10:00:00Z") + hours * 60 * 60_000);

function source(
	patch: Partial<LoopsProfileSource["input"]> = {},
): LoopsProfileSource {
	return {
		input: {
			source: { email },
			user: {
				id: "behaviour-user",
				email,
				name: "Sam",
				lastName: null,
				stripeSubscriptionStatus: null,
				thirdPartyStripeSubscriptionId: null,
				created_at: "2026-12-10T10:00:00Z",
				defaultOrgId: "personal-org",
				marketingOrigin: "independent",
			},
			memberships: [],
			licenses: [],
			invited: false,
			sso: false,
			hasVideo: false,
			hasSharedVideo: false,
			hasOutsideView: false,
			firstVideoAt: null,
			latestVideoId: null,
			hasTeammate: null,
			now: at(0),
			...patch,
		},
		signedUp: true,
		pendingInvite: false,
		stripeCustomerId: "cus_test",
	};
}

const remote = (patch: Partial<LifecycleContact> = {}): LifecycleContact => ({
	id: "contact-test",
	email,
	userId: null,
	subscribed: true,
	mailingLists: { "test-list": true },
	...patch,
});

const recorded = (hoursAfterSignup: number, patch = {}) =>
	source({
		hasVideo: true,
		firstVideoAt: "2026-12-10 11:00:00",
		latestVideoId: "cap-latest",
		now: at(hoursAfterSignup),
		...patch,
	});

describe("behaviour experiment assignment", () => {
	test("new free signups split between both arms and keep their arm", () => {
		const arms = new Set<string>();
		for (let index = 0; index < 40; index++) {
			const user = source();
			user.input.user.id = `behaviour-${index}`;
			const update = lifecycleUpdate(user, remote(), config, customerCopy);
			expect(update.capBehaviourExperiment).toBe(behaviourExperiment);
			expect(update.capBehaviourVariant).toBe(
				behaviourVariant(user.input.user.id),
			);
			expect(update.capBehaviourAssignedAt).toBe(user.input.now.toISOString());
			expect(update).not.toHaveProperty("capFreeOnboardingExperiment");
			expect(update.capLifecycleStage).toBe(
				update.capBehaviourVariant === "behaviour" ? "free-behaviour" : "free",
			);
			arms.add(update.capBehaviourVariant ?? "");
			user.input.now = at(72);
			const later = lifecycleUpdate(
				user,
				remote(update),
				{ ...config, behaviourExperimentEnrollmentEnabled: false },
				customerCopy,
			);
			expect(later.capLifecycleStage).toBe(update.capLifecycleStage);
			expect(later).not.toHaveProperty("capBehaviourAssignedAt");
		}
		expect([...arms].sort()).toEqual(["behaviour", "holdout"]);
	});

	test("assignment is deterministic per user", () => {
		expect(behaviourVariant("same-user")).toBe(behaviourVariant("same-user"));
	});

	test("the previous experiment stops enrolling launch signups but keeps earlier signups and enrolled contacts", () => {
		const before = source();
		before.input.user.created_at = "2026-12-09T23:00:00Z";
		const earlier = lifecycleUpdate(before, remote(), config, customerCopy);
		expect(earlier.capFreeOnboardingExperiment).toBe(freeOnboardingExperiment);
		expect(earlier).not.toHaveProperty("capBehaviourExperiment");

		const enrolled = lifecycleUpdate(
			source(),
			remote({
				capFreeOnboardingExperiment: freeOnboardingExperiment,
				capFreeOnboardingVariant: "pro-v2",
				capFreeOnboardingAssignedAt: "2026-12-10T10:00:00Z",
				capLifecycleStage: "free-v2",
			}),
			config,
			customerCopy,
		);
		expect(enrolled.capLifecycleStage).toBe("free-v2");
		expect(enrolled).not.toHaveProperty("capBehaviourExperiment");
	});

	test("turning the switch off stops new assignments without restarting the previous experiment", () => {
		const off = { ...config, behaviourExperimentEnrollmentEnabled: false };
		const update = lifecycleUpdate(source(), remote(), off, customerCopy);
		expect(update).not.toHaveProperty("capBehaviourExperiment");
		expect(update).not.toHaveProperty("capFreeOnboardingExperiment");
		expect(update.capLifecycleStage).toBe("free");
	});

	test("a behaviour contact paused back to idle never joins the previous experiment", () => {
		const update = lifecycleUpdate(
			source(),
			remote({
				capBehaviourExperiment: behaviourExperiment,
				capBehaviourVariant: "behaviour",
				capBehaviourAssignedAt: "2026-12-10T10:00:00Z",
				capLifecycleStage: "idle",
			}),
			{
				...config,
				behaviourExperimentAfter: undefined,
				behaviourExperimentEnrollmentEnabled: false,
			},
			customerCopy,
		);
		expect(update).not.toHaveProperty("capFreeOnboardingExperiment");
		expect(update.capLifecycleStage).toBe("free-behaviour");
	});

	test("without a start date the previous experiment is unchanged", () => {
		const update = lifecycleUpdate(
			source(),
			remote(),
			{
				...config,
				behaviourExperimentAfter: undefined,
				behaviourExperimentEnrollmentEnabled: false,
			},
			customerCopy,
		);
		expect(update.capFreeOnboardingExperiment).toBe(freeOnboardingExperiment);
		expect(update).not.toHaveProperty("capNeedsFirstViewer");
	});

	test("contacts outside the launch window receive no new properties", () => {
		const legacy = source();
		legacy.input.user.created_at = "2026-11-01T10:00:00Z";
		for (const runtime of [
			config,
			{ ...config, behaviourExperimentAfter: undefined },
		]) {
			const update = lifecycleUpdate(legacy, remote(), runtime, customerCopy);
			for (const key of [
				"capBehaviourExperiment",
				"capNeedsFirstViewer",
				"capNeedsTeammate",
				"capFirstViewerCapId",
			])
				expect(update).not.toHaveProperty(key);
		}
	});

	test("customers, teammates, invitees, imports and opt-outs cannot enter", () => {
		for (const kind of [
			"customer",
			"teammate",
			"invite",
			"import",
			"unsubscribe",
		] as const) {
			const user = source();
			const contact = remote();
			if (kind === "customer")
				user.input.user.stripeSubscriptionStatus = "active";
			if (kind === "teammate") contact.capTeammate = true;
			if (kind === "invite") user.pendingInvite = true;
			if (kind === "import") contact.capImportedAt = "2026-09-11T00:00:00Z";
			if (kind === "unsubscribe") contact.subscribed = false;
			const update = lifecycleUpdate(user, contact, config, customerCopy);
			expect(update).not.toHaveProperty("capBehaviourExperiment");
			expect(update.capLifecycleStage).not.toBe("free-behaviour");
		}
	});

	test("paying exits the behaviour flow without losing the recorded arm", () => {
		const user = recorded(72);
		user.input.user.stripeSubscriptionStatus = "active";
		const update = lifecycleUpdate(
			user,
			remote({
				capBehaviourExperiment: behaviourExperiment,
				capBehaviourVariant: "behaviour",
				capBehaviourAssignedAt: "2026-12-10T10:00:00Z",
				capLifecycleStage: "free-behaviour",
			}),
			config,
			customerCopy,
		);
		expect(update.capLifecycleStage).toBe("customer");
		expect(update.capNeedsFirstViewer).toBe(false);
		expect(update).not.toHaveProperty("capBehaviourVariant");
	});

	test("a malformed arm stops the sync instead of switching arms", () => {
		expect(() =>
			lifecycleUpdate(
				source(),
				remote({
					capBehaviourExperiment: behaviourExperiment,
					capBehaviourVariant: "something-else",
					capBehaviourAssignedAt: "2026-12-10T10:00:00Z",
				}),
				config,
				customerCopy,
			),
		).toThrow("invalid_behaviour_experiment_assignment");
	});
});

describe("behaviour signals", () => {
	test("nobody has watched yet turns on 48 hours after the first recording", () => {
		expect(behaviourSignals(source().input, "2026-12-10T10:00:00Z")).toEqual({
			capNeedsFirstViewer: false,
			capNeedsTeammate: false,
			capFirstViewerCapId: "",
		});
		expect(
			behaviourSignals(recorded(48.9).input, "2026-12-10T10:00:00Z")
				.capNeedsFirstViewer,
		).toBe(false);
		expect(
			behaviourSignals(recorded(49).input, "2026-12-10T10:00:00Z"),
		).toMatchObject({
			capNeedsFirstViewer: true,
			capFirstViewerCapId: "cap-latest",
		});
	});

	test("a view by anyone else turns it off", () => {
		expect(
			behaviourSignals(
				recorded(72, { hasOutsideView: true }).input,
				"2026-12-10T10:00:00Z",
			),
		).toMatchObject({ capNeedsFirstViewer: false, capFirstViewerCapId: "" });
	});

	test("invite a teammate needs a work email with nobody else in the workspace", () => {
		const signup = "2026-12-10T10:00:00Z";
		expect(
			behaviourSignals(recorded(24.9, { hasTeammate: false }).input, signup)
				.capNeedsTeammate,
		).toBe(false);
		expect(
			behaviourSignals(recorded(25, { hasTeammate: false }).input, signup)
				.capNeedsTeammate,
		).toBe(true);
		expect(
			behaviourSignals(recorded(25, { hasTeammate: true }).input, signup)
				.capNeedsTeammate,
		).toBe(false);
		expect(
			behaviourSignals(recorded(25, { hasTeammate: null }).input, signup)
				.capNeedsTeammate,
		).toBe(false);
	});

	test("signals end 30 days after signup", () => {
		const late = recorded(30 * 24, { hasTeammate: false });
		expect(behaviourSignals(late.input, "2026-12-10T10:00:00Z")).toEqual({
			capNeedsFirstViewer: false,
			capNeedsTeammate: false,
			capFirstViewerCapId: "",
		});
	});

	test("signals reach the Loops payload for free users in the window", () => {
		const update = lifecycleUpdate(
			recorded(49, { hasTeammate: false }),
			remote(),
			config,
			customerCopy,
		);
		expect(update).toMatchObject({
			capNeedsFirstViewer: true,
			capNeedsTeammate: true,
			capFirstViewerCapId: "cap-latest",
		});
	});

	test("work email detection skips personal mail providers", () => {
		expect(isWorkEmail("someone@example-company.com")).toBe(true);
		expect(isWorkEmail("someone@gmail.com")).toBe(false);
		expect(isWorkEmail("Someone@Outlook.com")).toBe(false);
		expect(isWorkEmail("not-an-email")).toBe(false);
	});

	test("work email detection skips relay, alias and regional providers", () => {
		for (const domain of [
			"passmail.net",
			"passmail.com",
			"passinbox.com",
			"simplelogin.com",
			"aleeas.com",
			"mozmail.com",
			"yopmail.com",
			"mailshan.com",
			"foxmail.com",
			"yahoo.co.id",
			"comcast.net",
		]) {
			expect(isWorkEmail(`someone@${domain}`)).toBe(false);
		}
		expect(isWorkEmail("someone@harvard.edu")).toBe(true);
	});

	test("the latest video key keeps the id after its sortable timestamp", () => {
		expect(latestVideoId("20261210110000abc123")).toBe("abc123");
		expect(latestVideoId(null)).toBeNull();
		expect(latestVideoId("20261210110000")).toBeNull();
	});
});

describe("behaviour configuration", () => {
	const base = {
		LOOPS_MAILING_LIST_ID: "test-list",
		LOOPS_ENROLLMENT_AFTER: "2026-09-11",
		LOOPS_SYNC_MODE: "production",
	};
	test("defaults off", () => {
		const parsed = loopsRuntimeConfig(base);
		expect(parsed.behaviourExperimentAfter).toBeUndefined();
		expect(parsed.behaviourExperimentEnrollmentEnabled).toBe(false);
	});
	test("enabling requires a valid start date after the activation rollout", () => {
		expect(() =>
			loopsRuntimeConfig({
				...base,
				LOOPS_BEHAVIOUR_EXPERIMENT_ENABLED: "true",
			}),
		).toThrow("requires a start date");
		expect(() =>
			loopsRuntimeConfig({
				...base,
				LOOPS_BEHAVIOUR_EXPERIMENT_AFTER: "not a date",
			}),
		).toThrow("Invalid behaviour experiment date");
		expect(() =>
			loopsRuntimeConfig({
				...base,
				LOOPS_BEHAVIOUR_EXPERIMENT_AFTER: "2026-09-01T00:00:00Z",
			}),
		).toThrow("predates");
		const parsed = loopsRuntimeConfig({
			...base,
			LOOPS_BEHAVIOUR_EXPERIMENT_AFTER: "2026-12-10T00:00:00Z",
			LOOPS_BEHAVIOUR_EXPERIMENT_ENABLED: "true",
		});
		expect(parsed.behaviourExperimentAfter?.toISOString()).toBe(
			"2026-12-10T00:00:00.000Z",
		);
		expect(parsed.behaviourExperimentEnrollmentEnabled).toBe(true);
	});
});
