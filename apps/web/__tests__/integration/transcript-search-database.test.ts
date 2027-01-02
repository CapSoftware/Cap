import { randomUUID } from "node:crypto";
import * as Db from "@cap/database/schema";
import type { Video } from "@cap/web-domain";
import { DrizzleQueryError, eq, inArray } from "drizzle-orm";
import { drizzle, type MySql2Database } from "drizzle-orm/mysql2";
import { Effect, Option } from "effect";
import { createPool, type Pool, type RowDataPacket } from "mysql2/promise";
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
	verifiedPasswords: [] as string[],
	beforeRead: undefined as ((key: string) => Promise<void>) | undefined,
}));

vi.mock("server-only", () => ({}));
vi.mock("next/cache", () => ({ revalidatePath: () => {} }));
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
vi.mock("@cap/web-backend/src/Storage/index", async (importOriginal) => {
	const original =
		await importOriginal<typeof import("@cap/web-backend/src/Storage/index")>();
	const Storage = Object.assign(original.Storage, {
		getAccessForVideo: () =>
			Effect.succeed([
				{
					getObject: (key: string) =>
						Effect.promise(async () => {
							fixture.reads.push(key);
							await fixture.beforeRead?.(key);
							return Option.fromNullable(fixture.objects.get(key));
						}),
					putObject: (key: string, content: string) =>
						Effect.sync(() => fixture.objects.set(key, content)),
					listObjects: ({ prefix }: { prefix: string }) =>
						Effect.sync(() => ({
							Contents: [...fixture.objects.keys()]
								.filter((key) => key.startsWith(prefix))
								.map((Key) => ({ Key })),
						})),
					deleteObjects: (objects: { Key: string }[]) =>
						Effect.sync(() => {
							for (const { Key } of objects) fixture.objects.delete(Key);
						}),
				},
			]),
	});
	return { ...original, Storage };
});
vi.mock("@/lib/password-cookie", () => ({
	getVerifiedPasswordHashes: async () => fixture.verifiedPasswords,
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
	`WEBVTT\n\n${cues.map(([start, text], index) => `${index + 1}\n${start} --> 00:59:59.000\n${text}\n`).join("\n")}`;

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

const shareWithOrganization = async (
	videoId: Video.VideoId,
	orgId: string,
	ownerId: string,
) => {
	await database()
		.insert(Db.sharedVideos)
		.values({
			id: id(),
			videoId,
			organizationId: orgId as never,
			sharedByUserId: ownerId as never,
		});
};

const searchRow = async (videoId: Video.VideoId) => {
	const [row] = await database()
		.select()
		.from(Db.videoTranscriptSearch)
		.where(eq(Db.videoTranscriptSearch.videoId, videoId));
	return row;
};

const searchDashboard = async (
	userId: string,
	query: string,
	shownOrgId?: string,
) => {
	const { searchDashboardVideos } = await import(
		"@/app/(org)/dashboard/_components/Navbar/search"
	);
	fixture.sessionUserId = userId;
	return searchDashboardVideos(query, shownOrgId as never);
};

const search = async (userId: string, query: string) =>
	(await searchDashboard(userId, query)).transcripts;

const refuseWritesIn = (transactionNumber: number) => {
	const transaction = database().transaction.bind(database());
	const spy = vi.spyOn(database(), "transaction");
	for (let index = 1; index < transactionNumber; index += 1)
		spy.mockImplementationOnce(transaction);
	spy.mockImplementationOnce((run) =>
		transaction(run, {
			isolationLevel: "repeatable read",
			accessMode: "read only",
		}),
	);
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
			vi.restoreAllMocks();
			fixture.database = drizzle(pool);
			fixture.objects.clear();
			fixture.reads.length = 0;
			fixture.verifiedPasswords = [];
			fixture.beforeRead = undefined;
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

		it("finds what was said whatever its punctuation, down to two letters", async () => {
			const { orgId, ownerId } = await createOrg();
			const videoId = await createVideo(ownerId, orgId);
			await indexVideo(
				videoId,
				vtt(
					["00:00:03.000", "Right,"],
					["00:00:04.000", "it's the QA build."],
					["00:00:06.000", "Ship it by Friday."],
				),
			);
			const secondsFor = async (query: string) =>
				(await search(ownerId, query)).flatMap((result) =>
					result.moments.map((moment) => moment.seconds),
				);

			expect(await secondsFor("right it’s the qa build ship it")).toEqual([3]);
			expect(await secondsFor("qa")).toEqual([4]);
			expect(await secondsFor("it by fri")).toEqual([6]);
			expect(await secondsFor("hip it by friday")).toEqual([]);
		});

		it.each([
			["the transcript query", 1],
			["an access check", 3],
		])(
			"still finds videos by title when %s gets no connection",
			async (_, connectionLimit) => {
				const { orgId, ownerId } = await createOrg();
				const memberId = await addMember(orgId);
				const videoId = await createVideo(ownerId, orgId, {
					name: "Stripe webhook review",
				});
				await indexVideo(videoId, webhookTranscript);
				await shareWithOrganization(videoId, orgId, ownerId);
				const logged = vi.spyOn(console, "error").mockImplementation(() => {});
				const scarce = createPool({
					uri: databaseUrl,
					connectionLimit,
					waitForConnections: false,
				});
				fixture.database = drizzle(scarce);

				const results = await searchDashboard(memberId, "stripe webhook");
				await scarce.end();

				expect(results.videos.map((video) => video.id)).toEqual([videoId]);
				expect(results.transcripts).toEqual([]);
				expect(results.transcriptsFailed).toBe(true);
				expect(logged).toHaveBeenCalledWith(
					"[transcript-search] Failed to search transcripts",
					{ error: "No connections available." },
				);
			},
		);

		it("logs why a transcript was not indexed", async () => {
			const { indexTranscriptForSearchSafely } = await import(
				"@/lib/transcript-search-index"
			);
			const { orgId, ownerId } = await createOrg();
			const videoId = await createVideo(ownerId, orgId);
			const logged = vi.spyOn(console, "error").mockImplementation(() => {});
			vi.spyOn(database(), "transaction").mockRejectedValue(
				new DrizzleQueryError(
					"insert",
					["sealed text"],
					new Error("Lock wait timeout exceeded"),
				),
			);

			await indexTranscriptForSearchSafely({ id: videoId }, webhookTranscript);
			await drainBackfill(50);

			for (const task of ["index", "backfill"])
				expect(logged).toHaveBeenCalledWith(
					`[transcript-search] Failed to ${task} transcript`,
					{ videoId, error: "Lock wait timeout exceeded" },
				);
		});

		it.each(["search row", "caption file"])(
			"changes nothing when an edit can't save its %s, and both when it can",
			async (part) => {
				const { editTranscriptEntry } = await import(
					"@/actions/videos/edit-transcript"
				);
				const { orgId, ownerId } = await createOrg();
				const videoId = await createVideo(ownerId, orgId);
				const key = `${ownerId}/${videoId}/transcription.vtt`;
				fixture.objects.set(key, webhookTranscript);
				fixture.sessionUserId = ownerId;
				await indexVideo(videoId, webhookTranscript);
				const logged = vi.spyOn(console, "error").mockImplementation(() => {});
				if (part === "search row") refuseWritesIn(1);
				else
					vi.spyOn(fixture.objects, "set").mockImplementationOnce(() => {
						throw new Error("Storage is down");
					});
				const edit = async () =>
					(await editTranscriptEntry(videoId, 1, "It retries")).success;
				const found = async () => [
					(await search(ownerId, "stripe webhook keeps")).length,
					(await search(ownerId, "it retries")).length,
				];

				expect(await edit()).toBe(false);
				expect(logged).toHaveBeenCalledOnce();
				expect(JSON.stringify(logged.mock.calls)).not.toContain("insert into");
				expect(fixture.objects.get(key)).toBe(webhookTranscript);
				expect(await found()).toEqual([1, 0]);

				expect(await edit()).toBe(true);
				expect(fixture.objects.get(key)).toContain("It retries");
				expect(await found()).toEqual([0, 1]);
			},
		);

		it("forgets what was said once a recording is replaced", async () => {
			const { prepareDesktopReupload } = await import("@/lib/desktop-reupload");
			const {
				createDesktopReuploadKey,
				createDesktopReuploadToken,
				decodeDesktopReuploadToken,
			} = await import("@/lib/desktop-reupload-token");
			const { orgId, ownerId } = await createOrg();
			const source = { type: "desktopMP4" as const };
			const videoId = await createVideo(ownerId, orgId, { source });
			await indexVideo(videoId, webhookTranscript);
			const video = {
				id: videoId,
				ownerId: ownerId as never,
				bucketId: Option.none(),
				storageIntegrationId: Option.none(),
				source,
			};
			const outputKey = createDesktopReuploadKey(video);
			const token = decodeDesktopReuploadToken(
				createDesktopReuploadToken(video, {
					uploadId: "upload",
					provider: "s3",
					outputKey,
				}),
			);
			if (!token) throw new Error("Expected a reupload token.");
			await database()
				.insert(Db.videoUploads)
				.values({ videoId, rawFileKey: outputKey });

			await database().transaction((tx) =>
				prepareDesktopReupload(tx as never, video, token),
			);
			expect(await searchRow(videoId)).toBeUndefined();
		});

		it.each([
			["moves what was said to its new time", 0, [12]],
			["never keeps the old time, or loses captions, if search fails", 2, []],
		])("after a cut, %s", async (_label, refused, seconds) => {
			const { saveEditResultAndComplete } = await import(
				"@/workflows/edit-video"
			);
			const { encryptEditTranscriptObject } = await import(
				"@/lib/edit-transcript-storage"
			);
			const { orgId, ownerId } = await createOrg();
			const source = { type: "desktopMP4" as const };
			const sourceKey = `${ownerId}/edit-original.mp4`;
			const operation = {
				token: randomUUID(),
				startedAt: "2026-09-08T12:00:00.000Z",
			};
			const editProcessing = {
				...operation,
				ownerId,
				bucket: null,
				storageIntegrationId: null,
				sourceKey,
				source: JSON.stringify(source),
				dispatch: "accepted",
			};
			const videoId = await createVideo(ownerId, orgId, {
				source,
				metadata: { editProcessing } as never,
			});
			await database()
				.insert(Db.videoUploads)
				.values({
					videoId,
					rawFileKey: sourceKey,
					startedAt: new Date(operation.startedAt),
					phase: "complete",
				});
			const words = ["Stripe", "webhook"].map((text, index) => ({
				id: `${index}`,
				text,
				startMs: 72_000 + index * 500,
				endMs: 72_400 + index * 500,
				confidence: 1,
				speaker: null,
				channel: null,
			}));
			fixture.objects.set(
				`${ownerId}/${videoId}/transcription.edit.v3.json`,
				encryptEditTranscriptObject(
					JSON.stringify({
						version: 3,
						speechModelUsed: "test",
						durationMs: 100_000,
						languageCode: "en",
						words,
					}),
					ownerId,
					videoId,
				),
			);
			await indexVideo(videoId, webhookTranscript);
			vi.spyOn(console, "error").mockImplementation(() => {});
			if (refused) refuseWritesIn(refused);
			const keepFrom = (start: number) => ({
				version: 1 as const,
				sourceDuration: 100,
				keepRanges: [{ start, end: 100 }],
			});

			expect(
				await saveEditResultAndComplete(
					videoId,
					sourceKey,
					keepFrom(0),
					keepFrom(60),
					{ duration: 40, width: 1280, height: 720, fps: 30 },
					operation,
				),
			).toEqual({ transcriptRemapped: true });
			expect(
				fixture.objects.get(`${ownerId}/${videoId}/transcription.vtt`),
			).toContain("Stripe webhook");
			expect(
				(await search(ownerId, "stripe webhook")).flatMap(({ moments }) =>
					moments.map((moment) => moment.seconds),
				),
			).toEqual(seconds);
		});

		it("returns a colleague's video only once it is shared with the organization", async () => {
			const { orgId, ownerId } = await createOrg();
			const memberId = await addMember(orgId);
			const videoId = await createVideo(ownerId, orgId);
			await indexVideo(videoId, webhookTranscript);

			expect(await search(memberId, "stripe webhook")).toEqual([]);

			await shareWithOrganization(videoId, orgId, ownerId);
			expect(
				(await search(memberId, "stripe webhook")).map((result) => result.id),
			).toEqual([videoId]);
		});

		it("keeps one organization's transcripts out of another's results", async () => {
			const first = await createOrg();
			const second = await createOrg();
			const videoId = await createVideo(first.ownerId, first.orgId);
			await indexVideo(videoId, webhookTranscript);
			await shareWithOrganization(videoId, first.orgId, first.ownerId);

			for (const orgId of [first.orgId, second.orgId])
				for (const query of ["weekly", "stripe webhook"])
					expect(
						await searchDashboard(second.ownerId, query, orgId),
					).toMatchObject({ videos: [], transcripts: [] });

			await database()
				.update(Db.videos)
				.set({ orgId: second.orgId as never, ownerId: second.ownerId as never })
				.where(eq(Db.videos.id, videoId));
			expect(await search(second.ownerId, "stripe webhook")).toEqual([]);
		});

		it("searches the organization on the page after switching in another tab", async () => {
			const shown = await createOrg();
			const current = await createOrg();
			const videoId = await createVideo(shown.ownerId, shown.orgId);
			await indexVideo(videoId, webhookTranscript);
			await database()
				.update(Db.users)
				.set({ activeOrganizationId: current.orgId as never })
				.where(eq(Db.users.id, shown.ownerId as never));

			for (const query of ["weekly", "stripe webhook"]) {
				const { videos, transcripts } = await searchDashboard(
					shown.ownerId,
					query,
					shown.orgId,
				);
				expect([...videos, ...transcripts].map(({ id }) => id)).toEqual([
					videoId,
				]);
			}
		});

		it("shows a Cap's edited date on title and transcript results", async () => {
			const { orgId, ownerId } = await createOrg();
			const editedDate = "2024-03-05T09:30:00.000Z";
			const videoId = await createVideo(ownerId, orgId, {
				name: "Stripe webhook review",
				metadata: { customCreatedAt: editedDate },
			});
			await indexVideo(videoId, webhookTranscript);

			expect(await searchDashboard(ownerId, "stripe webhook")).toMatchObject({
				videos: [{ id: videoId, createdAt: editedDate }],
				transcripts: [{ id: videoId, createdAt: editedDate }],
			});
		});

		it("asks a colleague for the video password before showing what was said", async () => {
			const { orgId, ownerId } = await createOrg();
			const memberId = await addMember(orgId);
			const videoId = await createVideo(ownerId, orgId, {
				password: "video-password-hash",
			});
			await indexVideo(videoId, webhookTranscript);
			await shareWithOrganization(videoId, orgId, ownerId);

			expect(
				(await search(ownerId, "stripe webhook")).map((result) => result.id),
			).toEqual([videoId]);
			expect(await searchDashboard(memberId, "stripe webhook")).toEqual({
				videos: [],
				transcripts: [],
				transcriptsTruncated: false,
			});

			fixture.verifiedPasswords = ["another-password-hash"];
			expect(await search(memberId, "stripe webhook")).toEqual([]);

			fixture.verifiedPasswords = ["video-password-hash"];
			expect(
				(await search(memberId, "stripe webhook")).map((result) => result.id),
			).toEqual([videoId]);
		});

		it("asks for a password the video inherits from a space", async () => {
			const { orgId, ownerId } = await createOrg();
			const memberId = await addMember(orgId);
			const videoId = await createVideo(ownerId, orgId);
			await indexVideo(videoId, webhookTranscript);
			const spaceId = id();
			await database()
				.insert(Db.spaces)
				.values({
					id: spaceId as never,
					name: "Launch",
					organizationId: orgId as never,
					createdById: ownerId as never,
					privacy: "Public",
					password: "space-password-hash",
				});
			await database()
				.insert(Db.spaceVideos)
				.values({
					id: id(),
					spaceId: spaceId as never,
					videoId,
					addedById: ownerId as never,
				});

			expect(await search(memberId, "stripe webhook")).toEqual([]);

			fixture.verifiedPasswords = ["space-password-hash"];
			expect(
				(await search(memberId, "stripe webhook")).map((result) => result.id),
			).toEqual([videoId]);
		});

		it("keeps checking past newer videos that only use the words apart", async () => {
			const { orgId, ownerId } = await createOrg();
			const phraseId = await createVideo(ownerId, orgId, {
				createdAt: new Date("2024-01-01T00:00:00Z"),
			});
			await indexVideo(phraseId, webhookTranscript);
			const apart = vtt(
				["00:00:05.000", "Stripe sent the invoice"],
				["00:00:09.000", "and the webhook queue is empty"],
			);
			for (let index = 0; index < 30; index += 1) {
				const videoId = await createVideo(ownerId, orgId, {
					createdAt: new Date(Date.UTC(2025, 0, 1 + index)),
				});
				await indexVideo(videoId, apart);
			}

			expect(
				(await search(ownerId, "stripe webhook")).map((result) => result.id),
			).toEqual([phraseId]);
		});

		it("stops when matching takes too long, and says so if videos are left", async () => {
			const { orgId, ownerId } = await createOrg();
			let now = 0;
			vi.spyOn(performance, "now").mockImplementation(() => {
				now += 60_000;
				return now;
			});

			for (const videosLeft of [false, true]) {
				await indexVideo(await createVideo(ownerId, orgId), webhookTranscript);
				const results = await searchDashboard(ownerId, "stripe webhook");
				expect(results.transcripts).toHaveLength(1);
				expect(results.transcriptsTruncated).toBe(videosLeft);
			}
		});

		it("only checks videos with every word when a phrase repeats one", async () => {
			const { orgId, ownerId } = await createOrg();
			for (const text of [
				"Stripe sent the invoice",
				"Stripe webhook, Stripe invoice",
				"Ask Stripe about it",
			])
				await indexVideo(
					await createVideo(ownerId, orgId),
					vtt(["00:00:05.000", text]),
				);
			let now = 0;
			vi.spyOn(performance, "now").mockImplementation(() => {
				now += 60_000;
				return now;
			});

			const results = await searchDashboard(ownerId, "stripe webhook stripe");
			expect(results.transcripts).toHaveLength(1);
			expect(results.transcriptsTruncated).toBe(false);
		});

		it("counts the time it takes to open a transcript", async () => {
			const { orgId, ownerId } = await createOrg();
			for (let index = 0; index < 2; index += 1)
				await indexVideo(await createVideo(ownerId, orgId), webhookTranscript);
			let now = 0;
			const parse = JSON.parse;
			vi.spyOn(performance, "now").mockImplementation(() => now);
			vi.spyOn(JSON, "parse").mockImplementation((...values) => {
				now += 60_000;
				return parse(...values);
			});

			const results = await searchDashboard(ownerId, "stripe webhook");
			expect(results.transcripts).toHaveLength(1);
			expect(results.transcriptsTruncated).toBe(true);
		});

		it("leaves out videos whose transcript is disabled", async () => {
			const { orgId, ownerId } = await createOrg();
			const videoId = await createVideo(ownerId, orgId, {
				settings: { disableTranscript: true },
			});
			await indexVideo(videoId, webhookTranscript);

			expect(await search(ownerId, "stripe webhook")).toEqual([]);
		});

		it.each(["bucket", "storageIntegrationId"] as const)(
			"never adds a video with its own %s, or holds a transaction while its captions save",
			async (column) => {
				const { editTranscriptEntry } = await import(
					"@/actions/videos/edit-transcript"
				);
				const { orgId, ownerId } = await createOrg();
				const videoId = await createVideo(ownerId, orgId, {
					[column]: "customer1" as never,
				});
				const key = `${ownerId}/${videoId}/transcription.vtt`;
				fixture.objects.set(key, webhookTranscript);
				fixture.sessionUserId = ownerId;
				await indexVideo(videoId, webhookTranscript);
				const transaction = vi.spyOn(database(), "transaction");

				const { success } = await editTranscriptEntry(videoId, 1, "It retries");

				expect(success).toBe(true);
				expect(fixture.objects.get(key)).toContain("It retries");
				expect(transaction).not.toHaveBeenCalled();
				expect(await searchRow(videoId)).toBeUndefined();
			},
		);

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

			let settled = false;
			const indexing = indexTranscriptForSearch(
				{ id: videoId },
				webhookTranscript,
			).finally(() => {
				settled = true;
			});
			let blocked = false;
			while (!blocked && !settled) {
				const [waits] = await pool.query<RowDataPacket[]>(
					"SELECT 1 FROM performance_schema.data_locks WHERE OBJECT_SCHEMA = DATABASE() AND OBJECT_NAME = 'videos' AND LOCK_STATUS = 'WAITING' AND LOCK_DATA LIKE ?",
					[`%${videoId}%`],
				);
				blocked = waits.length > 0;
			}
			await connection.commit();
			connection.release();
			await indexing;

			expect(blocked).toBe(true);
			expect(await searchRow(videoId)).toBeUndefined();
		});

		it("indexes inside a caller's transaction that already holds the video lock", async () => {
			const { indexTranscriptForSearch } = await import(
				"@/lib/transcript-search-index"
			);
			const { orgId, ownerId } = await createOrg();
			const videoId = await createVideo(ownerId, orgId);
			const lockAndIndex = (transcript: string, fail: boolean) =>
				database().transaction(async (tx) => {
					await tx
						.select({ id: Db.videos.id })
						.from(Db.videos)
						.where(eq(Db.videos.id, videoId))
						.for("update");
					await indexTranscriptForSearch(
						{ id: videoId },
						transcript,
						"replace",
						tx,
					);
					if (fail) throw new Error("caller failed");
				});

			await lockAndIndex(webhookTranscript, false);
			expect(
				(await search(ownerId, "stripe webhook")).map((result) => result.id),
			).toEqual([videoId]);

			await expect(
				lockAndIndex(vtt(["00:00:01.000", "Paddle webhook"]), true),
			).rejects.toThrow("caller failed");
			expect(await search(ownerId, "paddle webhook")).toEqual([]);
			expect(
				(await search(ownerId, "stripe webhook")).map((result) => result.id),
			).toEqual([videoId]);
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

		it("keeps a newer edit when a backfill read finishes after it", async () => {
			const { orgId, ownerId } = await createOrg();
			const videoId = await createVideo(ownerId, orgId);
			const key = `${ownerId}/${videoId}/transcription.vtt`;
			fixture.objects.set(key, webhookTranscript);
			fixture.beforeRead = async (readKey) => {
				if (readKey !== key) return;
				fixture.beforeRead = undefined;
				await indexVideo(
					videoId,
					vtt(["00:02:00.000", "The Paddle webhook keeps retrying"]),
				);
			};

			await drainBackfill(50);

			expect(fixture.reads.filter((read) => read === key)).toHaveLength(1);
			expect(await search(ownerId, "stripe webhook")).toEqual([]);
			expect(
				(await search(ownerId, "paddle webhook")).map((result) => result.id),
			).toEqual([videoId]);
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
