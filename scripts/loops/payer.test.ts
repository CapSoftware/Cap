import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import mysql, { type Connection } from "mysql2/promise";
import Stripe from "stripe";
import { customerCopy } from "../../packages/database/loops/customer-copy";
import {
	payerExperiment,
	payerVariant,
} from "../../packages/database/loops/experiment";
import {
	type LifecycleContact,
	type LoopsRuntimeConfig,
	lifecycleUpdate,
	nextProfileCheck,
} from "../../packages/database/loops/lifecycle";
import {
	fetchPayerPeriod,
	type PayerCache,
	type PayerState,
	payerCacheFresh,
	payerFlags,
	payerPeriod,
	payerSignals,
	readPayerStates,
} from "../../packages/database/loops/payer";
import {
	type LoopsProfileSource,
	readLoopsProfile,
	readLoopsProfiles,
} from "../../packages/database/loops/sources";
import { loopsRuntimeConfig } from "../../packages/database/loops/worker";

const email = "owner@example.com";
const launch = new Date("2026-12-10T00:00:00Z");
const paidAt = "2026-12-12T10:00:00.000Z";
const day = 24 * 60 * 60_000;
const at = (days: number) => new Date(Date.parse(paidAt) + days * day);
const config: LoopsRuntimeConfig = {
	listId: "test-list",
	enrollmentAfter: new Date("2026-09-11T00:00:00Z"),
	enrollmentEnabled: true,
	allowedEmails: new Set([email]),
	payerJourneyAfter: launch,
	payerJourneyEnabled: true,
};
const ids = Array.from({ length: 200 }, (_, index) => `payer-${index}`);
const journeyId = ids.find((id) => payerVariant(id) === "journey") ?? "";
const holdoutId = ids.find((id) => payerVariant(id) === "holdout") ?? "";

const usage = (patch: Partial<Extract<PayerState, { status: "fresh" }>> = {}) =>
	({
		status: "fresh",
		paidAt,
		renewsAt: at(30).toISOString(),
		recordingsSincePaid: 0,
		viewedSincePaid: 0,
		lastRecordingAt: null,
		...patch,
	}) satisfies PayerState;

function source(
	userId: string,
	payer: PayerState | undefined,
	now: Date,
	patch: Partial<LoopsProfileSource["input"]["user"]> = {},
): LoopsProfileSource {
	return {
		input: {
			source: { email },
			user: {
				id: userId,
				email,
				name: "Sam",
				lastName: null,
				stripeSubscriptionStatus: "active",
				thirdPartyStripeSubscriptionId: null,
				created_at: "2026-11-01T10:00:00Z",
				defaultOrgId: "personal-org",
				marketingOrigin: "independent",
				...patch,
			},
			memberships: [],
			licenses: [],
			invited: false,
			sso: false,
			hasVideo: false,
			hasSharedVideo: false,
			now,
		},
		signedUp: true,
		pendingInvite: false,
		stripeCustomerId: "cus_test",
		...(payer ? { payer } : {}),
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

const flags = (userId: string, state: PayerState, now: Date) =>
	payerSignals(state, userId, launch, now)?.flags;

describe("payer experiment assignment", () => {
	test("one in ten new payers is held out, deterministically", () => {
		const sample = Array.from(
			{ length: 20_000 },
			(_, index) => `user-${index}`,
		);
		const holdout = sample.filter((id) => payerVariant(id) === "holdout");
		expect(holdout.length / sample.length).toBeGreaterThan(0.09);
		expect(holdout.length / sample.length).toBeLessThan(0.11);
		expect(payerVariant("same-user")).toBe(payerVariant("same-user"));
	});

	test("new payers are assigned once and keep their arm", () => {
		for (const userId of [journeyId, holdoutId]) {
			const first = lifecycleUpdate(
				source(userId, usage(), at(0)),
				remote(),
				config,
				customerCopy,
			);
			expect(first).toMatchObject({
				capPayerExperiment: payerExperiment,
				capPayerVariant: payerVariant(userId),
				capPayerAssignedAt: at(0).toISOString(),
			});
			const later = lifecycleUpdate(
				source(userId, usage(), at(5)),
				remote(first),
				config,
				customerCopy,
			);
			expect(later).not.toHaveProperty("capPayerAssignedAt");
			expect(later).not.toHaveProperty("capPayerExperiment");
		}
	});

	test("payers from before the start date are never assigned", () => {
		const earlier = usage({ paidAt: "2026-12-09T10:00:00.000Z" });
		const update = lifecycleUpdate(
			source(journeyId, earlier, at(0)),
			remote(),
			config,
			customerCopy,
		);
		expect(update).not.toHaveProperty("capPayerExperiment");
		expect(update.capPayerWelcome).toBe(false);
	});

	test("unsubscribed payers are not assigned and get no flags", () => {
		for (const contact of [
			remote({ subscribed: false }),
			remote({ mailingLists: {} }),
			remote({ capConsent: "suppressed" }),
		]) {
			const update = lifecycleUpdate(
				source(journeyId, usage(), at(4)),
				contact,
				config,
				customerCopy,
			);
			expect(update).not.toHaveProperty("capPayerExperiment");
			for (const flag of payerFlags) expect(update[flag]).toBe(false);
		}
	});

	test("journey payers skip the generic customer drip, the holdout keeps it", () => {
		const signup = { created_at: "2026-12-11T10:00:00Z" };
		const journey = lifecycleUpdate(
			source(journeyId, usage(), at(0), signup),
			remote(),
			config,
			customerCopy,
		);
		expect(journey.capLifecycleStage).toBe("customer-journey");
		const holdout = lifecycleUpdate(
			source(holdoutId, usage(), at(0), signup),
			remote(),
			config,
			customerCopy,
		);
		expect(holdout.capLifecycleStage).toBe("customer");
		const switchedOff = lifecycleUpdate(
			source(journeyId, usage(), at(2), signup),
			remote(journey),
			{ ...config, payerJourneyEnabled: false },
			customerCopy,
		);
		expect(switchedOff.capLifecycleStage).toBe("customer-journey");
	});

	test("a malformed arm stops the sync", () => {
		expect(() =>
			lifecycleUpdate(
				source(journeyId, usage(), at(1)),
				remote({
					capPayerExperiment: payerExperiment,
					capPayerVariant: "other",
					capPayerAssignedAt: paidAt,
				}),
				config,
				customerCopy,
			),
		).toThrow("invalid_payer_experiment_assignment");
	});
});

describe("payer journey signals", () => {
	test("welcome is on for the first 30 days of the journey arm only", () => {
		expect(flags(journeyId, usage(), at(0))?.capPayerWelcome).toBe(true);
		expect(flags(journeyId, usage(), at(29.9))?.capPayerWelcome).toBe(true);
		expect(flags(journeyId, usage(), at(30))?.capPayerWelcome).toBe(false);
		expect(flags(holdoutId, usage(), at(0))?.capPayerWelcome).toBe(false);
	});

	test("no recording after three days asks for the first one", () => {
		expect(flags(journeyId, usage(), at(2.9))?.capPayerNeedsRecording).toBe(
			false,
		);
		expect(flags(journeyId, usage(), at(3))?.capPayerNeedsRecording).toBe(true);
		expect(
			flags(journeyId, usage({ recordingsSincePaid: 1 }), at(3))
				?.capPayerNeedsRecording,
		).toBe(false);
	});

	test("the first outside view since paying turns on the views note", () => {
		expect(flags(journeyId, usage(), at(1))?.capPayerFirstViewed).toBe(false);
		expect(
			flags(
				journeyId,
				usage({ recordingsSincePaid: 1, viewedSincePaid: 1 }),
				at(1),
			)?.capPayerFirstViewed,
		).toBe(true);
	});

	test("low usage at day 21 offers help", () => {
		const low = usage({ recordingsSincePaid: 2 });
		expect(flags(journeyId, low, at(20.9))?.capPayerNeedsHelp).toBe(false);
		expect(flags(journeyId, low, at(21))?.capPayerNeedsHelp).toBe(true);
		expect(
			flags(journeyId, usage({ recordingsSincePaid: 3 }), at(21))
				?.capPayerNeedsHelp,
		).toBe(false);
	});

	test("the holdout gets no flags at any point in the first month", () => {
		for (const days of [0, 3, 10, 21, 25, 29])
			for (const flag of payerFlags)
				expect(
					flags(
						holdoutId,
						usage({ renewsAt: at(30).toISOString() }),
						at(days),
					)?.[flag],
				).toBe(false);
	});

	test("usage counts are exposed only during the first month", () => {
		const early = payerSignals(
			usage({ recordingsSincePaid: 2, viewedSincePaid: 1 }),
			journeyId,
			launch,
			at(4),
		);
		expect(early?.attributes).toEqual({
			capPaidAt: paidAt,
			capRenewsAt: "2027-01-11",
			capLastRecordingAt: "",
			capRecordingsSincePaid: 2,
			capViewedSincePaid: 1,
		});
		const later = payerSignals(usage(), journeyId, launch, at(31));
		expect(later?.attributes).not.toHaveProperty("capRecordingsSincePaid");
	});
});

describe("at-risk renewal nudge", () => {
	const longTerm = (
		patch: Partial<Extract<PayerState, { status: "fresh" }>> = {},
	) =>
		usage({
			paidAt: "2025-06-01T10:00:00.000Z",
			renewsAt: "2026-12-20T10:00:00.000Z",
			lastRecordingAt: "2026-11-20T10:00:00.000Z",
			...patch,
		});
	const now = new Date("2026-12-14T10:00:00Z");

	test("idle 21 days with renewal inside a week turns on, for any tenure and either arm", () => {
		for (const userId of [journeyId, holdoutId])
			expect(flags(userId, longTerm(), now)?.capPayerAtRisk).toBe(true);
		expect(
			flags(journeyId, longTerm({ lastRecordingAt: null }), now)
				?.capPayerAtRisk,
		).toBe(true);
	});

	test("a recent recording, a distant renewal or a cancelled renewal keeps it off", () => {
		expect(
			flags(
				journeyId,
				longTerm({ lastRecordingAt: "2026-11-24T10:00:00.000Z" }),
				now,
			)?.capPayerAtRisk,
		).toBe(false);
		expect(
			flags(journeyId, longTerm({ renewsAt: "2026-12-22T10:00:00.000Z" }), now)
				?.capPayerAtRisk,
		).toBe(false);
		expect(
			flags(journeyId, longTerm({ renewsAt: null }), now)?.capPayerAtRisk,
		).toBe(false);
	});

	test("first-month payers are left to the journey", () => {
		expect(
			flags(journeyId, usage({ renewsAt: at(30).toISOString() }), at(25))
				?.capPayerAtRisk,
		).toBe(false);
		expect(
			flags(holdoutId, usage({ renewsAt: at(30).toISOString() }), at(25))
				?.capPayerAtRisk,
		).toBe(false);
	});

	test("it turns off once the renewal passes, so each cycle sends at most once", () => {
		expect(
			flags(journeyId, longTerm(), new Date("2026-12-20T10:00:00Z"))
				?.capPayerAtRisk,
		).toBe(false);
	});
});

describe("payer properties in the Loops payload", () => {
	test("switched off, payloads are unchanged", () => {
		const off = { ...config, payerJourneyEnabled: false };
		const withPayer = lifecycleUpdate(
			source(journeyId, usage(), at(4)),
			remote(),
			off,
			customerCopy,
		);
		const without = lifecycleUpdate(
			source(journeyId, undefined, at(4)),
			remote(),
			off,
			customerCopy,
		);
		expect(withPayer).toEqual(without);
		expect(Object.keys(withPayer).some((key) => key.includes("Payer"))).toBe(
			false,
		);
	});

	test("non-payers get nothing, and lapsed payers have their flags cleared", () => {
		const free = lifecycleUpdate(
			source(journeyId, undefined, at(4), { stripeSubscriptionStatus: null }),
			remote(),
			config,
			customerCopy,
		);
		expect(Object.keys(free).some((key) => key.includes("Payer"))).toBe(false);
		const lapsed = lifecycleUpdate(
			source(journeyId, undefined, at(4), {
				stripeSubscriptionStatus: "canceled",
			}),
			remote({ capPayerWelcome: true }),
			config,
			customerCopy,
		);
		for (const flag of payerFlags) expect(lapsed[flag]).toBe(false);
	});

	test("teammates on someone else's plan never get payer emails", () => {
		const update = lifecycleUpdate(
			source(journeyId, usage(), at(4), {
				thirdPartyStripeSubscriptionId: "sub_partner",
			}),
			remote(),
			config,
			customerCopy,
		);
		for (const flag of payerFlags) expect(update[flag]).toBe(false);
		expect(update).not.toHaveProperty("capPayerExperiment");
	});

	test("new payers are rechecked hourly during the first month", () => {
		const profile = { capSignupAt: "2025-01-01T00:00:00.000Z" };
		const hour = 60 * 60_000;
		expect(
			nextProfileCheck(profile, at(4), usage()).getTime() - at(4).getTime(),
		).toBe(hour);
		expect(
			nextProfileCheck(profile, at(31), usage()).getTime() - at(31).getTime(),
		).toBe(24 * hour);
		expect(nextProfileCheck(profile, at(4)).getTime() - at(4).getTime()).toBe(
			24 * hour,
		);
	});
});

describe("payer periods", () => {
	const now = new Date("2026-12-14T10:00:00Z");
	const subscription = {
		status: "active",
		start_date: Date.parse(paidAt) / 1000,
		current_period_end: Date.parse("2027-01-12T10:00:00Z") / 1000,
		cancel_at_period_end: false,
		cancel_at: null,
	};

	test("maps the subscription start and the next renewal", () => {
		expect(payerPeriod(subscription, now)).toEqual({
			paidAt: new Date(paidAt),
			renewsAt: new Date("2027-01-12T10:00:00Z"),
		});
	});

	test("a scheduled cancellation or a lapsed period has no renewal", () => {
		for (const patch of [
			{ cancel_at_period_end: true },
			{ cancel_at: subscription.current_period_end },
			{ status: "past_due" },
			{ current_period_end: Date.parse("2026-12-01T00:00:00Z") / 1000 },
		])
			expect(
				payerPeriod({ ...subscription, ...patch }, now).renewsAt,
			).toBeNull();
	});

	test("the Stripe client's answers map to a period, an empty period or a retry", async () => {
		const server = Bun.serve({
			port: 0,
			hostname: "127.0.0.1",
			fetch(request) {
				const id = new URL(request.url).pathname.split("/").pop();
				if (id === "sub_live")
					return Response.json({
						id,
						object: "subscription",
						...subscription,
					});
				if (id === "sub_gone")
					return Response.json(
						{
							error: {
								type: "invalid_request_error",
								code: "resource_missing",
								message: "No such subscription",
							},
						},
						{ status: 404 },
					);
				return Response.json(
					{ error: { type: "api_error", message: "Unavailable" } },
					{ status: 500 },
				);
			},
		});
		try {
			const client = new Stripe("sk_test_local", {
				apiVersion: "2023-10-16",
				host: "127.0.0.1",
				port: server.port,
				protocol: "http",
				maxNetworkRetries: 0,
			});
			const retrieve = (id: string) => client.subscriptions.retrieve(id);
			await expect(
				fetchPayerPeriod(retrieve, "sub_live", now),
			).resolves.toEqual({
				paidAt: new Date(paidAt),
				renewsAt: new Date("2027-01-12T10:00:00Z"),
			});
			await expect(
				fetchPayerPeriod(retrieve, "sub_gone", now),
			).resolves.toEqual({ paidAt: null, renewsAt: null });
			await expect(fetchPayerPeriod(retrieve, "sub_down", now)).rejects.toThrow(
				"payer_period_unavailable",
			);
		} finally {
			server.stop(true);
		}
	});

	test("the cache goes stale on a new revision, a new subscription or a passed renewal", () => {
		const cache: PayerCache = {
			userId: "u",
			revision: 2,
			payerSubscriptionId: "sub_test",
			payerPaidAt: "2026-12-12 10:00:00",
			payerRenewsAt: "2027-01-12 10:00:00",
			payerRevision: 2,
		};
		expect(payerCacheFresh(cache, "sub_test", now)).toBe(true);
		expect(payerCacheFresh({ ...cache, revision: 3 }, "sub_test", now)).toBe(
			false,
		);
		expect(payerCacheFresh(cache, "sub_other", now)).toBe(false);
		expect(
			payerCacheFresh(cache, "sub_test", new Date("2027-01-12T10:00:00Z")),
		).toBe(false);
		expect(payerCacheFresh(undefined, "sub_test", now)).toBe(false);
	});
});

describe("payer configuration", () => {
	const env = {
		LOOPS_MAILING_LIST_ID: "list",
		LOOPS_ENROLLMENT_AFTER: "2026-09-11T00:00:00Z",
		LOOPS_SYNC_MODE: "production",
	};

	test("defaults off", () => {
		expect(loopsRuntimeConfig(env)).toMatchObject({
			payerJourneyEnabled: false,
			payerJourneyAfter: undefined,
		});
	});

	test("enabling requires a valid start date", () => {
		expect(() =>
			loopsRuntimeConfig({ ...env, LOOPS_PAYER_JOURNEY_ENABLED: "true" }),
		).toThrow("Enabled payer journey requires a start date");
		expect(() =>
			loopsRuntimeConfig({ ...env, LOOPS_PAYER_JOURNEY_AFTER: "soon" }),
		).toThrow("Invalid payer journey date");
		expect(
			loopsRuntimeConfig({
				...env,
				LOOPS_PAYER_JOURNEY_ENABLED: "true",
				LOOPS_PAYER_JOURNEY_AFTER: "2026-12-10T00:00:00Z",
			}),
		).toMatchObject({ payerJourneyEnabled: true, payerJourneyAfter: launch });
	});
});

const url = process.env.LOOPS_ACTIVATION_READONLY_TEST_URL;

type Row = (string | null)[];

function fixtureRows(columns: string[], rows: Row[]) {
	return rows
		.map(
			() =>
				`SELECT ${columns
					.map(
						(column) =>
							`CAST(? AS CHAR CHARACTER SET utf8mb4) COLLATE utf8mb4_0900_ai_ci AS ${column}`,
					)
					.join(",")}`,
		)
		.join(" UNION ALL ");
}

const userColumns = [
	"id",
	"email",
	"name",
	"lastName",
	"emailVerified",
	"stripeCustomerId",
	"stripeSubscriptionId",
	"stripeSubscriptionStatus",
	"thirdPartyStripeSubscriptionId",
	"inviteQuota",
	"created_at",
	"defaultOrgId",
	"marketingOrigin",
];
const payerUser = (id: string, subscription: string | null, status: string) => [
	id,
	`${id.toLowerCase()}@example.com`,
	"Pat",
	null,
	"2026-06-01 10:00:00",
	`cus_${id}`,
	subscription,
	status,
	null,
	"1",
	"2026-06-01 10:00:00",
	null,
	"independent",
];
const video = (
	id: string,
	ownerId: string,
	createdAt: string,
	options: {
		viewed?: boolean;
		screenshot?: boolean;
		note?: boolean;
		updatedAt?: string;
		unfinished?: boolean;
	} = {},
) => [
	id,
	ownerId,
	options.screenshot ? "1" : "0",
	options.note ? "1" : "0",
	options.unfinished ? "0" : "30",
	options.unfinished
		? '{"type":"webMP4"}'
		: '{"type":"desktopMP4","outputKey":"k"}',
	options.unfinished ? null : "COMPLETE",
	createdAt,
	options.updatedAt ?? createdAt,
	options.viewed ? "2026-12-13 12:00:00" : null,
	"1",
];

const tables: Record<string, [string[], Row[]]> = {
	users: [
		userColumns,
		[
			payerUser("fresh", "sub_fresh", "active"),
			payerUser("Mixed", "sub_mixed", "active"),
			payerUser("stale", "sub_stale", "active"),
			payerUser("cancelled", "sub_cancelled", "canceled"),
		],
	],
	accounts: [["userId", "provider"], [["fresh", "google"]]],
	organization_invites: [
		["invitedEmail", "status", "organizationId"],
		[["nobody@example.com", "pending", "org"]],
	],
	organization_members: [
		["userId", "organizationId", "hasProSeat"],
		[["fresh", "org-fresh", "0"]],
	],
	organizations: [
		["id", "ownerId", "tombstoneAt", "workosConnectionId", "createdAt"],
		[["org-fresh", "fresh", null, null, "2026-06-01 10:00:00"]],
	],
	videos: [
		[
			"id",
			"ownerId",
			"isScreenshot",
			"isNote",
			"duration",
			"source",
			"jobStatus",
			"createdAt",
			"updatedAt",
			"firstViewEmailSentAt",
			"public",
		],
		[
			video("before-payment", "fresh", "2026-12-01 10:00:00"),
			video("after-viewed", "fresh", "2026-12-13 10:00:00", { viewed: true }),
			video("after-quiet", "fresh", "2026-12-14 10:00:00"),
			video("after-shot", "fresh", "2026-12-15 10:00:00", {
				screenshot: true,
			}),
			video("after-note", "fresh", "2026-12-15 09:00:00", { note: true }),
			video("ancient", "fresh", "2026-01-01 10:00:00", {
				updatedAt: "2026-12-14 09:00:00",
			}),
			video("mixed-case", "MIXED", "2026-12-14 08:00:00"),
			video("still-uploading", "fresh", "2026-12-15 11:00:00"),
			video("never-finished", "fresh", "2026-12-15 12:00:00", {
				unfinished: true,
			}),
		],
	],
	video_uploads: [["video_id"], [["still-uploading"]]],
	video_processing_jobs: [["video_id", "state"], [["none", "verified"]]],
	user: [["id", "email"], [["license-none", "nobody@example.com"]]],
	commercialLicenses: [
		["userId", "subscriptionActive", "nextRenewalDate"],
		[["license-none", "0", null]],
	],
	selfHostedLicenses: [
		["userId", "subscriptionActive", "nextRenewalDate"],
		[["license-none", "0", null]],
	],
};

const cte = `WITH ${Object.entries(tables)
	.map(
		([name, [columns, rows]]) => `${name} AS (${fixtureRows(columns, rows)})`,
	)
	.join(", ")}`;
const cteValues = Object.values(tables).flatMap(([, rows]) => rows.flat());

const cache = (
	userId: string,
	subscription: string,
	patch: Partial<PayerCache> = {},
): PayerCache => ({
	userId,
	revision: 1,
	payerSubscriptionId: subscription,
	payerPaidAt: "2026-12-12 10:00:00",
	payerRenewsAt: "2027-01-12 10:00:00",
	payerRevision: 1,
	...patch,
});

describe.skipIf(!url)("payer usage reads", () => {
	let database: Connection;
	let fixtures: Connection;
	const statements: string[] = [];
	const now = new Date("2026-12-16T10:00:00Z");
	const jobs = [
		cache("fresh", "sub_fresh"),
		cache("mixed", "sub_mixed"),
		cache("stale", "sub_stale", { revision: 2 }),
		cache("cancelled", "sub_cancelled"),
	];
	beforeAll(async () => {
		if (!url) throw new Error("Missing read-only test connection");
		database = await mysql.createConnection({
			uri: url,
			dateStrings: true,
			timezone: "Z",
		});
		fixtures = {
			execute: (sql: string, values: unknown[]) => {
				statements.push(sql);
				return database.query(`${cte} ${sql}`, [...cteValues, ...values]);
			},
		} as unknown as Connection;
	});
	afterAll(async () => {
		await database?.end();
	});

	test("counts finished recordings and outside views since payment from recent rows", async () => {
		const states = await readPayerStates(
			fixtures,
			tables.users[1].map((row) => ({
				id: row[0] ?? "",
				stripeSubscriptionId: row[6],
				stripeSubscriptionStatus: row[7],
				thirdPartyStripeSubscriptionId: row[8],
			})),
			jobs,
			now,
		);
		expect(states.get("fresh")).toEqual({
			status: "fresh",
			paidAt: "2026-12-12T10:00:00.000Z",
			renewsAt: "2027-01-12T10:00:00.000Z",
			recordingsSincePaid: 2,
			viewedSincePaid: 1,
			lastRecordingAt: "2026-12-14T10:00:00.000Z",
		});
		expect(states.get("mixed")).toMatchObject({
			status: "fresh",
			recordingsSincePaid: 1,
			lastRecordingAt: "2026-12-14T08:00:00.000Z",
		});
		expect(states.get("stale")).toEqual({
			status: "stale",
			subscriptionId: "sub_stale",
		});
		expect(states.has("cancelled")).toBe(false);
	});

	test("batch and single reads agree, and the switch adds one statement only when needed", async () => {
		const requested = ["fresh", "Mixed", "stale", "cancelled"];
		const options = { payerJobs: jobs, now };
		const batch = await readLoopsProfiles(
			fixtures,
			fixtures,
			requested,
			options,
		);
		for (const userId of requested)
			expect(batch.get(userId)?.payer).toEqual(
				(await readLoopsProfile(fixtures, fixtures, userId, options))?.payer,
			);
		statements.length = 0;
		await readLoopsProfiles(fixtures, fixtures, requested);
		const off = statements.length;
		statements.length = 0;
		await readLoopsProfiles(fixtures, fixtures, requested, options);
		expect(statements.length).toBe(off + 1);
		statements.length = 0;
		await readLoopsProfiles(
			fixtures,
			fixtures,
			["stale", "cancelled"],
			options,
		);
		expect(statements.some((sql) => sql.includes("recordingsSincePaid"))).toBe(
			false,
		);
	});
});
