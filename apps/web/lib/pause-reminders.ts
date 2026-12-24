import "server-only";

import { db } from "@cap/database";
import { sendEmail } from "@cap/database/emails/config";
import { PlanResuming } from "@cap/database/emails/plan-resuming";
import { greetingFirstName } from "@cap/database/helpers";
import { subscriptionRetention, users } from "@cap/database/schema";
import { serverEnv } from "@cap/env";
import { capPauseStartsAt, stripe } from "@cap/utils";
import { and, asc, eq, gt, isNull, lte } from "drizzle-orm";
import type Stripe from "stripe";

const REMINDER_LEAD_MS = 3 * 24 * 60 * 60 * 1000;
const BATCH_SIZE = 50;

const formatDate = (date: Date) =>
	date.toLocaleDateString("en-US", {
		month: "long",
		day: "numeric",
		timeZone: "UTC",
	});

export async function sendPauseReminders(now = new Date()) {
	if (!serverEnv().CAP_PAUSE_REMINDER_EMAILS) {
		return { enabled: false, sent: 0, skipped: 0 };
	}

	const due = await db()
		.select({
			userId: subscriptionRetention.userId,
			subscriptionId: subscriptionRetention.pauseSubscriptionId,
			resumesAt: subscriptionRetention.pauseResumesAt,
			email: users.email,
			name: users.name,
		})
		.from(subscriptionRetention)
		.innerJoin(users, eq(users.id, subscriptionRetention.userId))
		.where(
			and(
				isNull(subscriptionRetention.pauseReminderSentAt),
				gt(subscriptionRetention.pauseResumesAt, now),
				lte(
					subscriptionRetention.pauseResumesAt,
					new Date(now.getTime() + REMINDER_LEAD_MS),
				),
			),
		)
		.orderBy(asc(subscriptionRetention.updatedAt))
		.limit(BATCH_SIZE);

	let sent = 0;
	let skipped = 0;
	for (const row of due) {
		if (!row.subscriptionId || !row.resumesAt) continue;
		const rowResumesAt = row.resumesAt;
		// A row that will never be sent is moved out of the due window, so a
		// batch of stale rows cannot hold back reminders that are due.
		const settle = (set: {
			pauseReminderSentAt?: Date;
			pauseResumesAt?: Date;
			updatedAt?: Date;
		}) =>
			db()
				.update(subscriptionRetention)
				.set(set)
				.where(
					and(
						eq(subscriptionRetention.userId, row.userId),
						eq(subscriptionRetention.pauseResumesAt, rowResumesAt),
						isNull(subscriptionRetention.pauseReminderSentAt),
					),
				);

		let subscription: Stripe.Subscription;
		try {
			subscription = await stripe().subscriptions.retrieve(row.subscriptionId);
		} catch (error) {
			if ((error as { code?: string }).code === "resource_missing") {
				await settle({ pauseReminderSentAt: now });
			}
			skipped += 1;
			continue;
		}

		const resumesAt = subscription.pause_collection?.resumes_at;
		// A scheduled cancellation can still be undone before the pause ends,
		// so this row is only moved to the back of the queue, not marked.
		if (subscription.cancel_at_period_end) {
			await settle({ updatedAt: now });
			skipped += 1;
			continue;
		}
		if (
			subscription.status !== "active" ||
			capPauseStartsAt(subscription) === null ||
			!resumesAt ||
			resumesAt * 1000 <= now.getTime()
		) {
			await settle({ pauseReminderSentAt: now });
			skipped += 1;
			continue;
		}
		if (resumesAt * 1000 > now.getTime() + REMINDER_LEAD_MS) {
			await settle({ pauseResumesAt: new Date(resumesAt * 1000) });
			skipped += 1;
			continue;
		}

		const resumesOn = new Date(resumesAt * 1000);
		// Marked only after the send, so a failed or interrupted run tries
		// again next hour; the idempotency key stops a retry from sending a
		// second copy.
		const result = await sendEmail({
			email: row.email,
			subject: `Your Cap Pro pause ends on ${formatDate(resumesOn)}`,
			react: PlanResuming({
				email: row.email,
				firstName: greetingFirstName(row.name),
				resumesOn: formatDate(resumesOn),
				billingUrl: `${serverEnv().WEB_URL}/dashboard/settings/organization/billing`,
			}),
			fromOverride: "Richie from Cap <richie@send.cap.so>",
			replyTo: "hello@cap.so",
			idempotencyKey: `pause-reminder-${row.userId}-${resumesAt}`,
		}).catch((error: unknown) => ({
			error: {
				message: error instanceof Error ? error.message : String(error),
			},
		}));
		if (result?.error) {
			console.error("[pause-reminders] Email failed", {
				userId: row.userId,
				error: result.error.message,
			});
			continue;
		}

		await db()
			.update(subscriptionRetention)
			.set({ pauseReminderSentAt: now })
			.where(
				and(
					eq(subscriptionRetention.userId, row.userId),
					eq(subscriptionRetention.pauseResumesAt, row.resumesAt),
					isNull(subscriptionRetention.pauseReminderSentAt),
				),
			);
		sent += 1;
	}

	return { enabled: true, sent, skipped };
}
