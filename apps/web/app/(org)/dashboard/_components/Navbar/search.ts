"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import {
	organizationMembers,
	organizations,
	sharedVideos,
	spaceMembers,
	spaces,
	spaceVideos,
	users,
	videos,
	videoTranscriptSearch,
} from "@cap/database/schema";
import { resolveEffectiveVideoRules } from "@cap/web-backend";
import type { Video } from "@cap/web-domain";
import { and, desc, eq, inArray, isNull, or, sql } from "drizzle-orm";
import {
	findTranscriptMoments,
	type TranscriptMoment,
	transcriptSearchWords,
} from "@/lib/transcript-search";
import {
	openTranscriptSearchDocument,
	transcriptSearchTokens,
} from "@/lib/transcript-search-crypto";

const MAX_VIDEO_RESULTS = 8;
const MIN_VIDEO_QUERY_LENGTH = 2;
const MAX_TRANSCRIPT_RESULTS = 6;
const MAX_MOMENTS_PER_VIDEO = 3;
const MIN_TRANSCRIPT_QUERY_LENGTH = 3;
const MAX_QUERY_LENGTH = 80;
const LIKE_ESCAPE = "!";

export type DashboardVideoSearchResult = {
	id: Video.VideoId;
	name: string;
	ownerName: string | null;
	createdAt: string;
	duration: number | null;
	isScreenshot: boolean;
};

export type DashboardTranscriptSearchResult = {
	id: Video.VideoId;
	name: string;
	ownerName: string | null;
	createdAt: string;
	duration: number | null;
	moments: TranscriptMoment[];
	momentCount: number;
};

export type DashboardSearchResults = {
	videos: DashboardVideoSearchResult[];
	transcripts: DashboardTranscriptSearchResult[];
};

const normalizeSearchQuery = (query: string) =>
	query.trim().replace(/\s+/g, " ").slice(0, MAX_QUERY_LENGTH);
const escapeLikePattern = (value: string) =>
	value.replace(/[!%_]/g, (match) => `${LIKE_ESCAPE}${match}`);

export async function searchDashboardVideos(
	query: string,
): Promise<DashboardSearchResults> {
	const user = await getCurrentUser();
	const activeOrganizationId = user?.activeOrganizationId;
	const normalizedQuery = normalizeSearchQuery(query);

	if (
		!user ||
		!activeOrganizationId ||
		normalizedQuery.length < MIN_VIDEO_QUERY_LENGTH
	) {
		return { videos: [], transcripts: [] };
	}

	const database = db();
	const escapedQuery = escapeLikePattern(normalizedQuery);
	const containsPattern = `%${escapedQuery}%`;
	const startsWithPattern = `${escapedQuery}%`;
	const organizationMembershipIds = database
		.select({ organizationId: organizationMembers.organizationId })
		.from(organizationMembers)
		.where(eq(organizationMembers.userId, user.id));
	const sharedVideoIds = database
		.select({ videoId: sharedVideos.videoId })
		.from(sharedVideos)
		.where(eq(sharedVideos.organizationId, activeOrganizationId));
	const accessibleSpaceVideoIds = database
		.select({ videoId: spaceVideos.videoId })
		.from(spaceVideos)
		.innerJoin(spaces, eq(spaceVideos.spaceId, spaces.id))
		.where(
			and(
				eq(spaces.organizationId, activeOrganizationId),
				or(
					eq(spaces.createdById, user.id),
					eq(spaces.privacy, "Public"),
					inArray(
						spaces.id,
						database
							.select({ spaceId: spaceMembers.spaceId })
							.from(spaceMembers)
							.where(eq(spaceMembers.userId, user.id)),
					),
				),
			),
		);

	const accessibleVideo = and(
		eq(videos.orgId, activeOrganizationId),
		isNull(organizations.tombstoneAt),
		or(
			eq(organizations.ownerId, user.id),
			inArray(organizations.id, organizationMembershipIds),
		),
		or(
			eq(videos.ownerId, user.id),
			inArray(videos.id, sharedVideoIds),
			inArray(videos.id, accessibleSpaceVideoIds),
		),
	);

	const titleRows = database
		.select({
			id: videos.id,
			name: videos.name,
			ownerName: users.name,
			createdAt: videos.createdAt,
			duration: videos.duration,
			isScreenshot: videos.isScreenshot,
		})
		.from(videos)
		.innerJoin(organizations, eq(videos.orgId, organizations.id))
		.leftJoin(users, eq(videos.ownerId, users.id))
		.where(
			and(
				accessibleVideo,
				sql`${videos.name} LIKE ${containsPattern} ESCAPE '!'`,
			),
		)
		.orderBy(
			sql`CASE WHEN ${videos.name} LIKE ${startsWithPattern} ESCAPE '!' THEN 0 ELSE 1 END`,
			desc(videos.effectiveCreatedAt),
		)
		.limit(MAX_VIDEO_RESULTS);

	const queryTokens = transcriptSearchTokens(
		activeOrganizationId,
		transcriptSearchWords(normalizedQuery),
	);
	const lastToken = queryTokens.at(-1);
	const requiredTokens =
		queryTokens.length > 1 ? queryTokens.slice(0, -1) : queryTokens;
	const hasToken = (token: string) =>
		sql`${videoTranscriptSearch.tokens} LIKE ${`% ${token} %`}`;

	const transcriptRows =
		normalizedQuery.length < MIN_TRANSCRIPT_QUERY_LENGTH || !lastToken
			? Promise.resolve([])
			: database
					.select({
						id: videos.id,
						name: videos.name,
						ownerName: users.name,
						createdAt: videos.createdAt,
						duration: videos.duration,
						videoSettings: videos.settings,
						organizationSettings: organizations.settings,
						sealed: videoTranscriptSearch.sealed,
					})
					.from(videos)
					.innerJoin(organizations, eq(videos.orgId, organizations.id))
					.innerJoin(
						videoTranscriptSearch,
						eq(videoTranscriptSearch.videoId, videos.id),
					)
					.leftJoin(users, eq(videos.ownerId, users.id))
					.where(
						and(
							accessibleVideo,
							eq(videos.transcriptionStatus, "COMPLETE"),
							eq(videoTranscriptSearch.organizationId, activeOrganizationId),
							...requiredTokens.map(hasToken),
						),
					)
					.orderBy(
						sql`CASE WHEN ${hasToken(lastToken)} THEN 0 ELSE 1 END`,
						desc(videos.effectiveCreatedAt),
					)
					.limit(MAX_TRANSCRIPT_RESULTS * 4);

	const [rows, candidates] = await Promise.all([titleRows, transcriptRows]);

	const candidateSpaces =
		candidates.length === 0
			? []
			: await database
					.select({
						videoId: spaceVideos.videoId,
						id: spaces.id,
						name: spaces.name,
						settings: spaces.settings,
					})
					.from(spaceVideos)
					.innerJoin(spaces, eq(spaceVideos.spaceId, spaces.id))
					.where(
						inArray(
							spaceVideos.videoId,
							candidates.map((candidate) => candidate.id),
						),
					);

	const transcripts: DashboardTranscriptSearchResult[] = [];
	for (const candidate of candidates) {
		if (transcripts.length >= MAX_TRANSCRIPT_RESULTS) break;
		const rules = resolveEffectiveVideoRules({
			videoSettings: candidate.videoSettings,
			organizationSettings: candidate.organizationSettings,
			spaces: candidateSpaces.filter((space) => space.videoId === candidate.id),
		});
		if (rules.settings.disableTranscript) continue;
		const document = openTranscriptSearchDocument(
			candidate.sealed,
			activeOrganizationId,
			candidate.id,
		);
		if (!document) continue;
		const { moments, total } = findTranscriptMoments(
			document,
			normalizedQuery,
			MAX_MOMENTS_PER_VIDEO,
		);
		if (moments.length === 0) continue;
		transcripts.push({
			id: candidate.id,
			name: candidate.name,
			ownerName: candidate.ownerName,
			createdAt: candidate.createdAt.toISOString(),
			duration: candidate.duration ?? null,
			moments,
			momentCount: total,
		});
	}

	return {
		videos: rows.map((row) => ({
			...row,
			createdAt: row.createdAt.toISOString(),
			duration: row.duration ?? null,
		})),
		transcripts,
	};
}
