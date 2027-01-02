import { randomUUID } from "node:crypto";
import { promises as fs } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Effect, Option } from "effect";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { assemblyAIEditResponse } from "../fixtures/assemblyai-edit-response";

const mocks = vi.hoisted(() => ({
	transcribe: vi.fn(),
	putObject: vi.fn(),
	deleteObject: vi.fn(),
	getObject: vi.fn(),
	getInternalSignedObjectUrl: vi.fn(),
	startAiGeneration: vi.fn(),
	startWorkflow: vi.fn(),
	updates: [] as Record<string, unknown>[],
}));

const schemaMocks = vi.hoisted(() => ({
	videos: {
		id: "videos.id",
		metadata: "videos.metadata",
		transcriptionStatus: "videos.transcriptionStatus",
		updatedAt: "videos.updatedAt",
	},
	users: {
		id: "users.id",
		email: "users.email",
		stripeSubscriptionStatus: "users.stripeSubscriptionStatus",
		thirdPartyStripeSubscriptionId: "users.thirdPartyStripeSubscriptionId",
	},
	organizations: { id: "organizations.id" },
	videoUploads: {
		videoId: "videoUploads.videoId",
		rawFileKey: "videoUploads.rawFileKey",
	},
	videoEdits: {
		videoId: "videoEdits.videoId",
		editSpec: "videoEdits.editSpec",
	},
}));

const videoRow = vi.hoisted(() => ({
	id: "video-123",
	ownerId: "user-456",
	duration: null as number | null,
	settings: null,
	source: { type: "desktopSegments" },
	isScreenshot: false,
	transcriptionStatus: "PROCESSING" as string | null,
	updatedAt: new Date("2026-08-01T00:00:00.000Z"),
	metadata: {},
}));

const state = vi.hoisted(() => ({
	drive: false,
	driveStorage: {},
	transaction: undefined as unknown,
	current: undefined as Record<string, unknown> | undefined,
	editRows: [] as unknown[],
	fakeAudioPath: "",
}));

vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_IS_CAP: true },
	serverEnv: () => ({
		ASSEMBLY_API_KEY: "test-assembly-api-key",
		NEXTAUTH_SECRET: "test-secret-with-enough-entropy",
	}),
}));

vi.mock("@cap/database/schema", () => schemaMocks);

vi.mock("@cap/database", () => ({
	drivePublicationStorageDb: () => state.driveStorage,
	db: () => ({
		transaction<T>(run: (tx: unknown) => Promise<T>) {
			state.transaction = this;
			return run(this);
		},
		select: () => ({
			from: (table: unknown) => {
				if (table === schemaMocks.videoUploads) {
					return {
						where: () => ({ limit: async () => [], for: async () => [] }),
					};
				}
				if (table === schemaMocks.videoEdits) {
					return { where: async () => state.editRows };
				}
				return {
					leftJoin: () => ({
						where: async () => [{ video: videoRow, orgSettings: null }],
					}),
					where: () =>
						Object.assign(Promise.resolve([videoRow]), {
							for: async () => [state.current ?? videoRow],
						}),
				};
			},
		}),
		update: () => ({
			set: (values: Record<string, unknown>) => {
				mocks.updates.push(values);
				return { where: async () => [{ affectedRows: 1 }] };
			},
		}),
	}),
}));

vi.mock("drizzle-orm", () => ({
	and: (...conditions: unknown[]) => ({ conditions }),
	eq: (field: unknown, value: unknown) => ({ field, value }),
	isNull: (field: unknown) => ({ isNull: field }),
	sql: (strings: TemplateStringsArray, ...values: unknown[]) => ({
		strings,
		values,
	}),
}));

vi.mock("server-only", () => ({}));

vi.mock("workflow", () => ({
	FatalError: class FatalError extends Error {},
}));

vi.mock("workflow/api", () => ({
	start: mocks.startWorkflow,
}));

vi.mock("assemblyai", () => ({
	AssemblyAI: class {
		transcripts = { transcribe: mocks.transcribe };
	},
}));

vi.mock("@cap/web-backend/src/Storage/index", () => ({
	Storage: {
		getAccessForVideo: () => ({
			pipe: (runner: (value: unknown) => unknown) =>
				runner([
					{
						provider: state.drive ? "googleDrive" : "s3",
						putObject: mocks.putObject,
						deleteObject: mocks.deleteObject,
						getObject: mocks.getObject,
						getInternalSignedObjectUrl: mocks.getInternalSignedObjectUrl,
					},
				]),
		}),
	},
}));

vi.mock("@/lib/workflow-runtime", () => ({
	runWorkflowPromise: (
		value:
			| Effect.Effect<unknown, unknown>
			| string
			| readonly unknown[]
			| undefined
			| Option.Option<string>,
	) =>
		state.drive && Effect.isEffect(value) && !Option.isOption(value)
			? Effect.runPromise(value)
			: Promise.resolve(value),
}));

vi.mock("@/lib/video-storage", () => ({
	decodeStorageVideo: (video: unknown) => video,
}));

vi.mock("@/lib/media-client", () => ({
	isMediaServerConfigured: () => true,
	probeVideoViaMediaServer: async () => ({
		audioCodec: "aac",
		videoCodec: "h264",
		duration: 4,
		audioChannels: 2,
		sampleRate: 48_000,
	}),
	extractAudioViaMediaServer: async () => Buffer.from("audio"),
	checkHasAudioTrackViaMediaServer: async () => true,
}));

vi.mock("@/lib/audio-extract", () => ({
	checkHasAudioTrack: async () => true,
	extractAudioFromUrl: async () => ({
		filePath: state.fakeAudioPath,
		cleanup: async () => {},
	}),
}));

vi.mock("@/lib/audio-enhance", () => ({
	ENHANCED_AUDIO_CONTENT_TYPE: "audio/mpeg",
	ENHANCED_AUDIO_EXTENSION: "mp3",
	enhanceAudioFromUrl: async () => Buffer.from(""),
}));

vi.mock("@/lib/generate-ai", () => ({
	startAiGeneration: mocks.startAiGeneration,
}));

function pipeValue(value: unknown) {
	return { pipe: (runner: (input: unknown) => unknown) => runner(value) };
}

const manifest = {
	version: 5,
	video_init_uploaded: true,
	audio_init_uploaded: true,
	video_segments: [
		{ index: 1, duration: 2 },
		{ index: 2, duration: 2 },
	],
	audio_segments: [
		{ index: 1, duration: 2 },
		{ index: 2, duration: 2.5 },
	],
	is_complete: true,
};

describe("transcribeVideoWorkflow earlyFromSegments", () => {
	beforeEach(async () => {
		state.current = undefined;
		state.drive = false;
		state.transaction = undefined;
		mocks.updates.length = 0;
		state.editRows = [];
		videoRow.duration = null;
		videoRow.metadata = {};
		videoRow.transcriptionStatus = "PROCESSING";
		videoRow.source = { type: "desktopSegments" };
		mocks.transcribe.mockReset();
		mocks.startWorkflow.mockReset();
		mocks.startWorkflow.mockResolvedValue(undefined);
		mocks.transcribe.mockResolvedValue({
			...assemblyAIEditResponse,
			audio_duration: 4,
		});
		mocks.putObject.mockImplementation(() => pipeValue(undefined));
		mocks.deleteObject.mockImplementation(() => pipeValue(undefined));
		mocks.getObject.mockImplementation(() =>
			pipeValue(Option.some(JSON.stringify(manifest))),
		);
		mocks.getInternalSignedObjectUrl.mockImplementation((key: string) =>
			pipeValue(`https://storage.test/${key}`),
		);
		mocks.startAiGeneration.mockResolvedValue({ success: true, message: "ok" });

		state.fakeAudioPath = join(tmpdir(), `fake-audio-${randomUUID()}.mp3`);
		await fs.writeFile(state.fakeAudioPath, "mp3-bytes");

		vi.stubGlobal(
			"fetch",
			vi.fn(async (input: string | URL | Request) => {
				const url = String(input);
				if (url.includes("result.mp4") || url.includes("rawFileKey")) {
					return { ok: false, status: 404, statusText: "Not Found" };
				}
				return {
					ok: true,
					status: 200,
					statusText: "OK",
					arrayBuffer: async () => new TextEncoder().encode("seg").buffer,
				};
			}),
		);
	});

	it.each([undefined, "user-456/video-123/.recording/outputs/upload/mux.mp4"])(
		"keeps the early transcript when a segments receipt matches output %s",
		async (outputKey) => {
			const { transcribeVideoWorkflow } = await import(
				"@/workflows/transcribe"
			);

			state.current = {
				...videoRow,
				source: { type: "desktopMP4", outputKey },
				metadata: {
					desktopRecordingUpload: { artifact: { kind: "segments" }, outputKey },
				},
			};
			await transcribeVideoWorkflow({
				videoId: videoRow.id,
				userId: videoRow.ownerId,
				aiGenerationEnabled: false,
				earlyFromSegments: true,
			});
			expect(mocks.updates).toContainEqual({ transcriptionStatus: "COMPLETE" });
		},
	);

	it.each([
		{ type: "desktopMP4" },
		{ type: "desktopMP4", outputKey: "replacement.mp4" },
	])(
		"discards the early transcript after replacement with %j",
		async (source) => {
			const { transcribeVideoWorkflow } = await import(
				"@/workflows/transcribe"
			);
			state.current = {
				...videoRow,
				source,
			};
			const result = await transcribeVideoWorkflow({
				videoId: videoRow.id,
				userId: videoRow.ownerId,
				aiGenerationEnabled: true,
				earlyFromSegments: true,
			});
			expect(result.message).toBe("Transcription superseded");
			expect(mocks.updates).toEqual([]);
			const keys = mocks.putObject.mock.calls.map((call) => call[0]);
			expect(keys).toEqual([expect.stringMatching(/audio-temp-.*[.]mp3$/)]);
			expect(mocks.deleteObject.mock.calls.map((call) => call[0])).toEqual(
				keys,
			);
			expect(mocks.startAiGeneration).not.toHaveBeenCalled();
		},
	);

	it.each([undefined, "older"])(
		"ignores a job queued before replacement (%s) even if the new job is processing",
		async (adminReplacementId) => {
			videoRow.source = { type: "desktopMP4" };
			videoRow.metadata = { adminReplacementId: "new" };
			const { transcribeVideoWorkflow } = await import(
				"@/workflows/transcribe"
			);
			const result = await transcribeVideoWorkflow({
				videoId: videoRow.id,
				userId: videoRow.ownerId,
				aiGenerationEnabled: false,
				adminReplacementId,
				earlyFromSegments: true,
			});
			expect(result.message).toBe("Transcription superseded");
			expect(mocks.getInternalSignedObjectUrl).not.toHaveBeenCalled();
			expect(mocks.transcribe).not.toHaveBeenCalled();
			expect(mocks.updates).toEqual([]);
		},
	);

	it("rejects late live completion before reading the old artifacts", async () => {
		const { promoteLiveTranscript } = await import(
			"@/lib/live-transcribe-runner"
		);
		videoRow.transcriptionStatus = null;
		videoRow.source = { type: "desktopMP4" };
		videoRow.metadata = { adminReplacementId: "new" };
		const result = await promoteLiveTranscript(videoRow.id, videoRow.ownerId);
		expect(result.promoted).toBe(false);
		expect(mocks.getObject).not.toHaveBeenCalled();
		expect(mocks.putObject).not.toHaveBeenCalled();
		expect(mocks.updates).toEqual([]);
	});

	it.each([true, false])(
		"checks live promotion under the publication lock (replaced %s)",
		async (replaced) => {
			const { createEmptyLiveTranscript } = await import(
				"@/lib/live-transcribe-core"
			);
			const { promoteLiveTranscript } = await import(
				"@/lib/live-transcribe-runner"
			);
			videoRow.transcriptionStatus = null;
			videoRow.metadata = { liveTranscript: { status: "active" } };
			const artifact = {
				...createEmptyLiveTranscript(videoRow.updatedAt.toISOString()),
				lastAudioSegmentIndex: 2,
				transcribedDurationMs: 4500,
				words: [
					{
						id: "w1",
						text: "Hello",
						startMs: 0,
						endMs: 1000,
						confidence: null,
						speaker: null,
						channel: null,
					},
				],
			};
			mocks.getObject
				.mockReturnValueOnce(pipeValue(Option.some(JSON.stringify(manifest))))
				.mockReturnValueOnce(pipeValue(Option.some(JSON.stringify(artifact))));
			if (replaced)
				state.current = {
					...videoRow,
					source: { type: "desktopMP4" },
					metadata: { adminReplacementId: "new" },
				};
			const result = await promoteLiveTranscript(videoRow.id, videoRow.ownerId);
			expect(result.promoted).toBe(!replaced);
			expect(mocks.putObject).toHaveBeenCalledTimes(replaced ? 0 : 2);
			expect(mocks.updates).toEqual(
				replaced ? [] : [{ transcriptionStatus: "COMPLETE", metadata: {} }],
			);
		},
	);

	it("uses the new MP4 for a job claimed after admin replacement", async () => {
		videoRow.metadata = { adminReplacementId: "new" };
		videoRow.source = { type: "desktopMP4" };
		vi.stubGlobal(
			"fetch",
			vi.fn(async () => new Response("mp4")),
		);
		const { transcribeVideoWorkflow } = await import("@/workflows/transcribe");
		await transcribeVideoWorkflow({
			videoId: videoRow.id,
			userId: videoRow.ownerId,
			aiGenerationEnabled: false,
			adminReplacementId: "new",
			earlyFromSegments: true,
		});
		expect(mocks.getInternalSignedObjectUrl.mock.calls[0]?.[0]).toBe(
			"user-456/video-123/result.mp4",
		);
		expect(mocks.getObject).not.toHaveBeenCalled();
		expect(mocks.updates).toContainEqual({ transcriptionStatus: "COMPLETE" });
	});

	it.each(["success", "failure"])(
		"ignores a delayed replacement %s after recovery reclaims the same MP4",
		async (outcome) => {
			const { transcribeVideoWorkflow } = await import(
				"@/workflows/transcribe"
			);
			videoRow.source = { type: "desktopMP4" };
			videoRow.metadata = { adminReplacementId: "stalled" };
			vi.stubGlobal(
				"fetch",
				vi.fn(async () => new Response("mp4")),
			);
			state.current = {
				...videoRow,
				metadata: { adminReplacementId: "retry" },
			};
			if (outcome === "failure") {
				mocks.transcribe.mockResolvedValueOnce({
					id: "stalled",
					status: "error",
					error: "Audio could not be decoded",
				});
			}
			const payload = {
				videoId: videoRow.id,
				userId: videoRow.ownerId,
				aiGenerationEnabled: false,
			};
			const delayed = transcribeVideoWorkflow({
				...payload,
				adminReplacementId: "stalled",
			});
			if (outcome === "failure") await expect(delayed).rejects.toThrow();
			else
				await expect(delayed).resolves.toMatchObject({
					message: "Transcription superseded",
				});
			expect(mocks.updates).toEqual([]);
			expect(mocks.putObject.mock.calls.map(([key]) => key)).toEqual([
				expect.stringMatching(/audio-temp-.*[.]mp3$/),
			]);

			videoRow.metadata = { adminReplacementId: "retry" };
			await transcribeVideoWorkflow({
				...payload,
				adminReplacementId: "retry",
			});
			expect(mocks.updates).toEqual([{ transcriptionStatus: "COMPLETE" }]);
		},
	);

	it("keeps both Drive file mappings independent of the video transaction", async () => {
		const { DrivePublicationStorage } = await import(
			"@cap/web-backend/src/Storage/publication"
		);
		const { transcribeVideoWorkflow } = await import("@/workflows/transcribe");
		state.drive = true;
		const writes: string[] = [];
		mocks.putObject.mockImplementation((key: string) =>
			Effect.map(DrivePublicationStorage, (storage) => {
				if (!key.includes("/transcription.")) return;
				expect(state.transaction).toBeDefined();
				expect(storage).toBe(state.driveStorage);
				expect(storage).not.toBe(state.transaction);
				writes.push(key);
			}),
		);
		const result = await transcribeVideoWorkflow({
			videoId: videoRow.id,
			userId: videoRow.ownerId,
			aiGenerationEnabled: false,
			earlyFromSegments: true,
		});
		expect(result.success).toBe(true);
		expect(writes).toEqual([
			"user-456/video-123/transcription.vtt",
			"user-456/video-123/transcription.edit.v3.json",
		]);
	});

	it("transcribes straight from segment audio before any mux exists", async () => {
		const { transcribeVideoWorkflow } = await import("@/workflows/transcribe");

		const result = await transcribeVideoWorkflow({
			videoId: "video-123",
			userId: "user-456",
			aiGenerationEnabled: false,
			earlyFromSegments: true,
		});

		expect(result.success).toBe(true);
		expect(mocks.transcribe).toHaveBeenCalledTimes(1);

		const signedKeys = mocks.getInternalSignedObjectUrl.mock.calls.map(
			(call) => call[0],
		);
		expect(signedKeys).toContain("user-456/video-123/segments/audio/init.mp4");
		expect(signedKeys).toContain(
			"user-456/video-123/segments/audio/segment_001.m4s",
		);
		expect(signedKeys).toContain(
			"user-456/video-123/segments/audio/segment_002.m4s",
		);
		// never touches the video track
		expect(signedKeys.join()).not.toContain("segments/video");

		const writtenKeys = mocks.putObject.mock.calls.map((call) => call[0]);
		const tempKey = writtenKeys.find((key) => key.includes("/audio-temp-"));
		expect(tempKey).toMatch(
			/^user-456\/video-123\/audio-temp-[a-f0-9-]+\.mp3$/,
		);
		expect(mocks.deleteObject.mock.calls.map((call) => call[0])).toContain(
			tempKey,
		);
		expect(writtenKeys).toContain("user-456/video-123/transcription.vtt");
		expect(writtenKeys).toContain(
			"user-456/video-123/transcription.edit.v3.json",
		);

		// duration falls back to the manifest sum (2s + 2.5s) when the video row
		// has no duration yet (it is only set by the post-mux webhook)
		const { parseEditTranscript } = await import("@/lib/edit-transcript");
		const { decryptEditTranscriptObject } = await import(
			"@/lib/edit-transcript-storage"
		);
		const write = mocks.putObject.mock.calls.find(
			(call) => call[0] === "user-456/video-123/transcription.edit.v3.json",
		);
		const stored = parseEditTranscript(
			decryptEditTranscriptObject(
				write?.[1] as string,
				"user-456",
				"video-123",
			) ?? "",
		);
		expect(stored?.durationMs).toBe(4500);

		expect(mocks.updates).toContainEqual({ transcriptionStatus: "COMPLETE" });
		expect(mocks.updates).not.toContainEqual({ transcriptionStatus: "ERROR" });
		// the provisional live transcript is superseded by the canonical one
		expect(mocks.deleteObject.mock.calls.map((call) => call[0])).toContain(
			"user-456/video-123/transcription.live.json",
		);
	});

	it("defers back to the post-mux queue when the manifest is missing", async () => {
		mocks.getObject.mockImplementation(() => pipeValue(Option.none()));

		const { transcribeVideoWorkflow } = await import("@/workflows/transcribe");
		const result = await transcribeVideoWorkflow({
			videoId: "video-123",
			userId: "user-456",
			aiGenerationEnabled: false,
			earlyFromSegments: true,
		});

		expect(result.success).toBe(true);
		expect(result.message).toContain("deferred");
		expect(mocks.transcribe).not.toHaveBeenCalled();
		// the claim is released (PROCESSING -> null), never marked ERROR
		expect(mocks.updates).toContainEqual({ transcriptionStatus: null });
		expect(mocks.updates).not.toContainEqual({ transcriptionStatus: "ERROR" });
		expect(mocks.updates).not.toContainEqual({
			transcriptionStatus: "COMPLETE",
		});
		// and the video is re-offered to the normal (non-early) path, because
		// the post-mux queue may already have run and been rejected by the claim
		expect(mocks.startWorkflow).toHaveBeenCalledTimes(1);
		expect(mocks.startWorkflow.mock.calls[0]?.[1]).toEqual([
			{ videoId: "video-123", userId: "user-456", aiGenerationEnabled: false },
		]);
	});

	it.each([false, true])(
		"replays an already committed release only for the same source (replaced %s)",
		async (replaced) => {
			mocks.getObject.mockImplementation(() => pipeValue(Option.none()));
			state.current = {
				...videoRow,
				transcriptionStatus: null,
				source: replaced ? { type: "desktopMP4" } : videoRow.source,
			};
			const { transcribeVideoWorkflow } = await import(
				"@/workflows/transcribe"
			);
			await transcribeVideoWorkflow({
				videoId: videoRow.id,
				userId: videoRow.ownerId,
				aiGenerationEnabled: false,
				earlyFromSegments: true,
			});
			expect(mocks.updates).toEqual(
				replaced ? [] : [{ transcriptionStatus: "PROCESSING" }],
			);
			expect(mocks.startWorkflow).toHaveBeenCalledTimes(replaced ? 0 : 1);
		},
	);

	it("defers when the manifest exists but is not complete", async () => {
		mocks.getObject.mockImplementation(() =>
			pipeValue(
				Option.some(JSON.stringify({ ...manifest, is_complete: false })),
			),
		);

		const { transcribeVideoWorkflow } = await import("@/workflows/transcribe");
		const result = await transcribeVideoWorkflow({
			videoId: "video-123",
			userId: "user-456",
			aiGenerationEnabled: false,
			earlyFromSegments: true,
		});

		expect(result.message).toContain("deferred");
		expect(mocks.transcribe).not.toHaveBeenCalled();
		expect(mocks.updates).toContainEqual({ transcriptionStatus: null });
	});

	it("marks NO_AUDIO when the completed manifest has no audio track", async () => {
		mocks.getObject.mockImplementation(() =>
			pipeValue(
				Option.some(
					JSON.stringify({
						...manifest,
						audio_init_uploaded: false,
						audio_segments: [],
					}),
				),
			),
		);

		const { transcribeVideoWorkflow } = await import("@/workflows/transcribe");
		const result = await transcribeVideoWorkflow({
			videoId: "video-123",
			userId: "user-456",
			aiGenerationEnabled: false,
			earlyFromSegments: true,
		});

		expect(result.success).toBe(true);
		expect(mocks.transcribe).not.toHaveBeenCalled();
		expect(mocks.updates).toContainEqual({ transcriptionStatus: "NO_AUDIO" });
		expect(mocks.updates).not.toContainEqual({ transcriptionStatus: "ERROR" });
	});

	it("falls back to segment audio in the normal path when no muxed source exists", async () => {
		const { transcribeVideoWorkflow } = await import("@/workflows/transcribe");

		const result = await transcribeVideoWorkflow({
			videoId: "video-123",
			userId: "user-456",
			aiGenerationEnabled: false,
		});

		expect(result.success).toBe(true);
		expect(mocks.transcribe).toHaveBeenCalledTimes(1);
		const writtenKeys = mocks.putObject.mock.calls.map((call) => call[0]);
		expect(writtenKeys).toContain("user-456/video-123/transcription.vtt");
		expect(mocks.updates).toContainEqual({ transcriptionStatus: "COMPLETE" });
		expect(mocks.updates).not.toContainEqual({ transcriptionStatus: "ERROR" });
	});
});
