import { Hono } from "hono";
import { beforeEach, describe, expect, it, vi } from "vitest";

type VideoRow = {
	id: string;
	ownerId: string;
	isScreenshot: boolean;
	bucket: string | null;
	storageIntegrationId: string | null;
};

const mocks = vi.hoisted(() => ({
	rows: [] as VideoRow[],
	rateLimited: false,
	distributionId: "distribution-1" as string | undefined,
	rateLimitCalls: [] as Array<{ ruleId: string; key?: string }>,
	sent: [] as unknown[],
	destroyed: 0,
}));

vi.mock("server-only", () => ({}));

vi.mock("@cap/database", () => ({
	db: () => ({
		select: () => ({
			from: () => ({ where: async () => mocks.rows }),
		}),
	}),
}));

vi.mock("@cap/env", () => ({
	serverEnv: () => ({
		CAP_CLOUDFRONT_DISTRIBUTION_ID: mocks.distributionId,
		CAP_AWS_REGION: "us-east-1",
	}),
}));

vi.mock("@aws-sdk/client-cloudfront", () => ({
	CloudFrontClient: class {
		send = vi.fn(async (command: unknown) => {
			mocks.sent.push(command);
			return {};
		});
		destroy() {
			mocks.destroyed += 1;
		}
	},
	CreateInvalidationCommand: class {
		constructor(readonly input: unknown) {}
	},
}));

vi.mock("@cap/web-backend", async () => {
	const { Effect } = await import("effect");
	return {
		AwsCredentials: Effect.succeed({
			credentials: { accessKeyId: "key", secretAccessKey: "secret" },
		}),
	};
});

vi.mock("@/lib/server", async () => {
	const { Effect } = await import("effect");
	return { runPromise: Effect.runPromise };
});

vi.mock("@/lib/desktop-recording-jobs", () => ({
	retireDesktopRecordingJobForOutputReplacement: vi.fn(),
}));

vi.mock("@/lib/desktop-reupload-token", () => ({
	assertDesktopReuploadTarget: vi.fn(),
}));

vi.mock("@/lib/rate-limit", () => ({
	RATE_LIMIT_IDS: {
		DESKTOP_SCREENSHOT_REPLACED: "rl_desktop_screenshot_replaced",
	},
	isRateLimited: vi.fn(async (ruleId: string, opts?: { key?: string }) => {
		mocks.rateLimitCalls.push({ ruleId, key: opts?.key });
		return mocks.rateLimited;
	}),
}));

vi.mock("@/app/api/utils", () => ({
	withAuth: async (
		c: { set: (key: string, value: unknown) => void },
		next: () => Promise<void>,
	) => {
		c.set("user", { id: "owner-1" });
		await next();
	},
}));

const screenshot = await import("@/app/api/desktop/[...route]/screenshot");

const app = new Hono().route("/api/desktop/screenshot", screenshot.app);

const reportReplaced = (body: unknown) =>
	app.request("https://cap.test/api/desktop/screenshot/replaced", {
		method: "POST",
		headers: { "Content-Type": "application/json" },
		body: JSON.stringify(body),
	});

const screenshotRow = (overrides: Partial<VideoRow> = {}): VideoRow => ({
	id: "video-1",
	ownerId: "owner-1",
	isScreenshot: true,
	bucket: null,
	storageIntegrationId: null,
	...overrides,
});

const invalidatedPaths = () =>
	mocks.sent.map(
		(command) =>
			(
				command as {
					input: {
						DistributionId: string;
						InvalidationBatch: {
							Paths: { Quantity: number; Items: string[] };
						};
					};
				}
			).input,
	);

describe("POST /api/desktop/screenshot/replaced", () => {
	beforeEach(() => {
		mocks.rows = [];
		mocks.rateLimited = false;
		mocks.distributionId = "distribution-1";
		mocks.rateLimitCalls = [];
		mocks.sent = [];
		mocks.destroyed = 0;
	});

	it("invalidates exactly the screenshot image paths for the owner", async () => {
		mocks.rows = [screenshotRow()];

		const response = await reportReplaced({ videoId: "video-1" });

		expect(response.status).toBe(200);
		expect(await response.json()).toEqual({ invalidated: true });
		const inputs = invalidatedPaths();
		expect(inputs).toHaveLength(1);
		expect(inputs[0]?.DistributionId).toBe("distribution-1");
		expect(inputs[0]?.InvalidationBatch.Paths).toEqual({
			Quantity: 2,
			Items: [
				"/owner-1/video-1/screenshot/screen-capture.png",
				"/owner-1/video-1/screenshot/screen-capture.jpg",
			],
		});
		expect(mocks.destroyed).toBe(1);
	});

	it("rate limits each account", async () => {
		mocks.rows = [screenshotRow()];

		await reportReplaced({ videoId: "video-1" });

		expect(mocks.rateLimitCalls).toEqual([
			{
				ruleId: "rl_desktop_screenshot_replaced",
				key: "desktop-screenshot-replaced:owner-1",
			},
		]);
	});

	it("refuses a rate limited account before touching the CDN", async () => {
		mocks.rows = [screenshotRow()];
		mocks.rateLimited = true;

		const response = await reportReplaced({ videoId: "video-1" });

		expect(response.status).toBe(429);
		expect(mocks.sent).toEqual([]);
	});

	it("returns 404 when the caller does not own the video", async () => {
		mocks.rows = [];

		const response = await reportReplaced({ videoId: "video-1" });

		expect(response.status).toBe(404);
		expect(mocks.sent).toEqual([]);
	});

	it("refuses a video that is not a screenshot", async () => {
		mocks.rows = [screenshotRow({ isScreenshot: false })];

		const response = await reportReplaced({ videoId: "video-1" });

		expect(response.status).toBe(400);
		expect(mocks.sent).toEqual([]);
	});

	it.each([
		["a custom bucket", { bucket: "bucket-1" }],
		["a storage integration", { storageIntegrationId: "integration-1" }],
	])("does nothing for a screenshot on %s", async (_label, overrides) => {
		mocks.rows = [screenshotRow(overrides)];

		const response = await reportReplaced({ videoId: "video-1" });

		expect(response.status).toBe(200);
		expect(await response.json()).toEqual({ invalidated: false });
		expect(mocks.sent).toEqual([]);
	});

	it("does nothing when no CDN is configured", async () => {
		mocks.rows = [screenshotRow()];
		mocks.distributionId = undefined;

		const response = await reportReplaced({ videoId: "video-1" });

		expect(response.status).toBe(200);
		expect(await response.json()).toEqual({ invalidated: false });
		expect(mocks.sent).toEqual([]);
	});

	it("rejects a request without a video id", async () => {
		const response = await reportReplaced({});

		expect(response.status).toBe(400);
		expect(mocks.sent).toEqual([]);
	});
});
