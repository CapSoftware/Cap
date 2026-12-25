import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	query: vi.fn(),
	retrieve: vi.fn(),
	sendEmail: vi.fn(),
	env: { CAP_PAUSE_REMINDER_EMAILS: true, WEB_URL: "https://cap.test" },
}));

vi.mock("server-only", () => ({}));
vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_IS_CAP: "true" },
	serverEnv: () => mocks.env,
}));
vi.mock("@cap/database", async () => {
	const { drizzle } = await import("drizzle-orm/mysql-proxy");
	const client = drizzle(mocks.query);
	return { db: () => client };
});
vi.mock("@cap/database/emails/config", () => ({ sendEmail: mocks.sendEmail }));
vi.mock("@cap/database/emails/plan-resuming", () => ({
	PlanResuming: () => null,
}));
vi.mock("@cap/utils", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/utils")>()),
	stripe: () => ({ subscriptions: { retrieve: mocks.retrieve } }),
}));

import { sendPauseReminders } from "@/lib/pause-reminders";

const NOW = new Date("2027-03-01T12:00:00Z");
const RESUMES = Math.floor(NOW.getTime() / 1000) + 2 * 86400;
const CAP_PAUSE = { cap_pause_starts_at: String(RESUMES - 60 * 86400) };

const updates = () =>
	mocks.query.mock.calls.filter(([sql]) =>
		String(sql).startsWith("update `subscription_retention`"),
	);

beforeEach(() => {
	mocks.env.CAP_PAUSE_REMINDER_EMAILS = true;
	mocks.query.mockReset().mockImplementation(async (sql: string) => {
		if (sql.startsWith("select")) {
			return {
				rows: [
					[
						"user-1",
						"sub_1",
						"2027-03-03 12:00:00",
						"owner@example.com",
						"Sam Lee",
					],
				],
			};
		}
		return { rows: [{ affectedRows: 1, insertId: 0 }] };
	});
	mocks.retrieve.mockReset().mockResolvedValue({
		status: "active",
		cancel_at_period_end: false,
		pause_collection: { behavior: "void", resumes_at: RESUMES },
		metadata: CAP_PAUSE,
	});
	mocks.sendEmail
		.mockReset()
		.mockResolvedValue({ data: { id: "e" }, error: null });
});

describe("sendPauseReminders", () => {
	it("does nothing while the flag is off", async () => {
		mocks.env.CAP_PAUSE_REMINDER_EMAILS = false;
		expect(await sendPauseReminders(NOW)).toEqual({
			enabled: false,
			sent: 0,
			skipped: 0,
		});
		expect(mocks.query).not.toHaveBeenCalled();
	});

	it("sends once with a stable key and marks it sent afterwards", async () => {
		expect(await sendPauseReminders(NOW)).toMatchObject({ sent: 1 });
		expect(mocks.sendEmail).toHaveBeenCalledWith(
			expect.objectContaining({
				email: "owner@example.com",
				idempotencyKey: `pause-reminder-user-1-${RESUMES}`,
			}),
		);
		expect(updates()).toHaveLength(1);
		expect(String(updates()[0]?.[0])).toContain(
			"`subscription_retention`.`pauseResumesAt` = ?",
		);
	});

	it("leaves the reminder unmarked when sending fails or throws", async () => {
		mocks.sendEmail.mockResolvedValueOnce({
			data: null,
			error: { message: "rejected" },
		});
		expect(await sendPauseReminders(NOW)).toMatchObject({ sent: 0 });
		mocks.sendEmail.mockRejectedValueOnce(new Error("network"));
		expect(await sendPauseReminders(NOW)).toMatchObject({ sent: 0 });
		expect(updates()).toHaveLength(0);
	});

	it("settles plans that are no longer paused or were paused outside Cap", async () => {
		mocks.retrieve.mockResolvedValueOnce({
			status: "active",
			cancel_at_period_end: false,
			pause_collection: null,
		});
		expect(await sendPauseReminders(NOW)).toMatchObject({ skipped: 1 });
		mocks.retrieve.mockResolvedValueOnce({
			status: "active",
			cancel_at_period_end: false,
			pause_collection: { behavior: "void", resumes_at: RESUMES },
			metadata: {},
		});
		expect(await sendPauseReminders(NOW)).toMatchObject({ skipped: 1 });
		expect(mocks.sendEmail).not.toHaveBeenCalled();
		expect(updates()).toHaveLength(2);
		for (const [sql] of updates()) {
			expect(String(sql)).toContain("set `pauseReminderSentAt` = ?");
		}
	});

	it("still reminds an owner who schedules a cancellation and then undoes it", async () => {
		mocks.retrieve.mockResolvedValueOnce({
			status: "active",
			cancel_at_period_end: true,
			pause_collection: { behavior: "void", resumes_at: RESUMES },
			metadata: CAP_PAUSE,
		});
		expect(await sendPauseReminders(NOW)).toMatchObject({
			sent: 0,
			skipped: 1,
		});
		expect(mocks.sendEmail).not.toHaveBeenCalled();
		expect(updates()).toHaveLength(1);
		expect(String(updates()[0]?.[0])).toContain("set `updatedAt` = ?");
		expect(String(updates()[0]?.[0])).not.toContain(
			"pauseReminderSentAt` = ?,",
		);

		expect(await sendPauseReminders(NOW)).toMatchObject({ sent: 1 });
		expect(mocks.sendEmail).toHaveBeenCalledTimes(1);
		expect(String(updates()[1]?.[0])).toContain(
			"set `pauseReminderSentAt` = ?",
		);
	});

	it("checks the least recently looked at rows first", async () => {
		await sendPauseReminders(NOW);
		const select = String(
			mocks.query.mock.calls.find(([sql]) =>
				String(sql).startsWith("select"),
			)?.[0],
		);
		expect(select).toContain(
			"order by `subscription_retention`.`updatedAt` asc",
		);
	});

	it("moves a pause Stripe resumes later out of the due window", async () => {
		const later = RESUMES + 20 * 86400;
		mocks.retrieve.mockResolvedValueOnce({
			status: "active",
			cancel_at_period_end: false,
			pause_collection: { behavior: "void", resumes_at: later },
			metadata: CAP_PAUSE,
		});
		expect(await sendPauseReminders(NOW)).toMatchObject({ skipped: 1 });
		const [sql, params] = updates()[0] ?? [];
		expect(String(sql)).toContain("set `pauseResumesAt` = ?");
		expect(String(sql)).toContain(
			"`subscription_retention`.`pauseResumesAt` = ?",
		);
		expect(params).toContain("2027-03-23 12:00:00.000");
	});

	it("marks a reminder done when its subscription no longer exists", async () => {
		mocks.retrieve.mockRejectedValueOnce(
			Object.assign(new Error("No such subscription"), {
				code: "resource_missing",
			}),
		);
		expect(await sendPauseReminders(NOW)).toMatchObject({ skipped: 1 });
		expect(updates()).toHaveLength(1);
		mocks.retrieve.mockRejectedValueOnce(new Error("Stripe is down"));
		expect(await sendPauseReminders(NOW)).toMatchObject({ skipped: 1 });
		expect(updates()).toHaveLength(1);
	});
});
