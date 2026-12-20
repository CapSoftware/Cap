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
import {
	makeCurrentUserLayer,
	resolveEffectiveVideoRules,
	VideosPolicy,
} from "@cap/web-backend";
import type { Video } from "@cap/web-domain";
import { and, desc, eq, inArray, isNull, or, sql } from "drizzle-orm";
import { Effect, Exit, Option } from "effect";
import { runPromise } from "@/lib/server";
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
const TRANSCRIPT_CANDIDATE_BATCH_SIZE = 24;
const MAX_TRANSCRIPT_CANDIDATES = 480;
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
	transcriptsTruncated: boolean;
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
		return { videos: [], transcripts: [], transcriptsTruncated: false };
	}

	const database = db();
	const currentUser = makeCurrentUserLayer(user);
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

	const transcriptCandidates =
		normalizedQuery.length < MIN_TRANSCRIPT_QUERY_LENGTH || !lastToken
			? Promise.resolve([])
			: database
					.select({
						id: videos.id,
						ownerId: videos.ownerId,
						orgId: videos.orgId,
						public: videos.public,
						password: videos.password,
						name: videos.name,
						ownerName: users.name,
						createdAt: videos.createdAt,
						duration: videos.duration,
						videoSettings: videos.settings,
						organizationSettings: organizations.settings,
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
					.limit(MAX_TRANSCRIPT_CANDIDATES + 1);

	const [rows, candidates] = await Promise.all([
		titleRows,
		transcriptCandidates,
	]);
	const scannable = candidates.slice(0, MAX_TRANSCRIPT_CANDIDATES);

	const transcripts: DashboardTranscriptSearchResult[] = [];
	for (
		let start = 0;
		start < scannable.length && transcripts.length < MAX_TRANSCRIPT_RESULTS;
		start += TRANSCRIPT_CANDIDATE_BATCH_SIZE
	) {
		const batch = scannable.slice(
			start,
			start + TRANSCRIPT_CANDIDATE_BATCH_SIZE,
		);
		const batchIds = batch.map((candidate) => candidate.id);
		const [batchSpaces, viewable] = await Promise.all([
			database
				.select({
					videoId: spaceVideos.videoId,
					id: spaces.id,
					name: spaces.name,
					settings: spaces.settings,
				})
				.from(spaceVideos)
				.innerJoin(spaces, eq(spaceVideos.spaceId, spaces.id))
				.where(inArray(spaceVideos.videoId, batchIds)),
			Effect.gen(function* () {
				const policy = yield* VideosPolicy;
				return yield* policy.canViewLoadedBulk(
					batch.map(
						(candidate) =>
							[candidate, Option.fromNullable(candidate.password)] as const,
					),
				);
			}).pipe(Effect.provide(currentUser), runPromise),
		]);
		const readable = batch.filter((candidate, index) => {
			const decision = viewable[index];
			if (!decision || !Exit.isSuccess(decision)) return false;
			return !resolveEffectiveVideoRules({
				videoSettings: candidate.videoSettings,
				organizationSettings: candidate.organizationSettings,
				spaces: batchSpaces.filter((space) => space.videoId === candidate.id),
			}).settings.disableTranscript;
		});
		if (readable.length === 0) continue;

		const sealedById = new Map(
			(
				await database
					.select({
						videoId: videoTranscriptSearch.videoId,
						sealed: videoTranscriptSearch.sealed,
					})
					.from(videoTranscriptSearch)
					.where(
						and(
							inArray(
								videoTranscriptSearch.videoId,
								readable.map((candidate) => candidate.id),
							),
							eq(videoTranscriptSearch.organizationId, activeOrganizationId),
						),
					)
			).map((row) => [row.videoId, row.sealed]),
		);

		for (const candidate of readable) {
			if (transcripts.length >= MAX_TRANSCRIPT_RESULTS) break;
			const sealed = sealedById.get(candidate.id);
			const document = sealed
				? openTranscriptSearchDocument(
						sealed,
						activeOrganizationId,
						candidate.id,
					)
				: null;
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
	}

	return {
		videos: rows.map((row) => ({
			...row,
			createdAt: row.createdAt.toISOString(),
			duration: row.duration ?? null,
		})),
		transcripts,
		transcriptsTruncated:
			candidates.length > MAX_TRANSCRIPT_CANDIDATES &&
			transcripts.length < MAX_TRANSCRIPT_RESULTS,
	};
}
