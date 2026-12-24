"use server";

import { db } from "@cap/database";
import {
	organizations,
	users,
	type VideoNoteTranscriptTurn,
	videoNotes,
	videos,
} from "@cap/database/schema";
import { userIsPro } from "@cap/utils";
import { provideOptionalAuth } from "@cap/web-backend";
import type { Video } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import { Effect, Exit, Option } from "effect";
import * as EffectRuntime from "@/lib/server";
import {
	canShowNoteTranscript,
	getSharedSpacesForVideo,
	isShareOverLinkLimit,
	resolveShareVideoRules,
	viewableShareVideo,
} from "@/lib/share-view-access";

export type NoteTranscriptResult =
	| { success: true; turns: VideoNoteTranscriptTurn[] }
	| { success: false };

export async function getNoteTranscript(
	videoId: Video.VideoId,
): Promise<NoteTranscriptResult> {
	if (typeof videoId !== "string" || videoId.length === 0)
		return { success: false };

	const exit = await Effect.gen(function* () {
		const [row] = yield* Effect.promise(() =>
			db()
				.select({
					id: videos.id,
					ownerId: videos.ownerId,
					orgId: videos.orgId,
					public: videos.public,
					password: videos.password,
					createdAt: videos.createdAt,
					isScreenshot: videos.isScreenshot,
					isNote: videos.isNote,
					videoSettings: videos.settings,
					orgSettings: organizations.settings,
					organizationTombstoneAt: organizations.tombstoneAt,
					ownerStripeSubscriptionStatus: users.stripeSubscriptionStatus,
					ownerThirdPartyStripeSubscriptionId:
						users.thirdPartyStripeSubscriptionId,
				})
				.from(videos)
				.innerJoin(users, eq(videos.ownerId, users.id))
				.leftJoin(organizations, eq(videos.orgId, organizations.id))
				.where(eq(videos.id, videoId)),
		);
		return yield* viewableShareVideo(row);
	}).pipe(provideOptionalAuth, EffectRuntime.runPromiseExit);

	if (Exit.isFailure(exit) || Option.isNone(exit.value))
		return { success: false };

	const video = exit.value.value;
	if (!video.isNote) return { success: false };

	const [overShareLimit, { sharedSpaces }] = await Promise.all([
		isShareOverLinkLimit(
			video,
			userIsPro({
				stripeSubscriptionStatus: video.ownerStripeSubscriptionStatus,
				thirdPartyStripeSubscriptionId:
					video.ownerThirdPartyStripeSubscriptionId,
			}),
		),
		getSharedSpacesForVideo(video.id),
	]);
	const rules = resolveShareVideoRules({
		videoSettings: video.videoSettings,
		organizationSettings: video.orgSettings,
		sharedSpaces,
	});
	if (!canShowNoteTranscript({ overShareLimit, settings: rules.settings }))
		return { success: false };

	const [note] = await db()
		.select({ transcript: videoNotes.transcript })
		.from(videoNotes)
		.where(eq(videoNotes.videoId, video.id))
		.limit(1);
	const turns = Array.isArray(note?.transcript) ? note.transcript : [];

	return turns.length > 0 ? { success: true, turns } : { success: false };
}
