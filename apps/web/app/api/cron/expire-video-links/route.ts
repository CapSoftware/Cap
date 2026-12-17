import { timingSafeEqual } from "node:crypto";
import {
	HttpApi,
	HttpApiBuilder,
	HttpApiEndpoint,
	HttpApiError,
	HttpApiGroup,
	HttpServerRequest,
	HttpServerResponse,
} from "@effect/platform";
import { Effect, Layer } from "effect";
import { expireDueVideoLinks } from "@/lib/expire-video-links";
import { apiToHandler } from "@/lib/server";

class Api extends HttpApi.make("ExpireVideoLinksApi").add(
	HttpApiGroup.make("root").add(
		HttpApiEndpoint.get("expire")`/api/cron/expire-video-links`
			.addError(HttpApiError.Unauthorized)
			.addError(HttpApiError.InternalServerError),
	),
) {}

const ApiLive = HttpApiBuilder.api(Api).pipe(
	Layer.provide(
		HttpApiBuilder.group(Api, "root", (handlers) =>
			handlers.handle("expire", () =>
				Effect.gen(function* () {
					const request = yield* HttpServerRequest.HttpServerRequest;
					const secret = process.env.CRON_SECRET?.trim();
					if (!secret) return yield* new HttpApiError.InternalServerError();
					const expected = Buffer.from(`Bearer ${secret}`);
					const actual = Buffer.from(request.headers.authorization ?? "");
					if (
						actual.length !== expected.length ||
						!timingSafeEqual(actual, expected)
					) {
						return yield* new HttpApiError.Unauthorized();
					}

					const result = yield* Effect.tryPromise(() =>
						expireDueVideoLinks(),
					).pipe(
						Effect.tapError((error) =>
							Effect.sync(() =>
								console.error(
									"[expire-video-links] Cron execution failed:",
									error,
								),
							),
						),
						Effect.mapError(() => new HttpApiError.InternalServerError()),
					);

					if (result.failed > 0) {
						return yield* new HttpApiError.InternalServerError();
					}

					return HttpServerResponse.text(JSON.stringify(result), {
						status: 200,
						contentType: "application/json; charset=utf-8",
						headers: {
							"Cache-Control": "private, no-store, max-age=0",
							"X-Content-Type-Options": "nosniff",
						},
					});
				}),
			),
		),
	),
);

export const GET = apiToHandler(ApiLive);
export const dynamic = "force-dynamic";
export const maxDuration = 60;
