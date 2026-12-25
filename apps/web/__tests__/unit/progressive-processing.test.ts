import * as S3 from "@aws-sdk/client-s3";
import { createS3BucketAccess } from "@cap/web-backend/src/S3Buckets/S3BucketAccess";
import { S3BucketClientProvider } from "@cap/web-backend/src/S3Buckets/S3BucketClientProvider";
import { Effect, Layer } from "effect";
import { describe, expect, it } from "vitest";
import {
	isPrefetchSettled,
	progressiveArm,
	progressivePrefetchKeys,
	progressivePrefetchToken,
} from "@/lib/progressive-processing";

describe("progressiveArm", () => {
	it("keeps every recording out of the rollout at zero percent", () => {
		expect(progressiveArm("abc123", 0)).toBeNull();
	});

	it("puts every recording in the prefetch arm at one hundred percent", () => {
		expect(progressiveArm("abc123", 100)).toBe("prefetch");
	});

	it("gives a recording the same arm every time", () => {
		const ids = Array.from({ length: 200 }, (_, index) => `video${index}`);
		const first = ids.map((id) => progressiveArm(id, 50));
		expect(ids.map((id) => progressiveArm(id, 50))).toEqual(first);
		const prefetched = first.filter((arm) => arm === "prefetch").length;
		expect(prefetched).toBeGreaterThan(60);
		expect(prefetched).toBeLessThan(140);
	});
});

describe("progressivePrefetchKeys", () => {
	it("keeps each upload's prefetch beside the recording it belongs to", () => {
		const token = progressivePrefetchToken("upload-1");
		expect(token).toMatch(/^[0-9a-f]{24}$/);
		expect(progressivePrefetchToken("upload-2")).not.toBe(token);
		expect(progressivePrefetchKeys("owner", "video", token)).toEqual({
			manifest: `owner/video/prefetch/${token}/manifest.json`,
			output: `owner/video/prefetch/${token}/output.mp4`,
		});
	});
});

describe("isPrefetchSettled", () => {
	it.each([
		null,
		"not json",
		"null",
		"{}",
		'{"state":"unknown"}',
		'{"state":"running"}',
		'{"state":"running","heartbeatAt":1}',
	])("keeps the files without a final manifest (%s)", (manifest) => {
		expect(isPrefetchSettled(manifest)).toBe(false);
	});

	it.each(["ready", "failed"])("accepts a %s manifest", (state) => {
		expect(isPrefetchSettled(JSON.stringify({ state }))).toBe(true);
	});
});

describe("getPresignedReadPartUrl", () => {
	it("signs a GetPart request for one part of an upload in progress", async () => {
		const client = new S3.S3Client({
			region: "us-east-1",
			credentials: { accessKeyId: "AKIDEXAMPLE", secretAccessKey: "secret" },
		});
		const access = await Effect.runPromise(
			createS3BucketAccess.pipe(
				Effect.provide(
					Layer.succeed(S3BucketClientProvider, {
						getInternal: Effect.succeed(client),
						getPublic: Effect.succeed(client),
						bucket: "capso-test",
						isPathStyle: false,
					}),
				),
			),
		);
		const url = new URL(
			await Effect.runPromise(
				access.multipart.getPresignedReadPartUrl(
					"owner/video/raw-upload.webm",
					"upload id",
					7,
					{ expiresIn: 600 },
				),
			),
		);
		expect(url.hostname).toBe("capso-test.s3.us-east-1.amazonaws.com");
		expect(url.pathname).toBe("/owner/video/raw-upload.webm");
		expect(url.searchParams.get("part")).toBe("");
		expect(url.searchParams.get("partNumber")).toBe("7");
		expect(url.searchParams.get("uploadId")).toBe("upload id");
		expect(url.searchParams.get("X-Amz-Expires")).toBe("600");
		expect(url.searchParams.get("X-Amz-Signature")).toMatch(/^[0-9a-f]{64}$/);
	});
});
