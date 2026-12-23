import { randomUUID } from "node:crypto";
import * as Db from "@cap/database/schema";
import type { Video } from "@cap/web-domain";
import { and, eq, inArray, isNull } from "drizzle-orm";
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
	database: undefined as unknown,
	start: vi.fn(async () => ({ runId: "run" })),
}));

vi.mock("@cap/database", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/database")>()),
	db: () => {
		if (!fixture.database) throw new Error("Test database is not connected.");
		return fixture.database;
	},
}));
vi.mock("@cap/env", () => ({
	serverEnv: () => ({ ASSEMBLY_API_KEY: "synthetic" }),
}));
vi.mock("@/lib/media-processing-policy", () => ({
	isMediaProcessingSuspended: async () => false,
}));
vi.mock("workflow/api", () => ({ start: fixture.start }));
vi.mock("@/workflows/transcribe", () => ({
	transcribeVideoWorkflow: "transcribe-workflow",
}));

const { transcribeVideo } = await import("@/lib/transcribe");

const LIMIT = 10;
const databaseUrl = process.env.CAP_LOOM_CONCIERGE_TEST_DATABASE_URL;
const id = () => randomUUID().replaceAll("-", "").slice(0, 15);
const database = () => fixture.database as MySql2Database;

describe.runIf(Boolean(databaseUrl))(
	"transcribing imported videos on their first view",
	() => {
		let pool: Pool;
		let ownerId: string;

		const createVideos = async (
			amount: number,
			values: Partial<typeof Db.videos.$inferInsert> = {},
		) => {
			const ids = Array.from({ length: amount }, () => id() as Video.VideoId);
			await database()
				.insert(Db.videos)
				.values(
					ids.map((videoId) => ({
						id: videoId,
						ownerId: ownerId as never,
						orgId: ownerId as never,
						name: "Video",
						...values,
					})),
				);
			return ids;
		};
		const createImports = (amount: number) =>
			createVideos(amount, { metadata: { transcribeOnView: true } });

		const idsWithStatus = async (status: "PROCESSING" | null) => {
			const rows = await database()
				.select({ id: Db.videos.id })
				.from(Db.videos)
				.where(
					and(
						eq(Db.videos.ownerId, ownerId as never),
						status
							? eq(Db.videos.transcriptionStatus, status)
							: isNull(Db.videos.transcriptionStatus),
					),
				);
			return rows.map((row) => row.id);
		};

		const viewInTurn = async (videoIds: Video.VideoId[]) => {
			for (const videoId of videoIds) await transcribeVideo(videoId, ownerId);
		};

		beforeAll(() => {
			if (!databaseUrl) throw new Error("Missing isolated test database URL.");
			const url = new URL(databaseUrl);
			if (
				url.protocol !== "mysql:" ||
				!["127.0.0.1", "localhost", "[::1]"].includes(url.hostname) ||
				!/^\/cap_infra_[a-z0-9_]+$/.test(url.pathname)
			)
				throw new Error("These tests require a session-scoped local database.");
			pool = createPool({ uri: databaseUrl, connectionLimit: 40 });
			fixture.database = drizzle(pool);
		});

		beforeEach(async () => {
			if (ownerId)
				await database()
					.delete(Db.videos)
					.where(eq(Db.videos.ownerId, ownerId as never));
			ownerId = id();
			fixture.start.mockClear();
		});

		afterAll(async () => {
			await database()
				.delete(Db.videos)
				.where(eq(Db.videos.ownerId, ownerId as never));
			await pool.end();
		});

		it("fills the free slots when many are opened at once", async () => {
			const imports = await createImports(200);

			const results = await Promise.all(
				imports.map((videoId) => transcribeVideo(videoId, ownerId)),
			);

			const started = fixture.start.mock.calls.length;
			expect(started).toBeGreaterThanOrEqual(LIMIT);
			expect(started).toBeLessThan(imports.length / 2);
			expect(await idsWithStatus("PROCESSING")).toHaveLength(started);
			expect(await idsWithStatus(null)).toHaveLength(imports.length - started);
			expect(results.filter((result) => result.waiting)).toHaveLength(
				imports.length - started,
			);
		});

		it("starts a waiting import once a running one finishes", async () => {
			await createImports(LIMIT + 5);

			await viewInTurn(await idsWithStatus(null));
			expect(fixture.start).toHaveBeenCalledTimes(LIMIT);

			const finished = (await idsWithStatus("PROCESSING")).slice(0, 3);
			await database()
				.update(Db.videos)
				.set({ transcriptionStatus: "COMPLETE" })
				.where(inArray(Db.videos.id, finished));

			await viewInTurn(await idsWithStatus(null));
			expect(fixture.start).toHaveBeenCalledTimes(LIMIT + 3);
			expect(await idsWithStatus("PROCESSING")).toHaveLength(LIMIT);
		});

		it("never makes a recording wait", async () => {
			await createVideos(LIMIT * 2, { transcriptionStatus: "PROCESSING" });
			const [recording] = await createVideos(1);
			if (!recording) throw new Error("Missing recording.");

			await expect(transcribeVideo(recording, ownerId)).resolves.toEqual({
				success: true,
				message: "Transcription workflow started",
			});
		});

		it("ignores videos that stopped transcribing long ago", async () => {
			await createVideos(LIMIT * 2, {
				transcriptionStatus: "PROCESSING",
				updatedAt: new Date(Date.now() - 2 * 60 * 60 * 1000),
			});
			const [imported] = await createImports(1);
			if (!imported) throw new Error("Missing import.");

			await transcribeVideo(imported, ownerId);

			expect(fixture.start).toHaveBeenCalledTimes(1);
		});
	},
);
