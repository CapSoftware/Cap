import { randomUUID } from "node:crypto";
import * as Db from "@cap/database/schema";
import type { Video } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import { describe, expect, it, vi } from "vitest";
import { hasTestDatabase, withTestDatabase } from "./test-database";

const fixture = vi.hoisted(() => ({
	database: undefined as unknown,
	start: vi.fn(async () => ({ runId: "run" })),
}));

vi.mock("@cap/database", () => ({ db: () => fixture.database }));
vi.mock("@cap/env", () => ({
	serverEnv: () => ({ ASSEMBLY_API_KEY: "synthetic" }),
}));
vi.mock("workflow/api", () => ({ start: fixture.start }));
vi.mock("@/workflows/transcribe", () => ({ transcribeVideoWorkflow: vi.fn() }));
vi.mock("@/lib/media-processing-policy", () => ({
	isMediaProcessingSuspended: async () => false,
}));

const { transcribeVideo } = await import("@/lib/transcribe");

const id = () => randomUUID().replaceAll("-", "").slice(0, 15);

describe.runIf(hasTestDatabase)("turning transcripts back on", () => {
	it("transcribes a Cap that was skipped while they were off", () =>
		withTestDatabase(async (db) => {
			fixture.database = db;
			const ownerId = id();
			const videoId = id() as Video.VideoId;
			const status = async () => {
				const [video] = await db
					.select({ status: Db.videos.transcriptionStatus })
					.from(Db.videos)
					.where(eq(Db.videos.id, videoId));
				return video?.status;
			};
			const allowTranscripts = (allowed: boolean) =>
				db
					.update(Db.videos)
					.set({ settings: { disableTranscript: !allowed } })
					.where(eq(Db.videos.id, videoId));
			await db.insert(Db.videos).values({
				id: videoId,
				ownerId: ownerId as never,
				orgId: ownerId as never,
				name: "Kickoff",
			});

			await allowTranscripts(false);
			await transcribeVideo(videoId, ownerId);
			expect(await status()).toBe("SKIPPED");

			await allowTranscripts(true);
			await transcribeVideo(videoId, ownerId);
			expect(await status()).toBe("SKIPPED");

			const reopen = () =>
				transcribeVideo(videoId, ownerId, false, { reopenSkipped: true });
			await reopen();
			expect(await status()).toBe("PROCESSING");

			await reopen();
			expect(fixture.start).toHaveBeenCalledTimes(1);
		}));
});
