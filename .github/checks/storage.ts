import * as S3 from "@aws-sdk/client-s3";
import { Effect, Logger, LogLevel } from "effect";
import { createS3BucketAccess } from "../../packages/web-backend/src/S3Buckets/S3BucketAccess";
import { S3BucketClientProvider } from "../../packages/web-backend/src/S3Buckets/S3BucketClientProvider";

const endpoint = "http://minio:9000";
const id = "person000000001/public000000001/";
for (const role of ["owner", "reader"]) {
	const client = new S3.S3Client({
		endpoint,
		forcePathStyle: true,
		region: "us-east-1",
		maxAttempts: 1,
		credentials: {
			accessKeyId: role,
			secretAccessKey: role === "owner" ? "sample-owner" : "sample-reader",
		},
	});
	const access = await Effect.runPromise(
		createS3BucketAccess.pipe(
			Effect.provideService(S3BucketClientProvider, {
				bucket: "cap",
				getInternal: Effect.succeed(client),
				getPublic: Effect.succeed(client),
				isPathStyle: true,
			}),
		),
	);
	for (const file of ["preview.gif", "result.mp4"]) {
		const logs: string[] = [];
		const logger = Logger.make(({ logLevel }) => logs.push(logLevel.label));
		const out = await Effect.runPromise(
			access
				.headObject(id + file)
				.pipe(
					Effect.either,
					Logger.withMinimumLogLevel(LogLevel.Debug),
					Effect.provide(Logger.replace(Logger.defaultLogger, logger)),
				),
		);
		const cause = out._tag === "Left" ? out.left.cause : null;
		console.log(
			"RESULT",
			role,
			file,
			out._tag,
			cause instanceof S3.S3ServiceException
				? cause.$metadata.httpStatusCode
				: "-",
			logs.join(","),
		);
	}
	client.destroy();
}
