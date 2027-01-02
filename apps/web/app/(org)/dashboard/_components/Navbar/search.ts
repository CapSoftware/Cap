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
import type { Organisation, Video } from "@cap/web-domain";
import { and, desc, eq, inArray, isNull, or, sql } from "drizzle-orm";
import { Effect, Logger, LogLevel, Option } from "effect";
import { runPromise } from "@/lib/server";
import {
	findTranscriptMoments,
	type TranscriptMoment,
	transcriptSearchFailure,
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
// A transcript written to match slowly must not hold up other requests.
const MAX_TRANSCRIPT_MATCHING_MS = 1_000;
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
	transcriptsFailed?: boolean;
};

const noTranscriptResults: Pick<
	DashboardSearchResults,
	"transcripts" | "transcriptsTruncated"
> = { transcripts: [], transcriptsTruncated: false };

const normalizeSearchQuery = (query: string) =>
	query.trim().replace(/\s+/g, " ").slice(0, MAX_QUERY_LENGTH);
const escapeLikePattern = (value: string) =>
	value.replace(/[!%_]/g, (match) => `${LIKE_ESCAPE}${match}`);

export async function searchDashboardVideos(
	query: string,
	shownOrganizationId?: Organisation.OrganisationId,
): Promise<DashboardSearchResults> {
	const user = await getCurrentUser();
	const activeOrganizationId =
		shownOrganizationId ?? user?.activeOrganizationId;
	const normalizedQuery = normalizeSearchQuery(query);

	if (
		!user ||
		typeof activeOrganizationId !== "string" ||
		normalizedQuery.length < MIN_VIDEO_QUERY_LENGTH
	) {
		return { videos: [], ...noTranscriptResults };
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
			createdAt: sql`${videos.effectiveCreatedAt}`.mapWith(
				videos.effectiveCreatedAt,
			),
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
		.limit(MAX_VIDEO_RESULTS)
		// Titles go first, so a shortage of connections only costs the transcripts.
		.execute();

	const searchTranscripts = async () => {
		const words = transcriptSearchWords(normalizedQuery);
		const [lastToken] = transcriptSearchTokens(
			activeOrganizationId,
			words.slice(-1),
		);
		if (!lastToken) return noTranscriptResults;
		const requiredTokens = transcriptSearchTokens(
			activeOrganizationId,
			words.length > 1 ? words.slice(0, -1) : words,
		);
		// Tokens are stored in order, so one pass can look for all of them.
		const hasTokens = (tokens: string[]) =>
			sql`${videoTranscriptSearch.tokens} LIKE ${`% ${tokens.sort().join(" %")} %`}`;

		const candidates = await database
			.select({
				id: videos.id,
				ownerId: videos.ownerId,
				orgId: videos.orgId,
				public: videos.public,
				password: videos.password,
				name: videos.name,
				ownerName: users.name,
				createdAt: sql`${videos.effectiveCreatedAt}`.mapWith(
					videos.effectiveCreatedAt,
				),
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
					hasTokens(requiredTokens),
				),
			)
			.orderBy(
				sql`CASE WHEN ${hasTokens([lastToken])} THEN 0 ELSE 1 END`,
				desc(videos.effectiveCreatedAt),
			)
			.limit(MAX_TRANSCRIPT_CANDIDATES + 1);

		const scannable = candidates.slice(0, MAX_TRANSCRIPT_CANDIDATES);

		const transcripts: DashboardTranscriptSearchResult[] = [];
		let cutShort = candidates.length > MAX_TRANSCRIPT_CANDIDATES;
		let matchingMs = 0;
		const isDone = () =>
			transcripts.length >= MAX_TRANSCRIPT_RESULTS ||
			matchingMs >= MAX_TRANSCRIPT_MATCHING_MS;
		for (
			let start = 0;
			start < scannable.length;
			start += TRANSCRIPT_CANDIDATE_BATCH_SIZE
		) {
			if (isDone()) {
				cutShort = true;
				break;
			}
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
					const decisions = yield* policy.canViewLoadedBulk(
						batch.map(
							(candidate) =>
								[candidate, Option.fromNullable(candidate.password)] as const,
						),
					);
					return yield* Effect.forEach(decisions, (decision) =>
						decision.pipe(
							Effect.as(true),
							Effect.catchTag("DatabaseError", ({ cause }) =>
								Effect.die(cause),
							),
							Effect.orElseSucceed(() => false),
						),
					);
				}).pipe(
					// The policy logs a line for every video it lets through.
					Logger.withMinimumLogLevel(LogLevel.Warning),
					Effect.provide(currentUser),
					runPromise,
				),
			]);
			const readable = batch.filter((candidate, index) => {
				if (!viewable[index]) return false;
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
				if (isDone()) {
					cutShort = true;
					break;
				}
				const sealed = sealedById.get(candidate.id);
				if (!sealed) continue;
				const startedAt = performance.now();
				const document = openTranscriptSearchDocument(
					sealed,
					activeOrganizationId,
					candidate.id,
				);
				const { moments, total } = document
					? findTranscriptMoments(
							document,
							normalizedQuery,
							MAX_MOMENTS_PER_VIDEO,
						)
					: { moments: [], total: 0 };
				matchingMs += performance.now() - startedAt;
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
			transcripts,
			transcriptsTruncated:
				cutShort && transcripts.length < MAX_TRANSCRIPT_RESULTS,
		};
	};

	const [rows, spoken] = await Promise.all([
		titleRows,
		searchTranscripts().catch((error) => {
			console.error("[transcript-search] Failed to search transcripts", {
				error: transcriptSearchFailure(error),
			});
			return { ...noTranscriptResults, transcriptsFailed: true };
		}),
	]);

	return {
		videos: rows.map((row) => ({
			...row,
			createdAt: row.createdAt.toISOString(),
			duration: row.duration ?? null,
		})),
		...spoken,
	};
}
