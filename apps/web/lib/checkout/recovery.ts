import { db } from "@cap/database";
import {
	checkoutRecoveryEmails,
	organizationMembers,
	users,
} from "@cap/database/schema";
import { serverEnv } from "@cap/env";
import { userIsPro } from "@cap/utils";
import { User } from "@cap/web-domain";
import { and, eq, lt } from "drizzle-orm";
import { customCheckoutEnabled } from "@/lib/checkout/enabled";
import { hasLiveProSubscription } from "@/lib/checkout/live-subscription";
import {
	type CheckoutEnvironment,
	type CheckoutPlan,
	checkoutPath,
	parseCheckoutSeats,
	planForPriceId,
} from "@/lib/checkout/plans";
import { checkoutStripe } from "@/lib/checkout/stripe";
import {
	unsubscribeOneClickUrl,
	unsubscribePageUrl,
} from "@/lib/email-unsubscribe";
import {
	type MarketingConsent,
	marketingConsent,
} from "@/lib/marketing-consent";
import { trackServerEvent } from "@/lib/server-analytics";

export const RECOVERY_COOLDOWN_MS = 30 * 24 * 60 * 60 * 1000;

export type ExpiredCheckoutSession = {
	id: string;
	mode?: string | null;
	status?: string | null;
	created: number;
	customer?: string | { id: string } | null;
	customer_email?: string | null;
	customer_details?: { email?: string | null } | null;
	metadata?: Record<string, string> | null;
};

export type RecoveryTarget = { plan: CheckoutPlan; seats: number };

export type RecoveryUser = {
	id: string;
	email: string;
	name: string | null;
	stripeCustomerId: string | null;
	stripeSubscriptionStatus: string | null;
	thirdPartyStripeSubscriptionId: string | null;
};

export type RecoverySkipReason =
	| "disabled"
	| "not_pro_checkout"
	| "no_user"
	| "pro"
	| "recently_sent"
	| "purchased_since"
	| "newer_checkout"
	| "no_consent"
	| "email_unavailable";

export type RecoveryOutcome =
	| { sent: true; userId: string; target: RecoveryTarget }
	| { sent: false; reason: RecoverySkipReason };

export type RecoveryEmail = {
	sessionId: string;
	user: RecoveryUser;
	target: RecoveryTarget;
	checkoutUrl: string;
	unsubscribeUrl: string;
	oneClickUnsubscribeUrl: string;
};

export type RecoveryDeps = {
	enabled: () => boolean;
	environment: CheckoutEnvironment;
	webUrl: string;
	now: () => Date;
	lineItems: (
		sessionId: string,
	) => Promise<{ priceId: string | null; quantity: number | null }[]>;
	findUser: (
		userId: string | null,
		email: string | null,
	) => Promise<RecoveryUser | null>;
	hasProSeat: (userId: string) => Promise<boolean>;
	lastSentAt: (userId: string) => Promise<Date | null>;
	laterCheckout: (
		buyer: { customerIds: string[]; emails: string[] },
		since: Date,
		sessionId: string,
	) => Promise<"purchased" | "newer" | null>;
	consent: (email: string) => Promise<MarketingConsent>;
	claim: (
		userId: string,
		sessionId: string,
		now: Date,
		cutoff: Date,
	) => Promise<boolean>;
	release: (userId: string, sessionId: string) => Promise<void>;
	send: (email: RecoveryEmail) => Promise<"sent" | "unavailable">;
	track: (email: RecoveryEmail) => void;
};

export const isRecoverableSession = (session: ExpiredCheckoutSession) =>
	session.mode === "subscription" &&
	session.status === "expired" &&
	!session.metadata?.type;

export const sessionUserId = (session: ExpiredCheckoutSession) =>
	session.metadata?.dubCustomerId || session.metadata?.userId || null;

export const sessionEmail = (session: ExpiredCheckoutSession) =>
	session.customer_details?.email?.trim() ||
	session.customer_email?.trim() ||
	null;

const customerIdOf = (customer: ExpiredCheckoutSession["customer"]) =>
	typeof customer === "string" ? customer : (customer?.id ?? null);

export const recoveryTarget = (
	items: { priceId: string | null; quantity: number | null }[],
	environment: CheckoutEnvironment,
): RecoveryTarget | null => {
	if (items.length !== 1) return null;
	const [item] = items;
	const plan = item ? planForPriceId(item.priceId, environment) : null;
	if (!item || !plan) return null;
	return { plan, seats: parseCheckoutSeats(item.quantity) };
};

export const recoveryCheckoutUrl = (webUrl: string, target: RecoveryTarget) =>
	`${webUrl}${checkoutPath({ ...target, source: "recovery_email" })}`;

export const firstName = (name: string | null) =>
	name?.trim().split(/\s+/)[0] || null;

export async function recoverExpiredCheckout(
	session: ExpiredCheckoutSession,
	deps: RecoveryDeps = liveRecoveryDeps(),
): Promise<RecoveryOutcome> {
	if (!deps.enabled()) return { sent: false, reason: "disabled" };
	if (!isRecoverableSession(session)) {
		return { sent: false, reason: "not_pro_checkout" };
	}

	const user = await deps.findUser(
		sessionUserId(session),
		sessionEmail(session),
	);
	if (!user) return { sent: false, reason: "no_user" };
	if (userIsPro(user) || (await deps.hasProSeat(user.id))) {
		return { sent: false, reason: "pro" };
	}

	const now = deps.now();
	const cutoff = new Date(now.getTime() - RECOVERY_COOLDOWN_MS);
	const lastSent = await deps.lastSentAt(user.id);
	if (lastSent && lastSent >= cutoff) {
		return { sent: false, reason: "recently_sent" };
	}

	const target = recoveryTarget(
		await deps.lineItems(session.id),
		deps.environment,
	);
	if (!target) return { sent: false, reason: "not_pro_checkout" };

	const unique = (values: (string | null | undefined)[]) => [
		...new Set(values.filter((value): value is string => Boolean(value))),
	];
	const later = await deps.laterCheckout(
		{
			customerIds: unique([
				customerIdOf(session.customer),
				user.stripeCustomerId,
			]),
			emails: unique([user.email, sessionEmail(session)]),
		},
		new Date(session.created * 1000),
		session.id,
	);
	if (later === "purchased") return { sent: false, reason: "purchased_since" };
	if (later === "newer") return { sent: false, reason: "newer_checkout" };

	if ((await deps.consent(user.email)) !== "subscribed") {
		return { sent: false, reason: "no_consent" };
	}

	if (!(await deps.claim(user.id, session.id, now, cutoff))) {
		return { sent: false, reason: "recently_sent" };
	}

	const email: RecoveryEmail = {
		sessionId: session.id,
		user,
		target,
		checkoutUrl: recoveryCheckoutUrl(deps.webUrl, target),
		unsubscribeUrl: unsubscribePageUrl(deps.webUrl, user.id),
		oneClickUnsubscribeUrl: unsubscribeOneClickUrl(deps.webUrl, user.id),
	};

	let delivery: "sent" | "unavailable";
	try {
		delivery = await deps.send(email);
	} catch (error) {
		await deps.release(user.id, session.id);
		throw error;
	}
	if (delivery === "unavailable") {
		await deps.release(user.id, session.id);
		return { sent: false, reason: "email_unavailable" };
	}

	deps.track(email);
	return { sent: true, userId: user.id, target };
}

export const isNewerSession = (
	other: { id: string; created: number },
	created: number,
	sessionId: string,
) =>
	other.created > created ||
	(other.created === created && other.id > sessionId);

const affectedRows = (result: unknown) => {
	const item = Array.isArray(result) ? result[0] : result;
	if (!item || typeof item !== "object" || !("affectedRows" in item)) return 0;
	return typeof item.affectedRows === "number" ? item.affectedRows : 0;
};

const recoveryUserColumns = {
	id: users.id,
	email: users.email,
	name: users.name,
	stripeCustomerId: users.stripeCustomerId,
	stripeSubscriptionStatus: users.stripeSubscriptionStatus,
	thirdPartyStripeSubscriptionId: users.thirdPartyStripeSubscriptionId,
};

async function findRecoveryUser(
	userId: string | null,
	email: string | null,
): Promise<RecoveryUser | null> {
	if (userId) {
		const [byId] = await db()
			.select(recoveryUserColumns)
			.from(users)
			.where(eq(users.id, User.UserId.make(userId)))
			.limit(1);
		if (byId) return byId;
	}
	if (email) {
		const [byEmail] = await db()
			.select(recoveryUserColumns)
			.from(users)
			.where(eq(users.email, email))
			.limit(1);
		if (byEmail) return byEmail;
	}
	return null;
}

async function sendRecoveryEmail(
	email: RecoveryEmail,
): Promise<"sent" | "unavailable"> {
	const [{ sendEmail }, { CheckoutRecovery, checkoutRecoverySubject }] =
		await Promise.all([
			import("@cap/database/emails/config"),
			import("@cap/database/emails/checkout-recovery"),
		]);
	const result = await sendEmail({
		email: email.user.email,
		subject: checkoutRecoverySubject,
		react: CheckoutRecovery({
			email: email.user.email,
			firstName: firstName(email.user.name),
			plan: email.target.plan,
			seats: email.target.seats,
			checkoutUrl: email.checkoutUrl,
			unsubscribeUrl: email.unsubscribeUrl,
		}),
		marketing: true,
		replyTo: "hello@cap.so",
		idempotencyKey: `checkout-recovery/${email.sessionId}`,
		headers: {
			"List-Unsubscribe": `<${email.oneClickUnsubscribeUrl}>`,
			"List-Unsubscribe-Post": "List-Unsubscribe=One-Click",
		},
	});
	if (!result || result.error?.name === "email_not_configured") {
		return "unavailable";
	}
	if (result.error) {
		throw new Error(`Checkout recovery email rejected: ${result.error.name}`);
	}
	return "sent";
}

export const liveRecoveryDeps = (): RecoveryDeps => ({
	enabled: () =>
		serverEnv().CHECKOUT_RECOVERY_EMAILS === true && customCheckoutEnabled(),
	environment:
		serverEnv().VERCEL_ENV === "production" ? "production" : "development",
	webUrl: serverEnv().WEB_URL,
	now: () => new Date(),
	lineItems: async (sessionId) => {
		const items = await checkoutStripe().checkout.sessions.listLineItems(
			sessionId,
			{ limit: 2 },
		);
		return items.data.map((item) => ({
			priceId: item.price?.id ?? null,
			quantity: item.quantity,
		}));
	},
	findUser: findRecoveryUser,
	hasProSeat: async (userId) => {
		const [seat] = await db()
			.select({ userId: organizationMembers.userId })
			.from(organizationMembers)
			.where(
				and(
					eq(organizationMembers.userId, User.UserId.make(userId)),
					eq(organizationMembers.hasProSeat, true),
				),
			)
			.limit(1);
		return Boolean(seat);
	},
	lastSentAt: async (userId) => {
		const [row] = await db()
			.select({ sentAt: checkoutRecoveryEmails.sentAt })
			.from(checkoutRecoveryEmails)
			.where(eq(checkoutRecoveryEmails.userId, User.UserId.make(userId)))
			.limit(1);
		return row?.sentAt ?? null;
	},
	laterCheckout: async ({ customerIds, emails }, since, sessionId) => {
		const sinceSeconds = Math.floor(since.getTime() / 1000);
		const created = { gte: sinceSeconds };
		const later = (sessions: {
			data: { id: string; created: number; status: string | null }[];
		}) =>
			sessions.data.filter((other) =>
				isNewerSession(other, sinceSeconds, sessionId),
			);
		const results = await Promise.all([
			...customerIds.map(async (customer) => {
				const [sessions, live] = await Promise.all([
					checkoutStripe().checkout.sessions.list({
						customer,
						created,
						limit: 3,
					}),
					hasLiveProSubscription(customer),
				]);
				return { others: later(sessions), live };
			}),
			...emails.map(async (email) => ({
				others: later(
					await checkoutStripe().checkout.sessions.list({
						customer_details: { email },
						created,
						limit: 3,
					}),
				),
				live: false,
			})),
		]);
		if (
			results.some(
				({ others, live }) =>
					live || others.some((other) => other.status === "complete"),
			)
		) {
			return "purchased";
		}
		return results.some(({ others }) => others.length > 0) ? "newer" : null;
	},
	consent: (email) => marketingConsent(email),
	claim: async (userId, sessionId, now, cutoff) => {
		const id = User.UserId.make(userId);
		const inserted = await db()
			.insert(checkoutRecoveryEmails)
			.ignore()
			.values({ userId: id, checkoutSessionId: sessionId, sentAt: now });
		if (affectedRows(inserted) > 0) return true;
		const reclaimed = await db()
			.update(checkoutRecoveryEmails)
			.set({ checkoutSessionId: sessionId, sentAt: now })
			.where(
				and(
					eq(checkoutRecoveryEmails.userId, id),
					lt(checkoutRecoveryEmails.sentAt, cutoff),
				),
			);
		return affectedRows(reclaimed) > 0;
	},
	release: async (userId, sessionId) => {
		await db()
			.delete(checkoutRecoveryEmails)
			.where(
				and(
					eq(checkoutRecoveryEmails.userId, User.UserId.make(userId)),
					eq(checkoutRecoveryEmails.checkoutSessionId, sessionId),
				),
			);
	},
	send: sendRecoveryEmail,
	track: (email) =>
		trackServerEvent(email.user.id, "checkout_recovery_email_sent", {
			session_id: email.sessionId,
			plan: email.target.plan,
			quantity: email.target.seats,
		}),
});
