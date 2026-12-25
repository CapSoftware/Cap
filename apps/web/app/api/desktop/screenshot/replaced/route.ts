import { videos } from "@cap/database/schema";
import { Database } from "@cap/web-backend";
import { CurrentUser, HttpAuthMiddleware, Video } from "@cap/web-domain";
import {
	HttpApi,
	HttpApiBuilder,
	HttpApiEndpoint,
	HttpApiError,
	HttpApiGroup,
	HttpApiSchema,
	HttpServerRequest,
} from "@effect/platform";
import { and, eq } from "drizzle-orm";
import { Effect, Layer, Option, Schema } from "effect";
import { invalidateReplacedScreenshot } from "@/lib/desktop-reupload";
import { isRateLimited, RATE_LIMIT_IDS } from "@/lib/rate-limit";
import { apiToHandler } from "@/lib/server";

class ScreenshotReplacedRateLimited extends Schema.TaggedError<ScreenshotReplacedRateLimited>()(
	"ScreenshotReplacedRateLimited",
	{},
	HttpApiSchema.annotations({ status: 429 }),
) {}

class Api extends HttpApi.make("ScreenshotReplacedApi").add(
	HttpApiGroup.make("root").add(
		HttpApiEndpoint.post("replaced")`/api/desktop/screenshot/replaced`
			.setPayload(Schema.Struct({ videoId: Video.VideoId }))
			.addSuccess(Schema.Struct({ invalidated: Schema.Boolean }))
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.NotFound)
			.addError(HttpApiError.InternalServerError)
			.addError(ScreenshotReplacedRateLimited)
			.middleware(HttpAuthMiddleware),
	),
) {}

const ApiLive = HttpApiBuilder.api(Api).pipe(
	Layer.provide(
		HttpApiBuilder.group(Api, "root", (handlers) =>
			handlers.handle("replaced", ({ payload }) =>
				Effect.gen(function* () {
					const user = yield* CurrentUser;
					const request = yield* HttpServerRequest.HttpServerRequest;
					const headers = new Headers();
					for (const [name, value] of Object.entries(request.headers))
						headers.set(name, value);
					if (
						yield* Effect.promise(() =>
							isRateLimited(RATE_LIMIT_IDS.DESKTOP_SCREENSHOT_REPLACED, {
								headers,
								key: `desktop-screenshot-replaced:${user.id}`,
							}),
						)
					)
						return yield* new ScreenshotReplacedRateLimited();

					const database = yield* Database;
					const [video] = yield* database
						.use((client) =>
							client
								.select({
									id: videos.id,
									ownerId: videos.ownerId,
									isScreenshot: videos.isScreenshot,
									bucket: videos.bucket,
									storageIntegrationId: videos.storageIntegrationId,
								})
								.from(videos)
								.where(
									and(
										eq(videos.id, payload.videoId),
										eq(videos.ownerId, user.id),
									),
								),
						)
						.pipe(
							Effect.catchTag("DatabaseError", (error) =>
								Effect.logError(error).pipe(
									Effect.andThen(
										Effect.fail(new HttpApiError.InternalServerError()),
									),
								),
							),
						);
					if (!video) return yield* new HttpApiError.NotFound();
					if (!video.isScreenshot) return yield* new HttpApiError.BadRequest();

					const invalidated = yield* Effect.tryPromise(() =>
						invalidateReplacedScreenshot({
							id: video.id,
							ownerId: video.ownerId,
							bucketId: Option.fromNullable(video.bucket),
							storageIntegrationId: Option.fromNullable(
								video.storageIntegrationId,
							),
						}),
					).pipe(
						Effect.catchAll((error) =>
							Effect.logError(error).pipe(
								Effect.andThen(
									Effect.fail(new HttpApiError.InternalServerError()),
								),
							),
						),
					);
					return { invalidated };
				}),
			),
		),
	),
);

const handler = apiToHandler(ApiLive);

export const POST = handler;
