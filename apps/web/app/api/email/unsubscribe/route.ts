import {
	HttpApi,
	HttpApiBuilder,
	HttpApiEndpoint,
	HttpApiError,
	HttpApiGroup,
} from "@effect/platform";
import { Effect, Layer, Schema } from "effect";
import { unsubscribeWithToken } from "@/lib/email-unsubscribe-server";
import { apiToHandler } from "@/lib/server";

const UnsubscribeParams = Schema.Struct({
	u: Schema.String,
	t: Schema.String,
});

class Api extends HttpApi.make("EmailUnsubscribeApi").add(
	HttpApiGroup.make("root").add(
		HttpApiEndpoint.post("unsubscribe")`/api/email/unsubscribe`
			.setUrlParams(UnsubscribeParams)
			.addSuccess(Schema.Struct({ unsubscribed: Schema.Boolean }))
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.ServiceUnavailable),
	),
) {}

const ApiLive = HttpApiBuilder.api(Api).pipe(
	Layer.provide(
		HttpApiBuilder.group(Api, "root", (handlers) =>
			handlers.handle("unsubscribe", ({ urlParams }) =>
				Effect.gen(function* () {
					const result = yield* Effect.promise(() =>
						unsubscribeWithToken(urlParams.u, urlParams.t),
					);
					if (result === "invalid") {
						return yield* new HttpApiError.BadRequest();
					}
					if (result === "failed") {
						return yield* new HttpApiError.ServiceUnavailable();
					}
					return { unsubscribed: true };
				}),
			),
		),
	),
);

export const POST = apiToHandler(ApiLive);
export const dynamic = "force-dynamic";
