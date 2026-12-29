import { Schema } from "effect";
import { UserId } from "./User.ts";

export const S3BucketId = Schema.String.pipe(Schema.brand("S3BucketId"));
export type S3BucketId = typeof S3BucketId.Type;

export class S3Bucket extends Schema.Class<S3Bucket>("S3Bucket")({
	id: S3BucketId,
	ownerId: UserId,
	region: Schema.String,
	endpoint: Schema.OptionFromNullOr(Schema.String),
	name: Schema.String,
	accessKeyId: Schema.String,
	secretAccessKey: Schema.String,
}) {}

export const Workflows = [] as const;

export const decodeSync = Schema.decodeSync(S3Bucket);

export class S3Error extends Schema.TaggedError<S3Error>()("S3Error", {
	cause: Schema.Unknown,
}) {}

export function isUnsupportedWriteCondition(
	error: unknown,
	header: "if-match" | "if-none-match",
) {
	if (!(error instanceof S3Error)) return false;
	const cause = error.cause;
	if (typeof cause !== "object" || cause === null) return false;
	const record = cause as {
		name?: unknown;
		Code?: unknown;
		Header?: unknown;
		$metadata?: { httpStatusCode?: unknown };
	};
	return (
		record.$metadata?.httpStatusCode === 501 &&
		(record.name === "NotImplemented" || record.Code === "NotImplemented") &&
		(record.Header === undefined ||
			(typeof record.Header === "string" &&
				record.Header.toLowerCase() === header))
	);
}
