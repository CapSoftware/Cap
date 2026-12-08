import { randomUUID } from "node:crypto";
import {
	developerApps,
	developerCreditAccounts,
	developerCreditTransactions,
	developerTranscripts,
	developerVideos,
} from "@cap/database/schema";
import { and, eq, inArray, sql } from "drizzle-orm";
import { drizzle, type MySql2Database } from "drizzle-orm/mysql2";
import { Effect } from "effect";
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
	deletedPrefixes: [] as string[],
	deletedTranscripts: [] as string[],
}));

vi.mock("@cap/database", () => ({
	db: () => {
		if (!fixture.database) throw new Error("Test database is not connected.");
		return fixture.database;
	},
}));
vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_IS_CAP: "true", NEXT_PUBLIC_WEB_URL: "https://web" },
	serverEnv: () => ({ WEB_URL: "https://web" }),
}));
vi.mock("@cap/web-backend", () => ({
	provideOptionalAuth: <T>(effect: T) => effect,
	S3Buckets: {},
}));
vi.mock("@/lib/server", () => ({
	runPromise: (effect: Effect.Effect<unknown, unknown>) =>
		Effect.runPromise(effect),
}));
vi.mock("workflow/api", () => ({ start: vi.fn() }));
vi.mock("@cap/database/auth/session", () => ({ getCurrentUser: vi.fn() }));
vi.mock("@cap/utils", () => ({ userIsPro: () => false }));
vi.mock("next/headers", () => ({
	cookies: async () => ({ get: () => null }),
	headers: async () => ({ get: () => null }),
}));
vi.mock("next/navigation", () => ({ redirect: vi.fn(), notFound: vi.fn() }));
vi.mock("next/cache", () => ({ revalidatePath: vi.fn() }));
vi.mock("@/lib/infra-access", () => ({ canUseInfra: () => true }));
vi.mock("@/lib/infra-auto-top-up", () => ({ scheduleAutoTopUp: vi.fn() }));
vi.mock("@/workflows/process-developer-video", () => ({
	processDeveloperVideoWorkflow: "workflow",
}));
vi.mock("@/lib/developer-video-cache", () => ({
	purgeDeveloperPlaybackCache: vi.fn(async () => {}),
}));
vi.mock("@/lib/developer-video-cancel", () => ({
	cancelDeveloperVideoEncodes: vi.fn(async () => {}),
	cancelDeveloperVideoJobs: vi.fn(async () => {}),
}));
vi.mock("@/lib/developer-video-storage", () => ({
	deleteDeveloperVideoObjects: vi.fn(async (prefix: string) => {
		fixture.deletedPrefixes.push(prefix);
		return 1;
	}),
	developerVideoPrefix: (video: { appId: string; id: string }) =>
		`developer/${video.appId}/${video.id}/`,
}));
vi.mock("@/lib/developer-transcript-store", () => ({
	deleteTranscript: vi.fn(async (_appId: string, id: string) => {
		fixture.deletedTranscripts.push(id);
		const { developerTranscripts } = await import("@cap/database/schema");
		const { eq } = await import("drizzle-orm");
		await (fixture.database as MySql2Database)
			.update(developerTranscripts)
			.set({ deletedAt: new Date() })
			.where(eq(developerTranscripts.id, id));
		return { ok: true };
	}),
}));

const { createInfraVideo } = await import("@/lib/infra-video-upload");
const { chargeDeveloperVideoFirstMonth, settleFirstMonthAtDelete } =
	await import("@/lib/infra-storage-minimum");
const { getAppStorage } = await import("@/lib/infra-storage");
const { settleTranscript } = await import("@/lib/developer-transcript-billing");
const { purgeDeletedDeveloperVideos } = await import(
	"@/lib/developer-video-purge"
);
const { expireTestDeveloperVideos, removePurgedTestDeveloperVideos } =
	await import("@/lib/infra-test-video-expiry");
const { INFRA_TEST_VIDEOS_PER_DAY } = await import("@/lib/infra-test-mode");

const databaseUrl = process.env.CAP_INFRA_TEST_DATABASE_URL;
const id = () => randomUUID().replaceAll("-", "").slice(0, 15);
const database = () => fixture.database as MySql2Database;

async function seedApp(ownerId: string, balanceMicroCredits = 0) {
	const appId = id();
	await database()
		.insert(developerApps)
		.values({
			id: appId,
			ownerId: ownerId as never,
			name: "Test keys fixture",
			environment: "development",
		});
	const accountId = id();
	await database()
		.insert(developerCreditAccounts)
		.values({
			id: accountId,
			appId,
			ownerId: ownerId as never,
			balanceMicroCredits,
		});
	return { appId, accountId };
}

async function seedVideo(
	appId: string,
	values: Partial<typeof developerVideos.$inferInsert> = {},
) {
	const videoId = id();
	await database()
		.insert(developerVideos)
		.values({
			id: videoId,
			appId,
			name: "Fixture",
			status: "ready",
			duration: 60,
			width: 1920,
			height: 1080,
			...values,
		});
	return videoId;
}

const ledgerRows = (appId: string) =>
	database()
		.select({ id: developerCreditTransactions.id })
		.from(developerCreditTransactions)
		.innerJoin(
			developerCreditAccounts,
			eq(developerCreditAccounts.id, developerCreditTransactions.accountId),
		)
		.where(eq(developerCreditAccounts.appId, appId));

describe.runIf(Boolean(databaseUrl))(
	"test keys against a real database",
	() => {
		let pool: Pool;

		beforeAll(async () => {
			if (!databaseUrl) throw new Error("Missing isolated test database URL.");
			const url = new URL(databaseUrl);
			if (
				url.protocol !== "mysql:" ||
				!["127.0.0.1", "localhost", "[::1]"].includes(url.hostname) ||
				!/^\/cap_infra_[a-z0-9_]+$/.test(url.pathname)
			) {
				throw new Error("These tests require a session-scoped local database.");
			}
			pool = createPool({ uri: databaseUrl, connectionLimit: 12 });
			fixture.database = drizzle(pool);
		});

		afterAll(async () => {
			await pool?.end();
		});

		beforeEach(() => {
			fixture.deletedPrefixes = [];
			fixture.deletedTranscripts = [];
		});

		it("allows ten test videos a day per owner across apps, with no credit", async () => {
			const owner = id();
			const first = await seedApp(owner);
			const second = await seedApp(owner);

			for (let index = 0; index < INFRA_TEST_VIDEOS_PER_DAY; index++) {
				const created = await createInfraVideo({
					appId: index % 2 === 0 ? first.appId : second.appId,
					name: `Test ${index}`,
					test: true,
				});
				expect(created.status).toBe(200);
			}

			const third = await seedApp(owner);
			const refused = await createInfraVideo({
				appId: third.appId,
				test: true,
			});
			expect(refused.status).toBe(429);
			expect(refused.status !== 200 && refused.body.code).toBe(
				"test_video_limit",
			);
			expect(
				refused.status !== 200 && "headers" in refused
					? Number(refused.headers?.["Retry-After"])
					: 0,
			).toBeGreaterThan(0);

			const rows = await database()
				.select({ test: developerVideos.test })
				.from(developerVideos)
				.where(
					inArray(developerVideos.appId, [
						first.appId,
						second.appId,
						third.appId,
					]),
				);
			expect(rows).toHaveLength(INFRA_TEST_VIDEOS_PER_DAY);
			expect(rows.every((row) => row.test)).toBe(true);

			const live = await createInfraVideo({ appId: first.appId });
			expect(live.status).toBe(402);

			const otherOwner = await seedApp(id());
			expect(
				(await createInfraVideo({ appId: otherOwner.appId, test: true }))
					.status,
			).toBe(200);
		});

		it("counts deleted test videos, and frees places only as they age out", async () => {
			const owner = id();
			const { appId } = await seedApp(owner);
			for (let index = 0; index < INFRA_TEST_VIDEOS_PER_DAY; index++) {
				await seedVideo(appId, { test: true, status: "uploading" });
			}
			await database()
				.update(developerVideos)
				.set({ deletedAt: new Date() })
				.where(eq(developerVideos.appId, appId));

			expect((await createInfraVideo({ appId, test: true })).status).toBe(429);

			await database()
				.update(developerVideos)
				.set({
					createdAt: sql`${developerVideos.createdAt} - INTERVAL 25 HOUR`,
				})
				.where(eq(developerVideos.appId, appId));

			expect((await createInfraVideo({ appId, test: true })).status).toBe(200);
		});

		it("never lets parallel requests pass the daily limit", async () => {
			const owner = id();
			const { appId } = await seedApp(owner);
			for (let index = 0; index < INFRA_TEST_VIDEOS_PER_DAY - 3; index++) {
				await seedVideo(appId, { test: true, status: "uploading" });
			}

			const results = await Promise.all(
				Array.from({ length: 12 }, () =>
					createInfraVideo({ appId, test: true }),
				),
			);

			const [{ count }] = (await database()
				.select({ count: sql<number>`COUNT(*)`.mapWith(Number) })
				.from(developerVideos)
				.where(eq(developerVideos.appId, appId))) as [{ count: number }];
			expect(count).toBe(INFRA_TEST_VIDEOS_PER_DAY);
			expect(results.filter((result) => result.status === 200).length).toBe(3);
			expect(
				results.every(
					(result) => result.status === 200 || result.status === 429,
				),
			).toBe(true);
		});

		it("keeps every video a parallel retry was given", async () => {
			const owner = id();
			const { appId } = await seedApp(owner);
			for (let index = 0; index < INFRA_TEST_VIDEOS_PER_DAY - 1; index++) {
				await seedVideo(appId, { test: true, status: "uploading" });
			}
			const idempotencyKey = `retry-${id()}`;

			const results = await Promise.all([
				createInfraVideo({ appId, test: true, idempotencyKey }),
				createInfraVideo({ appId, test: true, idempotencyKey }),
				createInfraVideo({ appId, test: true }),
				createInfraVideo({ appId, test: true }),
			]);

			const accepted = results.flatMap((result) =>
				result.status === 200 ? [result.body.videoId] : [],
			);
			const stored = await database()
				.select({ id: developerVideos.id })
				.from(developerVideos)
				.where(inArray(developerVideos.id, accepted));
			expect(new Set(stored.map((row) => row.id))).toEqual(new Set(accepted));
			const [{ count }] = (await database()
				.select({ count: sql<number>`COUNT(*)`.mapWith(Number) })
				.from(developerVideos)
				.where(eq(developerVideos.appId, appId))) as [{ count: number }];
			expect(count).toBe(INFRA_TEST_VIDEOS_PER_DAY);
		});

		it("never writes a ledger row or counts storage for a test video", async () => {
			const { appId } = await seedApp(id(), 10_000_000);
			const testVideo = await seedVideo(appId, { test: true });
			const liveVideo = await seedVideo(appId);

			expect(await chargeDeveloperVideoFirstMonth(testVideo)).toEqual({
				state: "skipped",
				reason: "test",
			});
			expect((await ledgerRows(appId)).length).toBe(0);

			const storage = await getAppStorage(appId);
			expect(storage.stored.videoCount).toBe(1);
			expect(storage.stored.minutesByTier["1080p"]).toBe(1);

			await database()
				.update(developerVideos)
				.set({ deletedAt: new Date() })
				.where(eq(developerVideos.id, testVideo));
			await settleFirstMonthAtDelete(testVideo);
			expect((await ledgerRows(appId)).length).toBe(0);

			const transcriptId = id();
			await database().insert(developerTranscripts).values({
				id: transcriptId,
				appId,
				status: "processing",
				sourceType: "video",
				videoId: testVideo,
				test: true,
			});
			const settled = await settleTranscript({
				transcriptId,
				durationSeconds: 60,
				language: "en",
				text: "hello",
				wordCount: 1,
				resultKey: "result",
			});
			expect(settled).toMatchObject({
				state: "complete",
				chargedMicroCredits: 0,
			});
			expect((await ledgerRows(appId)).length).toBe(0);
			const [transcript] = await database()
				.select({ billed: developerTranscripts.billedMicroCredits })
				.from(developerTranscripts)
				.where(eq(developerTranscripts.id, transcriptId));
			expect(transcript?.billed).toBe(0);

			const liveTranscript = id();
			await database().insert(developerTranscripts).values({
				id: liveTranscript,
				appId,
				status: "processing",
				sourceType: "video",
				videoId: liveVideo,
			});
			const charged = await settleTranscript({
				transcriptId: liveTranscript,
				durationSeconds: 60,
				language: "en",
				text: "hello",
				wordCount: 1,
				resultKey: "result",
			});
			expect(charged).toMatchObject({ state: "complete" });
			expect(
				charged.state === "complete" && charged.chargedMicroCredits,
			).toBeGreaterThan(0);
			expect((await ledgerRows(appId)).length).toBe(1);
		});

		it("removes the transcripts of a test video its owner deleted before the row goes", async () => {
			const { appId } = await seedApp(id());
			const video = await seedVideo(appId, {
				test: true,
				createdAt: sql`NOW() - INTERVAL 25 HOUR` as never,
				deletedAt: sql`NOW() - INTERVAL 5 HOUR` as never,
				filesDeletedAt: sql`NOW()` as never,
			});
			const transcriptId = id();
			await database().insert(developerTranscripts).values({
				id: transcriptId,
				appId,
				status: "complete",
				sourceType: "video",
				videoId: video,
				test: true,
			});

			await expireTestDeveloperVideos(new Date(), 10_000);

			expect(fixture.deletedTranscripts).toContain(transcriptId);
			expect(
				await removePurgedTestDeveloperVideos(10_000),
			).toBeGreaterThanOrEqual(1);
			const left = await database()
				.select({ id: developerVideos.id })
				.from(developerVideos)
				.where(eq(developerVideos.id, video));
			expect(left).toEqual([]);
		});

		it("keeps a deleted test video counted until a day after it was created", async () => {
			const owner = id();
			const { appId } = await seedApp(owner);
			for (let index = 0; index < INFRA_TEST_VIDEOS_PER_DAY; index++) {
				await seedVideo(appId, {
					test: true,
					createdAt: sql`NOW() - INTERVAL 6 HOUR` as never,
					deletedAt: sql`NOW() - INTERVAL 5 HOUR` as never,
					filesDeletedAt: sql`NOW()` as never,
				});
			}

			await removePurgedTestDeveloperVideos(10_000);

			const left = await database()
				.select({ id: developerVideos.id })
				.from(developerVideos)
				.where(eq(developerVideos.appId, appId));
			expect(left).toHaveLength(INFRA_TEST_VIDEOS_PER_DAY);
			expect((await createInfraVideo({ appId, test: true })).status).toBe(429);
		});

		it("asks storage again for transcripts already marked deleted", async () => {
			const { appId } = await seedApp(id());
			const video = await seedVideo(appId, {
				test: true,
				deletedAt: sql`NOW()` as never,
			});
			const transcriptId = id();
			await database()
				.insert(developerTranscripts)
				.values({
					id: transcriptId,
					appId,
					status: "complete",
					sourceType: "video",
					videoId: video,
					test: true,
					deletedAt: sql`NOW()` as never,
				});

			await expireTestDeveloperVideos(new Date(), 10_000);

			expect(fixture.deletedTranscripts).toContain(transcriptId);
		});

		it("keeps a deleted test video row while one of its transcripts is left", async () => {
			const { appId } = await seedApp(id());
			const video = await seedVideo(appId, {
				test: true,
				createdAt: sql`NOW() - INTERVAL 25 HOUR` as never,
				deletedAt: sql`NOW() - INTERVAL 5 HOUR` as never,
				filesDeletedAt: sql`NOW()` as never,
			});
			await database().insert(developerTranscripts).values({
				id: id(),
				appId,
				status: "complete",
				sourceType: "video",
				videoId: video,
				test: true,
			});

			await removePurgedTestDeveloperVideos(10_000);

			const left = await database()
				.select({ id: developerVideos.id })
				.from(developerVideos)
				.where(eq(developerVideos.id, video));
			expect(left).toHaveLength(1);
		});

		it("expires test videos after a day, purges their files and then removes the rows", async () => {
			const { appId } = await seedApp(id());
			const old = await seedVideo(appId, { test: true });
			const young = await seedVideo(appId, { test: true });
			const live = await seedVideo(appId);
			const transcriptId = id();
			await database().insert(developerTranscripts).values({
				id: transcriptId,
				appId,
				status: "complete",
				sourceType: "video",
				videoId: old,
				test: true,
			});
			await database()
				.update(developerVideos)
				.set({
					createdAt: sql`${developerVideos.createdAt} - INTERVAL 25 HOUR`,
				})
				.where(inArray(developerVideos.id, [old, live]));

			expect(
				await expireTestDeveloperVideos(new Date(), 10_000),
			).toBeGreaterThanOrEqual(1);
			const state = async () =>
				Object.fromEntries(
					(
						await database()
							.select({
								id: developerVideos.id,
								deletedAt: developerVideos.deletedAt,
							})
							.from(developerVideos)
							.where(eq(developerVideos.appId, appId))
					).map((row) => [row.id, row.deletedAt !== null]),
				);
			expect(await state()).toEqual({
				[old]: true,
				[young]: false,
				[live]: false,
			});
			expect(fixture.deletedTranscripts).toContain(transcriptId);

			await purgeDeletedDeveloperVideos(10_000);
			expect(fixture.deletedPrefixes).toContain(`developer/${appId}/${old}/`);
			await removePurgedTestDeveloperVideos(10_000);
			expect(Object.keys(await state())).toContain(old);

			await database()
				.update(developerVideos)
				.set({
					deletedAt: sql`${developerVideos.deletedAt} - INTERVAL 5 HOUR`,
					filesDeletedAt: sql`${developerVideos.filesDeletedAt} - INTERVAL 5 HOUR`,
				})
				.where(eq(developerVideos.id, old));
			fixture.deletedPrefixes = [];
			await purgeDeletedDeveloperVideos(10_000);
			expect(fixture.deletedPrefixes).toContain(`developer/${appId}/${old}/`);
			expect(
				await removePurgedTestDeveloperVideos(10_000),
			).toBeGreaterThanOrEqual(1);

			expect(Object.keys(await state()).sort()).toEqual([young, live].sort());
			const remaining = await database()
				.select({ id: developerVideos.id })
				.from(developerVideos)
				.where(
					and(
						eq(developerVideos.appId, appId),
						eq(developerVideos.test, false),
					),
				);
			expect(remaining.map((row) => row.id)).toEqual([live]);
		});
	},
);
