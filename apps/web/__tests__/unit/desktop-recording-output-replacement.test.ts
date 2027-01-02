import type { VideoEditSpec } from "@cap/database/types";
import { User, Video } from "@cap/web-domain";
import { Effect, Option, Schema } from "effect";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	db: vi.fn(),
	queue: vi.fn(),
	access: vi.fn(),
	head: vi.fn(),
	post: vi.fn(),
	retire: vi.fn(),
	env: vi.fn(),
	fetch: vi.fn(),
	cloudfront: vi.fn(),
	auth: vi.fn(),
	storedTranscript: vi.fn(),
	listObjects: vi.fn(),
	putObject: vi.fn(),
	deleteObjects: vi.fn(),
}));
vi.mock("@cap/database", () => ({ db: mocks.db }));
vi.mock("@cap/database/auth/session", () => ({ getCurrentUser: mocks.auth }));
vi.mock("@cap/database/schema", () => ({
	videos: { table: "videos", id: "id" },
	organizations: { table: "organizations", id: "orgId", settings: "settings" },
	videoUploads: {
		table: "uploads",
		videoId: "videoId",
		phase: "phase",
		rawFileKey: "rawFileKey",
	},
	videoEdits: { table: "edits" },
	videoProcessingJobs: { table: "jobs", videoId: "videoId" },
	comments: { table: "comments" },
}));
vi.mock("drizzle-orm", () => ({ and: vi.fn(), eq: vi.fn() }));
vi.mock("@cap/env", () => ({ serverEnv: mocks.env }));
vi.mock("@cap/web-backend", () => ({
	Storage: { getAccessForVideo: mocks.access },
	AwsCredentials: {},
}));
vi.mock("@cap/web-backend/src/Storage/index", () => ({
	Storage: { getAccessForVideo: mocks.access },
}));
vi.mock("@cap/web-backend/src/Aws", () => ({ AwsCredentials: {} }));
vi.mock("workflow", () => ({
	FatalError: class FatalError extends Error {},
	sleep: vi.fn(),
}));
vi.mock("@aws-sdk/client-cloudfront", () => ({
	CloudFrontClient: class {
		send = mocks.cloudfront;
	},
	CreateInvalidationCommand: class {
		constructor(readonly input: unknown) {}
	},
}));
vi.mock("@/lib/desktop-recording-jobs", () => ({
	retireDesktopRecordingJobForOutputReplacement: mocks.retire,
}));
vi.mock("@/lib/messenger/constants", () => ({
	MESSENGER_ADMIN_EMAIL: "admin@cap.test",
}));
vi.mock("@/lib/server", async () => ({
	runPromise: (await import("effect")).Effect.runPromise,
}));
vi.mock("@/lib/workflow-runtime", async () => ({
	runWorkflowPromise: (await import("effect")).Effect.runPromise,
}));
vi.mock("@/lib/video-storage", () => ({
	decodeStorageVideo: (video: unknown) => video,
}));
vi.mock("@/lib/edit-transcript-storage", () => ({
	decryptEditTranscriptObject: (value: string) => value,
}));
vi.mock("@/lib/generate-ai", () => ({ startAiGeneration: vi.fn() }));
vi.mock("@/lib/queue-video-transcription", () => ({
	queueVideoTranscription: mocks.queue,
}));
vi.mock("@/lib/transcribe", () => ({ transcribeVideo: vi.fn() }));

import {
	getVideoReplaceUploadUrl,
	invalidateVideoCache,
} from "@/actions/admin/replace-video";
import { prepareDesktopReupload } from "@/lib/desktop-reupload";
import {
	createDesktopReuploadKey,
	createDesktopReuploadToken,
	decodeDesktopReuploadToken,
} from "@/lib/desktop-reupload-token";
import { saveMetadataAndComplete } from "@/workflows/admin-reprocess-video";
import {
	saveEditResultAndComplete,
	startMediaServerEditJob,
	verifyRenderedEditOutput,
} from "@/workflows/edit-video";

let video: {
	id: string;
	ownerId: string;
	bucket: string | null;
	storageIntegrationId: string | null;
	source: {
		type: string;
		outputKey?: string;
		thumbnailKey?: string;
		previewKey?: string;
		audioLevelOutputKey?: string;
		audioLevelSourceKey?: string;
	};
	metadata: Record<string, unknown>;
	transcriptionStatus?: string | null;
	orgId?: string;
	settings?: { disableTranscript: boolean };
};
let org: { settings: { disableTranscript: boolean } };
let events: string[];
let updates: Record<string, unknown>[];
let reorderSourceKeys: boolean;
const operation = {
	token: "11111111-1111-4111-8111-111111111111",
	startedAt: "2026-09-08T12:00:00.000Z",
};
const sourceKey = "user/video/edit-original.mp4";
let upload: Record<string, unknown>;
const metadata = { duration: 5, width: 320, height: 180, fps: 30 };
const editSpec: VideoEditSpec = {
	version: 1,
	sourceDuration: 10,
	keepRanges: [{ start: 0, end: 5 }],
};

function createClient() {
	const client = {
		select() {
			return {
				from: (table: { table: string }) => ({
					where: () => {
						if (table.table === "organizations") return Promise.resolve([org]);
						const rows =
							table.table === "comments"
								? []
								: table.table === "uploads"
									? [upload]
									: [video];
						return Object.assign(Promise.resolve(rows), {
							for: async () => {
								events.push(
									table.table === "jobs"
										? "lock-job"
										: table.table === "uploads"
											? "lock-upload"
											: "lock-video",
								);
								return rows;
							},
						});
					},
				}),
			};
		},
		update(table: { table: string }) {
			return {
				set: (values: Record<string, unknown>) => ({
					where: async () => {
						events.push(`update-${table.table}`);
						if (table.table === "videos") {
							updates.push(values);
							Object.assign(video, values);
							if (values.source && reorderSourceKeys) {
								video.source = Object.assign(
									{ type: video.source.type },
									Object.fromEntries(Object.entries(video.source).reverse()),
								);
							}
						}
						return [{ affectedRows: 1 }];
					},
				}),
			};
		},
		insert() {
			return {
				values: () => ({
					onDuplicateKeyUpdate: async () => [{ affectedRows: 1 }],
				}),
			};
		},
		delete(table: { table: string }) {
			return {
				where: async () => {
					events.push(`delete-${table.table}`);
					return [{ affectedRows: 1 }];
				},
			};
		},
	};
	return {
		...client,
		transaction: async (callback: (tx: typeof client) => Promise<unknown>) => {
			events.push("transaction");
			return callback(client);
		},
	};
}

beforeEach(() => {
	org = { settings: { disableTranscript: false } };
	reorderSourceKeys = false;
	video = {
		id: "video",
		ownerId: "user",
		bucket: null,
		storageIntegrationId: null,
		source: {
			type: "desktopMP4",
			outputKey: "user/video/.recording/outputs/generation/attempt.mp4",
			thumbnailKey: "old-thumbnail",
			previewKey: "old-preview",
		},
		metadata: {
			desktopRecordingUpload: { fullDecode: true },
			customCreatedAt: "2020-01-01T00:00:00Z",
			summary: "old summary",
		},
	};
	upload = {
		phase: "complete",
		startedAt: new Date(operation.startedAt),
		rawFileKey: sourceKey,
	};
	events = [];
	updates = [];
	mocks.db.mockReturnValue(createClient());
	mocks.queue.mockResolvedValue({ success: true });
	mocks.head.mockImplementation(() => {
		events.push("head-canonical");
		return Effect.succeed({ ETag: '"new-output"', ContentLength: 1000 });
	});
	mocks.post.mockReturnValue(
		Effect.succeed({
			url: "https://storage.test/upload",
			fields: { key: "user/video/result.mp4" },
		}),
	);
	mocks.access.mockImplementation(
		(_video, options?: { resolvePublishedOutput?: boolean }) =>
			Effect.succeed([
				{
					headObject: mocks.head,
					getPresignedPostUrl: mocks.post,
					getInternalSignedObjectUrl: (key: string) =>
						Effect.succeed(
							`https://storage.test/${options?.resolvePublishedOutput === false ? "canonical" : "published"}/${key}`,
						),
					getObject: () =>
						Effect.succeed(Option.fromNullable(mocks.storedTranscript())),
					listObjects: mocks.listObjects,
					putObject: mocks.putObject,
					deleteObjects: mocks.deleteObjects,
				},
			]),
	);
	mocks.listObjects.mockReturnValue(
		Effect.succeed({
			Contents: [{ Key: "user/video/transcription.edit.v3.json" }],
		}),
	);
	mocks.storedTranscript.mockReturnValue(null);
	mocks.putObject.mockReturnValue(Effect.void);
	mocks.deleteObjects.mockReturnValue(Effect.void);
	mocks.retire.mockImplementation(async () => {
		events.push("retire-job");
	});
	mocks.env.mockReturnValue({
		NEXTAUTH_SECRET: "test-only-desktop-reupload-signing-key",
		MEDIA_SERVER_URL: "https://media.test",
		MEDIA_SERVER_WEBHOOK_SECRET: "secret",
		WEB_URL: "https://cap.test",
	});
	mocks.auth.mockResolvedValue({ id: "admin", email: "admin@cap.test" });
	mocks.fetch.mockResolvedValue(Response.json({ metadata }));
	vi.stubGlobal("fetch", mocks.fetch);
});

afterEach(() => vi.unstubAllGlobals());

describe("desktop reupload publication", () => {
	const original = () => ({
		id: Video.VideoId.make(video.id),
		ownerId: User.UserId.make(video.ownerId),
		bucketId: Option.none(),
		storageIntegrationId: Option.none(),
		source: Schema.decodeUnknownSync(Video.Video.fields.source)(video.source),
	});
	const tokenFor = (snapshot = original()) => {
		const token = decodeDesktopReuploadToken(
			createDesktopReuploadToken(snapshot, {
				uploadId: "provider-upload-id",
				provider: "s3",
				outputKey: createDesktopReuploadKey(snapshot),
			}),
		);
		if (!token) throw new Error("Expected a replacement token");
		upload.rawFileKey = token.outputKey;
		return token;
	};
	const transaction = () =>
		createClient() as unknown as Parameters<typeof prepareDesktopReupload>[0];

	it("replaces processed playback and stale AI while preserving the link's other metadata", async () => {
		video.source.audioLevelOutputKey =
			"user/video/.recording/outputs/old-audio.mp4";
		video.metadata.liveTranscript = {
			status: "active",
			session: "old",
			updatedAt: new Date().toISOString(),
		};
		video.metadata.adminReplacementId = "old";
		video.metadata.transcriptionQueuedAt = "old";
		video.metadata.replacementTranscriptionPending = true;
		video.metadata.editProcessing = { token: "old-edit" };
		video.metadata.completedVideoEdit = { token: "completed-edit" };
		video.metadata.chapters = [{ title: "old chapter" }];
		video.metadata.aiGenerationStatus = "complete";
		const before = structuredClone(video);
		const snapshot = original();
		const token = tokenFor(snapshot);
		const tx = transaction();
		const replacement = await prepareDesktopReupload(tx, snapshot, token);
		expect(replacement).toEqual({
			source: { type: "desktopMP4", outputKey: token.outputKey },
			metadata: {
				customCreatedAt: "2020-01-01T00:00:00Z",
				adminReplacementId: expect.any(String),
				editTranscriptInvalidated: true,
			},
			transcriptionStatus: null,
		});
		expect(replacement?.metadata.adminReplacementId).not.toBe("old");
		expect(video).toEqual(before);
		expect(events).toEqual([
			"lock-job",
			"lock-video",
			"lock-upload",
			"retire-job",
			"delete-edits",
		]);
		expect(mocks.retire).toHaveBeenCalledWith(tx, {
			videoId: "video",
			userId: "user",
		});
		expect(mocks.head).not.toHaveBeenCalled();
		expect(mocks.access).not.toHaveBeenCalled();
	});

	it("forgets web edits made to the replaced recording", async () => {
		const replacement = await prepareDesktopReupload(
			transaction(),
			original(),
			tokenFor(),
		);
		expect(replacement).not.toBeNull();
		expect(events).toContain("delete-edits");
	});

	it.each(["desktopSegments", "webMP4"])(
		"publishes a %s replacement with its immutable MP4 key",
		async (type) => {
			video.source = { type };
			const replacement = await prepareDesktopReupload(
				transaction(),
				original(),
				tokenFor(),
			);
			expect(replacement?.source.type).toBe(
				type === "webMP4" ? "webMP4" : "desktopMP4",
			);
			expect(replacement?.source.outputKey).toContain(
				"user/video/.recording/outputs/reupload-",
			);
		},
	);

	it.each(["bucket", "storageIntegrationId", "ownerId"] as const)(
		"rejects publication if %s changed during upload before retiring any job",
		async (field) => {
			const snapshot = original();
			const token = tokenFor(snapshot);
			video[field] = "different-identity";
			const before = structuredClone(video);
			await expect(
				prepareDesktopReupload(transaction(), snapshot, token),
			).rejects.toThrow("storage changed");
			expect(video).toEqual(before);
			expect(updates).toEqual([]);
			expect(events).toEqual(["lock-job", "lock-video"]);
			expect(mocks.retire).not.toHaveBeenCalled();
		},
	);

	it.each([null, "newer-upload"])(
		"rejects canceled or superseded upload %s under the lock",
		async (rawFileKey) => {
			const snapshot = original();
			const token = tokenFor(snapshot);
			upload.rawFileKey = rawFileKey;
			const before = structuredClone(video);
			await expect(
				prepareDesktopReupload(transaction(), snapshot, token),
			).rejects.toThrow("canceled or superseded");
			expect(video).toEqual(before);
			expect(mocks.retire).not.toHaveBeenCalled();
			expect(events).toEqual(["lock-job", "lock-video", "lock-upload"]);
		},
	);
	it("rejects an older upload completion after another publication", async () => {
		const snapshot = original();
		const token = tokenFor(snapshot);
		video.source.outputKey = "user/video/.recording/outputs/newer/result.mp4";
		const before = structuredClone(video);
		await expect(
			prepareDesktopReupload(transaction(), snapshot, token),
		).rejects.toThrow("source changed");
		expect(video).toEqual(before);
		expect(mocks.retire).not.toHaveBeenCalled();
	});

	it("compares normalized source fields under the lock", async () => {
		const snapshot = original();
		const token = tokenFor(snapshot);
		video.source = Object.assign(
			{ type: video.source.type },
			Object.fromEntries(Object.entries(video.source).reverse()),
			{ legacyExtra: "ignored by Video.source" },
		);
		await expect(
			prepareDesktopReupload(transaction(), snapshot, token),
		).resolves.toMatchObject({ source: { outputKey: token.outputKey } });
		expect(events).toEqual([
			"lock-job",
			"lock-video",
			"lock-upload",
			"retire-job",
			"delete-edits",
		]);
	});

	it("returns no update for the exact already-published attempt without retiring a new job", async () => {
		const snapshot = original();
		const token = tokenFor(snapshot);
		video.source = { type: "desktopMP4", outputKey: token.outputKey };
		video.metadata.summary = "new summary";
		const before = structuredClone(video);
		await expect(
			prepareDesktopReupload(transaction(), snapshot, token),
		).resolves.toBeNull();
		expect(video).toEqual(before);
		expect(events).toEqual(["lock-job", "lock-video"]);
		expect(mocks.retire).not.toHaveBeenCalled();
		expect(updates).toEqual([]);
	});

	it("still validates storage on an already-published retry", async () => {
		const snapshot = original();
		const token = tokenFor(snapshot);
		video.source = { type: "desktopMP4", outputKey: token.outputKey };
		video.bucket = "changed-bucket";
		await expect(
			prepareDesktopReupload(transaction(), snapshot, token),
		).rejects.toThrow("storage changed");
		expect(mocks.retire).not.toHaveBeenCalled();
	});

	it("leaves the publication and metadata intact if retiring the job fails", async () => {
		const before = structuredClone(video);
		mocks.retire.mockImplementationOnce(async () => {
			events.push("retire-job");
			throw new Error("Job retirement failed");
		});
		await expect(
			prepareDesktopReupload(transaction(), original(), tokenFor()),
		).rejects.toThrow("Job retirement failed");
		expect(video).toEqual(before);
		expect(updates).toEqual([]);
		expect(events).toEqual([
			"lock-job",
			"lock-video",
			"lock-upload",
			"retire-job",
		]);
	});

	it("keeps job retirement inside the caller's publication transaction", async () => {
		const before = structuredClone(video);
		const retainedJob = {
			generation: "original-generation",
			state: "complete",
			sourceKey: "user/video/original-source.mp4",
			outputKey: video.source.outputKey,
		};
		let job = { ...retainedJob };
		const tx = transaction();
		mocks.retire.mockImplementationOnce(async (owner) => {
			expect(owner).toBe(tx);
			events.push("retire-job");
			job = {
				...job,
				generation: "retired-generation",
				state: "source-blocked",
			};
		});
		const publishTransaction = async () => {
			events.push("transaction");
			const savedVideo = structuredClone(video);
			const savedJob = { ...job };
			try {
				const replacement = await prepareDesktopReupload(
					tx,
					original(),
					tokenFor(),
				);
				expect(replacement).not.toBeNull();
				expect(job.state).toBe("source-blocked");
				Object.assign(video, replacement);
				events.push("publication-failed");
				throw new Error("Publication failed");
			} catch (error) {
				video = savedVideo;
				job = savedJob;
				events.push("rollback");
				throw error;
			}
		};
		await expect(publishTransaction()).rejects.toThrow("Publication failed");
		expect(video).toEqual(before);
		expect(job).toEqual(retainedJob);
		expect(events).toEqual([
			"transaction",
			"lock-job",
			"lock-video",
			"lock-upload",
			"retire-job",
			"delete-edits",
			"publication-failed",
			"rollback",
		]);
	});
});

describe("edited recording publication", () => {
	it.each(["reprocess", "replace"])(
		"clears a browser audio derivative after %s",
		async (operation) => {
			video.source = {
				type: "webMP4",
				audioLevelSourceKey: "user/video/result.mp4",
				audioLevelOutputKey:
					"user/video/.recording/outputs/audio-quality-v3/test.mp4",
			};
			if (operation === "reprocess")
				await saveMetadataAndComplete("video", metadata);
			else await invalidateVideoCache("video");
			expect(video.source).toEqual({ type: "webMP4" });
		},
	);
	it.each(["desktopMP4", "webMP4"])(
		"clears the previous audio derivative when publishing a %s edit",
		async (type) => {
			video.source = {
				type,
				...(type === "desktopMP4"
					? {
							outputKey: "user/video/.recording/outputs/generation/attempt.mp4",
						}
					: {}),
				audioLevelSourceKey:
					type === "desktopMP4"
						? "user/video/.recording/outputs/generation/attempt.mp4"
						: "user/video/result.mp4",
				audioLevelOutputKey:
					"user/video/.recording/outputs/audio-quality-v3/test.mp4",
			};
			video.metadata.editProcessing = {
				...operation,
				ownerId: video.ownerId,
				bucket: video.bucket,
				storageIntegrationId: video.storageIntegrationId,
				sourceKey,
				source: JSON.stringify(video.source),
				dispatch: "accepted",
			};
			await saveEditResultAndComplete(
				"video",
				sourceKey,
				editSpec,
				editSpec,
				metadata,
				operation,
			);
			expect(video.source).toEqual({
				type,
				outputKey: `user/video/.recording/outputs/edit-${operation.token}/result.mp4`,
				thumbnailKey: `user/video/.recording/outputs/edit-${operation.token}/thumbnail.jpg`,
				previewKey: `user/video/.recording/outputs/edit-${operation.token}/preview.gif`,
			});
			expect(video.metadata.completedVideoEdit).toMatchObject(operation);
		},
	);
	it("verifies the newly rendered canonical output instead of the old published immutable recording", async () => {
		await verifyRenderedEditOutput("video", "user", editSpec, metadata);
		expect(mocks.access).toHaveBeenCalledWith(video, {
			resolvePublishedOutput: false,
		});
		expect(mocks.fetch).toHaveBeenCalledWith(
			"https://media.test/video/probe",
			expect.objectContaining({
				body: JSON.stringify({
					videoUrl: "https://storage.test/canonical/user/video/result.mp4",
				}),
			}),
		);
	});

	it("verifies the current edit output independently of the published video", async () => {
		await verifyRenderedEditOutput(
			"video",
			"user",
			editSpec,
			metadata,
			operation,
		);
		expect(mocks.fetch).toHaveBeenCalledWith(
			"https://media.test/video/probe",
			expect.objectContaining({
				body: JSON.stringify({
					videoUrl: `https://storage.test/canonical/user/video/.recording/outputs/edit-${operation.token}/result.mp4`,
				}),
			}),
		);
	});

	it.each([false, true])(
		"publishes a completed edit atomically with reordered JSON keys: %s",
		async (reorder) => {
			reorderSourceKeys = reorder;
			video.metadata.editProcessing = {
				...operation,
				ownerId: video.ownerId,
				bucket: video.bucket,
				storageIntegrationId: video.storageIntegrationId,
				sourceKey,
				source: JSON.stringify(video.source),
				dispatch: "accepted",
			};
			await saveEditResultAndComplete(
				"video",
				"user/video/edit-original.mp4",
				editSpec,
				editSpec,
				metadata,
				operation,
			);
			expect(video.source).toEqual({
				type: "desktopMP4",
				outputKey: `user/video/.recording/outputs/edit-${operation.token}/result.mp4`,
				thumbnailKey: `user/video/.recording/outputs/edit-${operation.token}/thumbnail.jpg`,
				previewKey: `user/video/.recording/outputs/edit-${operation.token}/preview.gif`,
			});
			expect(video.metadata).not.toHaveProperty("desktopRecordingUpload");
			expect(video.metadata.customCreatedAt).toBe("2020-01-01T00:00:00Z");
			expect(events.indexOf("lock-job")).toBeLessThan(
				events.indexOf("lock-video"),
			);
			expect(events.indexOf("lock-video")).toBeLessThan(
				events.indexOf("update-videos"),
			);
			const before = events.length;
			await saveEditResultAndComplete(
				"video",
				sourceKey,
				editSpec,
				editSpec,
				metadata,
				operation,
			);
			expect(events).toHaveLength(before);
		},
	);

	it.each(["organization", "video"])(
		"preserves the words while hidden and honors the next %s setting",
		async (scope) => {
			video.orgId = "org";
			video.transcriptionStatus = "COMPLETE";
			org.settings.disableTranscript = true;
			if (scope === "video") video.settings = { disableTranscript: true };
			const captions = { Key: "user/video/transcription.vtt" };
			const translated = { Key: "user/video/transcription.fr.vtt" };
			mocks.listObjects.mockReturnValue(
				Effect.succeed({
					Contents: [
						captions,
						translated,
						{ Key: "user/video/transcription.edit.v3.json" },
					],
				}),
			);
			mocks.storedTranscript.mockReturnValue(
				JSON.stringify({
					version: 3,
					speechModelUsed: "test",
					durationMs: 10000,
					languageCode: "en",
					words: [
						{
							id: "one",
							text: "Original",
							startMs: 1000,
							endMs: 2000,
							confidence: null,
							channel: null,
							speaker: null,
						},
					],
				}),
			);
			const trim = (token: string) => {
				const edit = { ...operation, token };
				video.metadata.editProcessing = {
					...edit,
					ownerId: video.ownerId,
					bucket: video.bucket,
					storageIntegrationId: video.storageIntegrationId,
					sourceKey,
					source: JSON.stringify(video.source),
					dispatch: "accepted",
				};
				return saveEditResultAndComplete(
					"video",
					sourceKey,
					editSpec,
					editSpec,
					metadata,
					edit,
				);
			};
			await expect(trim(operation.token)).resolves.toEqual({
				transcriptRemapped: false,
			});
			expect(video.transcriptionStatus).toBe("SKIPPED");
			expect(mocks.storedTranscript).not.toHaveBeenCalled();
			expect(mocks.deleteObjects).toHaveBeenCalledExactlyOnceWith([
				captions,
				translated,
			]);
			expect(mocks.putObject).not.toHaveBeenCalled();
			if (scope === "video") video.settings = { disableTranscript: false };
			else org.settings.disableTranscript = false;
			await expect(
				trim("22222222-2222-4222-8222-222222222222"),
			).resolves.toEqual({ transcriptRemapped: true });
			expect(video.transcriptionStatus).toBe("COMPLETE");
			expect(mocks.putObject).toHaveBeenCalledWith(
				captions.Key,
				expect.stringContaining("Original"),
				{ contentType: "text/vtt" },
			);
		},
	);

	describe.each([
		["COMPLETE", false, true],
		["SKIPPED", false, true],
		[null, true, false],
		["PROCESSING", true, false],
		["COMPLETE", true, false],
		[null, false, true],
		["PROCESSING", false, true],
	])(
		"with transcription status %s and invalidation %s",
		(transcriptionStatus, invalidated, remapped) => {
			it(`${remapped ? "remaps" : "discards"} the stored words`, async () => {
				video.transcriptionStatus = transcriptionStatus;
				if (invalidated) video.metadata.editTranscriptInvalidated = true;
				mocks.storedTranscript.mockReturnValue(
					JSON.stringify({
						version: 3,
						speechModelUsed: "test",
						durationMs: 10_000,
						languageCode: "en",
						words: [],
					}),
				);
				video.metadata.editProcessing = {
					...operation,
					ownerId: video.ownerId,
					bucket: video.bucket,
					storageIntegrationId: video.storageIntegrationId,
					sourceKey,
					source: JSON.stringify(video.source),
					dispatch: "accepted",
				};
				await expect(
					saveEditResultAndComplete(
						"video",
						sourceKey,
						editSpec,
						editSpec,
						metadata,
						operation,
					),
				).resolves.toEqual({ transcriptRemapped: remapped });
				expect(video.transcriptionStatus).toBe(remapped ? "COMPLETE" : null);
				expect(
					updates.find((update) => update.source)?.transcriptionStatus,
				).toBeNull();
				expect(mocks.deleteObjects).toHaveBeenCalledTimes(remapped ? 0 : 1);
			});
		},
	);

	it("finishes publication when the stored transcript cannot be read", async () => {
		video.transcriptionStatus = "COMPLETE";
		video.metadata.editProcessing = {
			...operation,
			ownerId: video.ownerId,
			bucket: video.bucket,
			storageIntegrationId: video.storageIntegrationId,
			sourceKey,
			source: JSON.stringify(video.source),
			dispatch: "accepted",
		};
		mocks.storedTranscript.mockImplementationOnce(() => {
			throw new Error("Storage unavailable");
		});
		await expect(
			saveEditResultAndComplete(
				"video",
				sourceKey,
				editSpec,
				editSpec,
				metadata,
				operation,
			),
		).resolves.toEqual({ transcriptRemapped: false });
		expect(mocks.storedTranscript).toHaveBeenCalled();
		expect(video.transcriptionStatus).toBeNull();
		expect(video.metadata.editProcessing).toBeUndefined();
		expect(video.metadata.completedVideoEdit).toMatchObject({
			transcriptRemapped: false,
		});
	});

	it("checks a reprocessed canonical object before clearing its previous immutable publication", async () => {
		await saveMetadataAndComplete("video", metadata);
		expect(mocks.access).toHaveBeenCalledWith(expect.any(Object), {
			resolvePublishedOutput: false,
		});
		expect(events.indexOf("head-canonical")).toBeLessThan(
			events.indexOf("retire-job"),
		);
		expect(video.source).toEqual({ type: "desktopMP4" });
		expect(video.metadata).not.toHaveProperty("desktopRecordingUpload");
	});

	it("retains the published recording when reprocessing did not produce a usable object", async () => {
		mocks.head.mockReturnValue(
			Effect.succeed({ ETag: '"empty"', ContentLength: 0 }),
		);
		await expect(saveMetadataAndComplete("video", metadata)).rejects.toThrow(
			"missing or empty",
		);
		expect(updates).toEqual([]);
		expect(mocks.retire).not.toHaveBeenCalled();
		expect(video.source.outputKey).toBeDefined();
	});
});

describe("intentional administrator replacements", () => {
	it("requeues interrupted transcription once the replacement is published", async () => {
		video.metadata.transcribeOnView = true;
		video.metadata.transcriptionQueuedAt = "2026-01-01T00:00:00.000Z";
		const client = createClient();
		mocks.db.mockReturnValue({
			...client,
			transaction: async (run: Parameters<typeof client.transaction>[0]) => {
				const result = await client.transaction(run);
				events.push("committed");
				return result;
			},
		});
		mocks.queue.mockImplementationOnce(async () => {
			events.push("queued");
			return { success: true };
		});
		video.source = { type: "desktopSegments" };
		video.transcriptionStatus = "PROCESSING";
		await invalidateVideoCache("video");
		expect(video.transcriptionStatus).toBeNull();
		expect(video.metadata.replacementTranscriptionPending).toBe(true);
		expect(events.slice(-2)).toEqual(["committed", "queued"]);
		expect(mocks.queue).toHaveBeenCalledWith("video");
		expect(video.metadata.transcribeOnView).toBe(true);
		expect(video.metadata).not.toHaveProperty("transcriptionQueuedAt");
		expect(video.metadata.adminReplacementId).toEqual(expect.any(String));
		expect(video.metadata).not.toHaveProperty("desktopRecordingUpload");
	});
	it("retires a live session and starts a full pass even in custom storage", async () => {
		video.bucket = "custom-bucket";
		video.source = { type: "desktopSegments" };
		video.transcriptionStatus = null;
		video.metadata.liveTranscript = { status: "active", session: "old" };
		await invalidateVideoCache("video");
		expect(video.metadata).not.toHaveProperty("liveTranscript");
		expect(mocks.queue).toHaveBeenCalledExactlyOnceWith("video");
	});

	it("requeues work that finished on the old recording while waiting for the lock", async () => {
		video.transcriptionStatus = "PROCESSING";
		mocks.retire.mockImplementationOnce(async () => {
			video = { ...video, transcriptionStatus: "COMPLETE" };
		});
		await invalidateVideoCache("video");
		expect(video.transcriptionStatus).toBeNull();
		expect(video.metadata.replacementTranscriptionPending).toBe(true);
		expect(mocks.queue).toHaveBeenCalledExactlyOnceWith("video");
	});

	it("keeps the restart request when an import cannot be queued", async () => {
		video.transcriptionStatus = "PROCESSING";
		video.metadata.transcribeOnView = true;
		mocks.queue.mockResolvedValueOnce({
			success: false,
			message: "workflow unavailable",
		});
		await invalidateVideoCache("video");
		expect(video.transcriptionStatus).toBeNull();
		expect(video.metadata.replacementTranscriptionPending).toBe(true);
		await invalidateVideoCache("video");
		expect(mocks.queue).toHaveBeenCalledTimes(2);
	});

	it("carries an interrupted restart across a second replacement after dispatch failed", async () => {
		video.transcriptionStatus = null;
		video.metadata.replacementTranscriptionPending = true;
		video.metadata.adminReplacementId = "previous";
		await invalidateVideoCache("video");
		expect(video.metadata.adminReplacementId).not.toBe("previous");
		expect(video.metadata.replacementTranscriptionPending).toBe(true);
		expect(mocks.queue).toHaveBeenCalledExactlyOnceWith("video");
	});

	it("does not start transcription for an unviewed import", async () => {
		video.transcriptionStatus = null;
		video.metadata.transcribeOnView = true;
		await invalidateVideoCache("video");
		expect(mocks.queue).not.toHaveBeenCalled();
	});

	it("publishes the replacement even when CloudFront is not configured", async () => {
		await invalidateVideoCache("video");
		expect(video.source).toEqual({ type: "desktopMP4" });
		expect(video.metadata).not.toHaveProperty("desktopRecordingUpload");
		expect(events).toContain("delete-uploads");
		expect(mocks.cloudfront).not.toHaveBeenCalled();
	});

	it("publishes replacements in custom storage before the cache bypass return", async () => {
		video.bucket = "custom-bucket";
		mocks.env.mockReturnValue({
			CAP_CLOUDFRONT_DISTRIBUTION_ID: "distribution",
		});
		await invalidateVideoCache("video");
		expect(video.source).toEqual({ type: "desktopMP4" });
		expect(mocks.retire).toHaveBeenCalledOnce();
		expect(mocks.cloudfront).not.toHaveBeenCalled();
	});

	it("leaves the published recording and receipt untouched if the replacement has not uploaded", async () => {
		mocks.head.mockReturnValue(Effect.succeed({ ContentLength: 0 }));
		await expect(invalidateVideoCache("video")).rejects.toThrow(
			"not finished uploading",
		);
		expect(updates).toEqual([]);
		expect(mocks.retire).not.toHaveBeenCalled();
		expect(video.metadata).toHaveProperty("desktopRecordingUpload");
	});

	it("moves an explicitly replaced segmented recording to its real MP4 output", async () => {
		video.source = { type: "desktopSegments" };
		await invalidateVideoCache("video");
		expect(video.source).toEqual({ type: "desktopMP4" });
	});

	it("prepares replacement writes against the recording storage without retiring the current publication early", async () => {
		await getVideoReplaceUploadUrl("video");
		expect(mocks.access).toHaveBeenCalledWith(video, {
			resolvePublishedOutput: false,
		});
		expect(mocks.post).toHaveBeenCalledWith(
			"user/video/result.mp4",
			expect.any(Object),
		);
		expect(mocks.retire).not.toHaveBeenCalled();
	});
});

describe("edit dispatch acceptance", () => {
	it("retries only an explicit capacity rejection", async () => {
		mocks.fetch.mockResolvedValue(
			Response.json({ code: "SERVER_BUSY" }, { status: 503 }),
		);
		await expect(
			startMediaServerEditJob("https://media.test", { videoId: "video" }),
		).resolves.toEqual({ status: "capacity" });
		expect(mocks.fetch).toHaveBeenCalledOnce();
	});
	it("treats proxy failures as uncertain acceptance", async () => {
		mocks.fetch.mockResolvedValue(
			Response.json({ error: "Gateway timeout" }, { status: 504 }),
		);
		await expect(
			startMediaServerEditJob("https://media.test", { videoId: "video" }),
		).rejects.toThrow("uncertain");
		expect(mocks.fetch).toHaveBeenCalledOnce();
	});
	it("does not resend a request after a lost response", async () => {
		mocks.fetch.mockRejectedValue(new Error("Connection reset"));
		await expect(
			startMediaServerEditJob("https://media.test", { videoId: "video" }),
		).rejects.toThrow("Connection reset");
		expect(mocks.fetch).toHaveBeenCalledOnce();
	});
	it("accepts only responses containing the worker identity", async () => {
		mocks.fetch.mockResolvedValue(Response.json({ jobId: "worker-1" }));
		await expect(
			startMediaServerEditJob("https://media.test", { videoId: "video" }),
		).resolves.toEqual({ status: "accepted", jobId: "worker-1" });
	});
});
