import "server-only";

import { db } from "@cap/database";
import { users, videos } from "@cap/database/schema";
import { userIsPro } from "@cap/utils";
import { provideOptionalAuth, VideosPolicy } from "@cap/web-backend";
import { Video } from "@cap/web-domain";
import { and, eq, inArray } from "drizzle-orm";
import { Effect, Exit, Option } from "effect";
import { runPromise } from "@/lib/server";
import { isShareOverLinkLimit } from "@/lib/share-view-access";

export async function viewableNoteIds(
	ids: readonly string[],
): Promise<Set<string>> {
	const notes = await db()
		.select({
			id: videos.id,
			ownerId: videos.ownerId,
			orgId: videos.orgId,
			public: videos.public,
			password: videos.password,
			createdAt: videos.createdAt,
			isScreenshot: videos.isScreenshot,
			stripeSubscriptionStatus: users.stripeSubscriptionStatus,
			thirdPartyStripeSubscriptionId: users.thirdPartyStripeSubscriptionId,
		})
		.from(videos)
		.innerJoin(users, eq(videos.ownerId, users.id))
		.where(
			and(
				inArray(
					videos.id,
					ids.map((id) => Video.VideoId.make(id)),
				),
				eq(videos.isNote, true),
			),
		);
	const decisions = await Effect.flatMap(VideosPolicy, (policy) =>
		policy.canViewLoadedBulk(
			notes.map((note) => [note, Option.fromNullable(note.password)] as const),
		),
	).pipe(provideOptionalAuth, runPromise);
	const viewable = await Promise.all(
		notes.map(async (note, index) => {
			const decision = decisions[index];
			if (!decision || !Exit.isSuccess(decision)) return null;
			return (await isShareOverLinkLimit(note, userIsPro(note)))
				? null
				: note.id;
		}),
	);
	return new Set(viewable.filter((id) => id !== null));
}
