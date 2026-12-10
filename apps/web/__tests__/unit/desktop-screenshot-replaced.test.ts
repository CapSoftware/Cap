import type { HttpApi } from "@effect/platform";
import type { SQL } from "drizzle-orm";
import { MySqlDialect } from "drizzle-orm/mysql-core";
import { afterAll, beforeEach, describe, expect, it, vi } from "vitest";

type VideoRow = {
	id: string;
	ownerId: string;
	isScreenshot: boolean;
	bucket: string | null;
	storageIntegrationId: string | null;
};

const mocks = vi.hoisted(() => ({
	rows: [] as VideoRow[],
	userId: "owner-1" as string | null,
	rateLimited: false,
	distributionId: "distribution-1" as string | undefined,
	rateLimitCalls: [] as Array<{ ruleId: string; key?: string }>,
	where: vi.fn(),
	sent: [] as unknown[],
	destroyed: 0,
	dispose: async () => {},
}));

vi.mock("server-only", () => ({}));

vi.mock("@cap/env", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/env")>()),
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

vi.mock("@cap/web-backend", async (importOriginal) => {
	const { Effect } = await import("effect");
	return {
		...(await importOriginal<typeof import("@cap/web-backend")>()),
		AwsCredentials: Effect.succeed({
			credentials: { accessKeyId: "key", secretAccessKey: "secret" },
		}),
	};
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

vi.mock("@/lib/server", async () => {
	const { Database } = await import("@cap/web-backend");
	const { HttpAuthMiddleware, Organisation, User, DatabaseError } =
		await import("@cap/web-domain");
	const { HttpApiBuilder, HttpApiError, HttpServer } = await import(
		"@effect/platform"
	);
	const { Effect, Layer, Option } = await import("effect");
	const client = {
		select: () => ({ from: () => ({ where: mocks.where }) }),
	} as unknown as import("@cap/web-backend/src/Database").DbClient;
	const database = Layer.succeed(
		Database,
		Database.make({
			use: (callback) =>
				Effect.tryPromise({
					try: () => callback(client),
					catch: (cause) => new DatabaseError({ cause }),
				}),
		}),
	);
	const auth = Layer.succeed(
		HttpAuthMiddleware,
		Effect.suspend(() =>
			mocks.userId
				? Effect.succeed({
						id: User.UserId.make(mocks.userId),
						email: "owner@example.com",
						activeOrganizationId: Organisation.OrganisationId.make("org"),
						iconUrlOrKey: Option.none(),
					})
				: Effect.fail(new HttpApiError.Unauthorized()),
		),
	);
	return {
		runPromise: Effect.runPromise,
		apiToHandler: (
			api: import("effect").Layer.Layer<
				HttpApi.Api,
				never,
				| import("@cap/web-backend").Database
				| import("@cap/web-domain").HttpAuthMiddleware
			>,
		) => {
			const handler = api.pipe(
				Layer.provideMerge(auth),
				Layer.provideMerge(database),
				Layer.merge(HttpServer.layerContext),
				HttpApiBuilder.toWebHandler,
			);
			mocks.dispose = handler.dispose;
			return handler.handler;
		},
	};
});

import { POST } from "@/app/api/desktop/screenshot/replaced/route";

const reportReplaced = (body: unknown = { videoId: "video-1" }) =>
	POST(
		new Request("http://localhost/api/desktop/screenshot/replaced", {
			method: "POST",
			headers: { "Content-Type": "application/json" },
			body: JSON.stringify(body),
		}),
	);

const screenshotRow = (overrides: Partial<VideoRow> = {}): VideoRow => ({
	id: "video-1",
	ownerId: "owner-1",
	isScreenshot: true,
	bucket: null,
	storageIntegrationId: null,
	...overrides,
});

const invalidationInputs = () =>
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
		mocks.userId = "owner-1";
		mocks.rateLimited = false;
		mocks.distributionId = "distribution-1";
		mocks.rateLimitCalls = [];
		mocks.sent = [];
		mocks.destroyed = 0;
		mocks.where.mockReset();
		mocks.where.mockImplementation(async (condition: SQL) => {
			const { params } = new MySqlDialect().sqlToQuery(condition);
			const [videoId, ownerId] = params;
			return mocks.rows.filter(
				(row) => row.id === videoId && row.ownerId === ownerId,
			);
		});
	});

	afterAll(() => mocks.dispose());

	it("invalidates exactly the screenshot image paths for the owner", async () => {
		mocks.rows = [screenshotRow()];

		const response = await reportReplaced();

		expect(response.status).toBe(200);
		expect(await response.json()).toEqual({ invalidated: true });
		const inputs = invalidationInputs();
		expect(inputs).toHaveLength(1);
		expect(inputs[0]?.DistributionId).toBe("distribution-1");
		expect(inputs[0]?.InvalidationBatch.Paths).toEqual({
			Quantity: 3,
			Items: [
				"/owner-1/video-1/screenshot/screen-capture.png",
				"/owner-1/video-1/screenshot/screen-capture.jpg",
				"/owner-1/video-1/screenshot/screen-capture.jpeg",
			],
		});
		expect(mocks.destroyed).toBe(1);
	});

	it("requires authentication before reading the video", async () => {
		mocks.userId = null;
		mocks.rows = [screenshotRow()];

		expect((await reportReplaced()).status).toBe(401);
		expect(mocks.where).not.toHaveBeenCalled();
		expect(mocks.sent).toEqual([]);
	});

	it("limits the lookup to the caller's own video", async () => {
		mocks.rows = [screenshotRow({ ownerId: "someone-else" })];

		const response = await reportReplaced();

		expect(response.status).toBe(404);
		const [condition] = mocks.where.mock.calls[0] ?? [];
		expect(new MySqlDialect().sqlToQuery(condition).params).toEqual([
			"video-1",
			"owner-1",
		]);
		expect(mocks.sent).toEqual([]);
	});

	it("rate limits each account", async () => {
		mocks.rows = [screenshotRow()];

		await reportReplaced();

		expect(mocks.rateLimitCalls).toEqual([
			{
				ruleId: "rl_desktop_screenshot_replaced",
				key: "desktop-screenshot-replaced:owner-1",
			},
		]);
	});

	it("refuses a rate limited account before reading the video", async () => {
		mocks.rows = [screenshotRow()];
		mocks.rateLimited = true;

		expect((await reportReplaced()).status).toBe(429);
		expect(mocks.where).not.toHaveBeenCalled();
		expect(mocks.sent).toEqual([]);
	});

	it("refuses a video that is not a screenshot", async () => {
		mocks.rows = [screenshotRow({ isScreenshot: false })];

		expect((await reportReplaced()).status).toBe(400);
		expect(mocks.sent).toEqual([]);
	});

	it.each([
		["a custom bucket", { bucket: "bucket-1" }],
		["a storage integration", { storageIntegrationId: "integration-1" }],
	])("does nothing for a screenshot on %s", async (_label, overrides) => {
		mocks.rows = [screenshotRow(overrides)];

		const response = await reportReplaced();

		expect(response.status).toBe(200);
		expect(await response.json()).toEqual({ invalidated: false });
		expect(mocks.sent).toEqual([]);
	});

	it("does nothing when no CDN is configured", async () => {
		mocks.rows = [screenshotRow()];
		mocks.distributionId = undefined;

		const response = await reportReplaced();

		expect(response.status).toBe(200);
		expect(await response.json()).toEqual({ invalidated: false });
		expect(mocks.sent).toEqual([]);
	});

	it("rejects a request without a video id", async () => {
		expect((await reportReplaced({})).status).toBe(400);
		expect(mocks.where).not.toHaveBeenCalled();
	});
});
