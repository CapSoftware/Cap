import { isBlockedAccountEmail } from "@cap/database/auth/domain-utils";
import { isCrossSiteCookieWrite } from "@cap/database/auth/request-site";
import * as Db from "@cap/database/schema";
import {
	CurrentUser,
	type DatabaseError,
	HttpAuthMiddleware,
	UserId,
} from "@cap/web-domain";
import { HttpApiError, HttpServerRequest } from "@effect/platform";
import * as Dz from "drizzle-orm";
import { type Cause, Effect, Layer, Option, Schema } from "effect";

import { Database } from "./Database.ts";

export const getCurrentUser = Effect.gen(function* () {
	const db = yield* Database;
	const request = yield* Effect.serviceOption(
		HttpServerRequest.HttpServerRequest,
	);

	if (
		Option.isSome(request) &&
		isCrossSiteCookieWrite({
			method: request.value.method,
			url: request.value.originalUrl,
			headers: new Headers(request.value.headers),
		})
	)
		return Option.none<typeof Db.users.$inferSelect>();

	const { session, user } = yield* Effect.tryPromise(async () => {
		const { getSessionUser } = await import("@cap/database/auth/session");
		return getSessionUser();
	});

	return yield* Option.fromNullable(session).pipe(
		Option.map((session) =>
			Effect.gen(function* () {
				if (user && user.id === (session.user as { id: string }).id)
					return Option.some(user);

				const [currentUser] = yield* db.use((db) =>
					db
						.select()
						.from(Db.users)
						.where(
							Dz.eq(
								Db.users.id,
								UserId.make((session.user as { id: string }).id),
							),
						),
				);

				return Option.fromNullable(currentUser);
			}),
		),
		Effect.transposeOption,
		Effect.map(Option.flatten),
	);
}).pipe(Effect.withSpan("getCurrentUser"));

const getApiKeyUser = (apiKey: string) =>
	Effect.gen(function* () {
		const database = yield* Database;
		const [entry] = yield* database.use((db) =>
			db
				.select()
				.from(Db.users)
				.leftJoin(Db.authApiKeys, Dz.eq(Db.users.id, Db.authApiKeys.userId))
				.where(Dz.eq(Db.authApiKeys.id, apiKey)),
		);
		return Option.fromNullable(entry?.users).pipe(
			Option.filter((user) => !isBlockedAccountEmail(user.email)),
		);
	});

export const makeCurrentUser = (
	user: Option.Option.Value<Effect.Effect.Success<typeof getCurrentUser>>,
) =>
	CurrentUser.of({
		id: user.id,
		email: user.email,
		activeOrganizationId: user.activeOrganizationId,
		iconUrlOrKey: Option.fromNullable(user.image),
	});

export const makeCurrentUserLayer = (
	user: Option.Option.Value<Effect.Effect.Success<typeof getCurrentUser>>,
) => Layer.succeed(CurrentUser, makeCurrentUser(user));

export const HttpAuthMiddlewareLive = Layer.effect(
	HttpAuthMiddleware,
	Effect.gen(function* () {
		const database = yield* Database;

		return HttpAuthMiddleware.of(
			Effect.gen(function* () {
				const headers = yield* HttpServerRequest.schemaHeaders(
					Schema.Struct({ authorization: Schema.optional(Schema.String) }),
				);
				const authHeader = headers.authorization?.split(" ")[1];

				const user =
					authHeader?.length === 36
						? yield* getApiKeyUser(authHeader)
						: yield* getCurrentUser;

				return yield* user.pipe(
					Option.map(makeCurrentUser),
					Effect.catchTag("NoSuchElementException", () =>
						Effect.fail(new HttpApiError.Unauthorized()),
					),
				);
			}).pipe(
				Effect.provideService(Database, database),
				Effect.catchTags({
					UnknownException: () =>
						Effect.fail(new HttpApiError.InternalServerError()),
					DatabaseError: () =>
						Effect.fail(new HttpApiError.InternalServerError()),
					ParseError: () => Effect.fail(new HttpApiError.BadRequest()),
				}),
			),
		);
	}),
);

export const provideOptionalAuth = <A, E, R>(
	app: Effect.Effect<A, E, R>,
): Effect.Effect<A, E | DatabaseError | Cause.UnknownException, R | Database> =>
	Effect.gen(function* () {
		const user = yield* getCurrentUser;

		return yield* user.pipe(
			Option.match({
				onNone: () => app,
				onSome: (user) => app.pipe(Effect.provide(makeCurrentUserLayer(user))),
			}),
		);
	});

export const provideOptionalAuthWithApiKey = <A, E, R>(
	app: Effect.Effect<A, E, R>,
): Effect.Effect<A, E | DatabaseError | Cause.UnknownException, R | Database> =>
	Effect.gen(function* () {
		const request = yield* Effect.serviceOption(
			HttpServerRequest.HttpServerRequest,
		);
		const apiKey =
			Option.getOrUndefined(request)?.headers.authorization?.split(" ")[1];
		const user =
			apiKey?.length === 36
				? yield* getApiKeyUser(apiKey)
				: yield* getCurrentUser;

		return yield* user.pipe(
			Option.match({
				onNone: () => app,
				onSome: (user) => app.pipe(Effect.provide(makeCurrentUserLayer(user))),
			}),
		);
	});
