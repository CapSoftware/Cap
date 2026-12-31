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
import { sendPauseReminders } from "@/lib/pause-reminders";
import { apiToHandler } from "@/lib/server";

class Api extends HttpApi.make("PauseRemindersApi").add(
	HttpApiGroup.make("root").add(
		HttpApiEndpoint.get("send")`/api/cron/pause-reminders`
			.addSuccess(
				Schema.Struct({
					enabled: Schema.Boolean,
					sent: Schema.Number,
					skipped: Schema.Number,
				}),
			)
			.addError(HttpApiError.Unauthorized)
			.addError(HttpApiError.InternalServerError),
	),
) {}

const ApiLive = HttpApiBuilder.api(Api).pipe(
	Layer.provide(
		HttpApiBuilder.group(Api, "root", (handlers) =>
			handlers.handle("send", () =>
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
					return yield* Effect.tryPromise({
						try: () => sendPauseReminders(),
						catch: (error) => {
							console.error("[pause-reminders] Run failed", error);
							return new HttpApiError.InternalServerError();
						},
					});
				}),
			),
		),
	),
);

export const GET = apiToHandler(ApiLive);
export const maxDuration = 120;
export const dynamic = "force-dynamic";
