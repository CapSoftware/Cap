import { randomUUID } from "node:crypto";
import * as Db from "@cap/database/schema";
import type { Video } from "@cap/web-domain";
import { eq, inArray } from "drizzle-orm";
import { drizzle, type MySql2Database } from "drizzle-orm/mysql2";
import { Effect, Option } from "effect";
import { createPool, type Pool } from "mysql2/promise";
import {
	afterAll,
	beforeAll,
	beforeEach,
	describe,
	expect,
	it,
	vi,
} from "vitest";

const fixture = vi.hoisted(() => ({
	database: undefined as unknown,
	sessionUserId: "",
	objects: new Map<string, string>(),
	reads: [] as string[],
}));

vi.mock("server-only", () => ({}));
vi.mock("@cap/database", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/database")>()),
	db: () => {
		if (!fixture.database) throw new Error("Test database is not connected.");
		return fixture.database;
	},
}));
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => {
		const [user] = await (fixture.database as MySql2Database)
			.select()
			.from(Db.users)
			.where(eq(Db.users.id, fixture.sessionUserId as never));
		return user ?? null;
	},
}));
vi.mock("@cap/web-backend/src/Storage/index", () => ({
	Storage: {
		getAccessForVideo: () =>
			Effect.succeed([
				{
					getObject: (key: string) => {
						fixture.reads.push(key);
						return Effect.succeed(
							Option.fromNullable(fixture.objects.get(key)),
						);
					},
				},
			]),
	},
}));
vi.mock("@/lib/video-storage", () => ({
	decodeStorageVideo: (video: unknown) => video,
}));
vi.mock("@/lib/workflow-runtime", () => ({
	runWorkflowPromise: (effect: Effect.Effect<unknown, unknown>) =>
		Effect.runPromise(effect),
}));

const databaseUrl = process.env.CAP_INFRA_TEST_DATABASE_URL;
const id = () => randomUUID().replaceAll("-", "").slice(0, 15);
const database = () => fixture.database as MySql2Database;

const vtt = (...cues: [string, string][]) =>
	`WEBVTT\n\n${cues.map(([start, text]) => `${start} --> 00:59:59.000\n${text}\n`).join("\n")}`;

const createUser = async (orgId: string) => {
	const userId = id();
	await database()
		.insert(Db.users)
		.values({
			id: userId as never,
			email: `${userId}@example.com`,
			name: "Sam",
			activeOrganizationId: orgId as never,
		});
	return userId;
};

const createOrg = async () => {
	const orgId = id();
	const ownerId = await createUser(orgId);
	await database()
		.insert(Db.organizations)
		.values({ id: orgId as never, name: "Acme", ownerId: ownerId as never });
	await database()
		.insert(Db.organizationMembers)
		.values({
			id: id(),
			userId: ownerId as never,
			organizationId: orgId as never,
			role: "owner" as never,
		});
	return { orgId, ownerId };
};

const addMember = async (orgId: string) => {
	const userId = await createUser(orgId);
	await database()
		.insert(Db.organizationMembers)
		.values({
			id: id(),
			userId: userId as never,
			organizationId: orgId as never,
			role: "member" as never,
		});
	return userId;
};

const createVideo = async (
	ownerId: string,
	orgId: string,
	values: Partial<typeof Db.videos.$inferInsert> = {},
) => {
	const videoId = id() as Video.VideoId;
	await database()
		.insert(Db.videos)
		.values({
			id: videoId,
			ownerId: ownerId as never,
			orgId: orgId as never,
			name: "Weekly sync",
			transcriptionStatus: "COMPLETE",
			...values,
		});
	return videoId;
};

const loadVideo = async (videoId: Video.VideoId) => {
	const [video] = await database()
		.select()
		.from(Db.videos)
		.where(eq(Db.videos.id, videoId));
	if (!video) throw new Error("Video is missing.");
	return video;
};

const indexVideo = async (videoId: Video.VideoId, transcript: string) => {
	const { indexTranscriptForSearch } = await import(
		"@/lib/transcript-search-index"
	);
	await indexTranscriptForSearch(await loadVideo(videoId), transcript);
};

const searchRow = async (videoId: Video.VideoId) => {
	const [row] = await database()
		.select()
		.from(Db.videoTranscriptSearch)
		.where(eq(Db.videoTranscriptSearch.videoId, videoId));
	return row;
};

const search = async (userId: string, query: string) => {
	const { searchDashboardVideos } = await import(
		"@/app/(org)/dashboard/_components/Navbar/search"
	);
	fixture.sessionUserId = userId;
	return (await searchDashboardVideos(query)).transcripts;
};

const drainBackfill = async (limit: number) => {
	const { backfillTranscriptSearchBatch } = await import(
		"@/lib/transcript-search-backfill"
	);
	const totals = { batches: 0, indexed: 0, rekeyed: 0, missing: 0, failed: 0 };
	let cursor: string | null = null;
	do {
		const batch = await backfillTranscriptSearchBatch(cursor, limit);
		totals.batches += 1;
		totals.indexed += batch.indexed;
		totals.rekeyed += batch.rekeyed;
		totals.missing += batch.missing;
		totals.failed += batch.failed;
		cursor = batch.nextCursor;
	} while (cursor);
	return totals;
};

const webhookTranscript = vtt(
	["00:01:12.000", "The Stripe webhook keeps retrying"],
	["00:10:05.000", "so we should fix the Stripe webhook handler"],
);

describe.runIf(Boolean(databaseUrl))(
	"transcript search against a real database",
	() => {
		let pool: Pool;

		beforeAll(async () => {
			if (!databaseUrl) throw new Error("Missing isolated test database URL.");
			const url = new URL(databaseUrl);
			if (
				url.protocol !== "mysql:" ||
				!["127.0.0.1", "localhost", "[::1]"].includes(url.hostname) ||
				!/^\/cap_infra_[a-z0-9_]+$/.test(url.pathname)
			)
				throw new Error("These tests require a session-scoped local database.");
			pool = createPool({ uri: databaseUrl, connectionLimit: 4 });
			fixture.database = drizzle(pool);
			Object.assign(process.env, {
				NEXT_PUBLIC_WEB_URL: "http://localhost",
				WEB_URL: "http://localhost",
				DATABASE_URL: databaseUrl,
				NEXTAUTH_SECRET: "synthetic-test-secret-that-is-long-enough",
				NEXTAUTH_URL: "http://localhost",
				CAP_AWS_BUCKET: "synthetic",
				CAP_AWS_REGION: "us-east-1",
				CAP_AWS_ACCESS_KEY: "synthetic",
				CAP_AWS_SECRET_KEY: "synthetic",
				NODE_ENV: "test",
			});
		});

		beforeEach(() => {
			fixture.objects.clear();
			fixture.reads.length = 0;
		});

		afterAll(async () => {
			await pool?.end();
		});

		it("stores no transcript words and finds each moment a phrase was said", async () => {
			const { orgId, ownerId } = await createOrg();
			const videoId = await createVideo(ownerId, orgId);
			await indexVideo(videoId, webhookTranscript);

			const row = await searchRow(videoId);
			expect(`${row?.tokens}${row?.sealed}`.toLowerCase()).not.toContain(
				"stripe",
			);

			const results = await search(ownerId, "stripe webhook");
			expect(results).toHaveLength(1);
			expect(results[0]?.id).toBe(videoId);
			expect(results[0]?.momentCount).toBe(2);
			expect(results[0]?.moments.map((moment) => moment.seconds)).toEqual([
				72, 605,
			]);
			expect(await search(ownerId, "kubernetes")).toEqual([]);
		});

		it("returns a colleague's video only once it is shared with the organization", async () => {
			const { orgId, ownerId } = await createOrg();
			const memberId = await addMember(orgId);
			const videoId = await createVideo(ownerId, orgId);
			await indexVideo(videoId, webhookTranscript);

			expect(await search(memberId, "stripe webhook")).toEqual([]);

			await database()
				.insert(Db.sharedVideos)
				.values({
					id: id(),
					videoId,
					organizationId: orgId as never,
					sharedByUserId: ownerId as never,
				});
			expect(
				(await search(memberId, "stripe webhook")).map((result) => result.id),
			).toEqual([videoId]);
		});

		it("keeps one organization's transcripts out of another's results", async () => {
			const first = await createOrg();
			const second = await createOrg();
			const videoId = await createVideo(first.ownerId, first.orgId);
			await indexVideo(videoId, webhookTranscript);

			expect(await search(second.ownerId, "stripe webhook")).toEqual([]);

			await database()
				.update(Db.videos)
				.set({ orgId: second.orgId as never, ownerId: second.ownerId as never })
				.where(eq(Db.videos.id, videoId));
			expect(await search(second.ownerId, "stripe webhook")).toEqual([]);
		});

		it("leaves out videos whose transcript is disabled", async () => {
			const { orgId, ownerId } = await createOrg();
			const videoId = await createVideo(ownerId, orgId, {
				settings: { disableTranscript: true },
			});
			await indexVideo(videoId, webhookTranscript);

			expect(await search(ownerId, "stripe webhook")).toEqual([]);
		});

		it("drops the search row once a video moves to the customer's own storage", async () => {
			const { orgId, ownerId } = await createOrg();
			const videoId = await createVideo(ownerId, orgId);
			await indexVideo(videoId, webhookTranscript);
			expect(await searchRow(videoId)).toBeDefined();

			await database()
				.update(Db.videos)
				.set({ bucket: "customerbucket1" as never })
				.where(eq(Db.videos.id, videoId));
			await indexVideo(videoId, webhookTranscript);

			expect(await searchRow(videoId)).toBeUndefined();
		});

		it("writes nothing when indexing finishes after the video was deleted", async () => {
			const { indexTranscriptForSearch } = await import(
				"@/lib/transcript-search-index"
			);
			const { orgId, ownerId } = await createOrg();
			const videoId = await createVideo(ownerId, orgId);
			const video = await loadVideo(videoId);
			await database().delete(Db.videos).where(eq(Db.videos.id, videoId));

			await indexTranscriptForSearch(video, webhookTranscript);

			expect(await searchRow(videoId)).toBeUndefined();
		});

		it("waits for an in-flight delete and then writes nothing", async () => {
			const { indexTranscriptForSearch } = await import(
				"@/lib/transcript-search-index"
			);
			const { orgId, ownerId } = await createOrg();
			const videoId = await createVideo(ownerId, orgId);
			const connection = await pool.getConnection();
			await connection.beginTransaction();
			await connection.query("DELETE FROM videos WHERE id = ?", [videoId]);

			const indexing = indexTranscriptForSearch(
				{ id: videoId },
				webhookTranscript,
			).then(() => "indexed" as const);
			const first = await Promise.race([
				indexing,
				new Promise<"waiting">((resolve) =>
					setTimeout(() => resolve("waiting"), 300),
				),
			]);
			await connection.commit();
			connection.release();

			expect(first).toBe("waiting");
			expect(await indexing).toBe("indexed");
			expect(await searchRow(videoId)).toBeUndefined();
		});

		it("leaves no search row when a delete races indexing", async () => {
			const { VideosRepo } = await import("@cap/web-backend");
			const { indexTranscriptForSearch } = await import(
				"@/lib/transcript-search-index"
			);
			const { orgId, ownerId } = await createOrg();
			const videoIds = await Promise.all(
				Array.from({ length: 24 }, () => createVideo(ownerId, orgId)),
			);

			const outcomes = await Promise.allSettled(
				videoIds.flatMap((videoId, index) => {
					const remove = () =>
						Effect.runPromise(
							Effect.gen(function* () {
								const repo = yield* VideosRepo;
								yield* repo.delete(videoId);
							}).pipe(Effect.provide(VideosRepo.Default)),
						);
					const write = () =>
						indexTranscriptForSearch({ id: videoId }, webhookTranscript);
					return index % 2 === 0 ? [remove(), write()] : [write(), remove()];
				}),
			);

			expect(
				outcomes.filter((outcome) => outcome.status === "rejected"),
			).toEqual([]);
			const rows = await database()
				.select({ videoId: Db.videoTranscriptSearch.videoId })
				.from(Db.videoTranscriptSearch)
				.where(inArray(Db.videoTranscriptSearch.videoId, videoIds));
			expect(rows).toEqual([]);
		});

		it("removes the search row when the video is deleted", async () => {
			const { VideosRepo } = await import("@cap/web-backend");
			const { orgId, ownerId } = await createOrg();
			const videoId = await createVideo(ownerId, orgId);
			const keptId = await createVideo(ownerId, orgId);
			await indexVideo(videoId, webhookTranscript);
			await indexVideo(keptId, webhookTranscript);

			await Effect.runPromise(
				Effect.gen(function* () {
					const repo = yield* VideosRepo;
					yield* repo.delete(videoId);
				}).pipe(Effect.provide(VideosRepo.Default)),
			);

			expect(await searchRow(videoId)).toBeUndefined();
			expect(await searchRow(keptId)).toBeDefined();
			expect(
				(await search(ownerId, "stripe webhook")).map((result) => result.id),
			).toEqual([keptId]);
		});

		it("backfills existing transcripts in batches and does not read them again", async () => {
			const { orgId, ownerId } = await createOrg();
			const indexed = await createVideo(ownerId, orgId);
			const missing = await createVideo(ownerId, orgId);
			const unreadable = await createVideo(ownerId, orgId);
			const processing = await createVideo(ownerId, orgId, {
				transcriptionStatus: "PROCESSING",
			});
			const key = (videoId: string) =>
				`${ownerId}/${videoId}/transcription.vtt`;
			const readsOf = (videoId: string) =>
				fixture.reads.filter((read) => read === key(videoId)).length;
			fixture.objects.set(key(indexed), webhookTranscript);
			fixture.objects.set(key(unreadable), webhookTranscript);
			const failRead = vi
				.spyOn(fixture.objects, "get")
				.mockImplementation((objectKey) => {
					if (objectKey === key(unreadable))
						throw new Error("storage unavailable");
					return Map.prototype.get.call(fixture.objects, objectKey);
				});

			const first = await drainBackfill(2);
			expect(first.batches).toBeGreaterThan(1);
			expect(first.failed).toBeGreaterThanOrEqual(1);
			expect(
				(await search(ownerId, "stripe webhook")).map((result) => result.id),
			).toEqual([indexed]);
			expect((await searchRow(missing))?.tokens).toBe("");
			expect(await searchRow(unreadable)).toBeUndefined();
			expect(await searchRow(processing)).toBeUndefined();

			failRead.mockRestore();
			await drainBackfill(2);
			expect(
				(await search(ownerId, "stripe webhook"))
					.map((result) => result.id)
					.sort(),
			).toEqual([indexed, unreadable].sort());
			expect(readsOf(indexed)).toBe(1);
			expect(readsOf(missing)).toBe(1);
			expect(readsOf(unreadable)).toBe(2);
		});

		it("re-keys a transcript for its new organization without reading storage", async () => {
			const first = await createOrg();
			const second = await createOrg();
			const videoId = await createVideo(first.ownerId, first.orgId);
			await indexVideo(videoId, webhookTranscript);
			await database()
				.update(Db.videos)
				.set({ orgId: second.orgId as never, ownerId: second.ownerId as never })
				.where(eq(Db.videos.id, videoId));

			expect((await drainBackfill(50)).rekeyed).toBeGreaterThanOrEqual(1);
			expect(fixture.reads.filter((read) => read.includes(videoId))).toEqual(
				[],
			);
			expect(
				(await search(second.ownerId, "stripe webhook")).map(
					(result) => result.id,
				),
			).toEqual([videoId]);
			expect(await search(first.ownerId, "stripe webhook")).toEqual([]);
		});
	},
);
