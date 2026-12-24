import "server-only";

import {
	comments,
	folders,
	organizations,
	sharedVideos,
	spaces,
	spaceVideos,
	users,
	videoNotes,
	videos,
	videoUploads,
} from "@cap/database/schema";
import {
	Database,
	ImageUploads,
	resolveEffectiveVideoRules,
} from "@cap/web-backend";
import type { ImageUpload, Organisation, Space, Video } from "@cap/web-domain";
import { CurrentUser, Folder } from "@cap/web-domain";
import { and, desc, eq, inArray, isNull } from "drizzle-orm";
import { sql } from "drizzle-orm/sql";
import { Effect } from "effect";
import { readableNoteExcerpts } from "./note-excerpts";

export const getFolderById = Effect.fn(function* (folderId: string) {
	if (!folderId) throw new Error("Folder ID is required");
	const db = yield* Database;

	const [folder] = yield* db.use((db) =>
		db
			.select()
			.from(folders)
			.where(eq(folders.id, Folder.FolderId.make(folderId))),
	);

	if (!folder) throw new Error("Folder not found");

	return folder;
});

export const getFolderBreadcrumb = Effect.fn(function* (
	folderId: Folder.FolderId,
) {
	const breadcrumb: Array<{
		id: Folder.FolderId;
		name: string;
		color: "normal" | "blue" | "red" | "yellow";
	}> = [];
	let currentFolderId = folderId;

	while (currentFolderId) {
		const folder = yield* getFolderById(currentFolderId);
		if (!folder) break;

		breadcrumb.unshift({
			id: folder.id,
			name: folder.name,
			color: folder.color,
		});

		if (!folder.parentId) break;
		currentFolderId = folder.parentId;
	}

	return breadcrumb;
});

// Helper function to fetch shared spaces data for videos
const getSharedSpacesForVideos = Effect.fn(function* (
	videoIds: Video.VideoId[],
) {
	if (videoIds.length === 0) return {};
	const db = yield* Database;

	const [spaceSharing, orgSharing] = yield* Effect.all(
		[
			db.use((db) =>
				db
					.select({
						videoId: spaceVideos.videoId,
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
					.where(
						sql`${spaceVideos.videoId} IN (${sql.join(
							videoIds.map((id) => sql`${id}`),
							sql`, `,
						)})`,
					),
			),
			db.use((db) =>
				db
					.select({
						videoId: sharedVideos.videoId,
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
					.where(
						sql`${sharedVideos.videoId} IN (${sql.join(
							videoIds.map((id) => sql`${id}`),
							sql`, `,
						)})`,
					),
			),
		],
		{ concurrency: "unbounded" },
	);

	// Combine and group by videoId
	const sharedSpacesMap: Record<
		string,
		Array<{
			id: string;
			name: string;
			organizationId: string;
			iconUrl: ImageUpload.ImageUrlOrKey | null;
			isOrg: boolean;
			settings?: (typeof spaces.$inferSelect)["settings"];
			hasPassword: boolean;
		}>
	> = {};

	// Add space-level sharing
	spaceSharing.forEach((space) => {
		const spaces = sharedSpacesMap[space.videoId] ?? [];
		sharedSpacesMap[space.videoId] = spaces;
		spaces.push({
			id: space.id,
			name: space.name,
			organizationId: space.organizationId,
			iconUrl: space.iconUrl,
			isOrg: false,
			settings: space.settings,
			hasPassword: space.hasPassword,
		});
	});

	// Add organization-level sharing
	orgSharing.forEach((org) => {
		const spaces = sharedSpacesMap[org.videoId] ?? [];
		sharedSpacesMap[org.videoId] = spaces;

		spaces.push({
			id: org.id,
			name: org.name,
			organizationId: org.organizationId,
			iconUrl: org.iconUrl,
			isOrg: true,
			settings: null,
			hasPassword: false,
		});
	});

	return sharedSpacesMap;
});

export const getVideosByFolderId = Effect.fn(function* (
	folderId: Folder.FolderId,
	root:
		| { variant: "user" }
		| { variant: "space"; spaceId: Space.SpaceIdOrOrganisationId }
		| { variant: "org"; organizationId: Organisation.OrganisationId },
) {
	if (!folderId) throw new Error("Folder ID is required");
	const db = yield* Database;
	const imageUploads = yield* ImageUploads;
	const viewer = yield* CurrentUser;

	const videoData = yield* db.use((db) => {
		const folderVideosPage =
			root.variant === "space"
				? db
						.selectDistinct({
							id: videos.id,
							effectiveCreatedAt: videos.effectiveCreatedAt,
						})
						.from(spaceVideos)
						.innerJoin(videos, eq(spaceVideos.videoId, videos.id))
						.leftJoin(organizations, eq(videos.orgId, organizations.id))
						.where(
							and(
								eq(spaceVideos.folderId, folderId),
								isNull(organizations.tombstoneAt),
							),
						)
						.orderBy(desc(videos.effectiveCreatedAt), desc(videos.id))
						.as("folder_videos_page")
				: root.variant === "org"
					? db
							.selectDistinct({
								id: videos.id,
								effectiveCreatedAt: videos.effectiveCreatedAt,
							})
							.from(sharedVideos)
							.innerJoin(videos, eq(sharedVideos.videoId, videos.id))
							.leftJoin(
								organizations,
								eq(sharedVideos.organizationId, organizations.id),
							)
							.where(
								and(
									eq(sharedVideos.folderId, folderId),
									isNull(organizations.tombstoneAt),
								),
							)
							.orderBy(desc(videos.effectiveCreatedAt), desc(videos.id))
							.as("folder_videos_page")
					: db
							.select({ id: videos.id })
							.from(videos)
							.where(
								and(eq(videos.folderId, folderId), isNull(videos.archivedAt)),
							)
							.orderBy(desc(videos.effectiveCreatedAt), desc(videos.id))
							.as("folder_videos_page");

		return db
			.select({
				id: videos.id,
				ownerId: videos.ownerId,
				name: videos.name,
				createdAt: videos.createdAt,
				public: videos.public,
				metadata: videos.metadata,
				source: videos.source,
				isScreenshot: videos.isScreenshot,
				duration: videos.duration,
				settings: videos.settings,
				orgId: videos.orgId,
				totalComments: sql<number>`(SELECT COUNT(*) FROM ${comments} WHERE ${comments.videoId} = ${videos.id} AND ${comments.type} = 'text')`,
				totalReactions: sql<number>`(SELECT COUNT(*) FROM ${comments} WHERE ${comments.videoId} = ${videos.id} AND ${comments.type} = 'emoji')`,
				sharedOrganizations: sql<
					{
						id: string;
						name: string;
						iconUrl: ImageUpload.ImageUrlOrKey | null;
					}[]
				>`
        COALESCE(
          JSON_ARRAYAGG(
            JSON_OBJECT(
              'id', ${organizations.id},
              'name', ${organizations.name},
              'iconUrl', ${organizations.iconUrl}
            )
          ),
          JSON_ARRAY()
        )
      `,

				ownerName: users.name,
				effectiveDate: videos.effectiveCreatedAt,
				hasPassword: sql`${videos.password} IS NOT NULL`.mapWith(Boolean),
				hasActiveUpload:
					sql`${videoUploads.videoId} IS NOT NULL AND ${videos.isScreenshot} = false`.mapWith(
						Boolean,
					),
				isNote: videos.isNote,
				noteExcerpt: videoNotes.excerpt,
			})
			.from(videos)
			.innerJoin(folderVideosPage, eq(videos.id, folderVideosPage.id))
			.leftJoin(sharedVideos, eq(videos.id, sharedVideos.videoId))
			.leftJoin(
				organizations,
				eq(sharedVideos.organizationId, organizations.id),
			)
			.leftJoin(users, eq(videos.ownerId, users.id))
			.leftJoin(videoUploads, eq(videos.id, videoUploads.videoId))
			.leftJoin(videoNotes, eq(videos.id, videoNotes.videoId))
			.groupBy(
				videos.id,
				videos.ownerId,
				videos.name,
				videos.createdAt,
				videos.public,
				videos.metadata,
				videos.source,
				videos.isScreenshot,
				videos.isNote,
				videoNotes.excerpt,
				videos.duration,
				videos.settings,
				videos.orgId,
				videos.password,
				users.name,
			)
			.orderBy(desc(videos.effectiveCreatedAt), desc(videos.id));
	});

	const videoIds = videoData.map((video) => video.id);
	const orgIds = Array.from(new Set(videoData.map((video) => video.orgId)));
	const [sharedSpacesMap, organizationSettingsRows] = yield* Effect.all(
		[
			getSharedSpacesForVideos(videoIds),
			orgIds.length > 0
				? db.use((db) =>
						db
							.select({
								id: organizations.id,
								settings: organizations.settings,
							})
							.from(organizations)
							.where(inArray(organizations.id, orgIds)),
					)
				: Effect.succeed([]),
		],
		{ concurrency: "unbounded" },
	);
	const organizationSettingsById = Object.fromEntries(
		organizationSettingsRows.map((organization) => [
			organization.id,
			organization.settings,
		]),
	);

	// Process the video data to match the expected format
	const excerptOf = yield* Effect.promise(() =>
		readableNoteExcerpts(videoData, viewer.id),
	);
	const processedVideoData = yield* Effect.all(
		videoData.map(
			Effect.fn(function* (video) {
				const sharedSpaces = sharedSpacesMap[video.id] ?? [];
				const rules = resolveEffectiveVideoRules({
					videoSettings: video.settings,
					organizationSettings: organizationSettingsById[video.orgId] ?? null,
					spaces: sharedSpaces.filter((space) => !space.isOrg),
				});
				const resolvedSharedSpaces = yield* Effect.all(
					sharedSpaces.map(
						Effect.fn(function* (space) {
							return {
								...space,
								iconUrl: space.iconUrl
									? yield* imageUploads.resolveImageUrl(space.iconUrl)
									: null,
							};
						}),
					),
				);

				return {
					id: video.id as Video.VideoId, // Cast to Video.VideoId branded type
					ownerId: video.ownerId,
					name: video.name,
					createdAt: video.createdAt,
					public: video.public,
					totalComments: video.totalComments,
					totalReactions: video.totalReactions,
					sharedOrganizations: yield* Effect.all(
						(video.sharedOrganizations ?? [])
							.filter((organization) => organization.id !== null)
							.map(
								Effect.fn(function* (org) {
									return {
										...org,
										iconUrl: org.iconUrl
											? yield* imageUploads.resolveImageUrl(org.iconUrl)
											: null,
									};
								}),
							),
					),
					sharedSpaces: resolvedSharedSpaces,
					ownerName: video.ownerName ?? "",
					metadata: video.metadata as
						| {
								customCreatedAt?: string;
								[key: string]: unknown;
						  }
						| undefined,
					source: video.source,
					duration: video.duration ?? undefined,
					isScreenshot: video.isScreenshot,
					isNote: video.isNote,
					noteExcerpt: excerptOf(video),
					hasPassword: video.hasPassword,
					hasInheritedPassword: rules.hasInheritedPassword,
					inheritedPasswordSources: rules.inheritedPasswordSources,
					inheritedSpaceSettings: rules.inheritedSettings,
					settings: video.settings,
					hasActiveUpload: video.hasActiveUpload,
					foldersData: [], // Empty array since videos in a folder don't need folder data
				};
			}),
		),
	);

	return processedVideoData;
});

export const getChildFolders = Effect.fn(function* (
	folderId: Folder.FolderId,
	root:
		| { variant: "user" }
		| { variant: "space"; spaceId: Space.SpaceIdOrOrganisationId }
		| { variant: "org"; organizationId: Organisation.OrganisationId },
) {
	const db = yield* Database;

	const user = yield* CurrentUser;
	if (!user.activeOrganizationId) throw new Error("No active organization");
	const videoCount =
		root.variant === "space"
			? sql<number>`(
					SELECT COUNT(*) FROM ${spaceVideos}
					WHERE ${spaceVideos.folderId} = ${folders.id}
						AND ${spaceVideos.spaceId} = ${root.spaceId}
				)`
			: root.variant === "org"
				? sql<number>`(
						SELECT COUNT(*) FROM ${sharedVideos}
						WHERE ${sharedVideos.folderId} = ${folders.id}
							AND ${sharedVideos.organizationId} = ${root.organizationId}
					)`
				: sql<number>`(
						SELECT COUNT(*) FROM ${videos}
						WHERE ${videos.folderId} = ${folders.id}
							AND ${videos.archivedAt} IS NULL
					)`;

	const childFolders = yield* db.use((db) =>
		db
			.select({
				id: folders.id,
				name: folders.name,
				color: folders.color,
				public: folders.public,
				parentId: folders.parentId,
				organizationId: folders.organizationId,
				createdAt: folders.createdAt,
				// Nest the correlated query so Drizzle's single-table selection
				// rewrite preserves the outer folders.id reference.
				videoCount: sql<number>`${videoCount}`.mapWith(Number),
			})
			.from(folders)
			.where(
				and(
					eq(folders.parentId, folderId),
					root.variant === "space"
						? eq(folders.spaceId, root.spaceId)
						: root.variant === "org"
							? eq(folders.spaceId, root.organizationId)
							: isNull(folders.spaceId),
				),
			),
	);

	return childFolders;
});
