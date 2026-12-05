import { randomUUID } from "node:crypto";
import {
	developerApps,
	developerCreditAccounts,
	developerCreditTransactions,
	developerTranscripts,
	developerVideos,
} from "@cap/database/schema";
import { User } from "@cap/web-domain";
import { and, eq } from "drizzle-orm";
import { drizzle, type MySql2Database } from "drizzle-orm/mysql2";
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
	database: undefined as MySql2Database | undefined,
	start: vi.fn(),
	objectSize: null as number | null,
	copies: [] as string[],
	objects: new Map<string, string>(),
	queries: [] as { sql: string; params: unknown[] }[],
}));

vi.mock("@cap/database", () => ({
	db: () => {
		if (!fixture.database) throw new Error("Test database is not connected.");
		return fixture.database;
	},
}));
vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_IS_CAP: "true" },
	NODE_ENV: "production",
}));
vi.mock("@/lib/infra-access", () => ({ canUseInfra: () => true }));
vi.mock("workflow/api", () => ({ start: fixture.start }));
vi.mock("@/workflows/developer-transcribe", () => ({
	developerTranscribeWorkflow: "developer-transcribe-workflow",
}));
vi.mock("@/lib/developer-transcript-speech", () => ({
	isSpeechConfigured: () => true,
	parseTranscriptLanguage: (value: string | null | undefined) =>
		!value || value === "auto" ? "auto" : value === "en" ? "en" : null,
}));
vi.mock("@/lib/developer-transcript-storage", () => ({
	presignDeveloperUpload: async (key: string) =>
		`https://storage.example/${key}`,
	developerObjectSize: async () => fixture.objectSize,
	developerObjectUrl: async (key: string) => `https://internal.example/${key}`,
	copyDeveloperObject: async (_from: string, to: string) => {
		fixture.copies.push(to);
	},
	getDeveloperObjectText: async (key: string) =>
		fixture.objects.get(key) ?? null,
	putDeveloperObject: async (key: string, body: string) => {
		fixture.objects.set(key, body);
	},
	removeDeveloperObject: async (key: string) => {
		fixture.objects.delete(key);
	},
	deleteDeveloperObjects: async (keys: string[]) => {
		for (const key of keys) fixture.objects.delete(key);
	},
}));
vi.mock("@/workflows/process-developer-video", () => ({
	processDeveloperVideoWorkflow: "developer-video-workflow",
}));
vi.mock("@/lib/media-client", () => ({
	isMediaServerConfigured: () => false,
}));
vi.mock("@/lib/media-container", async (importOriginal) => ({
	...(await importOriginal<typeof import("@/lib/media-container")>()),
	urlIsSelfContainedMedia: async () => true,
}));
vi.mock("@/lib/developer-video-storage", () => ({}));
vi.mock("@/lib/server", () => ({ runPromise: async () => undefined }));
vi.mock("@cap/web-backend", () => ({
	provideOptionalAuth: <T>(effect: T) => effect,
	S3Buckets: {},
}));

const { debitDeveloperUsage } = await import("@/lib/developer-credits");
const {
	getAvailableTranscriptBalance,
	reserveTranscriptCredits,
	settleTranscript,
} = await import("@/lib/developer-transcript-billing");
const { claimTranscriptRun, failTranscriptRun } = await import(
	"@/lib/developer-transcript-run"
);
const { completeDeveloperVideoUpload, createDeveloperVideoUpload } =
	await import("@/lib/developer-video-upload");
const { getSpeechUsage } = await import("@/lib/developer-transcript-usage");
const { transcriptUploadExpiry, withCaptionsWritten } = await import(
	"@/lib/developer-transcripts"
);
const { availableBalance } = await import("@/lib/infra-balance");
const { disputedSince, readStandingAccount } = await import(
	"@/lib/infra-standing"
);
const { getInfraAppStanding, getInfraUploadAdmission } = await import(
	"@/lib/infra-standing"
);
const { getAppStorage } = await import("@/lib/infra-storage");
const { chargeStorageDay } = await import("@/lib/infra-storage-billing");
const { developerVideoCaptions, syncVideoCaptions, videoCaptionsKey } =
	await import("@/lib/developer-video-captions");
const { serializeTranscript } = await import("@/lib/developer-transcripts");
const {
	reconcileDeletedVideoCaptions,
	createTranscriptFromUrl,
	createTranscriptFromVideo,
	createTranscriptUpload,
	deleteTranscript,
	expireStaleTranscripts,
	getTranscript,
	listTranscripts,
	startTranscriptUpload,
} = await import("@/lib/developer-transcript-store");

const databaseUrl = process.env.CAP_INFRA_SPEECH_TEST_DATABASE_URL;

const database = () => {
	if (!fixture.database) throw new Error("Test database is not connected.");
	return fixture.database;
};

const id = () => randomUUID().replaceAll("-", "").slice(0, 15);

const guards = { isBlocked: async () => false };
const URL_A = "https://media.example.com/standup.mp3";

async function makeApp(balanceMicroCredits: number) {
	const appId = id();
	const ownerId = User.UserId.make(id());
	await database().insert(developerApps).values({
		id: appId,
		ownerId,
		name: "Transcript fixture",
		environment: "development",
	});
	await database().insert(developerCreditAccounts).values({
		id: id(),
		appId,
		ownerId,
		balanceMicroCredits,
	});
	return appId;
}

async function makeTranscript(
	appId: string,
	overrides: Partial<typeof developerTranscripts.$inferInsert> = {},
) {
	const transcriptId = id();
	await database()
		.insert(developerTranscripts)
		.values({
			id: transcriptId,
			appId,
			status: "processing",
			sourceType: "upload",
			...overrides,
		});
	return transcriptId;
}

const balanceOf = async (appId: string) => {
	const [account] = await database()
		.select({ balance: developerCreditAccounts.balanceMicroCredits })
		.from(developerCreditAccounts)
		.where(eq(developerCreditAccounts.appId, appId));
	return account?.balance ?? null;
};

const ledgerOf = async (appId: string) =>
	database()
		.select({
			type: developerCreditTransactions.type,
			amount: developerCreditTransactions.amountMicroCredits,
			balanceAfter: developerCreditTransactions.balanceAfterMicroCredits,
			referenceId: developerCreditTransactions.referenceId,
			referenceType: developerCreditTransactions.referenceType,
		})
		.from(developerCreditTransactions)
		.innerJoin(
			developerCreditAccounts,
			eq(developerCreditTransactions.accountId, developerCreditAccounts.id),
		)
		.where(eq(developerCreditAccounts.appId, appId));

const accountOf = async (appId: string) => {
	const [account] = await database()
		.select({ id: developerCreditAccounts.id })
		.from(developerCreditAccounts)
		.where(eq(developerCreditAccounts.appId, appId));
	if (!account) throw new Error("Fixture app has no credit account.");
	return account.id;
};

const setBalance = (appId: string, balanceMicroCredits: number) =>
	database()
		.update(developerCreditAccounts)
		.set({ balanceMicroCredits })
		.where(eq(developerCreditAccounts.appId, appId));

async function makeStoredVideo(
	appId: string,
	overrides: Partial<typeof developerVideos.$inferInsert> = {},
) {
	const videoId = id();
	await database()
		.insert(developerVideos)
		.values({
			id: videoId,
			appId,
			name: "Stored fixture",
			status: "ready",
			duration: 7200,
			width: 1920,
			height: 1080,
			maxResolutionTier: "1080p",
			...overrides,
		});
	return videoId;
}

const videoOf = async (videoId: string) => {
	const [video] = await database()
		.select()
		.from(developerVideos)
		.where(eq(developerVideos.id, videoId));
	return video;
};

const chargeStorage = async (appId: string, day: string) =>
	chargeStorageDay({
		appId,
		accountId: await accountOf(appId),
		usage: (await getAppStorage(appId)).dailyCharge,
		dateKey: day,
		now: new Date(),
	});

const videoStarts = () =>
	fixture.start.mock.calls.filter(
		([workflow]) => workflow === "developer-video-workflow",
	);

const STORAGE_DAY_OF_TWO_HOURS = 340;
const ADMISSION_FOR_TWO_HOURS = 2_380;
const FIRST_MONTH_FOR_TWO_HOURS = 10_200;

const settle = (transcriptId: string, durationSeconds: number) =>
	settleTranscript({
		transcriptId,
		durationSeconds,
		language: "en",
		text: "hello world",
		wordCount: 2,
		resultKey: `developer/fixture/transcripts/${transcriptId}/result.json`,
	});

describe.skipIf(!databaseUrl)("developer transcripts database", () => {
	let pool: Pool | undefined;

	beforeAll(async () => {
		if (!databaseUrl) throw new Error("Missing isolated test database URL.");
		const url = new URL(databaseUrl);
		if (
			url.protocol !== "mysql:" ||
			!["127.0.0.1", "localhost", "[::1]"].includes(url.hostname) ||
			!/^\/cap_speech_[a-z0-9_]+$/.test(url.pathname)
		) {
			throw new Error(
				"Transcript tests require a session-scoped local database.",
			);
		}
		pool = createPool({ uri: databaseUrl, connectionLimit: 16 });
		fixture.database = drizzle(pool, {
			logger: {
				logQuery: (sql, params) => {
					fixture.queries.push({ sql, params });
				},
			},
		});
		await database().select().from(developerTranscripts).limit(1);
	});

	afterAll(async () => {
		await pool?.end();
		fixture.database = undefined;
	});

	beforeEach(() => {
		fixture.start.mockReset();
		fixture.start.mockResolvedValue(undefined);
		fixture.objectSize = null;
		fixture.copies = [];
		fixture.objects = new Map();
		fixture.queries = [];
	});

	it("charges a transcript exactly once when settle attempts race", async () => {
		const appId = await makeApp(50_000);
		const transcriptId = await makeTranscript(appId);

		const results = await Promise.all(
			Array.from({ length: 8 }, () => settle(transcriptId, 3600)),
		);

		expect(results.every((result) => result.state === "complete")).toBe(true);
		expect(
			results.reduce(
				(sum, result) =>
					sum + (result.state === "complete" ? result.chargedMicroCredits : 0),
				0,
			),
		).toBe(10_000);
		expect(await balanceOf(appId)).toBe(40_000);
		expect(await ledgerOf(appId)).toEqual([
			{
				type: "transcription",
				amount: -10_000,
				balanceAfter: 40_000,
				referenceId: transcriptId,
				referenceType: "developer_transcript",
			},
		]);
		const stored = await getTranscript(appId, transcriptId);
		expect(stored).toMatchObject({
			status: "complete",
			text: "hello world",
			billedMicroCredits: 10_000,
			reservedMicroCredits: 0,
			durationSeconds: 3600,
		});
	});

	it("never holds more than the balance when transcripts start together", async () => {
		const appId = await makeApp(1_000);
		const transcriptIds = await Promise.all(
			Array.from({ length: 10 }, () => makeTranscript(appId)),
		);

		const results = await Promise.all(
			transcriptIds.map((transcriptId) =>
				reserveTranscriptCredits({ transcriptId, durationSeconds: 144 }),
			),
		);

		expect(
			results.filter((result) => result.state === "reserved"),
		).toHaveLength(2);
		expect(
			results.filter((result) => result.state === "insufficient_credits"),
		).toHaveLength(8);
		expect(await getAvailableTranscriptBalance(appId)).toBe(200);
		expect(await balanceOf(appId)).toBe(1_000);
		expect(await ledgerOf(appId)).toEqual([]);
	});

	it("never spends more than the balance when settles and other usage race", async () => {
		const appId = await makeApp(25_000);
		const transcriptIds = await Promise.all(
			Array.from({ length: 6 }, () => makeTranscript(appId)),
		);

		const settles = transcriptIds.map((transcriptId) =>
			settle(transcriptId, 3600),
		);
		const otherUsage = Array.from({ length: 4 }, (_, index) =>
			database().transaction((tx) =>
				debitDeveloperUsage(tx, {
					appId,
					microCredits: 5_000,
					type: "video_create",
					referenceId: `video-${index}-${appId}`,
					referenceType: "developer_video",
				}),
			),
		);
		const [settled, debited] = await Promise.all([
			Promise.all(settles),
			Promise.all(otherUsage),
		]);

		const balance = await balanceOf(appId);
		const ledger = await ledgerOf(appId);
		const spent = ledger.reduce((sum, row) => sum - row.amount, 0);
		expect(balance).not.toBeNull();
		expect(balance).toBeGreaterThanOrEqual(0);
		expect(spent).toBe(25_000 - (balance ?? 0));
		expect(spent).toBeLessThanOrEqual(25_000);

		const completed = settled.filter((result) => result.state === "complete");
		const refused = settled.filter(
			(result) => result.state === "insufficient_credits",
		);
		expect(completed.length + refused.length).toBe(6);
		expect(ledger.filter((row) => row.type === "transcription")).toHaveLength(
			completed.length,
		);
		expect(ledger.filter((row) => row.type === "video_create")).toHaveLength(
			debited.filter((result) => result.state === "debited").length,
		);

		for (const [index, transcriptId] of transcriptIds.entries()) {
			const stored = await getTranscript(appId, transcriptId);
			if (settled[index]?.state === "complete") {
				expect(stored).toMatchObject({
					status: "complete",
					text: "hello world",
				});
			} else {
				expect(stored).toMatchObject({
					status: "error",
					errorCode: "insufficient_credits",
					text: null,
					billedMicroCredits: 0,
				});
			}
		}
	});

	it("never lets racing video debits make a held transcript's settle fail", async () => {
		for (let round = 0; round < 8; round++) {
			const appId = await makeApp(20_000);
			const transcriptId = await makeTranscript(appId);
			expect(
				await reserveTranscriptCredits({ transcriptId, durationSeconds: 3600 }),
			).toEqual({ state: "reserved", reservedMicroCredits: 10_000 });

			const videoDebits = Array.from({ length: 8 }, (_, index) =>
				database().transaction((tx) =>
					debitDeveloperUsage(tx, {
						appId,
						microCredits: 5_000,
						type: "video_create",
						referenceId: `video-${index}-${appId}`,
						referenceType: "developer_video",
					}),
				),
			);
			const [settled, debited] = await Promise.all([
				settle(transcriptId, 3600),
				Promise.all(videoDebits),
			]);

			expect(settled).toEqual({
				state: "complete",
				chargedMicroCredits: 10_000,
				alreadySettled: false,
			});
			expect(
				debited.filter((result) => result.state === "debited"),
			).toHaveLength(2);
			expect(
				debited.filter((result) => result.state === "insufficient"),
			).toHaveLength(6);
			expect(await balanceOf(appId)).toBe(0);
			expect(await getTranscript(appId, transcriptId)).toMatchObject({
				status: "complete",
				billedMicroCredits: 10_000,
				reservedMicroCredits: 0,
			});
		}
	});

	it("never charges a transcript more than its hold", async () => {
		const appId = await makeApp(50_000);
		const transcriptId = await makeTranscript(appId);
		await reserveTranscriptCredits({ transcriptId, durationSeconds: 3600 });

		expect(await settle(transcriptId, 7200)).toMatchObject({
			state: "complete",
			chargedMicroCredits: 10_000,
		});
		expect(await balanceOf(appId)).toBe(40_000);
	});

	it("withholds the text and charges nothing when the balance ran out", async () => {
		const appId = await makeApp(9_999);
		const transcriptId = await makeTranscript(appId);

		expect(await settle(transcriptId, 3600)).toEqual({
			state: "insufficient_credits",
		});
		expect(await balanceOf(appId)).toBe(9_999);
		expect(await ledgerOf(appId)).toEqual([]);
		expect(await getTranscript(appId, transcriptId)).toMatchObject({
			status: "error",
			errorCode: "insufficient_credits",
			text: null,
		});
	});

	it("creates one transcript and starts one job for a repeated request", async () => {
		const appId = await makeApp(100_000);
		const idempotencyKey = `retry-${id()}`;

		const results = await Promise.all(
			Array.from({ length: 6 }, () =>
				createTranscriptFromUrl(appId, { url: URL_A, idempotencyKey }, guards),
			),
		);

		expect(results.every((result) => result.ok)).toBe(true);
		expect(
			new Set(results.map((result) => result.ok && result.transcript.id)).size,
		).toBe(1);
		const { transcripts } = await listTranscripts(appId, { limit: 10 });
		expect(transcripts).toHaveLength(1);
		expect(transcripts[0]).toMatchObject({
			status: "queued",
			sourceUrl: URL_A,
		});
		expect(fixture.start).toHaveBeenCalledTimes(1);

		expect(
			await createTranscriptFromUrl(
				appId,
				{ url: "https://media.example.com/other.mp3", idempotencyKey },
				guards,
			),
		).toMatchObject({ ok: false, status: 409 });
	});

	it("refuses to start below the minimum and when holds use the balance", async () => {
		const empty = await makeApp(999);
		expect(
			await createTranscriptFromUrl(empty, { url: URL_A }, guards),
		).toMatchObject({ ok: false, status: 402 });

		const held = await makeApp(10_500);
		const running = await makeTranscript(held);
		expect(
			(
				await reserveTranscriptCredits({
					transcriptId: running,
					durationSeconds: 3600,
				})
			).state,
		).toBe("reserved");
		expect(
			await createTranscriptFromUrl(held, { url: URL_A }, guards),
		).toMatchObject({ ok: false, status: 402 });
		expect(fixture.start).not.toHaveBeenCalled();
	});

	it("starts an uploaded transcript once and scopes it to its app", async () => {
		const appId = await makeApp(100_000);
		const other = await makeApp(100_000);
		const created = await createTranscriptUpload(appId, {
			fileName: "weekly.m4a",
			contentLength: 2048,
		});
		if (!created.ok) throw new Error("create failed");
		const transcriptId = created.transcript.id;

		expect(await startTranscriptUpload(appId, transcriptId)).toMatchObject({
			ok: false,
			status: 409,
			code: "upload_not_found",
		});

		fixture.objectSize = 4096;
		expect(await startTranscriptUpload(other, transcriptId)).toMatchObject({
			ok: false,
			status: 404,
		});
		const started = await Promise.all(
			Array.from({ length: 5 }, () =>
				startTranscriptUpload(appId, transcriptId),
			),
		);
		expect(started.every((result) => result.ok)).toBe(true);
		expect(fixture.start).toHaveBeenCalledTimes(1);
		expect(await getTranscript(appId, transcriptId)).toMatchObject({
			status: "queued",
			sourceBytes: 4096,
		});
		expect(await getTranscript(other, transcriptId)).toBeNull();
	});

	it("pages newest first by offset and by cursor across equal timestamps", async () => {
		const appId = await makeApp(0);
		const sameInstant = new Date("2026-11-11T12:00:00.000Z");
		const older = new Date("2026-11-10T12:00:00.000Z");
		const ids = ["a", "b", "c", "d"].map(
			(suffix) => `${id().slice(0, 13)}_${suffix}`,
		);
		for (const transcriptId of ids.slice(0, 3)) {
			await database().insert(developerTranscripts).values({
				id: transcriptId,
				appId,
				status: "complete",
				sourceType: "upload",
				text: "x",
				createdAt: sameInstant,
			});
		}
		await database()
			.insert(developerTranscripts)
			.values({
				id: ids[3] as string,
				appId,
				status: "complete",
				sourceType: "upload",
				externalUserId: "user-1",
				createdAt: older,
			});
		const expected = [...ids.slice(0, 3)]
			.sort()
			.reverse()
			.concat(ids[3] as string);

		const byOffset: string[] = [];
		for (let offset = 0; ; offset += 2) {
			const page = await listTranscripts(appId, { limit: 2, offset });
			byOffset.push(...page.transcripts.map((row) => row.id));
			if (!page.hasMore) break;
		}
		expect(byOffset).toEqual(expected);

		const byCursor: string[] = [];
		let cursor: { createdAt: Date; id: string } | null = null;
		for (let page = 0; page < 10; page++) {
			const result = await listTranscripts(appId, { limit: 1, cursor });
			const row = result.transcripts[0];
			if (!row) break;
			byCursor.push(row.id);
			cursor = { createdAt: row.createdAt, id: row.id };
			if (!result.hasMore) break;
		}
		expect(byCursor).toEqual(expected);

		expect(
			(
				await listTranscripts(appId, { limit: 10, userId: "user-1" })
			).transcripts.map((row) => row.id),
		).toEqual([ids[3]]);
		expect(byOffset.length).toBe(4);
	});

	it("filters by the exact bytes of the user ID", async () => {
		const appId = await makeApp(100_000);
		const alice = await makeTranscript(appId, { externalUserId: "alice" });
		await makeTranscript(appId, { externalUserId: "bob" });
		await makeTranscript(appId, { externalUserId: null });

		const listedFor = async (userId: string) =>
			(await listTranscripts(appId, { limit: 10, userId })).transcripts.map(
				(row) => row.id,
			);

		expect(await listedFor("alice")).toEqual([alice]);
		for (const other of [
			"ALICE",
			"Alice",
			"àlice",
			"Alicé",
			"alice ",
			"alic",
			"",
		]) {
			expect([other, await listedFor(other)]).toEqual([other, []]);
		}
	});

	it("keeps user IDs that differ only by case or accent apart", async () => {
		const appId = await makeApp(100_000);
		const ids = ["k9Xq", "K9xQ", "k9xq", "élan", "elan"];
		const created = new Map<string, string>();
		for (const userId of ids) {
			created.set(
				userId,
				await makeTranscript(appId, { externalUserId: userId }),
			);
		}

		for (const userId of ids) {
			const { transcripts, hasMore } = await listTranscripts(appId, {
				limit: 1,
				userId,
			});
			expect(transcripts.map((row) => row.id)).toEqual([created.get(userId)]);
			expect(hasMore).toBe(false);
		}
	});

	it("stores a long transcript and removes it on delete", async () => {
		const appId = await makeApp(100_000);
		const other = await makeApp(0);
		const transcriptId = await makeTranscript(appId, {
			metadata: { team: "core", nested: { ok: true } },
		});
		const longText = "Speech to text keeps every word. ".repeat(12_000);

		const result = await settleTranscript({
			transcriptId,
			durationSeconds: 4 * 3600,
			language: "en",
			text: longText,
			wordCount: 72_000,
			resultKey: `developer/${appId}/transcripts/${transcriptId}/result.json`,
		});
		expect(result).toMatchObject({
			state: "complete",
			chargedMicroCredits: 40_000,
		});

		const stored = await getTranscript(appId, transcriptId);
		expect(stored?.text).toBe(longText);
		expect(stored?.metadata).toEqual({ team: "core", nested: { ok: true } });

		expect(await deleteTranscript(other, transcriptId)).toMatchObject({
			ok: false,
			status: 404,
		});
		expect(await deleteTranscript(appId, transcriptId)).toEqual({ ok: true });
		expect(await getTranscript(appId, transcriptId)).toBeNull();
		const [row] = await database()
			.select({ text: developerTranscripts.text })
			.from(developerTranscripts)
			.where(
				and(
					eq(developerTranscripts.id, transcriptId),
					eq(developerTranscripts.appId, appId),
				),
			);
		expect(row?.text).toBeNull();
		expect(await balanceOf(appId)).toBe(60_000);
	});

	it("lets exactly one run claim a transcript and only that run fail it", async () => {
		const appId = await makeApp(10_000);
		const transcriptId = await makeTranscript(appId, {
			status: "queued",
			runId: "run-current",
		});
		const runs = ["run-old-1", "run-old-2", "run-current", "run-old-3"];

		const claims = await Promise.all(
			[...runs, ...runs].map((runId) =>
				claimTranscriptRun(transcriptId, runId),
			),
		);
		expect(claims).toEqual(
			[...runs, ...runs].map((runId) => runId === "run-current"),
		);

		expect(
			(await failTranscriptRun(transcriptId, "run-old-1", "timed_out", "x"))
				.failed,
		).toBe(false);
		expect(await getTranscript(appId, transcriptId)).toMatchObject({
			status: "processing",
			errorCode: null,
		});
		expect(
			(await failTranscriptRun(transcriptId, "run-current", "no_speech", "x"))
				.failed,
		).toBe(true);
		expect(await getTranscript(appId, transcriptId)).toMatchObject({
			status: "error",
			errorCode: "no_speech",
		});
	});

	it("expires only stale unfinished transcripts", async () => {
		const appId = await makeApp(0);
		const now = new Date();
		const hoursAgo = (hours: number) =>
			new Date(now.getTime() - hours * 60 * 60 * 1000);
		const seed = (
			status: "uploading" | "processing" | "complete",
			age: number,
		) => makeTranscript(appId, { status, updatedAt: hoursAgo(age) });

		const oldUpload = await seed("uploading", 30);
		const newUpload = await seed("uploading", 2);
		const stuckJob = await seed("processing", 8);
		const liveJob = await seed("processing", 1);
		const done = await seed("complete", 400);

		await expireStaleTranscripts(now);

		const statusOf = async (transcriptId: string) => {
			const stored = await getTranscript(appId, transcriptId);
			return [stored?.status, stored?.errorCode];
		};
		expect(await statusOf(oldUpload)).toEqual(["error", "upload_expired"]);
		expect(await statusOf(newUpload)).toEqual(["uploading", null]);
		expect(await statusOf(stuckJob)).toEqual(["error", "timed_out"]);
		expect(await statusOf(liveJob)).toEqual(["processing", null]);
		expect(await statusOf(done)).toEqual(["complete", null]);
	});

	it("takes credit held for a running transcript out of the shared balance and upload admission", async () => {
		const appId = await makeApp(ADMISSION_FOR_TWO_HOURS + 10_000);
		await makeStoredVideo(appId);
		const transcriptId = await makeTranscript(appId);

		expect(await availableBalance(appId)).toBe(
			ADMISSION_FOR_TWO_HOURS + 10_000,
		);
		expect((await getInfraUploadAdmission(appId)).allowed).toBe(true);

		await reserveTranscriptCredits({ transcriptId, durationSeconds: 3601 });

		expect(await availableBalance(appId)).toBe(ADMISSION_FOR_TWO_HOURS - 2);
		expect(await getInfraUploadAdmission(appId)).toMatchObject({
			allowed: false,
			reason: "insufficient_credits",
			balanceMicroCredits: ADMISSION_FOR_TWO_HOURS - 2,
			requiredMicroCredits: ADMISSION_FOR_TWO_HOURS,
			shortfallMicroCredits: 2,
		});

		await settle(transcriptId, 3601);
		expect(await availableBalance(appId)).toBe(ADMISSION_FOR_TWO_HOURS - 2);
		expect(await balanceOf(appId)).toBe(ADMISSION_FOR_TWO_HOURS - 2);
	});

	it("leaves held credit alone in the daily storage charge, and the held transcript still settles", async () => {
		const appId = await makeApp(10_100);
		await makeStoredVideo(appId);
		const transcriptId = await makeTranscript(appId);
		await reserveTranscriptCredits({ transcriptId, durationSeconds: 3600 });

		expect(await chargeStorage(appId, "2026-11-10")).toMatchObject({
			state: "billed",
			owedMicroCredits: STORAGE_DAY_OF_TWO_HOURS,
			chargedMicroCredits: 100,
			balanceMicroCredits: 10_000,
			fellShort: true,
		});
		expect(await balanceOf(appId)).toBe(10_000);

		expect(await settle(transcriptId, 3600)).toMatchObject({
			state: "complete",
			chargedMicroCredits: 10_000,
		});
		expect(await balanceOf(appId)).toBe(0);
	});

	it("never lets the storage charge and a settle racing each other overdraw or fail the settle", async () => {
		for (let round = 0; round < 6; round++) {
			const appId = await makeApp(10_200);
			await makeStoredVideo(appId);
			const transcriptId = await makeTranscript(appId);
			await reserveTranscriptCredits({ transcriptId, durationSeconds: 3600 });

			const [settled, charged] = await Promise.all([
				settle(transcriptId, 3600),
				chargeStorage(appId, "2026-11-10"),
			]);

			expect(settled).toMatchObject({
				state: "complete",
				chargedMicroCredits: 10_000,
			});
			expect(charged).toMatchObject({
				state: "billed",
				chargedMicroCredits: 200,
			});
			expect(await balanceOf(appId)).toBe(0);
		}
	});

	it("refuses a new transcript for an app that is out of credit and says how much to add", async () => {
		const appId = await makeApp(100);
		await makeStoredVideo(appId);
		expect(await chargeStorage(appId, "2026-11-10")).toMatchObject({
			state: "billed",
			chargedMicroCredits: 100,
			fellShort: true,
		});
		expect((await getInfraAppStanding(appId)).state).toBe("grace");
		await setBalance(appId, 1_200);
		expect((await getInfraAppStanding(appId)).state).toBe("active");
		await setBalance(appId, 150);

		expect(
			await createTranscriptFromUrl(appId, { url: URL_A }, guards),
		).toMatchObject({
			ok: false,
			status: 402,
			code: "out_of_credit",
			message:
				"This app is out of credit, so new transcripts are blocked. Add at least $0.01 to start transcripts again.",
		});
		const upload = await createTranscriptUpload(appId, {
			fileName: "standup.mp3",
			contentLength: 1_000,
		});
		expect(upload).toMatchObject({ ok: false, status: 402 });
		expect(fixture.start).not.toHaveBeenCalled();

		await setBalance(appId, 1_000);
		expect(
			(await createTranscriptFromUrl(appId, { url: URL_A }, guards)).ok,
		).toBe(true);
	});

	it("creates an agent video with a playback id and admits it without charging", async () => {
		const appId = await makeApp(FIRST_MONTH_FOR_TWO_HOURS);
		const created = await createDeveloperVideoUpload(appId, {
			fileName: "demo.mp4",
			contentLength: 5_000_000,
		});
		if (!created.ok) throw new Error("create failed");
		expect(await videoOf(created.video.id)).toMatchObject({
			status: "uploading",
			playbackId: created.video.playbackId,
			maxResolutionTier: "1080p",
			duration: null,
		});
		expect(created.video.playbackId).toMatch(/^[A-Za-z0-9_-]{24}$/);

		fixture.objectSize = 5_000_000;
		const completed = await completeDeveloperVideoUpload(
			appId,
			created.video.id,
			{ durationSeconds: 7200, width: 3840, height: 2160, fps: 30 },
		);

		expect(completed).toMatchObject({
			ok: true,
			video: {
				status: "processing",
				playbackId: created.video.playbackId,
				durationSeconds: 5_000,
				width: 3840,
				height: 2160,
			},
		});
		const stored = await videoOf(created.video.id);
		expect(stored?.s3Key).toBe(fixture.copies[0]);
		expect(stored?.processing?.encodeId).toBeTruthy();
		expect(videoStarts()).toHaveLength(1);
		expect(await balanceOf(appId)).toBe(FIRST_MONTH_FOR_TWO_HOURS);
		expect(await ledgerOf(appId)).toHaveLength(0);
	});

	it("admits a 4K agent upload at the capped price and refuses one the balance cannot store", async () => {
		const appId = await makeApp(FIRST_MONTH_FOR_TWO_HOURS - 1);
		const created = await createDeveloperVideoUpload(appId, {
			fileName: "demo.mp4",
			contentLength: 20_000_000,
		});
		if (!created.ok) throw new Error("create failed");
		fixture.objectSize = 20_000_000;
		const complete = () =>
			completeDeveloperVideoUpload(appId, created.video.id, {
				durationSeconds: 7200,
				width: 3840,
				height: 2160,
			});

		expect(await complete()).toMatchObject({
			ok: false,
			status: 402,
			code: "insufficient_credits",
			shortfallMicroCredits: 1,
		});
		expect(await videoOf(created.video.id)).toMatchObject({
			status: "uploading",
			duration: null,
			processing: null,
		});
		expect(videoStarts()).toHaveLength(0);

		await setBalance(appId, FIRST_MONTH_FOR_TWO_HOURS);
		expect(await complete()).toMatchObject({
			ok: true,
			video: { status: "processing", durationSeconds: 7200 },
		});
		expect(videoStarts()).toHaveLength(1);
		expect(await balanceOf(appId)).toBe(FIRST_MONTH_FOR_TWO_HOURS);
	});

	it("records an agent upload once and starts it once when completions race", async () => {
		for (let round = 0; round < 6; round++) {
			fixture.start.mockClear();
			fixture.copies = [];
			const appId = await makeApp(100_000);
			const created = await createDeveloperVideoUpload(appId, {
				fileName: "demo.mp4",
				contentLength: 1_000_000,
			});
			if (!created.ok) throw new Error("create failed");
			fixture.objectSize = 1_000_000;

			const results = await Promise.all(
				Array.from({ length: 8 }, (_, index) =>
					completeDeveloperVideoUpload(appId, created.video.id, {
						durationSeconds: 60 + index,
					}),
				),
			);

			const stored = await videoOf(created.video.id);
			expect(results.some((result) => result.ok)).toBe(true);
			for (const result of results) {
				if (result.ok) {
					expect(result.video.durationSeconds).toBe(stored?.duration);
				} else {
					expect(result).toMatchObject({
						status: 409,
						code: "completion_in_progress",
					});
				}
			}
			expect(videoStarts()).toHaveLength(1);
			expect(fixture.copies).toContain(stored?.s3Key);
			expect(stored?.status).toBe("processing");
			expect(await balanceOf(appId)).toBe(100_000);
			expect(await ledgerOf(appId)).toHaveLength(0);
		}
	});

	it("reports speech usage that matches the ledger, by UTC month, with holds and without failures", async () => {
		const appId = await makeApp(100_000);
		const now = new Date();
		const monthStart = new Date(
			Date.UTC(now.getUTCFullYear(), now.getUTCMonth(), 1),
		);

		const first = await makeTranscript(appId);
		const second = await makeTranscript(appId);
		await settle(first, 1800.07);
		await settle(second, 300.096);
		const deleted = await makeTranscript(appId);
		await settle(deleted, 60);
		await deleteTranscript(appId, deleted);

		const failed = await makeTranscript(appId);
		await failTranscriptRun(failed, "run-none", "no_audio_track", "x");
		await database()
			.update(developerTranscripts)
			.set({ status: "error", durationSeconds: 7200 })
			.where(eq(developerTranscripts.id, failed));

		await makeTranscript(appId, {
			status: "complete",
			durationSeconds: 3600,
			billedMicroCredits: 10_000,
			completedAt: new Date(monthStart.getTime() - 1000),
		});
		await makeTranscript(appId, {
			status: "complete",
			durationSeconds: 36,
			billedMicroCredits: 100,
			completedAt: monthStart,
		});

		const running = await makeTranscript(appId);
		await reserveTranscriptCredits({
			transcriptId: running,
			durationSeconds: 3600,
		});

		const usage = await getSpeechUsage(appId, now);
		const ledger = await ledgerOf(appId);
		const charged = ledger
			.filter((row) => row.type === "transcription")
			.reduce((total, row) => total - row.amount, 0);

		expect(charged).toBe(5_000 + 833 + 166);
		expect(usage.speech).toMatchObject({
			periodStart: monthStart.toISOString(),
			microCredits: charged + 100,
			transcripts: 4,
		});
		expect(usage.speech.seconds).toBeCloseTo(1800.07 + 300.096 + 60 + 36, 2);
		expect(usage.heldMicroCredits).toBe(10_000);
		expect(usage.availableMicroCredits).toBe(100_000 - charged - 10_000);
		expect(await balanceOf(appId)).toBe(100_000 - charged);

		const lastMonth = await getSpeechUsage(
			appId,
			new Date(monthStart.getTime() - 1000),
		);
		expect(lastMonth.speech.transcripts).toBe(5);
		expect(lastMonth.speech.seconds).toBeCloseTo(
			3600 + 1800.07 + 300.096 + 60 + 36,
			2,
		);
		expect(lastMonth.speech.microCredits).toBe(charged + 100 + 10_000);
	});

	it("refuses a replay with different fields and re-issues the upload URL with a later expiry", async () => {
		const appId = await makeApp(100_000);
		const request = {
			fileName: "standup.mp3",
			contentLength: 2048,
			userId: "user-1",
			metadata: { show: "daily", episode: 7 },
			idempotencyKey: `key-${id()}`,
		};
		const created = await createTranscriptUpload(appId, request);
		if (!created.ok || !created.upload) throw new Error("create failed");

		expect(
			await createTranscriptUpload(appId, { ...request, userId: "user-2" }),
		).toMatchObject({
			ok: false,
			status: 409,
			code: "idempotency_conflict",
			message: "Idempotency key was already used with a different userId",
		});
		expect(
			await createTranscriptUpload(appId, {
				...request,
				metadata: { episode: 8, show: "daily" },
			}),
		).toMatchObject({ ok: false, status: 409 });

		await database()
			.update(developerTranscripts)
			.set({ updatedAt: new Date(Date.now() - 2 * 60 * 60 * 1000) })
			.where(eq(developerTranscripts.id, created.transcript.id));
		const stale = await getTranscript(appId, created.transcript.id);
		if (!stale) throw new Error("missing");
		expect(transcriptUploadExpiry(stale).getTime()).toBeLessThan(Date.now());

		const again = await createTranscriptUpload(appId, {
			...request,
			metadata: { episode: 7, show: "daily" },
		});
		if (!again.ok || !again.upload) throw new Error("replay failed");
		expect(again.transcript.id).toBe(created.transcript.id);
		const fresh = await getTranscript(appId, created.transcript.id);
		if (!fresh) throw new Error("missing");
		expect(transcriptUploadExpiry(fresh).toISOString()).toBe(
			again.upload.expiresAt,
		);
		expect(new Date(again.upload.expiresAt).getTime()).toBeGreaterThan(
			Date.now() + 59 * 60 * 1000,
		);
	});

	it("never reports more available than balance minus holds while a transcript settles", async () => {
		const seen = new Set<number>();
		for (let round = 0; round < 12; round++) {
			const appId = await makeApp(50_000);
			const transcriptId = await makeTranscript(appId);
			await reserveTranscriptCredits({ transcriptId, durationSeconds: 3600 });

			const usages: Awaited<ReturnType<typeof getSpeechUsage>>[] = [];
			let settling = true;
			const readers = Array.from({ length: 6 }, async () => {
				while (settling) usages.push(await getSpeechUsage(appId));
				usages.push(await getSpeechUsage(appId));
			});
			await new Promise((resolve) => setTimeout(resolve, 5));
			const settled = await settle(transcriptId, 3600);
			settling = false;
			await Promise.all(readers);

			expect(settled).toMatchObject({
				state: "complete",
				chargedMicroCredits: 10_000,
			});
			for (const usage of usages) {
				expect(usage.availableMicroCredits).toBe(
					usage.balanceMicroCredits - usage.heldMicroCredits,
				);
				expect(usage.availableMicroCredits).toBe(40_000);
				expect([
					[50_000, 10_000],
					[40_000, 0],
				]).toContainEqual([usage.balanceMicroCredits, usage.heldMicroCredits]);
				seen.add(usage.balanceMicroCredits);
			}
			expect(await getSpeechUsage(appId)).toMatchObject({
				balanceMicroCredits: 40_000,
				heldMicroCredits: 0,
				availableMicroCredits: 40_000,
			});
		}
		expect([...seen].sort()).toEqual([40_000, 50_000]);
	});

	const readyProcessing = () => ({
		encodeId: "encode-1",
		startedAt: 1_000,
		probe: { duration: 120, width: 1920, height: 1080, fps: 30 },
		hls: { state: "complete" as const, output: "out-1" },
		mp4: { state: "complete" as const, output: "out-1" },
		attempts: { hls: 1, mp4: 1 },
		unavailableChecks: 0,
		poster: null,
		bytes: { source: 1_000, hls: 1_000, mp4: 1_000, poster: 0 },
	});

	const makeReadyVideo = (
		appId: string,
		overrides: Partial<typeof developerVideos.$inferInsert> = {},
	) =>
		makeStoredVideo(appId, {
			duration: 120,
			playbackId: id() + id(),
			processing: readyProcessing(),
			...overrides,
		});

	const transcriptRow = async (transcriptId: string) => {
		const [row] = await database()
			.select()
			.from(developerTranscripts)
			.where(eq(developerTranscripts.id, transcriptId));
		if (!row) throw new Error("Transcript fixture is missing.");
		return row;
	};

	const makeCaptionSource = async (
		appId: string,
		videoId: string | null,
		text: string,
		overrides: Partial<typeof developerTranscripts.$inferInsert> = {},
	) => {
		const transcriptId = overrides.id ?? id();
		const resultKey = `developer/${appId}/transcripts/${transcriptId}/result.json`;
		fixture.objects.set(
			resultKey,
			JSON.stringify({
				text,
				language: "en",
				durationSeconds: 10,
				words: text.split(" ").map((word, index) => ({
					text: word,
					start: index * 0.5,
					end: index * 0.5 + 0.4,
				})),
				segments: [],
			}),
		);
		await makeTranscript(appId, {
			id: transcriptId,
			status: "complete",
			sourceType: videoId ? "video" : "upload",
			videoId,
			language: "en",
			text,
			wordCount: text.split(" ").length,
			resultKey,
			completedAt: new Date(),
			requestedAt: overrides.createdAt ?? new Date(),
			...overrides,
		});
		return transcriptId;
	};

	const explainLastQuery = async (containing: string) => {
		const query = fixture.queries.findLast((entry) =>
			entry.sql.includes(containing),
		);
		if (!query || !pool) throw new Error(`No query containing ${containing}`);
		const [plan] = await pool.query(`EXPLAIN ${query.sql}`, query.params);
		return plan as { key: string | null; rows: number; Extra: string | null }[];
	};

	it("creates a video transcript once, scoped to its app, and only for a ready video", async () => {
		const appId = await makeApp(50_000);
		const otherAppId = await makeApp(50_000);
		const videoId = await makeReadyVideo(appId);
		const otherVideoId = await makeReadyVideo(appId);
		const processingVideoId = await makeStoredVideo(appId, {
			status: "processing",
		});
		const deletedVideoId = await makeReadyVideo(appId, {
			deletedAt: new Date(),
		});
		const idempotencyKey = `video-key-${id()}`;

		const results = await Promise.all(
			Array.from({ length: 8 }, () =>
				createTranscriptFromVideo(appId, { videoId, idempotencyKey }),
			),
		);

		const ids = new Set(
			results.map((result) => (result.ok ? result.transcript.id : "failed")),
		);
		expect(ids.size).toBe(1);
		expect(ids.has("failed")).toBe(false);
		expect(fixture.start).toHaveBeenCalledTimes(1);
		const [stored] = await database()
			.select()
			.from(developerTranscripts)
			.where(eq(developerTranscripts.appId, appId));
		expect(stored).toMatchObject({
			sourceType: "video",
			videoId,
			status: "queued",
			s3Key: `developer/${appId}/${videoId}/encode-1/out-1/video.mp4`,
			name: "Stored fixture",
		});
		if (!stored) throw new Error("Transcript was not stored.");
		expect(serializeTranscript(stored)).toMatchObject({
			videoId,
			source: { type: "video", url: null },
		});

		expect(
			await createTranscriptFromVideo(appId, {
				videoId: otherVideoId,
				idempotencyKey,
			}),
		).toMatchObject({
			ok: false,
			status: 409,
			message: "Idempotency key was already used with a different videoId",
		});
		expect(
			await createTranscriptFromVideo(otherAppId, { videoId }),
		).toMatchObject({ ok: false, status: 404, code: "video_not_found" });
		expect(
			await createTranscriptFromVideo(appId, { videoId: deletedVideoId }),
		).toMatchObject({ ok: false, status: 404, code: "video_not_found" });
		expect(
			await createTranscriptFromVideo(appId, { videoId: processingVideoId }),
		).toMatchObject({ ok: false, status: 409, code: "video_not_ready" });
		expect(fixture.start).toHaveBeenCalledTimes(1);
	});

	it("keeps videoId null for transcripts that are not from a video", async () => {
		const appId = await makeApp(50_000);
		const videoId = await makeReadyVideo(appId);
		const fromUrl = await createTranscriptFromUrl(
			appId,
			{ url: URL_A },
			guards,
		);
		const fromUpload = await createTranscriptUpload(appId, {
			fileName: "a.mp3",
			contentLength: 1024,
		});
		await makeCaptionSource(appId, null, "hello there");

		for (const created of [fromUrl, fromUpload]) {
			if (!created.ok) throw new Error("Transcript was not created.");
			expect(created.transcript.videoId).toBeNull();
			expect(serializeTranscript(created.transcript).videoId).toBeNull();
		}
		const listed = await listTranscripts(appId, { limit: 10 });
		expect(listed.transcripts).toHaveLength(3);
		expect(listed.transcripts.every((row) => row.videoId === null)).toBe(true);
		expect(await developerVideoCaptions({ id: videoId, appId })).toEqual([]);
	});

	it("returns the caption files of a video from one indexed query", async () => {
		const appId = await makeApp(50_000);
		const videoId = await makeReadyVideo(appId);
		const filler = Array.from({ length: 3_000 }, (_, index) => ({
			id: id(),
			appId,
			status: "complete" as const,
			sourceType: index % 3 === 0 ? ("upload" as const) : ("video" as const),
			videoId: index % 3 === 0 ? null : `filler-${index % 60}`,
			language: "en",
			wordCount: 4,
		}));
		for (let offset = 0; offset < filler.length; offset += 500) {
			await database()
				.insert(developerTranscripts)
				.values(filler.slice(offset, offset + 500));
		}
		const written = { metadata: withCaptionsWritten(null, new Date()) };
		await makeCaptionSource(appId, videoId, "older english words", written);
		await makeCaptionSource(appId, videoId, "newer english words", written);
		await makeCaptionSource(appId, videoId, "deutsche worte hier", {
			...written,
			language: "de",
		});
		await makeCaptionSource(appId, videoId, "", {
			language: "fr",
			wordCount: 0,
		});
		await makeCaptionSource(appId, videoId, "borrado", {
			language: "es",
			deletedAt: new Date(),
		});
		await pool?.query("ANALYZE TABLE developer_transcripts");

		fixture.queries = [];
		const captions = await developerVideoCaptions({ id: videoId, appId });

		expect(captions).toEqual([
			{
				language: "en",
				label: "English",
				key: `developer/${appId}/${videoId}/captions/en.vtt`,
			},
			{
				language: "de",
				label: "German",
				key: `developer/${appId}/${videoId}/captions/de.vtt`,
			},
		]);
		expect(fixture.queries).toHaveLength(1);
		const plan = await explainLastQuery("developer_transcripts");
		expect(plan).toHaveLength(1);
		expect(plan[0]?.key).toBe("dev_transcripts_app_video_idx");
		expect(Number(plan[0]?.rows)).toBeLessThan(50);

		fixture.queries = [];
		await syncVideoCaptions({ appId, videoId, language: "en" });
		const newest = await explainLastQuery("order by");
		expect(newest[0]?.key).toBe("dev_transcripts_app_video_idx");
		expect(newest[0]?.Extra ?? "").not.toContain("filesort");
	});

	it("writes the newest transcript's captions, replaces them and removes them on delete", async () => {
		const appId = await makeApp(50_000);
		const videoId = await makeReadyVideo(appId);
		const key = videoCaptionsKey({ id: videoId, appId }, "en");
		const older = await makeCaptionSource(appId, videoId, "older words", {
			createdAt: new Date("2026-11-12T10:00:00.000Z"),
		});
		expect(await syncVideoCaptions({ appId, videoId, language: "en" })).toEqual(
			{ state: "written", transcriptId: older },
		);
		expect(fixture.objects.get(key)).toContain("older words");

		const newer = await makeCaptionSource(appId, videoId, "newer words", {
			createdAt: new Date("2026-11-12T10:00:05.000Z"),
		});
		expect(await syncVideoCaptions({ appId, videoId, language: "en" })).toEqual(
			{ state: "written", transcriptId: newer },
		);
		expect(fixture.objects.get(key)).toContain("newer words");
		expect(fixture.objects.get(key)).toMatch(/^WEBVTT\n\n00:00:00\.000 --> /);

		expect(await deleteTranscript(appId, newer)).toEqual({ ok: true });
		expect(fixture.objects.get(key)).toContain("older words");
		expect(await deleteTranscript(appId, older)).toEqual({ ok: true });
		expect(fixture.objects.has(key)).toBe(false);
		expect(await developerVideoCaptions({ id: videoId, appId })).toEqual([]);
	});

	it("uses the transcript requested last when two were created in the same second", async () => {
		const appId = await makeApp(50_000);
		const videoId = await makeReadyVideo(appId);
		const createdAt = new Date("2026-11-12T10:00:00.000Z");
		const first = await makeCaptionSource(appId, videoId, "first words", {
			id: `z${id().slice(1)}`,
			createdAt,
			requestedAt: new Date("2026-11-12T10:00:00.120Z"),
		});
		const second = await makeCaptionSource(appId, videoId, "second words", {
			id: `a${id().slice(1)}`,
			createdAt,
			requestedAt: new Date("2026-11-12T10:00:00.870Z"),
		});

		for (let round = 0; round < 5; round++) {
			expect(
				await syncVideoCaptions({ appId, videoId, language: "en" }),
			).toEqual({ state: "written", transcriptId: second });
		}
		expect((await transcriptRow(second)).requestedAt?.toISOString()).toBe(
			"2026-11-12T10:00:00.870Z",
		);
		expect(first).not.toBe(second);
	});

	it("orders video transcripts created through the API within one second by when they were requested", async () => {
		const appId = await makeApp(50_000);
		const videoId = await makeReadyVideo(appId);
		const created: string[] = [];
		for (let index = 0; index < 3; index++) {
			const result = await createTranscriptFromVideo(appId, { videoId });
			if (!result.ok) throw new Error("Video transcript was not created.");
			created.push(result.transcript.id);
		}
		const rows = await Promise.all(created.map(transcriptRow));
		const times = rows.map((row) => row.requestedAt?.getTime() ?? 0);
		expect(times.every((time) => time > 0)).toBe(true);
		expect([...times].sort((a, b) => a - b)).toEqual(times);
		expect(new Set(times).size).toBe(3);
	});

	it("repairs captions left by a failed delete from the hourly cleanup, reading through the status index", async () => {
		const appId = await makeApp(50_000);
		const videoId = await makeReadyVideo(appId);
		const key = videoCaptionsKey({ id: videoId, appId }, "en");
		await makeCaptionSource(appId, videoId, "older words", {
			createdAt: new Date("2026-11-12T10:00:00.000Z"),
		});
		const newer = await makeCaptionSource(appId, videoId, "newer words", {
			createdAt: new Date("2026-11-12T10:00:05.000Z"),
		});
		await syncVideoCaptions({ appId, videoId, language: "en" });
		await database()
			.update(developerTranscripts)
			.set({ deletedAt: new Date() })
			.where(eq(developerTranscripts.id, newer));
		expect(fixture.objects.get(key)).toContain("newer words");

		fixture.queries = [];
		const result = await reconcileDeletedVideoCaptions();

		expect(result.failed).toBe(0);
		expect(result.finished).toBe(true);
		expect(result.synced).toBeGreaterThanOrEqual(1);
		expect(fixture.objects.get(key)).toContain("older words");
		const plan = await explainLastQuery("`videoId` is not null");
		expect(plan[0]?.key).toBe("dev_transcripts_status_updated_idx");
	});

	it("charges a transcript deleted while processing exactly once when the delete races the settle", async () => {
		for (let round = 0; round < 24; round++) {
			const appId = await makeApp(50_000);
			const transcriptId = await makeTranscript(appId);
			await reserveTranscriptCredits({ transcriptId, durationSeconds: 3600 });

			const [settled, deleted] = await Promise.all(
				round % 2 === 0
					? [settle(transcriptId, 3600), deleteTranscript(appId, transcriptId)]
					: [
							new Promise<Awaited<ReturnType<typeof settle>>>((resolve) =>
								setTimeout(() => resolve(settle(transcriptId, 3600)), 2),
							),
							deleteTranscript(appId, transcriptId),
						],
			);

			expect(settled).toMatchObject({
				state: "complete",
				chargedMicroCredits: 10_000,
			});
			expect(await balanceOf(appId)).toBe(40_000);
			expect(await ledgerOf(appId)).toEqual([
				expect.objectContaining({
					type: "transcription",
					amount: -10_000,
					referenceId: transcriptId,
				}),
			]);
			const row = await transcriptRow(transcriptId);
			expect(deleted).toEqual({ ok: true });
			expect(row).toMatchObject({
				status: "complete",
				billedMicroCredits: 10_000,
				reservedMicroCredits: 0,
				text: null,
			});
			expect(row.deletedAt).toBeInstanceOf(Date);
			expect(await getTranscript(appId, transcriptId)).toBeNull();
			expect(await settle(transcriptId, 3600)).toMatchObject({
				state: "complete",
				alreadySettled: true,
			});
			expect(await balanceOf(appId)).toBe(40_000);
			expect(await getAvailableTranscriptBalance(appId)).toBe(40_000);
		}
	});

	it("keeps the hold of a transcript deleted while processing, and charges it when it settles", async () => {
		const appId = await makeApp(12_000);
		const transcriptId = await makeTranscript(appId);
		await reserveTranscriptCredits({ transcriptId, durationSeconds: 3600 });

		expect(await deleteTranscript(appId, transcriptId)).toEqual({ ok: true });

		expect(await getAvailableTranscriptBalance(appId)).toBe(2_000);
		expect(await getSpeechUsage(appId)).toMatchObject({
			balanceMicroCredits: 12_000,
			heldMicroCredits: 10_000,
			availableMicroCredits: 2_000,
		});
		const spend = await database().transaction((tx) =>
			debitDeveloperUsage(tx, {
				appId,
				microCredits: 5_000,
				type: "video_create",
				referenceId: id(),
				referenceType: "developer_video",
			}),
		);
		expect(spend).toEqual({ state: "insufficient" });

		expect(await settle(transcriptId, 3600)).toMatchObject({
			state: "complete",
			chargedMicroCredits: 10_000,
		});
		expect(await balanceOf(appId)).toBe(2_000);
		expect(await getAvailableTranscriptBalance(appId)).toBe(2_000);
		expect((await listTranscripts(appId, { limit: 10 })).transcripts).toEqual(
			[],
		);
	});

	it("charges nothing for a transcript deleted before it was processing or after it failed", async () => {
		const appId = await makeApp(50_000);
		for (const status of ["uploading", "queued", "error"] as const) {
			const transcriptId = await makeTranscript(appId, { status });
			await deleteTranscript(appId, transcriptId);

			expect(await settle(transcriptId, 3600)).toEqual({
				state: "skipped",
				reason: "deleted",
			});
			expect((await transcriptRow(transcriptId)).status).toBe(status);
		}
		expect(await balanceOf(appId)).toBe(50_000);
		expect(await ledgerOf(appId)).toEqual([]);
		expect(await getAvailableTranscriptBalance(appId)).toBe(50_000);
	});

	it("admits exactly 20 transcripts when 40 are created at once", async () => {
		const appId = await makeApp(500_000);

		const results = await Promise.all(
			Array.from({ length: 40 }, (_, index) =>
				createTranscriptFromUrl(
					appId,
					{ url: `https://media.example.com/clip-${index}.mp3` },
					guards,
				),
			),
		);

		expect(results.filter((result) => result.ok)).toHaveLength(20);
		const refused = results.filter((result) => !result.ok);
		expect(refused).toHaveLength(20);
		for (const result of refused) {
			expect(result).toMatchObject({
				status: 429,
				code: "too_many_transcripts",
			});
		}
		const rows = await database()
			.select({ status: developerTranscripts.status })
			.from(developerTranscripts)
			.where(eq(developerTranscripts.appId, appId));
		expect(rows).toHaveLength(20);
		expect(fixture.start).toHaveBeenCalledTimes(20);

		const [first] = results;
		if (!first?.ok) {
			const admitted = results.find((result) => result.ok);
			if (!admitted?.ok) throw new Error("Nothing was admitted.");
			await deleteTranscript(appId, admitted.transcript.id);
		} else {
			await deleteTranscript(appId, first.transcript.id);
		}
		expect(
			(await createTranscriptFromUrl(appId, { url: URL_A }, guards)).ok,
		).toBe(true);
		expect(
			await createTranscriptFromUrl(appId, { url: URL_A }, guards),
		).toMatchObject({ ok: false, status: 429 });
	});

	it("starts only as many uploads as there are slots when they are started at once", async () => {
		const appId = await makeApp(500_000);
		for (let index = 0; index < 18; index++) await makeTranscript(appId);
		const uploads: string[] = [];
		for (let index = 0; index < 8; index++) {
			const created = await createTranscriptUpload(appId, {
				fileName: `clip-${index}.mp3`,
				contentLength: 1024,
			});
			if (!created.ok) throw new Error("Upload transcript was not created.");
			uploads.push(created.transcript.id);
		}
		fixture.objectSize = 1024;

		const results = await Promise.all(
			uploads.map((transcriptId) => startTranscriptUpload(appId, transcriptId)),
		);

		expect(results.filter((result) => result.ok)).toHaveLength(2);
		expect(
			results.filter((result) => !result.ok && result.status === 429),
		).toHaveLength(6);
		expect(fixture.start).toHaveBeenCalledTimes(2);
		const rows = await database()
			.select({ status: developerTranscripts.status })
			.from(developerTranscripts)
			.where(eq(developerTranscripts.appId, appId));
		expect(rows.filter((row) => row.status === "queued")).toHaveLength(2);
		expect(rows.filter((row) => row.status === "uploading")).toHaveLength(6);
	});

	it("does not let another app's transcripts use this app's slots", async () => {
		const busy = await makeApp(500_000);
		const quiet = await makeApp(500_000);
		for (let index = 0; index < 20; index++) await makeTranscript(busy);

		expect(
			await createTranscriptFromUrl(busy, { url: URL_A }, guards),
		).toMatchObject({ ok: false, status: 429 });
		expect(
			(await createTranscriptFromUrl(quiet, { url: URL_A }, guards)).ok,
		).toBe(true);
	});

	it("admits every copy of a repeated request or start that races for the last slot", async () => {
		for (let round = 0; round < 6; round++) {
			const appId = await makeApp(500_000);
			for (let index = 0; index < 19; index++) await makeTranscript(appId);
			fixture.start.mockClear();
			const key = `race-key-${id()}`;

			const creates = await Promise.all(
				Array.from({ length: 4 }, () =>
					createTranscriptFromUrl(
						appId,
						{ url: URL_A, idempotencyKey: key },
						guards,
					),
				),
			);

			expect(creates.every((result) => result.ok)).toBe(true);
			expect(
				new Set(
					creates.map((result) => (result.ok ? result.transcript.id : "")),
				),
			).toHaveProperty("size", 1);
			expect(fixture.start).toHaveBeenCalledTimes(1);
			expect(
				await createTranscriptFromUrl(appId, { url: URL_A }, guards),
			).toMatchObject({ ok: false, status: 429 });
		}

		for (let round = 0; round < 6; round++) {
			const appId = await makeApp(500_000);
			for (let index = 0; index < 19; index++) await makeTranscript(appId);
			const created = await createTranscriptUpload(appId, {
				fileName: "clip.mp3",
				contentLength: 1024,
			});
			if (!created.ok) throw new Error("Upload transcript was not created.");
			fixture.objectSize = 1024;
			fixture.start.mockClear();

			const starts = await Promise.all(
				Array.from({ length: 4 }, () =>
					startTranscriptUpload(appId, created.transcript.id),
				),
			);

			expect(starts.every((result) => result.ok)).toBe(true);
			expect(fixture.start).toHaveBeenCalledTimes(1);
		}
	});

	it("admits a transcript while another request holds the credit account, and keeps the ceiling exact", async () => {
		const appId = await makeApp(500_000);
		for (let index = 0; index < 18; index++) await makeTranscript(appId);
		if (!pool) throw new Error("No pool");
		const holder = await pool.getConnection();
		try {
			await holder.query("START TRANSACTION");
			await holder.query(
				"SELECT id FROM developer_credit_accounts WHERE appId = ? FOR UPDATE",
				[appId],
			);
			const started = Date.now();
			const created = await createTranscriptFromUrl(
				appId,
				{ url: URL_A },
				guards,
			);
			const waited = Date.now() - started;
			expect(created.ok).toBe(true);
			expect(waited).toBeLessThan(1_000);
		} finally {
			await holder.query("ROLLBACK");
			holder.release();
		}

		const results = await Promise.all(
			Array.from({ length: 12 }, (_, index) =>
				createTranscriptFromUrl(
					appId,
					{ url: `https://media.example.com/race-${index}.mp3` },
					guards,
				),
			),
		);
		expect(results.filter((result) => result.ok)).toHaveLength(1);
		const rows = await database()
			.select({ status: developerTranscripts.status })
			.from(developerTranscripts)
			.where(eq(developerTranscripts.appId, appId));
		expect(
			rows.filter((row) => ["queued", "processing"].includes(row.status)),
		).toHaveLength(20);
	});

	it("never deadlocks when transcript creates, uploads, video inserts and a storage charge race on one app", async () => {
		const today = new Date().toISOString().slice(0, 10);
		for (let round = 0; round < 3; round++) {
			const appId = await makeApp(5_000_000);
			const settled = await Promise.allSettled([
				...Array.from({ length: 25 }, (_, index) =>
					createTranscriptFromUrl(
						appId,
						{ url: `https://media.example.com/race-${round}-${index}.mp3` },
						guards,
					),
				),
				...Array.from({ length: 10 }, (_, index) =>
					createDeveloperVideoUpload(appId, {
						fileName: `race-${index}.mp4`,
						contentLength: 1_000_000,
					}),
				),
				...Array.from({ length: 5 }, () =>
					database().insert(developerVideos).values({
						id: id(),
						appId,
						name: "Concurrent insert",
						maxResolutionTier: "1080p",
					}),
				),
				chargeStorage(appId, today),
			]);

			expect(
				settled.flatMap((result) =>
					result.status === "rejected" ? [String(result.reason)] : [],
				),
			).toEqual([]);
			const created = settled
				.slice(0, 25)
				.map((result) =>
					result.status === "fulfilled"
						? (result.value as { ok: boolean })
						: null,
				);
			expect(created.filter((result) => result?.ok)).toHaveLength(20);
			const uploads = settled
				.slice(25, 35)
				.map((result) =>
					result.status === "fulfilled"
						? (result.value as { ok: boolean })
						: null,
				);
			expect(uploads.every((result) => result?.ok)).toBe(true);
			const rows = await database()
				.select({ status: developerTranscripts.status })
				.from(developerTranscripts)
				.where(eq(developerTranscripts.appId, appId));
			expect(rows.filter((row) => row.status === "queued")).toHaveLength(20);
		}
	}, 120_000);

	it("decides a dispute and a review written in the same second by the larger id, in both reads", async () => {
		const second = new Date("2026-11-13T06:00:00.000Z");
		for (const [first, last, disputed] of [
			[
				{ id: `z${id().slice(1)}`, type: "manual" },
				{ id: `a${id().slice(1)}`, type: "stripe_dispute" },
				false,
			],
			[
				{ id: `z${id().slice(1)}`, type: "stripe_dispute" },
				{ id: `a${id().slice(1)}`, type: "manual" },
				true,
			],
		] as const) {
			const appId = await makeApp(50_000);
			const accountId = await accountOf(appId);
			for (const row of [first, last]) {
				await database().insert(developerCreditTransactions).values({
					id: row.id,
					accountId,
					type: "adjustment",
					amountMicroCredits: 0,
					balanceAfterMicroCredits: 50_000,
					referenceId: row.id,
					referenceType: row.type,
					createdAt: second,
				});
			}

			const expected = disputed ? second.toISOString() : null;
			expect(
				(await disputedSince(database() as never, accountId))?.toISOString() ??
					null,
			).toBe(expected);
			expect(
				(await readStandingAccount(appId))?.disputedAt?.toISOString() ?? null,
			).toBe(expected);
			expect((await getInfraAppStanding(appId)).state).toBe(
				disputed ? "paused" : "active",
			);
		}
	});
});
