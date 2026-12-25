import { S3Client } from "@aws-sdk/client-s3";
import { createS3BucketAccess } from "@cap/web-backend/src/S3Buckets/S3BucketAccess";
import { S3BucketClientProvider } from "@cap/web-backend/src/S3Buckets/S3BucketClientProvider";
import { makeS3Access } from "@cap/web-backend/src/Storage";
import { Effect } from "effect";
import { describe, expect, it, vi } from "vitest";

vi.mock("server-only", () => ({}));

const client = new S3Client({
	endpoint: process.env.TEST_S3_ENDPOINT ?? "http://127.0.0.1:9000",
	region: "us-east-1",
	forcePathStyle: true,
	credentials: {
		accessKeyId: process.env.TEST_S3_KEY ?? "test",
		secretAccessKey: process.env.TEST_S3_SECRET ?? "test-secret",
	},
});

const target = async (size: {
	contentLength?: number;
	exactContentLength?: boolean;
}) => {
	const upload = await Effect.gen(function* () {
		const access = makeS3Access(yield* createS3BucketAccess);
		return yield* access.createUploadTarget("owner/video/exact-size.webm", {
			contentType: "audio/webm",
			method: "put",
			...size,
		});
	}).pipe(
		Effect.provideService(S3BucketClientProvider, {
			getInternal: Effect.succeed(client),
			getPublic: Effect.succeed(client),
			bucket: process.env.TEST_S3_BUCKET ?? "cap",
			isPathStyle: true,
		}),
		Effect.runPromise,
	);
	if (upload.type !== "put") throw new Error("not a PUT address");
	return upload;
};

const signedHeaders = (url: string) =>
	new URL(url).searchParams.get("X-Amz-SignedHeaders");

describe("upload address for an exact size", () => {
	it("signs the size only when asked to", async () => {
		expect(
			signedHeaders(
				(await target({ contentLength: 11, exactContentLength: true })).url,
			),
		).toBe("content-length;content-type;host");
		expect(signedHeaders((await target({ contentLength: 11 })).url)).toBe(
			"content-type;host",
		);
	});

	// Against a real S3 server: TEST_S3_ENDPOINT, TEST_S3_KEY, TEST_S3_SECRET, TEST_S3_BUCKET.
	it.skipIf(!process.env.TEST_S3_ENDPOINT)(
		"the storage refuses a body of another size",
		async () => {
			const { url, headers } = await target({
				contentLength: 11,
				exactContentLength: true,
			});
			const put = (body: string) =>
				fetch(url, { method: "PUT", body, headers }).then(
					({ status }) => status,
				);
			expect(await put("hello world!")).toBe(403);
			expect(await put("hello")).toBe(403);
			expect(await put("hello world")).toBe(200);
		},
	);
});
