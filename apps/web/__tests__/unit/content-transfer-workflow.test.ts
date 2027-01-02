import * as Db from "@cap/database/schema";
import { resolveRecordingObjectKey } from "@cap/web-backend/src/Storage/recording-output";
import { S3Error, Storage } from "@cap/web-domain";
import type { SQL } from "drizzle-orm";
import { MySqlDialect } from "drizzle-orm/mysql-core";
import { Effect, Option } from "effect";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { RetryableError } from "workflow";
import type {
	ContentTransferPayload,
	ContentTransferProgress,
} from "@/lib/content-transfer";
import { getEditTranscriptObjectKey } from "@/lib/edit-transcript";
import {
	decryptEditTranscriptObject,
	encryptEditTranscriptObject,
} from "@/lib/edit-transcript-storage";

const objects = new Map<string, number>();
const contents = new Map<string, string>();
const selectResults: unknown[][] = [];
const writes: Array<{ table: unknown; set?: Record<string, unknown> }> = [];

function chain(rows: unknown, write?: { set?: Record<string, unknown> }) {
	const builder = Object.assign(Promise.resolve(rows), {
		from: () => builder,
		leftJoin: () => builder,
		where: () => builder,
		limit: () => builder,
		for: () => builder,
		set: (values: Record<string, unknown>) => {
			if (write) write.set = values;
			return builder;
		},
	});
	return builder;
}

function write(table: unknown) {
	const entry: (typeof writes)[number] = { table };
	writes.push(entry);
	return chain([{ affectedRows: 1 }], entry);
}

const transaction = {
	select: () => ({
		from(table: unknown) {
			const [, access, video, folder, membership] = selectResults;
			if (table === Db.organizations) return chain(access);
			if (table === Db.videos) return chain(video);
			if (table === Db.folders) return chain(folder);
			if (table === Db.sharedVideos) return chain(membership);
			throw new Error("Unexpected transfer query");
		},
	}),
	update: write,
	delete: write,
};

const fakeDb = {
	select: () => chain(selectResults[0]),
	update: write,
	transaction: (run: (tx: unknown) => Promise<unknown>) => run(transaction),
};

const bucket = {
	provider: "s3",
	bucketName: "cap",
	listObjects: ({ prefix }: { prefix: string }) =>
		Effect.succeed({
			Contents: [...objects]
				.filter(([key]) => key.startsWith(prefix))
				.map(([Key, Size]) => ({ Key, Size })),
			IsTruncated: false,
		}),
	getObject: (key: string) =>
		Effect.succeed(Option.fromNullable(contents.get(key))),
	getObjectWithETag: (key: string) =>
		Effect.succeed(
			Option.map(Option.fromNullable(contents.get(key)), (body) => ({
				body,
				eTag: body,
			})),
		),
	putObject: (
		key: string,
		body: string,
		fields: { ifMatch?: string; ifNoneMatch?: string },
	): Effect.Effect<void, Storage.StorageError> =>
		Effect.sync(() => {
			if (
				(fields.ifMatch && fields.ifMatch !== contents.get(key)) ||
				(fields.ifNoneMatch === "*" && contents.has(key))
			)
				throw new Error("Precondition failed");
			contents.set(key, body);
			objects.set(key, body.length);
		}),
	headObject: (key: string) =>
		Effect.succeed({ ContentLength: objects.get(key) }),
	copyObject: (source: string, destination: string) =>
		Effect.sync(() => {
			objects.set(destination, objects.get(source.slice("cap/".length)) ?? 0);
		}),
	deleteObjects: (keys: Array<{ Key: string }>) =>
		Effect.sync(() => {
			for (const { Key } of keys) objects.delete(Key);
		}),
};

vi.mock("server-only", () => ({}));
vi.mock("@cap/env", () => ({
	serverEnv: () => ({ NEXTAUTH_SECRET: "synthetic-transfer-test-secret" }),
}));
vi.mock("@cap/database", () => ({ db: () => fakeDb }));
vi.mock("@cap/web-backend/src/Storage/index", () => ({
	Storage: { getAccessForVideo: () => Effect.succeed([bucket]) },
}));
vi.mock("@/lib/workflow-runtime", () => ({
	runWorkflowPromise: Effect.runPromise,
}));
vi.mock("@/lib/sync-video-storage-names", () => ({
	enqueueVideoStorageNameSync: vi.fn(),
}));

import { transferOneVideo } from "@/workflows/transfer-organization-content";

const sourceOwnerId = "owner";
const targetUserId = "target";
const videoId = "video";
const outputPrefix = `${sourceOwnerId}/${videoId}/.recording/outputs/gen/attempt`;
const recordingSource = {
	type: "desktopMP4" as const,
	outputKey: `${outputPrefix}.mp4`,
	thumbnailKey: `${outputPrefix}/screenshot.jpg`,
	previewKey: `${outputPrefix}/preview.gif`,
	audioLevelSourceKey: `${outputPrefix}.mp4`,
	audioLevelOutputKey: `${sourceOwnerId}/${videoId}/.recording/outputs/audio-quality-v3/attempt.mp4`,
};

const item = {
	videoId,
	name: "Recording",
	sourceOwnerId,
	sourceMembershipId: "membership",
	sourceFolderId: "source-folder",
	destinationFolderId: "destination-folder",
	bucketId: null,
	storageIntegrationId: null,
	sourceUploadPhase: "complete" as const,
};

const payload: ContentTransferPayload = {
	version: 1,
	organizationId: "org",
	requestedByUserId: "admin",
	source: { type: "organization" },
	sourceRootFolderId: "source-folder",
	sourceFolderIds: ["source-folder"],
	targetUserId,
	targetEmail: "target@cap.test",
	folderPlan: [],
	videoPlan: [item],
	createdAt: new Date(0).toISOString(),
};

const progress: ContentTransferProgress = {
	phase: "transferring",
	totalVideos: 1,
	processedVideos: 0,
	transferredVideos: 0,
	alreadyOwnedVideos: 0,
	copiedObjects: 0,
	currentVideoId: null,
	removedSourceFolder: false,
	cleanupWarnings: [],
};

beforeEach(() => {
	bucket.provider = "s3";
	objects.clear();
	contents.clear();
	writes.length = 0;
	for (const key of [
		recordingSource.outputKey,
		recordingSource.thumbnailKey,
		recordingSource.previewKey,
		recordingSource.audioLevelOutputKey,
		`${sourceOwnerId}/${videoId}/comments/comment/audio.webm`,
	]) {
		objects.set(key, 10);
	}
	const storage = {
		bucketId: null,
		storageIntegrationId: null,
		uploadPhase: "complete",
	};
	selectResults.splice(
		0,
		selectResults.length,
		[
			{
				id: videoId,
				ownerId: sourceOwnerId,
				orgId: "org",
				folderId: null,
				bucketOwnerId: null,
				bucketOrganizationId: null,
				storageIntegrationOwnerId: null,
				storageIntegrationOrganizationId: null,
				source: recordingSource,
				...storage,
			},
		],
		[{ ownerId: "admin", memberUserId: targetUserId, memberRole: "member" }],
		[{ ownerId: sourceOwnerId, source: recordingSource, ...storage }],
		[{ id: item.destinationFolderId }],
		[{ id: item.sourceMembershipId, folderId: item.sourceFolderId }],
	);
});

function prepareReplay(metadata?: Record<string, unknown>) {
	for (const index of [0, 2]) {
		const [row] = selectResults[index] as Array<Record<string, unknown>>;
		selectResults[index] = [{ ...row, ownerId: targetUserId, metadata }];
	}
	selectResults[4] = [];
}

const ownershipUpdate = () =>
	writes.find((write) => write.table === Db.videos && write.set?.ownerId)?.set;

describe("content transfer workflow", () => {
	it.each([false, true])(
		"rechecks the destination after an unsupported conditional write (replay: %s)",
		async (replay) => {
			const source = getEditTranscriptObjectKey(sourceOwnerId, videoId);
			const destination = getEditTranscriptObjectKey(targetUserId, videoId);
			const stored = encryptEditTranscriptObject("Old", sourceOwnerId, videoId);
			const fresh = encryptEditTranscriptObject("New", targetUserId, videoId);
			objects.clear();
			objects.set(source, stored.length);
			contents.set(source, stored);
			if (replay) {
				prepareReplay();
				objects.set(destination, stored.length);
				contents.set(destination, stored);
			}
			const put = bucket.putObject;
			const write = vi
				.spyOn(bucket, "putObject")
				.mockImplementation((key, body, fields) => {
					if (!fields.ifMatch && !fields.ifNoneMatch)
						return put(key, body, fields);
					if (replay) contents.set(destination, fresh);
					return Effect.fail(
						new Storage.StorageError({
							cause: new S3Error({
								cause: {
									$metadata: { httpStatusCode: 501 },
									Code: "NotImplemented",
									Header: fields.ifMatch ? "If-Match" : "If-None-Match",
								},
							}),
						}),
					);
				});
			try {
				await transferOneVideo("operation", payload, item, progress);
				if (replay) expect(contents.get(destination)).toBe(fresh);
				else
					expect(
						decryptEditTranscriptObject(
							contents.get(destination) ?? "",
							targetUserId,
							videoId,
						),
					).toBe("Old");
				expect(objects.has(source)).toBe(false);
			} finally {
				write.mockRestore();
			}
		},
	);

	it.each([true, false])(
		"preserves a backfill saved during replay (legacy copy present: %s)",
		async (legacy) => {
			const source = getEditTranscriptObjectKey(sourceOwnerId, videoId);
			const destination = getEditTranscriptObjectKey(targetUserId, videoId);
			const stored = encryptEditTranscriptObject("Old", sourceOwnerId, videoId);
			const fresh = encryptEditTranscriptObject("New", targetUserId, videoId);
			objects.clear();
			objects.set(source, stored.length);
			contents.set(source, stored);
			if (legacy) {
				objects.set(destination, stored.length);
				contents.set(destination, stored);
			}
			prepareReplay();
			const put = bucket.putObject;
			const write = vi
				.spyOn(bucket, "putObject")
				.mockImplementationOnce((...args) => {
					contents.set(destination, fresh);
					objects.set(destination, fresh.length);
					return put(...args);
				});
			try {
				await expect(
					transferOneVideo("operation", payload, item, progress),
				).rejects.toThrow("Precondition failed");
				expect(contents.get(destination)).toBe(fresh);
				expect(objects.has(source)).toBe(true);
			} finally {
				write.mockRestore();
			}
		},
	);

	it.each(["first transfer", "stalled backfill", "active backfill"])(
		"handles Drive transcript recovery during a %s",
		async (scenario) => {
			bucket.provider = "googleDrive";
			const source = getEditTranscriptObjectKey(sourceOwnerId, videoId);
			const destination = getEditTranscriptObjectKey(targetUserId, videoId);
			for (const [key, owner] of [
				[source, sourceOwnerId],
				[destination, targetUserId],
			] as const) {
				const stored = encryptEditTranscriptObject("Same", owner, videoId);
				contents.set(key, stored);
				objects.set(key, stored.length);
			}
			const driveItem = { ...item, storageIntegrationId: "drive" };
			for (const index of [0, 2]) {
				const [row] = selectResults[index] as Array<Record<string, unknown>>;
				selectResults[index] = [
					{
						...row,
						storageIntegrationId: "drive",
						storageIntegrationOwnerId: targetUserId,
					},
				];
			}
			if (scenario !== "first transfer") {
				prepareReplay({
					editTranscriptBackfill: {
						status: "processing",
						requestId: "request",
						requestedAt:
							scenario === "active backfill"
								? new Date().toISOString()
								: new Date(0).toISOString(),
					},
				});
			}
			const transfer = transferOneVideo(
				"operation",
				payload,
				driveItem,
				progress,
			);
			if (scenario === "active backfill") {
				await expect(transfer).rejects.toThrow(RetryableError);
				expect(objects.has(source)).toBe(true);
				return;
			}
			await transfer;
			expect(
				writes.find((write) => write.table === Db.storageObjects)?.set,
			).toMatchObject({
				uploadStatus: "complete",
				contentLength: contents.get(destination)?.length,
			});
			expect(objects.has(source)).toBe(false);
		},
	);

	it.each(["a deleted source", "an identical legacy copy"])(
		"reuses the recipient's transcript on replay with %s",
		async (scenario) => {
			const source = getEditTranscriptObjectKey(sourceOwnerId, videoId);
			const destination = getEditTranscriptObjectKey(targetUserId, videoId);
			const legacy = scenario === "an identical legacy copy";
			const stored = encryptEditTranscriptObject(
				'{"words":[]}',
				legacy ? "earlier-owner" : targetUserId,
				videoId,
			);
			objects.clear();
			objects.set(source, stored.length);
			objects.set(destination, stored.length);
			contents.set(destination, stored);
			if (legacy) contents.set(source, stored);
			prepareReplay();

			const result = await transferOneVideo(
				"operation",
				payload,
				item,
				progress,
			);

			expect(result.copiedObjects).toBe(0);
			expect(objects.has(source)).toBe(false);
			expect(objects.has(destination)).toBe(true);
		},
	);

	it("keeps a transferred recording's published media and comment media reachable", async () => {
		await transferOneVideo("operation", payload, item, progress);

		const videoUpdate = ownershipUpdate();
		const transferred = {
			id: videoId,
			ownerId: targetUserId,
			source: (videoUpdate?.source ??
				recordingSource) as typeof recordingSource,
		};
		const prefix = `${targetUserId}/${videoId}/`;

		expect(videoUpdate?.ownerId).toBe(targetUserId);
		for (const key of [
			"result.mp4",
			"screenshot/screen-capture.jpg",
			"preview/animated-preview.gif",
		]) {
			const resolved = resolveRecordingObjectKey(
				transferred,
				`${prefix}${key}`,
			);
			expect(resolved).not.toBe(`${prefix}${key}`);
			expect(objects.has(resolved)).toBe(true);
		}
		const commentUpdate = writes.find(
			(write) => write.table === Db.comments,
		)?.set;
		expect(commentUpdate).toHaveProperty("mediaKey");
		expect(commentUpdate).toHaveProperty("mediaMeta");
		const poster = new MySqlDialect().sqlToQuery(
			commentUpdate?.mediaMeta as SQL,
		);
		expect(poster.sql).toContain("'$.thumbnailKey'");
		expect(poster.params).toEqual([
			`${sourceOwnerId}/${videoId}/`,
			`${targetUserId}/${videoId}/`,
		]);
		expect([...objects.keys()].every((key) => key.startsWith(prefix))).toBe(
			true,
		);
	});

	it("retries instead of moving keys when the recording's media changes during the copy", async () => {
		const { type, outputKey, thumbnailKey, previewKey } = recordingSource;
		const [copied] = selectResults[0] as Array<Record<string, unknown>>;
		selectResults[0] = [
			{ ...copied, source: { type, outputKey, thumbnailKey, previewKey } },
		];

		await expect(
			transferOneVideo("operation", payload, item, progress),
		).rejects.toBeInstanceOf(RetryableError);
		expect(ownershipUpdate()).toBeUndefined();
	});

	it("retries when a transcript reaches storage during the media copy, even if nothing recorded the save", async () => {
		const source = getEditTranscriptObjectKey(sourceOwnerId, videoId);
		const stored = encryptEditTranscriptObject("Late", sourceOwnerId, videoId);
		const original = bucket.copyObject;
		const land = vi
			.spyOn(bucket, "copyObject")
			.mockImplementation((from, to) => {
				objects.set(source, stored.length);
				contents.set(source, stored);
				return original(from, to);
			});
		try {
			await expect(
				transferOneVideo("operation", payload, item, progress),
			).rejects.toBeInstanceOf(RetryableError);
		} finally {
			land.mockRestore();
		}
		expect(ownershipUpdate()).toBeUndefined();

		await transferOneVideo("operation", payload, item, progress);
		expect(ownershipUpdate()?.ownerId).toBe(targetUserId);
		expect(
			decryptEditTranscriptObject(
				contents.get(getEditTranscriptObjectKey(targetUserId, videoId)) ?? "",
				targetUserId,
				videoId,
			),
		).toBe("Late");
	});

	describe("when the transcript reservation reaches its deadline", () => {
		let deadline: AbortController;
		let expiring: AbortController;
		beforeEach(() => {
			deadline = new AbortController();
			expiring = new AbortController();
			vi.spyOn(AbortSignal, "timeout").mockImplementation((ms) =>
				ms > 60_000 ? expiring.signal : deadline.signal,
			);
		});
		afterEach(() => {
			vi.restoreAllMocks();
		});

		it("gives up on a stalled transcript read and releases the reservation", async () => {
			vi.spyOn(bucket, "getObject").mockImplementation(() => {
				setTimeout(() => deadline.abort());
				return Effect.promise(() => new Promise<never>(() => {}));
			});
			await expect(
				transferOneVideo("operation", payload, item, progress),
			).rejects.toBeDefined();
			expect(ownershipUpdate()).toBeUndefined();
			const release = new MySqlDialect().sqlToQuery(
				writes.at(-1)?.set?.metadata as SQL,
			);
			expect(release.sql).toContain("'$.editTranscriptWrite'");
			expect(release.sql).toContain("JSON_REMOVE");
		});

		it("gives up on a stalled Drive upload before the reservation expires", async () => {
			bucket.provider = "googleDrive";
			const source = getEditTranscriptObjectKey(sourceOwnerId, videoId);
			const stored = encryptEditTranscriptObject("Hi", sourceOwnerId, videoId);
			objects.set(source, stored.length);
			contents.set(source, stored);
			vi.spyOn(bucket, "putObject").mockImplementation(() => {
				setTimeout(() => expiring.abort());
				return Effect.promise(() => new Promise<never>(() => {}));
			});
			await expect(
				transferOneVideo("operation", payload, item, progress),
			).rejects.toBeDefined();
			expect(ownershipUpdate()).toBeUndefined();
			expect(objects.has(source)).toBe(true);
		});

		it("keeps the reservation until an upload that outlasts the deadline has finished", async () => {
			bucket.provider = "googleDrive";
			const source = getEditTranscriptObjectKey(sourceOwnerId, videoId);
			const stored = encryptEditTranscriptObject("Hi", sourceOwnerId, videoId);
			objects.set(source, stored.length);
			contents.set(source, stored);
			const events: string[] = [];
			vi.spyOn(fakeDb, "update").mockImplementation((table) => {
				const builder = write(table);
				const set = builder.set;
				builder.set = (values) => {
					const { sql } = new MySqlDialect().sqlToQuery(values.metadata as SQL);
					if (sql.includes("JSON_REMOVE")) events.push("released");
					return set(values);
				};
				return builder;
			});
			vi.spyOn(bucket, "putObject").mockImplementation(() => {
				const drive = Promise.withResolvers<void>();
				deadline.signal.addEventListener("abort", () =>
					setTimeout(drive.resolve),
				);
				setTimeout(() => deadline.abort());
				return Effect.promise(() => drive.promise).pipe(
					Effect.andThen(() => {
						events.push("records updated");
					}),
				);
			});
			const read = bucket.getObject;
			vi.spyOn(bucket, "getObject").mockImplementation((key) => {
				if (events.length) events.push("read after the deadline");
				return read(key);
			});
			await expect(
				transferOneVideo("operation", payload, item, progress),
			).rejects.toBeDefined();
			expect(events).toEqual(["records updated", "released"]);
			expect(ownershipUpdate()).toBeUndefined();
		});

		it("still finishes a move that commits after the deadline", async () => {
			const commit = fakeDb.transaction;
			vi.spyOn(fakeDb, "transaction").mockImplementation(async (run) => {
				const result = await commit(run);
				deadline.abort();
				return result;
			});
			const result = await transferOneVideo(
				"operation",
				payload,
				item,
				progress,
			);
			expect(result).toMatchObject({
				transferredVideos: 1,
				alreadyOwnedVideos: 0,
			});
			expect(
				[...objects.keys()].some((key) => key.startsWith(`${sourceOwnerId}/`)),
			).toBe(false);
		});
	});

	it.each(["audio-temp.mp3", "audio-edit-transcript-v3-temp.mp3"])(
		"leaves transcription scratch audio %s behind",
		async (filename) => {
			objects.set(`${sourceOwnerId}/${videoId}/${filename}`, 5);
			await transferOneVideo("operation", payload, item, progress);
			expect([...objects.keys()].some((key) => key.endsWith(filename))).toBe(
				false,
			);
		},
	);
});
