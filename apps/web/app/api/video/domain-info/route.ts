import { organizations } from "@cap/database/schema";
import { Database, provideOptionalAuth, Videos } from "@cap/web-backend";
import { CurrentUser, Video } from "@cap/web-domain";
import {
	HttpApi,
	HttpApiBuilder,
	HttpApiEndpoint,
	HttpApiGroup,
	HttpServerResponse,
} from "@effect/platform";
import { and, eq, isNull } from "drizzle-orm";
import { Effect, Layer, Option, Schema } from "effect";
import { apiToHandler } from "@/lib/server";

const privateHeaders = { "Cache-Control": "private, no-store" };

class Api extends HttpApi.make("VideoDomainInfo").add(
	HttpApiGroup.make("video").add(
		HttpApiEndpoint.get("domainInfo")`/api/video/domain-info`.setUrlParams(
			Schema.Struct({ videoId: Schema.optional(Schema.String) }),
		),
	),
) {}

const getDomainInfo = (videoId: string | undefined) =>
	Effect.gen(function* () {
		if (!videoId) {
			return HttpServerResponse.unsafeJson(
				{ error: "Video ID is required" },
				{ status: 400, headers: privateHeaders },
			);
		}

		const videos = yield* Videos;
		const viewable = yield* videos
			.getByIdForViewing(Video.VideoId.make(videoId))
			.pipe(
				Effect.catchTags({
					PolicyDenied: () => Effect.succeedNone,
					VerifyVideoPasswordError: () => Effect.succeedNone,
				}),
			);
		if (Option.isNone(viewable)) {
			return HttpServerResponse.unsafeJson(
				{ error: "Video not found" },
				{ status: 404, headers: privateHeaders },
			);
		}

		const [video] = viewable.value;
		const viewer = yield* Effect.serviceOption(CurrentUser);
		if (Option.exists(viewer, (user) => user.id === video.ownerId)) {
			const database = yield* Database;
			const [organization] = yield* database.use((db) =>
				db
					.select({
						customDomain: organizations.customDomain,
						domainVerified: organizations.domainVerified,
					})
					.from(organizations)
					.where(
						and(
							eq(organizations.id, video.orgId),
							isNull(organizations.tombstoneAt),
						),
					)
					.limit(1),
			);

			if (organization?.customDomain && organization.domainVerified) {
				return HttpServerResponse.unsafeJson(
					{ customDomain: organization.customDomain, domainVerified: true },
					{ headers: privateHeaders },
				);
			}
		}

		return HttpServerResponse.unsafeJson(
			{ customDomain: null, domainVerified: false },
			{ headers: privateHeaders },
		);
	}).pipe(
		provideOptionalAuth,
		Effect.catchAll((error) =>
			Effect.logError("Failed to resolve video domain", error).pipe(
				Effect.as(
					HttpServerResponse.unsafeJson(
						{ error: "Internal server error" },
						{ status: 500, headers: privateHeaders },
					),
				),
			),
		),
	);

const ApiLive = HttpApiBuilder.api(Api).pipe(
	Layer.provide(
		HttpApiBuilder.group(Api, "video", (handlers) =>
			handlers.handle("domainInfo", ({ urlParams }) =>
				getDomainInfo(urlParams.videoId),
			),
		),
	),
);

export const GET = apiToHandler(ApiLive);
