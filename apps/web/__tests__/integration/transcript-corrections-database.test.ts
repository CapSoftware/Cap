import { nanoId } from "@cap/database/helpers";
import * as Db from "@cap/database/schema";
import { Organisation, User, Video } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import { drizzle } from "drizzle-orm/mysql2";
import { Effect, Option } from "effect";
import { createPool } from "mysql2/promise";
import { describe, expect, it, vi } from "vitest";
import { getTestDatabaseUrl, hasTestDatabase } from "./test-database";

const fixture = vi.hoisted(() => ({
	database: undefined as unknown,
	bucket: undefined as unknown,
	userId: "",
}));

vi.mock("server-only", () => ({}));
vi.mock("next/cache", () => ({ revalidatePath: vi.fn() }));
vi.mock("@cap/env", () => ({
	serverEnv: () => ({
		NEXTAUTH_SECRET: "transcript-corrections-secret-0123456789",
	}),
}));
vi.mock("@cap/database", () => ({ db: () => fixture.database }));
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => ({ id: fixture.userId }),
}));
vi.mock("@cap/web-backend", () => ({
	Storage: { getAccessForVideo: () => Effect.succeed([fixture.bucket]) },
}));
vi.mock("@/lib/server", () => ({ runPromise: Effect.runPromise }));
vi.mock("@/lib/video-storage", () => ({
	decodeStorageVideo: (video: unknown) => video,
}));

import { editTranscriptEntry } from "@/actions/videos/edit-transcript";
import {
	createEditTranscript,
	editTranscriptWordsToCaptionVtt,
	getEditTranscriptObjectKey,
	parseEditTranscript,
	serializeEditTranscript,
} from "@/lib/edit-transcript";
import {
	decryptEditTranscriptObject,
	encryptEditTranscriptObject,
} from "@/lib/edit-transcript-storage";

describe.runIf(hasTestDatabase)("transcript corrections", () => {
	it("keeps both corrections when two are saved at once", async () => {
		const pool = createPool({
			uri: getTestDatabaseUrl(),
			connectionLimit: 4,
		});
		const database = drizzle(pool);
		const videoId = Video.VideoId.make(nanoId());
		try {
			const ownerId = User.UserId.make(nanoId());
			const orgId = Organisation.OrganisationId.make(nanoId());
			await database.insert(Db.videos).values({ id: videoId, ownerId, orgId });

			const transcript = createEditTranscript(
				{
					words: ["Helo.", "Wrold."].map((text, index) => ({
						text,
						start: index * 1000,
						end: index * 1000 + 500,
					})),
				},
				2000,
			);
			const vttKey = `${ownerId}/${videoId}/transcription.vtt`;
			const wordsKey = getEditTranscriptObjectKey(ownerId, videoId);
			const objects = new Map([
				[vttKey, editTranscriptWordsToCaptionVtt(transcript.words)],
				[
					wordsKey,
					encryptEditTranscriptObject(
						serializeEditTranscript(transcript),
						ownerId,
						videoId,
					),
				],
			]);
			fixture.database = database;
			fixture.userId = ownerId;
			fixture.bucket = {
				getObject: (key: string) =>
					Effect.promise(async () => {
						const value = objects.get(key);
						await pool.query("DO 1");
						return Option.fromNullable(value);
					}),
				putObject: (key: string, body: string) =>
					Effect.sync(() => objects.set(key, body)),
			};

			await Promise.all([1, 2, 3, 4].map(() => pool.query("DO 1")));
			const saved = await Promise.all([
				editTranscriptEntry(videoId, 1, "Hello."),
				editTranscriptEntry(videoId, 2, "World."),
			]);

			expect(saved.map(({ success }) => success)).toEqual([true, true]);
			const words = parseEditTranscript(
				decryptEditTranscriptObject(
					objects.get(wordsKey) ?? "",
					ownerId,
					videoId,
				) ?? "",
			)?.words;
			expect(words?.map((word) => word.text)).toEqual(["Hello.", "World."]);
			expect(objects.get(vttKey)).toBe(
				editTranscriptWordsToCaptionVtt(words ?? []),
			);
		} finally {
			try {
				await database.delete(Db.videos).where(eq(Db.videos.id, videoId));
			} finally {
				await pool.end();
			}
		}
	});
});
