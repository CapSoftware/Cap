import { getCurrentUser } from "@cap/database/auth/session";
import { serverEnv } from "@cap/env";
import { stripe } from "@cap/utils";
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
	CARD_UPDATE_TTL_MS,
	lapsedPlanCheckoutPath,
	newCardUpdateToken,
	paymentRecoveryEnabled,
	recordCardFixClick,
	UPDATE_CARD_PATH,
} from "@/lib/billing/payment-recovery";
import { isRateLimited, RATE_LIMIT_IDS } from "@/lib/rate-limit";
import { apiToHandler } from "@/lib/server";

export const dynamic = "force-dynamic";

const SOURCES = new Set(["first", "reminder", "final", "banner", "stripe"]);

class Api extends HttpApi.make("CapCardUpdateApi").add(
	HttpApiGroup.make("root").add(
		HttpApiEndpoint.get("startCardUpdate")`/api/billing/update-card`,
	),
) {}

const billingRedirect = () =>
	HttpServerResponse.redirect(new URL(BILLING_PATH, serverEnv().WEB_URL), {
		status: 303,
	});

const ApiLive = HttpApiBuilder.api(Api).pipe(
	Layer.provide(
		HttpApiBuilder.group(Api, "root", (handlers) =>
			handlers.handle("startCardUpdate", () =>
				Effect.gen(function* () {
					if (!paymentRecoveryEnabled()) return billingRedirect();
					const webUrl = serverEnv().WEB_URL;
					const request = yield* HttpServerRequest.HttpServerRequest;
					const from =
						new URL(request.url, webUrl).searchParams.get("from") ?? "";
					const source = SOURCES.has(from) ? from : "other";

					const user = yield* Effect.tryPromise(() => getCurrentUser());
					if (!user) {
						const login = new URL("/login", webUrl);
						login.searchParams.set(
							"next",
							`${UPDATE_CARD_PATH}?${new URLSearchParams({ from: source })}`,
						);
						return HttpServerResponse.redirect(login, { status: 303 });
					}
					const customerId = user.stripeCustomerId;
					if (!customerId) return billingRedirect();
					const limited = yield* Effect.tryPromise(() =>
						isRateLimited(RATE_LIMIT_IDS.CARD_UPDATE, {
							key: user.id,
							headers: new Headers(request.headers),
						}),
					);
					if (limited) return billingRedirect();

					yield* Effect.tryPromise(() =>
						recordCardFixClick(user.id, source, new Date()),
					).pipe(
						Effect.catchAll((error) =>
							Effect.sync(() =>
								console.error("Failed to record card update click", {
									error: String(error),
								}),
							),
						),
					);

					const restart = yield* Effect.tryPromise(() =>
						lapsedPlanCheckoutPath(user),
					).pipe(
						Effect.catchAll((error) =>
							Effect.sync(() => {
								console.error("Lapsed plan lookup failed", {
									error: String(error),
								});
								return null;
							}),
						),
					);
					if (restart) {
						return HttpServerResponse.redirect(new URL(restart, webUrl), {
							status: 303,
						});
					}

					const token = newCardUpdateToken();
					const complete = new URL(`${UPDATE_CARD_PATH}/complete`, webUrl);
					complete.searchParams.set("state", token);
					const session = yield* Effect.tryPromise(() =>
						stripe().billingPortal.sessions.create({
							customer: customerId,
							return_url: new URL(BILLING_PATH, webUrl).toString(),
							flow_data: {
								type: "payment_method_update",
								after_completion: {
									type: "redirect",
									redirect: { return_url: complete.toString() },
								},
							},
						}),
					);
					return HttpServerResponse.redirect(session.url, {
						status: 303,
					}).pipe(
						HttpServerResponse.unsafeSetCookie(CARD_UPDATE_COOKIE, token, {
							httpOnly: true,
							secure: webUrl.startsWith("https://"),
							sameSite: "lax",
							path: UPDATE_CARD_PATH,
							maxAge: Duration.millis(CARD_UPDATE_TTL_MS),
						}),
					);
				}).pipe(
					Effect.catchAll((error) =>
						Effect.sync(() => {
							console.error("Card update could not start", {
								error: String(error),
							});
							return billingRedirect();
						}),
					),
				),
			),
		),
	),
);

export const GET = apiToHandler(ApiLive);
