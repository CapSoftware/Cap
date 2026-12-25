import { isUnsubscribeToken } from "@cap/database/emails/unsubscribe";
import {
	HttpApi,
	HttpApiBuilder,
	HttpApiEndpoint,
	HttpApiGroup,
	HttpServerRequest,
	HttpServerResponse,
} from "@effect/platform";
import { Duration, Effect, Layer } from "effect";
import { apiToHandler } from "@/lib/server";
import {
	UNSUBSCRIBE_COOKIE,
	unsubscribeCookieOptions,
	unsubscribeCookieValue,
} from "@/lib/unsubscribe-cookie";

export const dynamic = "force-dynamic";

class Api extends HttpApi.make("CapUnsubscribeApi").add(
	HttpApiGroup.make("root").add(
		HttpApiEndpoint.get("openLink")`/api/email/unsubscribe`,
	),
) {}

const redirectTo = (location: string) =>
	HttpServerResponse.empty({
		status: 303,
		headers: { Location: location, "Cache-Control": "no-store" },
	});

// Moves the signed address out of the page's own URL, which analytics record.
const ApiLive = HttpApiBuilder.api(Api).pipe(
	Layer.provide(
		HttpApiBuilder.group(Api, "root", (handlers) =>
			handlers.handle("openLink", () =>
				Effect.gen(function* () {
					const request = yield* HttpServerRequest.HttpServerRequest;
					const { searchParams } = new URL(request.url, "http://localhost");
					const email = searchParams.get("email") ?? "";
					const token = searchParams.get("token") ?? "";
					if (!isUnsubscribeToken(email, token)) {
						return redirectTo("/unsubscribe?invalid=1");
					}
					return redirectTo("/unsubscribe").pipe(
						HttpServerResponse.unsafeSetCookie(
							UNSUBSCRIBE_COOKIE,
							unsubscribeCookieValue({ email, token }),
							{
								...unsubscribeCookieOptions,
								maxAge: Duration.seconds(unsubscribeCookieOptions.maxAge),
							},
						),
					);
				}),
			),
		),
	),
);

const handler = apiToHandler(ApiLive);

export const GET = (request: Request) => handler(request);
