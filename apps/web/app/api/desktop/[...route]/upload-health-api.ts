import { CurrentUser, HttpAuthMiddleware } from "@cap/web-domain";
import {
	HttpApi,
	HttpApiBuilder,
	HttpApiEndpoint,
	HttpApiError,
	HttpApiGroup,
	HttpServerRequest,
	HttpServerResponse,
} from "@effect/platform";
import { Effect, Layer, Schema } from "effect";
import { receiveUploadProbe, UploadProbeError } from "./upload-health";

export class UploadHealthApi extends HttpApi.make("desktop-upload-health").add(
	HttpApiGroup.make("uploadHealth")
		.add(
			HttpApiEndpoint.post("probe", "/api/desktop/upload-health").addSuccess(
				Schema.Struct({ receivedBytes: Schema.Number }),
			),
		)
		.middleware(HttpAuthMiddleware),
) {}

export function makeUploadHealthLive(
	isLimited: (account: string, headers: Headers) => Promise<boolean>,
) {
	const group = HttpApiBuilder.group(
		UploadHealthApi,
		"uploadHealth",
		(handlers) =>
			handlers.handleRaw("probe", () =>
				Effect.gen(function* () {
					const user = yield* CurrentUser;
					const request = yield* HttpServerRequest.HttpServerRequest;
					if (!(request.source instanceof Request)) {
						return yield* new HttpApiError.BadRequest();
					}
					const source = request.source;
					return yield* Effect.promise(async () => {
						const headers = { "Cache-Control": "no-store" };
						if (await isLimited(user.id, source.headers)) {
							return HttpServerResponse.unsafeJson(
								{ error: "Too many upload probes" },
								{ status: 429, headers: { ...headers, "Retry-After": "60" } },
							);
						}
						try {
							const receivedBytes = await receiveUploadProbe(source);
							return HttpServerResponse.unsafeJson(
								{ receivedBytes },
								{ headers },
							);
						} catch (error) {
							return HttpServerResponse.unsafeJson(
								{
									error:
										error instanceof UploadProbeError
											? error.message
											: "Upload probe failed",
								},
								{
									status:
										error instanceof UploadProbeError ? error.status : 400,
									headers,
								},
							);
						}
					});
				}),
			),
	);
	return HttpApiBuilder.api(UploadHealthApi).pipe(Layer.provide(group));
}
