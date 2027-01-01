import { getCurrentUser } from "@cap/database/auth/session";
import { serverEnv } from "@cap/env";
import {
	HttpApi,
	HttpApiBuilder,
	HttpApiEndpoint,
	HttpApiGroup,
	HttpServerRequest,
	HttpServerResponse,
} from "@effect/platform";
import { Duration, Effect, Layer } from "effect";
import {
	BILLING_PATH,
	CARD_UPDATE_COOKIE,
	type CardFixResult,
	cardUpdateTokenMatches,
	completeCardFix,
	paymentRecoveryEnabled,
	UPDATE_CARD_PATH,
} from "@/lib/billing/payment-recovery";
import { isRateLimited, RATE_LIMIT_IDS } from "@/lib/rate-limit";
import { apiToHandler } from "@/lib/server";

export const dynamic = "force-dynamic";

class Api extends HttpApi.make("CapCardUpdateCompleteApi").add(
	HttpApiGroup.make("root").add(
		HttpApiEndpoint.get(
			"completeCardUpdate",
		)`/api/billing/update-card/complete`,
	),
) {}

const billingRedirect = (result?: CardFixResult) => {
	const url = new URL(BILLING_PATH, serverEnv().WEB_URL);
	if (result) url.searchParams.set("card", result);
	return HttpServerResponse.redirect(url, { status: 303 }).pipe(
		HttpServerResponse.unsafeSetCookie(CARD_UPDATE_COOKIE, "", {
			httpOnly: true,
			secure: serverEnv().WEB_URL.startsWith("https://"),
			sameSite: "lax",
			path: UPDATE_CARD_PATH,
			maxAge: Duration.zero,
		}),
	);
};

const ApiLive = HttpApiBuilder.api(Api).pipe(
	Layer.provide(
		HttpApiBuilder.group(Api, "root", (handlers) =>
			handlers.handle("completeCardUpdate", () =>
				Effect.gen(function* () {
					if (!paymentRecoveryEnabled()) return billingRedirect();
					const webUrl = serverEnv().WEB_URL;
					const request = yield* HttpServerRequest.HttpServerRequest;
					const state = new URL(request.url, webUrl).searchParams.get("state");

					const user = yield* Effect.tryPromise(() => getCurrentUser());
					if (!user) {
						const login = new URL("/login", webUrl);
						login.searchParams.set(
							"next",
							`${UPDATE_CARD_PATH}/complete?${new URLSearchParams({ state: state ?? "" })}`,
						);
						return HttpServerResponse.redirect(login, { status: 303 });
					}
					if (
						!cardUpdateTokenMatches(state, request.cookies[CARD_UPDATE_COOKIE])
					) {
						return billingRedirect();
					}
					const limited = yield* Effect.tryPromise(() =>
						isRateLimited(RATE_LIMIT_IDS.CARD_UPDATE, {
							key: user.id,
							headers: new Headers(request.headers),
						}),
					);
					if (limited) return billingRedirect();

					const result = yield* Effect.tryPromise(() =>
						completeCardFix(user, new Date()),
					);
					return billingRedirect(result);
				}).pipe(
					Effect.catchAll((error) =>
						Effect.sync(() => {
							console.error("Card update follow-up failed", {
								error: String(error),
							});
							return billingRedirect("saved");
						}),
					),
				),
			),
		),
	),
);

export const GET = apiToHandler(ApiLive);
