import { db } from "@cap/database";
import {
	organizations,
	sharedVideos,
	spaces,
	spaceVideos,
} from "@cap/database/schema";
import {
	resolveEffectiveVideoRules,
	type ViewerSettings,
} from "@cap/web-backend";
import {
	VideosPolicy,
	type ViewableVideo,
} from "@cap/web-backend/src/Videos/VideosPolicy";
import type { Organisation, User, Video } from "@cap/web-domain";
import { eq, sql } from "drizzle-orm";
import { Effect, Option } from "effect";
import { cache } from "react";
import type { OrganizationSettings } from "@/app/(org)/dashboard/dashboard-data";
import { isVideoOverShareableLinkLimit } from "@/lib/shareable-link-quota";

type LoadedShareVideo = ViewableVideo & {
	password: string | null;
	organizationTombstoneAt: Date | null;
};

export const viewableShareVideo = <T extends LoadedShareVideo>(
	row: T | undefined,
) =>
	Effect.gen(function* () {
		if (!row) return Option.none<T>();
		const videosPolicy = yield* VideosPolicy;
		yield* videosPolicy.canViewLoaded(row, Option.fromNullable(row.password));
		return row.organizationTombstoneAt === null
			? Option.some(row)
			: Option.none<T>();
	});

export async function isOrganizationDeleted(
	organizationId: Organisation.OrganisationId,
): Promise<boolean> {
	const [organization] = await db()
		.select({ tombstoneAt: organizations.tombstoneAt })
		.from(organizations)
		.where(eq(organizations.id, organizationId))
		.limit(1);
	return !organization || organization.tombstoneAt !== null;
}

export const getSharedSpacesForVideo = cache(
	async function getSharedSpacesForVideo(videoId: Video.VideoId) {
		// Space-level and organization-level sharing are independent queries.
		const [spaceSharing, orgSharing] = await Promise.all([
			db()
				.select({
					id: spaces.id,
					name: spaces.name,
					organizationId: spaces.organizationId,
					iconUrl: spaces.iconUrl,
					settings: spaces.settings,
					hasPassword: sql`${spaces.password} IS NOT NULL`.mapWith(Boolean),
				})
				.from(spaceVideos)
				.innerJoin(spaces, eq(spaceVideos.spaceId, spaces.id))
				.innerJoin(organizations, eq(spaces.organizationId, organizations.id))
				.where(eq(spaceVideos.videoId, videoId)),
			db()
				.select({
					id: organizations.id,
					name: organizations.name,
					organizationId: organizations.id,
					iconUrl: organizations.iconUrl,
				})
				.from(sharedVideos)
				.innerJoin(
					organizations,
					eq(sharedVideos.organizationId, organizations.id),
				)
				.where(eq(sharedVideos.videoId, videoId)),
		]);

		const sharedSpaces: Array<{
			id: string;
			name: string;
			organizationId: string;
			iconUrl?: string;
			settings?: OrganizationSettings | null;
			hasPassword?: boolean;
		}> = [];

		// Add space-level sharing
		spaceSharing.forEach((space) => {
			sharedSpaces.push({
				id: space.id,
				name: space.name,
				organizationId: space.organizationId,
				iconUrl: space.iconUrl || undefined,
				settings: space.settings,
				hasPassword: space.hasPassword,
			});
		});

		// Add organization-level sharing
		orgSharing.forEach((org) => {
			sharedSpaces.push({
				id: org.id,
				name: org.name,
				organizationId: org.organizationId,
				iconUrl: org.iconUrl || undefined,
				settings: null,
				hasPassword: false,
			});
		});

		return {
			sharedSpaces,
			sharedOrganizations: orgSharing.map(({ id, name }) => ({ id, name })),
		};
	},
);

type SharedSpaces = Awaited<
	ReturnType<typeof getSharedSpacesForVideo>
>["sharedSpaces"];

export const resolveShareVideoRules = ({
	videoSettings,
	organizationSettings,
	sharedSpaces,
}: {
	videoSettings?: ViewerSettings | null;
	organizationSettings?: ViewerSettings | null;
	sharedSpaces: SharedSpaces;
}) =>
	resolveEffectiveVideoRules({
		videoSettings,
		organizationSettings,
		spaces: sharedSpaces.filter((space) => space.id !== space.organizationId),
	});

// Fail-open: a broken count must never take the share page down.
export const isShareOverLinkLimit = (
	video: {
		id: Video.VideoId;
		ownerId: User.UserId;
		createdAt: Date;
		isScreenshot: boolean;
	},
	ownerIsPro: boolean,
): Promise<boolean> =>
	ownerIsPro
		? Promise.resolve(false)
		: isVideoOverShareableLinkLimit(video).catch((error) => {
				console.error(
					`[ShareVideoPage] Shareable link quota check failed for ${video.id}:`,
					error,
				);
				return false;
			});

export const canShowNoteTranscript = ({
	overShareLimit,
	settings,
}: {
	overShareLimit: boolean;
	settings: ViewerSettings;
}) => !overShareLimit && !settings.disableTranscript;
