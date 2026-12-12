import type {
	Connection,
	ResultSetHeader,
	RowDataPacket,
} from "mysql2/promise";
import { completedVideo } from "./activation";
import { inFreeExperiment, payerVariant } from "./experiment";
import { isoDate } from "./profile";
import { placeholders } from "./sql";

const day = 24 * 60 * 60_000;
export const payerWindow = 30 * day;
export const firstRecordingDelay = 3 * day;
export const helpOfferDelay = 21 * day;
export const lowUsageRecordings = 3;
export const renewalNotice = 7 * day;
export const idleBeforeRenewal = 21 * day;
export const payerUsageLookback = 60 * day;

export type PayerCache = {
	userId: string;
	revision: number;
	payerSubscriptionId?: string | null;
	payerPaidAt?: string | null;
	payerRenewsAt?: string | null;
	payerRevision?: number | null;
};

export type PayerUser = {
	stripeSubscriptionId?: string | null;
	stripeSubscriptionStatus: string | null;
	thirdPartyStripeSubscriptionId: string | null;
};

export type PayerState =
	| { status: "stale"; subscriptionId: string }
	| {
			status: "fresh";
			paidAt: string;
			renewsAt: string | null;
			recordingsSincePaid: number;
			viewedSincePaid: number;
			lastRecordingAt: string | null;
	  };

export type PayerPeriod = { paidAt: Date | null; renewsAt: Date | null };

export const payerFlags = [
	"capPayerWelcome",
	"capPayerNeedsRecording",
	"capPayerFirstViewed",
	"capPayerNeedsHelp",
	"capPayerAtRisk",
] as const;

export type PayerFlags = Record<(typeof payerFlags)[number], boolean>;

export function directSubscriptionId(user: PayerUser) {
	return user.stripeSubscriptionStatus === "active" &&
		!user.thirdPartyStripeSubscriptionId &&
		user.stripeSubscriptionId
		? user.stripeSubscriptionId
		: null;
}

export function payerCacheFresh(
	cache: PayerCache | undefined,
	subscriptionId: string,
	now: Date,
) {
	return Boolean(
		cache &&
			cache.payerSubscriptionId === subscriptionId &&
			cache.payerRevision === cache.revision &&
			!(
				cache.payerRenewsAt &&
				Date.parse(isoDate(cache.payerRenewsAt)) <= now.getTime()
			),
	);
}

const paidSince = (users: number) =>
	`CASE v.ownerId ${Array.from({ length: users }, () => "WHEN ? THEN ?").join(" ")} END`;

const recentRecording = `v.isScreenshot = 0 AND v.isNote = 0 AND v.createdAt >= ? AND ${completedVideo}`;

// Only the owner and updatedAt bounds sit in WHERE, so the owner_updated_id_idx
// range is the only usable plan. With the screenshot and createdAt filters
// there, the optimizer could pick screenshot_transcription_created_idx and scan
// every recent video on the platform.
export const batchPayerUsageQuery = (users: number) => `
	SELECT v.ownerId AS userId,
		MAX(CASE WHEN ${recentRecording} THEN v.createdAt END) AS lastRecordingAt,
		SUM(${recentRecording} AND v.createdAt >= ${paidSince(users)}) AS recordingsSincePaid,
		SUM(${recentRecording} AND v.createdAt >= ${paidSince(users)} AND v.firstViewEmailSentAt IS NOT NULL) AS viewedSincePaid
	FROM videos v
	LEFT JOIN video_uploads u ON u.video_id = v.id
	LEFT JOIN video_processing_jobs j ON j.video_id = v.id
	WHERE v.ownerId IN (${placeholders(users)})
		AND v.updatedAt >= ?
	GROUP BY v.ownerId
`;

export const payerUsageValues = (
	owners: { id: string; paidAt: Date }[],
	lookback: Date,
) => {
	const pairs = owners.flatMap(({ id, paidAt }) => [id, paidAt]);
	return [
		lookback,
		lookback,
		...pairs,
		lookback,
		...pairs,
		...owners.map(({ id }) => id),
		lookback,
	];
};

type PayerUsage = {
	userId: string;
	lastRecordingAt: string | null;
	recordingsSincePaid: number | string | null;
	viewedSincePaid: number | string | null;
};

const idKey = (id: string) => id.toLowerCase();

export async function readPayerStates(
	database: Pick<Connection, "execute">,
	users: (PayerUser & { id: string })[],
	jobs: PayerCache[],
	now: Date,
) {
	const caches = new Map(jobs.map((job) => [idKey(job.userId), job]));
	const states = new Map<string, PayerState>();
	const fresh: { id: string; paidAt: string }[] = [];
	for (const user of users) {
		const subscriptionId = directSubscriptionId(user);
		if (!subscriptionId) continue;
		const cache = caches.get(idKey(user.id));
		if (!payerCacheFresh(cache, subscriptionId, now)) {
			states.set(idKey(user.id), { status: "stale", subscriptionId });
			continue;
		}
		if (cache?.payerPaidAt)
			fresh.push({ id: user.id, paidAt: isoDate(cache.payerPaidAt) });
	}
	if (!fresh.length) return states;
	const [rows] = await database.execute<(RowDataPacket & PayerUsage)[]>(
		batchPayerUsageQuery(fresh.length),
		payerUsageValues(
			fresh.map(({ id, paidAt }) => ({ id, paidAt: new Date(paidAt) })),
			new Date(now.getTime() - payerUsageLookback),
		),
	);
	const usage = new Map(rows.map((row) => [idKey(row.userId), row]));
	for (const { id, paidAt } of fresh) {
		const cache = caches.get(idKey(id));
		const row = usage.get(idKey(id));
		states.set(idKey(id), {
			status: "fresh",
			paidAt,
			renewsAt: cache?.payerRenewsAt ? isoDate(cache.payerRenewsAt) : null,
			recordingsSincePaid: Number(row?.recordingsSincePaid ?? 0),
			viewedSincePaid: Number(row?.viewedSincePaid ?? 0),
			lastRecordingAt: row?.lastRecordingAt
				? isoDate(row.lastRecordingAt)
				: null,
		});
	}
	return states;
}

type SubscriptionPeriod = {
	status: string;
	start_date: number;
	current_period_end: number;
	cancel_at_period_end: boolean;
	cancel_at: number | null;
};

export function payerPeriod(
	subscription: SubscriptionPeriod,
	now: Date,
): PayerPeriod {
	const renewsAt = new Date(subscription.current_period_end * 1000);
	return {
		paidAt: new Date(subscription.start_date * 1000),
		renewsAt:
			subscription.status === "active" &&
			!subscription.cancel_at_period_end &&
			!subscription.cancel_at &&
			renewsAt.getTime() > now.getTime()
				? renewsAt
				: null,
	};
}

export async function fetchPayerPeriod(
	retrieve: (subscriptionId: string) => Promise<SubscriptionPeriod>,
	subscriptionId: string,
	now: Date,
): Promise<PayerPeriod> {
	try {
		return payerPeriod(await retrieve(subscriptionId), now);
	} catch (error) {
		if (
			error &&
			typeof error === "object" &&
			"code" in error &&
			error.code === "resource_missing"
		)
			return { paidAt: null, renewsAt: null };
		throw new Error("payer_period_unavailable");
	}
}

export async function storePayerPeriod(
	database: Pick<Connection, "execute">,
	job: Pick<PayerCache, "userId" | "revision">,
	token: string,
	subscriptionId: string,
	period: PayerPeriod,
) {
	const [result] = await database.execute<ResultSetHeader>(
		"UPDATE loops_sync_jobs SET payerSubscriptionId=?,payerPaidAt=?,payerRenewsAt=?,payerRevision=? WHERE userId=? AND leaseToken=?",
		[
			subscriptionId,
			period.paidAt,
			period.renewsAt,
			job.revision,
			job.userId,
			token,
		],
	);
	if (!result.affectedRows) throw new Error("lease_lost");
}

const calendarDay = (value: string | null) =>
	value ? isoDate(value).slice(0, 10) : "";

export function payerSignals(
	state: PayerState | undefined,
	userId: string,
	after: Date | undefined,
	now: Date,
) {
	if (state?.status !== "fresh") return null;
	const age = now.getTime() - Date.parse(state.paidAt);
	const arm = inFreeExperiment(state.paidAt, after)
		? payerVariant(userId)
		: null;
	const journey = arm === "journey" && age >= 0 && age < payerWindow;
	const renewsIn = state.renewsAt
		? Date.parse(state.renewsAt) - now.getTime()
		: Number.NaN;
	const idleFor = state.lastRecordingAt
		? now.getTime() - Date.parse(state.lastRecordingAt)
		: Number.POSITIVE_INFINITY;
	const flags: PayerFlags = {
		capPayerWelcome: journey,
		capPayerNeedsRecording:
			journey && age >= firstRecordingDelay && state.recordingsSincePaid === 0,
		capPayerFirstViewed: journey && state.viewedSincePaid > 0,
		capPayerNeedsHelp:
			journey &&
			age >= helpOfferDelay &&
			state.recordingsSincePaid < lowUsageRecordings,
		capPayerAtRisk:
			age >= payerWindow &&
			renewsIn > 0 &&
			renewsIn <= renewalNotice &&
			idleFor >= idleBeforeRenewal,
	};
	return {
		arm,
		attributes: {
			capPaidAt: state.paidAt,
			capRenewsAt: calendarDay(state.renewsAt),
			capLastRecordingAt: calendarDay(state.lastRecordingAt),
			...(age < payerWindow
				? {
						capRecordingsSincePaid: state.recordingsSincePaid,
						capViewedSincePaid: state.viewedSincePaid,
					}
				: {}),
		},
		flags,
	};
}
