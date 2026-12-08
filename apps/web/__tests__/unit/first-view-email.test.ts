import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	query: vi.fn(),
	sendEmail: vi.fn(),
	sendSlack: vi.fn(),
}));

vi.mock("server-only", () => ({}));
vi.mock("@cap/database", async () => {
	const { drizzle } = await import("drizzle-orm/mysql-proxy");
	const client = drizzle(mocks.query);
	return { db: () => client };
});
vi.mock("@cap/env", () => ({
	serverEnv: () => ({ WEB_URL: "https://cap.test" }),
}));
vi.mock("@cap/database/emails/config", () => ({
	sendEmail: mocks.sendEmail,
}));
vi.mock("@/lib/slack/first-view", () => ({
	sendFirstViewSlackMessage: mocks.sendSlack,
}));

import { sendFirstViewEmail } from "@/lib/Notification";
import { SLACK_RULE_CASES } from "../fixtures/slack-first-view-rule-cases";

type Pauses = {
	pauseViews?: boolean;
	pauseAnonViews?: boolean;
	pauseSlackFirstView?: boolean;
};

function storeVideo(pauses: Pauses) {
	let firstViewEmailSentAt: Date | null = null;
	const preferences = {
		notifications: {
			pauseComments: false,
			pauseReplies: false,
			pauseReactions: false,
			pauseViews: false,
			pauseAnonViews: false,
			...pauses,
		},
	};

	mocks.query.mockImplementation(async (query: string) => {
		if (query.startsWith("select") && query.includes("from `videos`"))
			return {
				rows: [
					[
						firstViewEmailSentAt,
						"Demo",
						"org",
						"owner",
						"owner@example.com",
						preferences,
					],
				],
			};
		if (query.startsWith("update `videos`")) {
			if (firstViewEmailSentAt) return { rows: [{ affectedRows: 0 }] };
			firstViewEmailSentAt = new Date();
			return { rows: [{ affectedRows: 1 }] };
		}
		if (query.startsWith("select") && query.includes("from `users`"))
			return { rows: [["Teammate", "teammate@example.com"]] };
		throw new Error(`Unexpected query: ${query}`);
	});

	return { firstViewRecorded: () => firstViewEmailSentAt !== null };
}

const anonymousView = () =>
	sendFirstViewEmail({
		videoId: "video",
		viewerName: "Anonymous Otter",
		isAnonymous: true,
	});

const signedInView = () =>
	sendFirstViewEmail({
		videoId: "video",
		viewerUserId: "teammate",
		isAnonymous: false,
	});

beforeEach(() => {
	mocks.query.mockReset();
	mocks.sendEmail.mockReset();
	mocks.sendSlack.mockReset();
	mocks.sendSlack.mockResolvedValue(undefined);
});

describe("first view email", () => {
	it("emails the owner once about the first view", async () => {
		storeVideo({});

		await anonymousView();
		await signedInView();

		expect(mocks.sendEmail).toHaveBeenCalledTimes(1);
		expect(mocks.sendEmail.mock.calls[0]?.[0]).toMatchObject({
			email: "owner@example.com",
		});
	});

	it.each([
		{
			paused: "anonymous views",
			pauses: { pauseAnonViews: true },
			firstView: anonymousView,
			laterView: signedInView,
		},
		{
			paused: "signed-in views",
			pauses: { pauseViews: true },
			firstView: signedInView,
			laterView: anonymousView,
		},
	])(
		"still records a first view when $paused are paused, so a later view is not announced as the first",
		async ({ pauses, firstView, laterView }) => {
			const video = storeVideo(pauses);

			await firstView();

			expect(video.firstViewRecorded()).toBe(true);
			expect(mocks.sendEmail).not.toHaveBeenCalled();

			await laterView();

			expect(mocks.sendEmail).not.toHaveBeenCalled();
			expect(mocks.sendSlack).not.toHaveBeenCalled();
		},
	);

	it("claims the first view without marking the Cap as changed, so the next viewers are still counted", async () => {
		storeVideo({});

		await anonymousView();

		const claim = mocks.query.mock.calls
			.map(([query]) => query as string)
			.find((query) => query.startsWith("update `videos`"));
		expect(claim).toContain("`firstViewEmailSentAt` = ?");
		expect(claim).toContain("`updatedAt` = `videos`.`updatedAt`");
	});

	it("does not record the owner watching their own Cap as its first view", async () => {
		const video = storeVideo({});

		await sendFirstViewEmail({
			videoId: "video",
			viewerUserId: "owner",
			isAnonymous: false,
		});

		expect(video.firstViewRecorded()).toBe(false);
		expect(mocks.sendEmail).not.toHaveBeenCalled();
		expect(mocks.sendSlack).not.toHaveBeenCalled();
	});
});

describe("first view Slack message", () => {
	it("messages the owner in Slack once, however many views follow", async () => {
		storeVideo({});

		await signedInView();
		await anonymousView();
		await signedInView();

		expect(mocks.sendSlack).toHaveBeenCalledExactlyOnceWith({
			organizationId: "org",
			ownerEmail: "owner@example.com",
			videoName: "Demo",
			videoUrl: "https://cap.test/s/video",
			viewerName: "Teammate",
		});
		expect(mocks.sendEmail).toHaveBeenCalledOnce();
	});

	it("skips Slack when the owner turned it off, and still emails", async () => {
		const video = storeVideo({ pauseSlackFirstView: true });

		await anonymousView();

		expect(video.firstViewRecorded()).toBe(true);
		expect(mocks.sendSlack).not.toHaveBeenCalled();
		expect(mocks.sendEmail).toHaveBeenCalledOnce();
	});

	it("sends nothing when both the email and Slack are off", async () => {
		storeVideo({ pauseAnonViews: true, pauseSlackFirstView: true });

		await anonymousView();

		expect(mocks.sendSlack).not.toHaveBeenCalled();
		expect(mocks.sendEmail).not.toHaveBeenCalled();
	});

	it.each([
		{
			viewer: "anonymous",
			pauses: { pauseAnonViews: true },
			view: anonymousView,
		},
		{ viewer: "signed-in", pauses: { pauseViews: true }, view: signedInView },
	])(
		"follows the email for $viewer viewers until Slack is set on its own",
		async ({ pauses, view }) => {
			storeVideo(pauses);

			await view();

			expect(mocks.sendSlack).not.toHaveBeenCalled();
			expect(mocks.sendEmail).not.toHaveBeenCalled();
		},
	);

	it.each(
		SLACK_RULE_CASES.flatMap((rule) => [
			{ ...rule, viewer: "anonymous", view: anonymousView },
			{ ...rule, viewer: "signed-in", view: signedInView },
		]),
	)(
		"Slack is $slackOn for a $viewer first view with slack=$pauseSlackFirstView views=$pauseViews anon=$pauseAnonViews",
		async ({
			pauseSlackFirstView,
			pauseViews,
			pauseAnonViews,
			slackOn,
			view,
		}) => {
			storeVideo({ pauseSlackFirstView, pauseViews, pauseAnonViews });

			await view();

			expect(mocks.sendSlack).toHaveBeenCalledTimes(slackOn ? 1 : 0);
		},
	);

	it("still messages in Slack when the owner turned it on but paused the email", async () => {
		storeVideo({
			pauseViews: true,
			pauseAnonViews: true,
			pauseSlackFirstView: false,
		});

		await anonymousView();

		expect(mocks.sendSlack).toHaveBeenCalledOnce();
		expect(mocks.sendEmail).not.toHaveBeenCalled();
	});

	it("still emails when the Slack message fails", async () => {
		storeVideo({});
		mocks.sendSlack.mockRejectedValue(new Error("Slack down"));
		vi.spyOn(console, "error").mockImplementation(() => {});

		await anonymousView();

		expect(mocks.sendEmail).toHaveBeenCalledOnce();
	});
});
