import { randomUUID } from "node:crypto";
import * as Db from "@cap/database/schema";
import type { Video } from "@cap/web-domain";
import { and, eq, inArray } from "drizzle-orm";
import { drizzle, type MySql2Database } from "drizzle-orm/mysql2";
import { createPool, type Pool } from "mysql2/promise";
import {
	afterAll,
	afterEach,
	beforeAll,
	beforeEach,
	describe,
	expect,
	it,
	vi,
} from "vitest";
import { IMPORT_TRANSCRIPTION_LIMIT } from "@/lib/import-transcription-queue";
import { assemblyAIEditResponse } from "../fixtures/assemblyai-edit-response";

type Payload = {
	videoId: string;
	userId: string;
	aiGenerationEnabled: boolean;
	queuedAt?: string;
};

const fixture = vi.hoisted(() => ({
	database: undefined as unknown,
	payloads: [] as unknown[],
	suspended: false,
	readKeys: [] as string[],
	sleep: vi.fn(),
	transcribe: vi.fn(),
	startAiGeneration: vi.fn(async () => ({ success: true, message: "ok" })),
}));

vi.mock("server-only", () => ({}));
vi.mock("@cap/database", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/database")>()),
	db: () => {
		if (!fixture.database) throw new Error("Test database is not connected.");
		return fixture.database;
	},
}));
vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_IS_CAP: "true" },
	serverEnv: () => ({
		ASSEMBLY_API_KEY: "synthetic",
		NEXTAUTH_SECRET: "synthetic-test-secret-that-is-long-enough",
	}),
}));
vi.mock("workflow", () => ({
	FatalError: class FatalError extends Error {},
	sleep: fixture.sleep,
}));
vi.mock("workflow/api", () => ({
	start: async (_workflow: unknown, [payload]: [unknown]) => {
		fixture.payloads.push(payload);
		return { runId: "run" };
	},
}));
vi.mock("@/lib/media-processing-policy", () => ({
	isMediaProcessingSuspended: async () => fixture.suspended,
}));
vi.mock("@/lib/assemblyai", () => ({
	createAssemblyAIClient: () => ({
		transcripts: { transcribe: fixture.transcribe },
	}),
	getAssemblyAITranscriptionOptions: () => ({}),
}));
vi.mock("@/lib/generate-ai", () => ({
	startAiGeneration: fixture.startAiGeneration,
}));
vi.mock("@/lib/media-client", () => ({
	isMediaServerConfigured: () => true,
	probeVideoViaMediaServer: async () => ({ audioCodec: "aac" }),
	extractAudioViaMediaServer: async () => Buffer.from("audio"),
}));
vi.mock("@/lib/storage-fetch", () => ({
	fetchStorageUrl: async () => ({
		ok: true,
		arrayBuffer: async () => new ArrayBuffer(8),
	}),
}));
vi.mock("@/lib/video-storage", () => ({
	decodeStorageVideo: (video: unknown) => video,
}));
vi.mock("@/lib/workflow-runtime", () => ({
	runWorkflowPromise: async (value: unknown) => value,
}));
vi.mock("@cap/web-backend/src/Storage/index", () => {
	const result = (value: unknown) => ({
		pipe: (run: (input: unknown) => unknown) => run(value),
	});
	const bucket = {
		putObject: () => result(undefined),
		deleteObject: () => result(undefined),
		getInternalSignedObjectUrl: (key: string) => {
			fixture.readKeys.push(key);
			return result("https://storage.test/object");
		},
	};
	return { Storage: { getAccessForVideo: () => result([bucket]) } };
});

const { transcribeVideo } = await import("@/lib/transcribe");
const { transcribeVideoWorkflow } = await import("@/workflows/transcribe");

const databaseUrl = process.env.CAP_LOOM_CONCIERGE_TEST_DATABASE_URL;
const id = () => randomUUID().replaceAll("-", "").slice(0, 15);
const database = () => fixture.database as MySql2Database;
const yieldTurn = () => new Promise<void>((resolve) => setImmediate(resolve));

describe.runIf(Boolean(databaseUrl))(
	"transcribing imported videos on their first view",
	() => {
		let pool: Pool;
		const workspaces: string[] = [];
		const owners: string[] = [];

		const createOwner = async (plan: "active" | null) => {
			const ownerId = id();
			await database()
				.insert(Db.users)
				.values({
					id: ownerId as never,
					email: `${ownerId}@example.com`,
					activeOrganizationId: ownerId as never,
					stripeSubscriptionStatus: plan,
				});
			owners.push(ownerId);
			return ownerId;
		};
		const createWorkspace = async () => {
			const workspaceId = await createOwner("active");
			workspaces.push(workspaceId);
			return workspaceId;
		};
		const createVideos = async (
			workspaceId: string,
			amount: number,
			values: Partial<typeof Db.videos.$inferInsert> = {},
		) => {
			const ids = Array.from({ length: amount }, () => id() as Video.VideoId);
			await database()
				.insert(Db.videos)
				.values(
					ids.map((videoId) => ({
						id: videoId,
						ownerId: workspaceId as never,
						orgId: workspaceId as never,
						name: "Video",
						duration: 4,
						...values,
					})),
				);
			return ids;
		};
		const createImports = (workspaceId: string, amount: number) =>
			createVideos(workspaceId, amount, {
				metadata: { transcribeOnView: true },
			});
		const open = (workspaceId: string, videoIds: Video.VideoId[]) =>
			Promise.all(
				videoIds.map((videoId) => transcribeVideo(videoId, workspaceId, true)),
			);
		const runStartedWorkflows = () =>
			Promise.all(
				(fixture.payloads.splice(0) as Payload[]).map(transcribeVideoWorkflow),
			);

		beforeAll(() => {
			if (!databaseUrl) throw new Error("Missing isolated test database URL.");
			const url = new URL(databaseUrl);
			if (
				url.protocol !== "mysql:" ||
				!["127.0.0.1", "localhost", "[::1]"].includes(url.hostname) ||
				!/^\/cap_infra_[a-z0-9_]+$/.test(url.pathname)
			)
				throw new Error("These tests require a session-scoped local database.");
			pool = createPool({ uri: databaseUrl, connectionLimit: 20 });
			fixture.database = drizzle(pool);
		});

		beforeEach(() => {
			fixture.payloads.length = 0;
			fixture.suspended = false;
			fixture.readKeys.length = 0;
			fixture.startAiGeneration.mockClear();
			fixture.sleep.mockReset().mockImplementation(yieldTurn);
			fixture.transcribe
				.mockReset()
				.mockResolvedValue({ ...assemblyAIEditResponse, audio_duration: 4 });
		});

		afterEach(() => {
			vi.useRealTimers();
		});

		afterAll(async () => {
			if (workspaces.length > 0)
				await database()
					.delete(Db.videos)
					.where(inArray(Db.videos.orgId, workspaces as never[]));
			if (owners.length > 0)
				await database()
					.delete(Db.users)
					.where(inArray(Db.users.id, owners as never[]));
			await pool.end();
		});

		it("transcribes a whole library a few at a time and misses none", async () => {
			const workspaceId = await createWorkspace();
			const imports = await createImports(workspaceId, 60);
			let running = 0;
			let mostRunning = 0;
			fixture.transcribe.mockImplementation(async () => {
				running++;
				mostRunning = Math.max(mostRunning, running);
				await database().select({ id: Db.videos.id }).from(Db.videos).limit(1);
				running--;
				return { ...assemblyAIEditResponse, audio_duration: 4 };
			});

			await open(workspaceId, imports);
			await runStartedWorkflows();

			expect(mostRunning).toBeGreaterThan(1);
			expect(mostRunning).toBeLessThanOrEqual(IMPORT_TRANSCRIPTION_LIMIT);
			expect(fixture.transcribe).toHaveBeenCalledTimes(imports.length);
			expect(fixture.startAiGeneration).toHaveBeenCalledTimes(imports.length);
			const complete = await database()
				.select({ id: Db.videos.id })
				.from(Db.videos)
				.where(
					and(
						inArray(Db.videos.id, imports),
						eq(Db.videos.transcriptionStatus, "COMPLETE"),
					),
				);
			expect(complete).toHaveLength(imports.length);
		});

		it("keeps waiting when the running imports are edited", async () => {
			const workspaceId = await createWorkspace();
			const aMinuteAgo = new Date(Date.now() - 60 * 1000);
			const runningImports = await createVideos(
				workspaceId,
				IMPORT_TRANSCRIPTION_LIMIT,
				{
					transcriptionStatus: "PROCESSING",
					updatedAt: aMinuteAgo,
					metadata: {
						transcribeOnView: true,
						transcriptionQueuedAt: aMinuteAgo.toISOString(),
					},
				},
			);
			fixture.sleep
				.mockImplementationOnce(async () => {
					await database()
						.update(Db.videos)
						.set({
							name: "Renamed",
							updatedAt: new Date(Date.now() + 60 * 1000),
						})
						.where(inArray(Db.videos.id, runningImports));
				})
				.mockImplementationOnce(async () => {
					expect(fixture.transcribe).not.toHaveBeenCalled();
					await database()
						.update(Db.videos)
						.set({ transcriptionStatus: "COMPLETE" })
						.where(inArray(Db.videos.id, runningImports.slice(0, 1)));
				});

			await open(workspaceId, await createImports(workspaceId, 1));
			await runStartedWorkflows();

			expect(fixture.sleep).toHaveBeenCalledTimes(2);
			expect(fixture.transcribe).toHaveBeenCalledTimes(1);
		});

		it("keeps its place when the database is briefly unavailable", async () => {
			const workspaceId = await createWorkspace();
			const [imported] = await createImports(workspaceId, 1);
			if (!imported) throw new Error("Missing import.");
			await open(workspaceId, [imported]);
			const connected = fixture.database;
			fixture.sleep
				.mockImplementationOnce(async () => {
					fixture.database = undefined;
				})
				.mockImplementationOnce(async () => {
					fixture.database = connected;
				});

			await runStartedWorkflows();

			expect(fixture.sleep).toHaveBeenCalledTimes(2);
			expect(
				await database()
					.select({ status: Db.videos.transcriptionStatus })
					.from(Db.videos)
					.where(eq(Db.videos.id, imported)),
			).toEqual([{ status: "COMPLETE" }]);
		});

		it("follows an import that changes hands while it waits", async () => {
			const workspaceId = await createWorkspace();
			const [imported] = await createImports(workspaceId, 1);
			if (!imported) throw new Error("Missing import.");
			const newOwnerId = await createOwner(null);
			fixture.sleep.mockImplementationOnce(async () => {
				await database()
					.update(Db.videos)
					.set({ ownerId: newOwnerId as never })
					.where(eq(Db.videos.id, imported));
			});

			await open(workspaceId, [imported]);
			await runStartedWorkflows();

			expect(fixture.readKeys[0]).toBe(`${newOwnerId}/${imported}/result.mp4`);
			expect(fixture.transcribe).toHaveBeenCalledTimes(1);
			expect(fixture.startAiGeneration).not.toHaveBeenCalled();
		});

		it("adds no summary when only a transcript was requested", async () => {
			const workspaceId = await createWorkspace();
			const [imported] = await createImports(workspaceId, 1);
			if (!imported) throw new Error("Missing import.");

			await transcribeVideo(imported, workspaceId, false);
			await runStartedWorkflows();

			expect(fixture.transcribe).toHaveBeenCalledTimes(1);
			expect(fixture.startAiGeneration).not.toHaveBeenCalled();
		});

		it("leaves the work to the latest run when an import is queued again", async () => {
			const workspaceId = await createWorkspace();
			const imports = await createImports(workspaceId, 1);
			vi.useFakeTimers({ toFake: ["Date"] });
			await open(workspaceId, imports);
			fixture.sleep.mockImplementationOnce(async () => {
				await database()
					.update(Db.videos)
					.set({ transcriptionStatus: null })
					.where(inArray(Db.videos.id, imports));
				vi.advanceTimersByTime(1000);
				await open(workspaceId, imports);
			});

			await runStartedWorkflows();
			expect(fixture.transcribe).not.toHaveBeenCalled();

			await runStartedWorkflows();
			expect(fixture.transcribe).toHaveBeenCalledTimes(1);
			expect(
				await database()
					.select({ status: Db.videos.transcriptionStatus })
					.from(Db.videos)
					.where(inArray(Db.videos.id, imports)),
			).toEqual([{ status: "COMPLETE" }]);
		});

		it("does not transcribe once the owner is suspended", async () => {
			const workspaceId = await createWorkspace();
			const [imported] = await createImports(workspaceId, 1);
			if (!imported) throw new Error("Missing import.");
			await open(workspaceId, [imported]);
			fixture.sleep.mockImplementationOnce(async () => {
				fixture.suspended = true;
			});

			await runStartedWorkflows();

			expect(fixture.transcribe).not.toHaveBeenCalled();
			expect(
				await database()
					.select({ status: Db.videos.transcriptionStatus })
					.from(Db.videos)
					.where(eq(Db.videos.id, imported)),
			).toEqual([{ status: null }]);
		});

		it("never makes a recording wait", async () => {
			const workspaceId = await createWorkspace();
			await createVideos(workspaceId, IMPORT_TRANSCRIPTION_LIMIT * 2, {
				transcriptionStatus: "PROCESSING",
				metadata: {
					transcribeOnView: true,
					transcriptionQueuedAt: new Date().toISOString(),
				},
			});

			await open(workspaceId, await createVideos(workspaceId, 1));
			await runStartedWorkflows();

			expect(fixture.sleep).not.toHaveBeenCalled();
			expect(fixture.transcribe).toHaveBeenCalledTimes(1);
		});

		it.each([
			{
				waitingBehind: "another workspace",
				sameWorkspace: false,
				queuedAt: new Date(Date.now() - 60 * 1000),
			},
			{
				waitingBehind: "transcriptions that died long ago",
				sameWorkspace: true,
				queuedAt: new Date(Date.now() - 24 * 60 * 60 * 1000),
			},
		])(
			"does not wait behind $waitingBehind",
			async ({ sameWorkspace, queuedAt }) => {
				const workspaceId = await createWorkspace();
				await createVideos(
					sameWorkspace ? workspaceId : await createWorkspace(),
					IMPORT_TRANSCRIPTION_LIMIT * 2,
					{
						transcriptionStatus: "PROCESSING",
						metadata: {
							transcribeOnView: true,
							transcriptionQueuedAt: queuedAt.toISOString(),
						},
					},
				);

				await open(workspaceId, await createImports(workspaceId, 1));
				await runStartedWorkflows();

				expect(fixture.sleep).toHaveBeenCalledTimes(1);
				expect(fixture.transcribe).toHaveBeenCalledTimes(1);
			},
		);
	},
);
