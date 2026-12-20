import { timingSafeEqual } from "node:crypto";
import {
	HttpApi,
	HttpApiBuilder,
	HttpApiEndpoint,
	HttpApiError,
	HttpApiGroup,
	HttpServerRequest,
} from "@effect/platform";
import { Effect, Layer, Schema } from "effect";
import { start } from "workflow/api";
import { apiToHandler } from "@/lib/server";
import { backfillTranscriptSearchWorkflow } from "@/workflows/backfill-transcript-search";

class Api extends HttpApi.make("TranscriptSearchBackfillApi").add(
	HttpApiGroup.make("root").add(
		HttpApiEndpoint.post("backfill")`/api/internal/transcript-search/backfill`
			.setUrlParams(
				Schema.Struct({
					cursor: Schema.optional(
						Schema.String.pipe(Schema.pattern(/^[A-Za-z0-9_-]{1,64}$/)),
					),
				}),
			)
			.addSuccess(
				Schema.Struct({ success: Schema.Literal(true), runId: Schema.String }),
			)
			.addError(HttpApiError.Unauthorized)
			.addError(HttpApiError.InternalServerError),
	),
) {}

const ApiLive = HttpApiBuilder.api(Api).pipe(
	Layer.provide(
		HttpApiBuilder.group(Api, "root", (handlers) =>
			handlers.handle("backfill", ({ urlParams }) =>
				Effect.gen(function* () {
					const request = yield* HttpServerRequest.HttpServerRequest;
					const secret = process.env.CRON_SECRET;
					if (!secret) return yield* new HttpApiError.InternalServerError();
					const expected = Buffer.from(`Bearer ${secret}`);
					const actual = Buffer.from(request.headers.authorization ?? "");
					if (
						actual.length !== expected.length ||
						!timingSafeEqual(actual, expected)
					)
						return yield* new HttpApiError.Unauthorized();
					const run = yield* Effect.tryPromise(() =>
						start(backfillTranscriptSearchWorkflow, [
							urlParams.cursor ? { cursor: urlParams.cursor } : {},
						]),
					).pipe(Effect.catchAll(() => new HttpApiError.InternalServerError()));
					return { success: true as const, runId: run.runId };
				}),
			),
		),
	),
);

export const POST = apiToHandler(ApiLive);
export const dynamic = "force-dynamic";
