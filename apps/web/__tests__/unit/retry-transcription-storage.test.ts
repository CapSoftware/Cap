import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import * as S3 from "@aws-sdk/client-s3";
import { Effect, Layer, Option } from "effect";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	video: {} as Record<string, unknown>,
	storage: undefined as unknown,
}));

vi.mock("@cap/env", () => ({
	serverEnv: () => ({
		GOOGLE_CLIENT_ID: "client-id",
		GOOGLE_CLIENT_SECRET: "client-secret",
		WEB_URL: "https://cap.test",
	}),
}));
vi.mock("@cap/database", () => ({
	db: () => ({
		select: () => ({
			from: () => ({ where: () => ({ limit: async () => [mocks.video] }) }),
		}),
		update: () => ({
			set: (values: Record<string, unknown>) => ({
				where: async () => {
					Object.assign(mocks.video, values);
					return [{ affectedRows: 1 }];
				},
			}),
		}),
	}),
}));
vi.mock("@cap/database/auth/request-site", () => ({
	isCrossSiteCookieWrite: () => false,
}));
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => ({ id: "owner" }),
}));
vi.mock("next/cache", () => ({ revalidatePath: vi.fn() }));
vi.mock("@/lib/rate-limit", () => ({
	isRateLimited: async () => false,
	RATE_LIMIT_IDS: {},
}));
vi.mock("@cap/web-backend", async () => ({
	Storage: (await import("../../../../packages/web-backend/src/Storage"))
		.Storage,
}));
vi.mock("@/lib/server", () => ({
	runPromise: (effect: Effect.Effect<unknown>) =>
		Effect.runPromise(
			effect.pipe(Effect.provide(mocks.storage as Layer.Layer<never>)),
		),
}));

import { POST } from "@/app/api/videos/[videoId]/retry-transcription/route";
import { S3Buckets } from "../../../../packages/web-backend/src/S3Buckets";
import { createS3BucketAccess } from "../../../../packages/web-backend/src/S3Buckets/S3BucketAccess";
import { S3BucketClientProvider } from "../../../../packages/web-backend/src/S3Buckets/S3BucketClientProvider";
import { Storage } from "../../../../packages/web-backend/src/Storage";
import { StorageRepo } from "../../../../packages/web-backend/src/Storage/StorageRepo";

const transcriptKey = "owner/video-1/transcription.vtt";
const transcript =
	"WEBVTT\n\n1\n00:00:00.000 --> 00:00:03.000\nTyped by the owner\n";

const retry = () =>
	POST(new Request("https://cap.test/retry", { method: "POST" }), {
		params: Promise.resolve({ videoId: "video-1" }),
	});

const provideStorage = (s3Buckets: unknown, repo: unknown) => {
	mocks.storage = Storage.DefaultWithoutDependencies.pipe(
		Layer.provide(
			Layer.merge(
				Layer.succeed(S3Buckets, s3Buckets as S3Buckets),
				Layer.succeed(StorageRepo, repo as StorageRepo),
			),
		),
	);
};

async function expectRetry(expected: "refused" | "started" | "failed") {
	const response = await retry();
	expect(response.status).toBe(
		{ refused: 409, started: 200, failed: 500 }[expected],
	);
	expect(mocks.video.transcriptionStatus).toBe(
		expected === "started" ? null : "COMPLETE",
	);
}

beforeEach(() => {
	vi.spyOn(console, "error").mockImplementation(() => {});
	mocks.video = {
		id: "video-1",
		ownerId: "owner",
		orgId: "organization",
		name: "Recording",
		public: true,
		source: { type: "webMP4" },
		metadata: null,
		bucket: null,
		storageIntegrationId: null,
		folderId: null,
		transcriptionStatus: "COMPLETE",
		width: null,
		height: null,
		duration: null,
		createdAt: new Date("2026-01-01"),
		updatedAt: new Date("2026-01-01"),
	};
});

afterEach(() => {
	vi.unstubAllGlobals();
	vi.restoreAllMocks();
});

const s3Error = (code: string) =>
	`<?xml version="1.0" encoding="UTF-8"?><Error><Code>${code}</Code><Message>${code}</Message></Error>`;

describe.each([
	["Cap's bucket", null, "cap-bucket"],
	["the customer's own bucket", "bucket-1", "customer-bucket"],
])("retrying a finished transcript in %s", (_name, bucketId, bucketName) => {
	let server: Server;
	let client: S3.S3Client;
	let answer: { status: number; body: string };
	let requests: string[];

	beforeEach(async () => {
		requests = [];
		server = createServer((request, response) => {
			requests.push(`${request.method} ${request.url?.split("?")[0]}`);
			response.writeHead(answer.status, {
				"Content-Type": answer.status === 200 ? "text/vtt" : "application/xml",
			});
			response.end(answer.body);
		});
		await new Promise<void>((resolve) =>
			server.listen(0, "127.0.0.1", resolve),
		);
		const s3 = new S3.S3Client({
			credentials: { accessKeyId: "key", secretAccessKey: "secret" },
			endpoint: `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
			forcePathStyle: true,
			region: "us-east-1",
			maxAttempts: 1,
		});
		client = s3;
		mocks.video.bucket = bucketId;
		provideStorage(
			{
				getBucketAccess: (id: Option.Option<string>) =>
					createS3BucketAccess.pipe(
						Effect.provideService(S3BucketClientProvider, {
							bucket: Option.isSome(id) ? "customer-bucket" : "cap-bucket",
							getInternal: Effect.succeed(s3),
							getPublic: Effect.succeed(s3),
							isPathStyle: true,
						}),
						Effect.map((access) => [access, Option.none()]),
					),
			},
			{},
		);
	});

	afterEach(async () => {
		client.destroy();
		await new Promise<void>((resolve) => server.close(() => resolve()));
	});

	it.each([
		["the file has a cue", 200, transcript, "refused"],
		["the file has only its header", 200, "WEBVTT", "refused"],
		["the file is empty", 200, "", "started"],
		["the file has only blanks", 200, " \n\n", "started"],
		["the file is missing", 404, s3Error("NoSuchKey"), "started"],
		["the bucket is missing", 404, s3Error("NoSuchBucket"), "failed"],
		["access is denied", 403, s3Error("AccessDenied"), "failed"],
		["storage is down", 503, s3Error("ServiceUnavailable"), "failed"],
	] as const)("when %s", async (_case, status, body, expected) => {
		answer = { status, body };
		await expectRetry(expected);
		expect(requests).toEqual([`GET /${bucketName}/${transcriptKey}`]);
	});
});

describe("retrying a finished transcript in Google Drive", () => {
	let connected: boolean;
	let recorded: boolean;
	let download: () => Response;
	let search: () => Response;

	beforeEach(() => {
		connected = true;
		recorded = true;
		download = () => new Response("", { status: 404 });
		search = () => Response.json({ files: [] });
		mocks.video.storageIntegrationId = "integration-1";
		vi.stubGlobal(
			"fetch",
			vi.fn(async (input: string | URL | Request) => {
				const url = String(input);
				if (url.includes("alt=media")) return download();
				if (url.includes("/files?")) return search();
				throw new Error(`Unexpected Drive request: ${url}`);
			}),
		);
		provideStorage(
			{},
			{
				getIntegrationById: (id: string) =>
					Effect.succeed(
						connected ? Option.some({ id, ownerId: "owner" }) : Option.none(),
					),
				getGoogleDriveConfig: () =>
					Effect.succeed({ refreshToken: "token", folderId: "root" }),
				getGoogleDriveAccessTokenCache: () =>
					Effect.succeed(
						Option.some({
							accessToken: "access-token",
							expiresAt: new Date("2100-01-01"),
						}),
					),
				getObjectByKey: (_integrationId: string, key: string) =>
					Effect.succeed(
						recorded && key === transcriptKey
							? Option.some({
									id: "object-1",
									objectKey: key,
									providerObjectId: "file-1",
									uploadStatus: "complete",
									uploadSessionUrl: null,
									contentType: "text/vtt",
									contentLength: 8,
									metadata: null,
									updatedAt: new Date("2026-01-01"),
								})
							: Option.none(),
					),
			},
		);
	});

	it("when the file has a cue", async () => {
		download = () => new Response(transcript);
		await expectRetry("refused");
	});

	it("when the file is empty", async () => {
		download = () => new Response("");
		await expectRetry("started");
	});

	it("when no file was ever stored", async () => {
		recorded = false;
		await expectRetry("started");
		expect(fetch).not.toHaveBeenCalled();
	});

	it("when Drive no longer has the file", async () => {
		await expectRetry("started");
	});

	it("when the search for a moved file fails", async () => {
		search = () => new Response("", { status: 403 });
		await expectRetry("failed");
	});

	it("when Drive denies access", async () => {
		download = () => new Response("", { status: 403 });
		await expectRetry("failed");
	});

	it("when Drive is no longer connected", async () => {
		connected = false;
		await expectRetry("failed");
	});
});
