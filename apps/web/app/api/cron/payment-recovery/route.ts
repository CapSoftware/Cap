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
import {
	paymentRecoveryEnabled,
	runPaymentRecoveryCron,
} from "@/lib/billing/payment-recovery";
import { apiToHandler } from "@/lib/server";

class Api extends HttpApi.make("PaymentRecoveryApi").add(
	HttpApiGroup.make("root").add(
		HttpApiEndpoint.get("run")`/api/cron/payment-recovery`
			.addSuccess(
				Schema.Struct({
					enabled: Schema.Boolean,
					processed: Schema.Number,
					sent: Schema.Number,
					failed: Schema.Number,
				}),
			)
			.addError(HttpApiError.Unauthorized)
			.addError(HttpApiError.InternalServerError),
	),
) {}

const ApiLive = HttpApiBuilder.api(Api).pipe(
	Layer.provide(
		HttpApiBuilder.group(Api, "root", (handlers) =>
			handlers.handle("run", () =>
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
					if (!paymentRecoveryEnabled()) {
						return { enabled: false, processed: 0, sent: 0, failed: 0 };
					}
					const result = yield* Effect.tryPromise({
						try: () => runPaymentRecoveryCron(new Date()),
						catch: () => new HttpApiError.InternalServerError(),
					});
					if (result.failed)
						return yield* new HttpApiError.InternalServerError();
					return { enabled: true, ...result };
				}),
			),
		),
	),
);

export const GET = apiToHandler(ApiLive);
export const maxDuration = 120;
export const dynamic = "force-dynamic";
