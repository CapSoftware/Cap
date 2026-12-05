import "server-only";

import { db } from "@cap/database";
import { sendEmail } from "@cap/database/emails/config";
import { PlanResuming } from "@cap/database/emails/plan-resuming";
import { subscriptionRetention, users } from "@cap/database/schema";
import { serverEnv } from "@cap/env";
import { stripe } from "@cap/utils";
import { and, asc, eq, gt, isNull, lte } from "drizzle-orm";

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
		.orderBy(asc(subscriptionRetention.pauseResumesAt))
		.limit(BATCH_SIZE);

	let sent = 0;
	let skipped = 0;
	for (const row of due) {
		if (!row.subscriptionId || !row.resumesAt) continue;
		const resumesAt = Math.floor(row.resumesAt.getTime() / 1000);
		const subscription = await stripe().subscriptions.retrieve(
			row.subscriptionId,
		);
		const claim = await db()
			.update(subscriptionRetention)
			.set({ pauseReminderSentAt: now })
			.where(
				and(
					eq(subscriptionRetention.userId, row.userId),
					eq(subscriptionRetention.pauseResumesAt, row.resumesAt),
					isNull(subscriptionRetention.pauseReminderSentAt),
				),
			);
		const claimed =
			((Array.isArray(claim) ? claim[0] : claim) as { affectedRows?: number })
				?.affectedRows ?? 0;
		if (!claimed) continue;
		if (
			subscription.status !== "active" ||
			subscription.cancel_at_period_end ||
			subscription.pause_collection?.resumes_at !== resumesAt
		) {
			skipped += 1;
			continue;
		}

		const result = await sendEmail({
			email: row.email,
			subject: `Your Cap Pro pause ends on ${formatDate(row.resumesAt)}`,
			react: PlanResuming({
				email: row.email,
				firstName: row.name?.trim().split(/\s+/)[0] ?? "",
				resumesOn: formatDate(row.resumesAt),
				billingUrl: `${serverEnv().WEB_URL}/dashboard/settings/organization/billing`,
			}),
			fromOverride: "Richie from Cap <richie@send.cap.so>",
			replyTo: "hello@cap.so",
			idempotencyKey: `pause-reminder-${row.userId}-${resumesAt}`,
		});
		if (result?.error) {
			await db()
				.update(subscriptionRetention)
				.set({ pauseReminderSentAt: null })
				.where(eq(subscriptionRetention.userId, row.userId));
			console.error("[pause-reminders] Email failed", {
				userId: row.userId,
				error: result.error.message,
			});
			continue;
		}
		sent += 1;
	}

	return { enabled: true, sent, skipped };
}
