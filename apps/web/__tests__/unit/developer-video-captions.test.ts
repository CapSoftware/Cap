import { beforeEach, describe, expect, it, vi } from "vitest";

const context = vi.hoisted(() => ({
	fake: null as null | {
		db: unknown;
		rows: (table: object) => Record<string, unknown>[];
		seed: (
			table: object,
			row: Record<string, unknown>,
		) => Record<string, unknown>;
		reset: () => void;
	},
	ids: 0,
	start: vi.fn(),
	objects: new Map<string, string>(),
	puts: [] as { key: string; contentType: string }[],
	afterPut: null as null | (() => void),
	afterDelete: null as null | (() => void),
	failPuts: 0,
	stuckKeys: new Set<string>(),
}));

vi.mock("@cap/database", async () => {
	const schema = await import("@cap/database/schema");
	const { createFakeDatabase } = await import("./developer-transcript-fake-db");
	const fake = createFakeDatabase(
		new Map<object, () => Record<string, unknown>>([
			[
				schema.developerTranscripts,
				() => ({
					externalUserId: null,
					name: "Untitled",
					sourceUrl: null,
					videoId: null,
					resultKey: null,
					sourceBytes: null,
					durationSeconds: null,
					requestedLanguage: null,
					language: null,
					text: null,
					wordCount: null,
					reservedMicroCredits: 0,
					billedMicroCredits: 0,
					errorCode: null,
					errorMessage: null,
					metadata: null,
					runId: null,
					queuedAt: null,
					startedAt: null,
					completedAt: null,
					deletedAt: null,
				}),
			],
			[
				schema.developerVideos,
				() => ({
					name: "Untitled",
					duration: 12,
					status: "ready",
					processing: null,
					deletedAt: null,
					filesDeletedAt: null,
				}),
			],
		]),
	);
	context.fake = fake;
	return { db: () => fake.db };
});

vi.mock("@cap/database/helpers", () => ({
	nanoId: () => {
		context.ids += 1;
		return `generated-${context.ids}`;
	},
	nanoIdLength: 15,
}));

vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_IS_CAP: "true" },
	NODE_ENV: "production",
	serverEnv: () => ({ WEB_URL: "https://web.example" }),
}));

vi.mock("@/lib/infra-access", () => ({ canUseInfra: () => true }));

vi.mock("workflow/api", () => ({ start: context.start }));

vi.mock("@/workflows/developer-transcribe", () => ({
	developerTranscribeWorkflow: "developer-transcribe-workflow",
}));

vi.mock("@/lib/developer-transcript-speech", () => ({
	isSpeechConfigured: () => true,
	parseTranscriptLanguage: (value: string | null | undefined) => {
		if (!value || value === "auto") return "auto";
		return ["en", "de"].includes(value) ? value : null;
	},
}));

vi.mock("@/lib/developer-transcript-storage", () => ({
	presignDeveloperUpload: async () => "https://storage.example/upload",
	developerObjectSize: async (key: string) =>
		context.objects.get(key)?.length ?? null,
	getDeveloperObjectText: async (key: string) =>
		context.objects.get(key) ?? null,
	putDeveloperObject: async (
		key: string,
		body: string,
		contentType: string,
	) => {
		if (context.failPuts > 0) {
			context.failPuts -= 1;
			throw new Error("storage is unavailable");
		}
		context.objects.set(key, body);
		context.puts.push({ key, contentType });
		const hook = context.afterPut;
		context.afterPut = null;
		hook?.();
	},
	deleteDeveloperObjects: async (keys: string[]) => {
		for (const key of keys) {
			if (!context.stuckKeys.has(key)) context.objects.delete(key);
		}
	},
	removeDeveloperObject: async (key: string) => {
		if (context.stuckKeys.has(key))
			throw new Error("storage refused the delete");
		context.objects.delete(key);
		const hook = context.afterDelete;
		context.afterDelete = null;
		hook?.();
	},
}));

import {
	developerApps,
	developerCreditAccounts,
	developerTranscripts,
	developerVideos,
	users,
} from "@cap/database/schema";
import {
	createTranscriptFromUrl,
	createTranscriptFromVideo,
	deleteTranscript,
	deleteTranscriptObjects,
	listTranscripts,
	reconcileDeletedVideoCaptions,
} from "@/lib/developer-transcript-store";
import {
	serializeTranscript,
	toAgentDeveloperTranscript,
} from "@/lib/developer-transcripts";
import {
	captionLanguage,
	captionLanguageLabel,
	captionsFileLanguage,
	captionsFileName,
	developerVideoCaptions,
	developerVideoCaptionTracks,
	developerVideosCaptionLinks,
	findVideoForTranscript,
	syncVideoCaptions,
	videoCaptionsKey,
} from "@/lib/developer-video-captions";
import { processingState } from "../fixtures/developer-video";

const VIDEO = { id: "video-1", appId: "app-1" };
const MP4_KEY = "developer/app-1/video-1/encode-1/out-1/video.mp4";
const EN_KEY = "developer/app-1/video-1/captions/en.vtt";
const DE_KEY = "developer/app-1/video-1/captions/de.vtt";

const fake = () => {
	if (!context.fake) throw new Error("Fake database is not ready");
	return context.fake;
};

const transcripts = () => fake().rows(developerTranscripts);

const readyProcessing = () =>
	processingState({
		hls: { state: "complete", output: "out-1" },
		mp4: { state: "complete", output: "out-1" },
	});

const seedVideo = (row: Record<string, unknown> = {}) =>
	fake().seed(developerVideos, {
		id: "video-1",
		appId: "app-1",
		name: "Launch walkthrough",
		playbackId: "playback-id-0123456789ab",
		processing: readyProcessing(),
		...row,
	});

const resultFor = (text: string) =>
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
	});

let requests = 0;

const seedCompleted = (
	id: string,
	text: string,
	row: Record<string, unknown> = {},
) => {
	requests += 1;
	const resultKey = `developer/app-1/transcripts/${id}/result.json`;
	context.objects.set(resultKey, resultFor(text));
	return fake().seed(developerTranscripts, {
		id,
		appId: "app-1",
		status: "complete",
		sourceType: "video",
		videoId: "video-1",
		language: "en",
		text,
		wordCount: text.split(" ").length,
		resultKey,
		requestedAt: new Date(Date.parse("2026-11-12T10:00:00.000Z") + requests),
		completedAt: new Date("2026-11-12T10:00:00.000Z"),
		...row,
	});
};

beforeEach(() => {
	fake().reset();
	context.ids = 0;
	context.start.mockReset();
	context.start.mockResolvedValue(undefined);
	context.objects = new Map();
	context.puts = [];
	context.afterPut = null;
	context.afterDelete = null;
	context.failPuts = 0;
	context.stuckKeys = new Set();
	fake().seed(users, { id: "owner-1", email: "owner@example.com" });
	for (const id of ["app-1", "app-2"]) {
		fake().seed(developerApps, { id, ownerId: "owner-1", deletedAt: null });
		fake().seed(developerCreditAccounts, {
			id: `account-${id}`,
			appId: id,
			balanceMicroCredits: 100_000,
		});
	}
});

describe("creating a transcript from a stored video", () => {
	it("transcribes a test video twice with a test key, then refuses, and hides it from live keys", async () => {
		seedVideo({ test: true });

		const first = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			test: true,
		});
		const second = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			test: true,
		});
		const third = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			test: true,
		});
		const live = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
		});

		expect(first.ok && second.ok).toBe(true);
		expect(third).toMatchObject({
			ok: false,
			status: 429,
			code: "test_transcript_limit",
		});
		expect(live).toMatchObject({ ok: false, status: 404 });
		expect(transcripts()).toHaveLength(2);
		expect(transcripts().every((row) => row.test === true)).toBe(true);
	});

	it("queues a transcript that reads the video's stored MP4 and starts it once", async () => {
		seedVideo();

		const result = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
		});

		expect(result.ok).toBe(true);
		expect(transcripts()).toHaveLength(1);
		expect(transcripts()[0]).toMatchObject({
			id: "generated-1",
			appId: "app-1",
			status: "queued",
			sourceType: "video",
			videoId: "video-1",
			sourceUrl: null,
			s3Key: MP4_KEY,
			name: "Launch walkthrough",
		});
		expect(context.start).toHaveBeenCalledTimes(1);
		if (!result.ok) throw new Error("create failed");
		expect(serializeTranscript(result.transcript)).toMatchObject({
			source: { type: "video", url: null },
			videoId: "video-1",
		});
		expect(toAgentDeveloperTranscript(result.transcript)).toMatchObject({
			sourceType: "video",
			videoId: "video-1",
		});
	});

	it("keeps the same options as a URL transcript", async () => {
		seedVideo();

		const result = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			name: "Captions run",
			language: "de",
			userId: "user-7",
			metadata: { ticket: 42 },
		});

		expect(result.ok).toBe(true);
		expect(transcripts()[0]).toMatchObject({
			name: "Captions run",
			requestedLanguage: "de",
			externalUserId: "user-7",
			metadata: { ticket: 42 },
		});
		expect(
			await createTranscriptFromVideo("app-1", {
				videoId: "video-1",
				language: "xx",
			}),
		).toMatchObject({ ok: false, status: 400, code: "invalid_language" });
	});

	it.each([
		["uploading", null, "The video is not ready yet"],
		["processing", processingState(), "The video is not ready yet"],
		[
			"errored",
			processingState({ mp4: { state: "failed", reason: "bad file" } }),
			"The video failed to process and has no file to transcribe",
		],
		[
			"ready",
			processingState({
				hls: { state: "complete", output: "out-1" },
				mp4: { state: "failed", reason: "bad file" },
			}),
			"The video has no stored file to transcribe",
		],
	])(
		"answers 409 for a video that is %s without storing or starting anything",
		async (status, processing, message) => {
			seedVideo({ status, processing });

			const result = await createTranscriptFromVideo("app-1", {
				videoId: "video-1",
			});

			expect(result).toMatchObject({
				ok: false,
				status: 409,
				code: "video_not_ready",
				message,
			});
			expect(transcripts()).toHaveLength(0);
			expect(context.start).not.toHaveBeenCalled();
		},
	);

	it("answers 404 for another app's video", async () => {
		seedVideo({ appId: "app-2" });

		expect(
			await createTranscriptFromVideo("app-1", { videoId: "video-1" }),
		).toMatchObject({ ok: false, status: 404, code: "video_not_found" });
		expect(transcripts()).toHaveLength(0);
		expect(context.start).not.toHaveBeenCalled();
	});

	it("answers 404 for a deleted video and for one that never existed", async () => {
		seedVideo({ deletedAt: new Date("2026-11-12T09:00:00.000Z") });

		for (const videoId of ["video-1", "video-unknown"]) {
			expect(
				await createTranscriptFromVideo("app-1", { videoId }),
			).toMatchObject({ ok: false, status: 404, code: "video_not_found" });
		}
		expect(transcripts()).toHaveLength(0);
	});

	it("answers 409 for a video whose files were removed", async () => {
		seedVideo({ filesDeletedAt: new Date("2026-11-12T09:00:00.000Z") });

		expect(
			await createTranscriptFromVideo("app-1", { videoId: "video-1" }),
		).toMatchObject({ ok: false, status: 409, code: "video_not_ready" });
	});

	it("is refused at the ceiling of 20 running transcripts, and a repeat of an admitted one is not", async () => {
		seedVideo();
		for (let index = 0; index < 19; index++) {
			fake().seed(developerTranscripts, {
				id: `running-${index}`,
				appId: "app-1",
				status: "processing",
				sourceType: "upload",
			});
		}

		const admitted = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			idempotencyKey: "video-key-01",
		});
		const refused = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
		});
		const repeated = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			idempotencyKey: "video-key-01",
		});

		expect(admitted.ok).toBe(true);
		expect(refused).toMatchObject({
			ok: false,
			status: 429,
			code: "too_many_transcripts",
		});
		expect(repeated.ok).toBe(true);
		expect(context.start).toHaveBeenCalledTimes(1);
	});

	it("refuses an empty or oversized video id", async () => {
		for (const videoId of ["", "   ", "v".repeat(65)]) {
			expect(
				await createTranscriptFromVideo("app-1", { videoId }),
			).toMatchObject({ ok: false, status: 400, code: "invalid_video_id" });
		}
	});

	it("answers 402 below the minimum balance", async () => {
		seedVideo();
		const account = fake().rows(developerCreditAccounts)[0];
		if (account) account.balanceMicroCredits = 999;

		expect(
			await createTranscriptFromVideo("app-1", { videoId: "video-1" }),
		).toMatchObject({ ok: false, status: 402, code: "insufficient_credits" });
		expect(transcripts()).toHaveLength(0);
	});

	it("lists a video transcript with its video id", async () => {
		seedVideo();
		await createTranscriptFromVideo("app-1", { videoId: "video-1" });

		const listed = await listTranscripts("app-1", { limit: 10 });

		expect(listed.transcripts.map((row) => serializeTranscript(row))).toEqual([
			expect.objectContaining({
				videoId: "video-1",
				source: { type: "video", url: null },
			}),
		]);
	});
});

describe("repeating a video transcript with an Idempotency-Key", () => {
	const KEY = "captions-key-1";

	it("returns the same transcript and starts it once", async () => {
		seedVideo();
		const first = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			idempotencyKey: KEY,
		});
		const second = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			idempotencyKey: KEY,
		});

		expect(first.ok && second.ok).toBe(true);
		if (!first.ok || !second.ok) throw new Error("create failed");
		expect(second.transcript.id).toBe(first.transcript.id);
		expect(transcripts()).toHaveLength(1);
		expect(context.start).toHaveBeenCalledTimes(1);
	});

	it("refuses the key for a different video and names the field", async () => {
		seedVideo();
		seedVideo({ id: "video-2" });
		await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			idempotencyKey: KEY,
		});

		expect(
			await createTranscriptFromVideo("app-1", {
				videoId: "video-2",
				idempotencyKey: KEY,
			}),
		).toMatchObject({
			ok: false,
			status: 409,
			code: "idempotency_conflict",
			message: "Idempotency key was already used with a different videoId",
		});
		expect(transcripts()).toHaveLength(1);
	});

	it.each([
		["name", { name: "Other" }],
		["language", { language: "de" }],
		["userId", { userId: "user-9" }],
		["metadata", { metadata: { a: 1 } }],
	])("refuses the key with a different %s", async (field, change) => {
		seedVideo();
		await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			idempotencyKey: KEY,
		});

		expect(
			await createTranscriptFromVideo("app-1", {
				videoId: "video-1",
				idempotencyKey: KEY,
				...change,
			}),
		).toMatchObject({
			ok: false,
			status: 409,
			message: `Idempotency key was already used with a different ${field}`,
		});
	});

	it("refuses a key that was used for a URL transcript, and the reverse", async () => {
		seedVideo();
		const guards = { isBlocked: async () => false };
		await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			idempotencyKey: KEY,
		});
		await createTranscriptFromUrl(
			"app-1",
			{ url: "https://media.example.com/a.mp3", idempotencyKey: "url-key-01" },
			guards,
		);

		expect(
			await createTranscriptFromUrl(
				"app-1",
				{ url: "https://media.example.com/a.mp3", idempotencyKey: KEY },
				guards,
			),
		).toMatchObject({ ok: false, status: 409, code: "idempotency_conflict" });
		expect(
			await createTranscriptFromVideo("app-1", {
				videoId: "video-1",
				idempotencyKey: "url-key-01",
			}),
		).toMatchObject({ ok: false, status: 409, code: "idempotency_conflict" });
		expect(transcripts()).toHaveLength(2);
	});

	it("still returns the transcript after the video was renamed or deleted", async () => {
		const video = seedVideo();
		const first = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			idempotencyKey: KEY,
		});
		video.name = "Renamed";
		video.deletedAt = new Date("2026-11-12T09:00:00.000Z");

		const second = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			idempotencyKey: KEY,
		});

		if (!first.ok || !second.ok) throw new Error("create failed");
		expect(second.transcript.id).toBe(first.transcript.id);
	});
});

describe("the user of a transcript made from a video", () => {
	const KEY = "user-key-01";

	it("takes the video's userId when the request sends none", async () => {
		seedVideo({ externalUserId: "user-7" });

		const result = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
		});

		if (!result.ok) throw new Error("create failed");
		expect(transcripts()[0]?.externalUserId).toBe("user-7");
		expect(serializeTranscript(result.transcript)).toMatchObject({
			userId: "user-7",
		});
		expect(
			(await listTranscripts("app-1", { limit: 10, userId: "user-7" }))
				.transcripts,
		).toHaveLength(1);
	});

	it("keeps a userId the request sends over the video's", async () => {
		seedVideo({ externalUserId: "user-7" });

		await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			userId: "user-9",
		});

		expect(transcripts()[0]?.externalUserId).toBe("user-9");
	});

	it("stores no user for a video without one", async () => {
		seedVideo({ externalUserId: null });

		await createTranscriptFromVideo("app-1", { videoId: "video-1" });

		expect(transcripts()[0]?.externalUserId).toBeNull();
	});

	it("replays a retry that leaves userId out, or sends the video's", async () => {
		seedVideo({ externalUserId: "user-7" });
		const first = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			idempotencyKey: KEY,
		});
		const omitted = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			idempotencyKey: KEY,
		});
		const explicit = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			idempotencyKey: KEY,
			userId: "user-7",
		});

		if (!first.ok || !omitted.ok || !explicit.ok) {
			throw new Error("create failed");
		}
		expect(omitted.transcript.id).toBe(first.transcript.id);
		expect(explicit.transcript.id).toBe(first.transcript.id);
		expect(transcripts()).toHaveLength(1);
		expect(context.start).toHaveBeenCalledTimes(1);
	});

	it("replays a retry without userId of a request that sent the video's userId", async () => {
		seedVideo({ externalUserId: "user-7" });
		const first = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			idempotencyKey: KEY,
			userId: "user-7",
		});
		const retry = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			idempotencyKey: KEY,
		});

		if (!first.ok || !retry.ok) throw new Error("create failed");
		expect(retry.transcript.id).toBe(first.transcript.id);
	});

	it("still replays a retry without userId after the video was deleted", async () => {
		const video = seedVideo({ externalUserId: "user-7" });
		const first = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			idempotencyKey: KEY,
		});
		video.deletedAt = new Date("2026-11-12T09:00:00.000Z");

		const retry = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			idempotencyKey: KEY,
		});

		if (!first.ok || !retry.ok) throw new Error("create failed");
		expect(retry.transcript.id).toBe(first.transcript.id);
	});

	it("replays a retry without userId of a transcript stored before userIds were inherited", async () => {
		seedVideo({ externalUserId: "user-7" });
		const first = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			idempotencyKey: KEY,
		});
		const row = transcripts()[0];
		if (row) row.externalUserId = null;

		const retry = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			idempotencyKey: KEY,
		});

		if (!first.ok || !retry.ok) throw new Error("create failed");
		expect(retry.transcript.id).toBe(first.transcript.id);
	});

	it("refuses a retry without userId when the first request sent a different one", async () => {
		seedVideo({ externalUserId: "user-7" });
		await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			idempotencyKey: KEY,
			userId: "user-9",
		});

		expect(
			await createTranscriptFromVideo("app-1", {
				videoId: "video-1",
				idempotencyKey: KEY,
			}),
		).toMatchObject({
			ok: false,
			status: 409,
			message: "Idempotency key was already used with a different userId",
		});
	});

	it("refuses a retry with another userId than the inherited one", async () => {
		seedVideo({ externalUserId: "user-7" });
		await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			idempotencyKey: KEY,
		});

		expect(
			await createTranscriptFromVideo("app-1", {
				videoId: "video-1",
				idempotencyKey: KEY,
				userId: "user-9",
			}),
		).toMatchObject({
			ok: false,
			status: 409,
			message: "Idempotency key was already used with a different userId",
		});
	});
});

describe("finding the stored file of a video", () => {
	it("returns the MP4 of the finished encode and the known duration", async () => {
		seedVideo({ duration: 95.5 });

		expect(await findVideoForTranscript("app-1", "video-1")).toEqual({
			state: "ok",
			name: "Launch walkthrough",
			externalUserId: null,
			sourceKey: MP4_KEY,
			durationSeconds: 95.5,
		});
	});

	it("reports no duration when the video has none", async () => {
		seedVideo({ duration: null });

		expect(await findVideoForTranscript("app-1", "video-1")).toMatchObject({
			state: "ok",
			durationSeconds: null,
		});
	});
});

describe("caption files for the playback side", () => {
	it("returns nothing for a video with no transcripts", async () => {
		expect(await developerVideoCaptions(VIDEO)).toEqual([]);
	});

	it("returns one caption file for one completed transcript", async () => {
		seedCompleted("tr-1", "hello there");

		expect(await developerVideoCaptions(VIDEO)).toEqual([
			{ language: "en", label: "English", key: EN_KEY },
		]);
	});

	it("returns one file per language, ordered by label", async () => {
		seedCompleted("tr-1", "hello there");
		seedCompleted("tr-2", "hallo zusammen", { language: "de" });

		expect(await developerVideoCaptions(VIDEO)).toEqual([
			{ language: "en", label: "English", key: EN_KEY },
			{ language: "de", label: "German", key: DE_KEY },
		]);
	});

	it("returns one entry for a language however many transcripts it has", async () => {
		seedCompleted("tr-old", "older words");
		seedCompleted("tr-new", "newer words");
		seedCompleted("tr-newest", "newest words");

		expect(await developerVideoCaptions(VIDEO)).toEqual([
			{ language: "en", label: "English", key: EN_KEY },
		]);
	});

	it("leaves out transcripts that are not finished, failed, deleted, silent or for another video or app", async () => {
		seedCompleted("tr-queued", "a b", { status: "queued", language: "de" });
		seedCompleted("tr-failed", "a b", { status: "error", language: "fr" });
		seedCompleted("tr-deleted", "a b", {
			language: "es",
			deletedAt: new Date("2026-11-12T11:00:00.000Z"),
		});
		seedCompleted("tr-silent", "", { language: "it", wordCount: 0 });
		seedCompleted("tr-other-video", "a b", {
			language: "nl",
			videoId: "video-2",
		});
		seedCompleted("tr-other-app", "a b", { language: "pl", appId: "app-2" });
		seedCompleted("tr-not-video", "a b", { language: "ja", videoId: null });

		expect(await developerVideoCaptions(VIDEO)).toEqual([]);
	});

	it("labels a language it has no name for and one that was not reported", async () => {
		expect(captionLanguageLabel("sv")).toBe("Swedish");
		expect(captionLanguageLabel("und")).toBe("Captions");
		expect(captionLanguage(null)).toBe("und");
		expect(captionLanguage("../../etc")).toBe("und");
		expect(captionLanguage("EN")).toBe("en");
		expect(videoCaptionsKey(VIDEO, "../x")).toBe(
			"developer/app-1/video-1/captions/und.vtt",
		);
		seedCompleted("tr-1", "hello there", { language: null });
		expect(await developerVideoCaptions(VIDEO)).toEqual([
			{
				language: "und",
				label: "Captions",
				key: "developer/app-1/video-1/captions/und.vtt",
			},
		]);
	});
});

describe("listing a caption track only once its file is in storage", () => {
	const PLAYABLE = { ...VIDEO, playbackId: "playback-1" };
	const fresh = (id: string, row: Record<string, unknown> = {}) =>
		seedCompleted(id, "fresh words here", {
			completedAt: new Date(),
			updatedAt: new Date("2026-11-13T10:00:00.000Z"),
			...row,
		});
	const listedEverywhere = async () => ({
		player: (await developerVideoCaptionTracks(PLAYABLE)).map(
			(track) => track.language,
		),
		api: (
			(await developerVideosCaptionLinks("app-1", [PLAYABLE])).get("video-1") ??
			[]
		).map((link) => link.language),
		console: (await developerVideoCaptions(VIDEO)).map(
			(caption) => caption.language,
		),
	});

	it("leaves out a just-completed transcript until its file is written, then lists it", async () => {
		seedVideo();
		fresh("t-fresh");

		expect(await listedEverywhere()).toEqual({
			player: [],
			api: [],
			console: [],
		});

		await syncVideoCaptions({
			appId: "app-1",
			videoId: "video-1",
			language: "en",
		});

		expect(context.objects.has(EN_KEY)).toBe(true);
		expect(await listedEverywhere()).toEqual({
			player: ["en"],
			api: ["en"],
			console: ["en"],
		});
	});

	it("records the write only after storage took the file", async () => {
		seedVideo();
		fresh("t-fresh");
		let recordedAtPut: unknown = "not called";
		context.afterPut = () => {
			recordedAtPut = transcripts()[0]?.metadata ?? null;
		};

		await syncVideoCaptions({
			appId: "app-1",
			videoId: "video-1",
			language: "en",
		});

		expect(recordedAtPut).toBeNull();
		expect(transcripts()[0]?.metadata).toMatchObject({
			__capCaptionsWritten: { metadataWasNull: true },
		});
	});

	it("keeps a track out when the upload fails", async () => {
		seedVideo();
		fresh("t-fresh");
		context.failPuts = 1;

		await expect(
			syncVideoCaptions({ appId: "app-1", videoId: "video-1", language: "en" }),
		).rejects.toThrow("storage is unavailable");

		expect(context.objects.has(EN_KEY)).toBe(false);
		expect(await listedEverywhere()).toEqual({
			player: [],
			api: [],
			console: [],
		});
	});

	it("still lists a transcript that completed before writes were recorded", async () => {
		seedVideo();
		seedCompleted("t-old", "older words here", {
			completedAt: new Date(Date.now() - 11 * 60 * 1000),
		});

		expect((await listedEverywhere()).api).toEqual(["en"]);
	});

	it("hides the record from the client and keeps metadata and updatedAt as they were", async () => {
		seedVideo();
		const withNone = fresh("t-none", { metadata: null });
		const withSome = fresh("t-some", {
			language: "de",
			metadata: { ticket: 42 },
		});
		const before = {
			none: serializeTranscript(withNone as never),
			some: serializeTranscript(withSome as never),
		};

		for (const language of ["en", "de"]) {
			await syncVideoCaptions({ appId: "app-1", videoId: "video-1", language });
		}

		const rows = transcripts();
		const none = rows.find((row) => row.id === "t-none");
		const some = rows.find((row) => row.id === "t-some");
		expect(none?.metadata).toMatchObject({
			__capCaptionsWritten: { metadataWasNull: true },
		});
		expect(some?.metadata).toMatchObject({
			ticket: 42,
			__capCaptionsWritten: { metadataWasNull: false },
		});
		expect(serializeTranscript(none as never)).toEqual(before.none);
		expect(serializeTranscript(some as never)).toEqual(before.some);
	});
});

describe("Cap's caption record in a transcript's metadata", () => {
	it("cannot be set by a client", async () => {
		const created = await createTranscriptFromUrl(
			"app-1",
			{
				url: "https://media.example.com/a.mp3",
				metadata: { ticket: 1, __capCaptionsWritten: { at: "x" } },
			},
			{ isBlocked: async () => false },
		);

		expect(created.ok).toBe(true);
		expect(transcripts()[0]?.metadata).toEqual({ ticket: 1 });
	});

	it("does not turn a repeat of the same request into a conflict", async () => {
		seedVideo();
		const first = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			idempotencyKey: "captions-meta-01",
			metadata: { ticket: 7 },
		});
		if (!first.ok) throw new Error("create failed");
		const row = transcripts()[0];
		if (!row) throw new Error("missing row");
		row.metadata = {
			ticket: 7,
			__capCaptionsWritten: {
				at: "2026-11-13T10:00:00.000Z",
				metadataWasNull: false,
			},
		};

		const repeat = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
			idempotencyKey: "captions-meta-01",
			metadata: { ticket: 7 },
		});

		expect(repeat.ok).toBe(true);
	});
});

describe("caption tracks for the hosted player", () => {
	const PLAYBACK = "https://web.example/api/developer/playback/playback-1";
	const PLAYABLE = { ...VIDEO, playbackId: "playback-1" };

	it("lists nothing for a video without captions", async () => {
		expect(await developerVideoCaptionTracks(PLAYABLE)).toEqual([]);
	});

	it("points each language at its file on the playback route", async () => {
		seedCompleted("tr-1", "hello there");
		seedCompleted("tr-2", "hallo zusammen", { language: "de" });
		seedCompleted("tr-3", "olá a todos", { language: "pt_BR" });

		const tracks = await developerVideoCaptionTracks(PLAYABLE);

		expect(tracks).toHaveLength(3);
		expect(tracks).toContainEqual({
			language: "en",
			label: "English",
			url: `${PLAYBACK}/captions-en.vtt`,
		});
		expect(tracks).toContainEqual({
			language: "de",
			label: "German",
			url: `${PLAYBACK}/captions-de.vtt`,
		});
		expect(tracks.find((track) => track.language === "pt-br")?.url).toBe(
			`${PLAYBACK}/captions-pt-br.vtt`,
		);
	});

	it("never hands out a storage key or a storage URL", async () => {
		seedCompleted("tr-1", "hello there");

		const [track] = await developerVideoCaptionTracks(PLAYABLE);

		expect(track).not.toHaveProperty("key");
		expect(track?.url.startsWith(`${PLAYBACK}/`)).toBe(true);
		expect(track?.url).not.toContain("developer/app-1");
	});

	it("lists nothing for a video with no playback id", async () => {
		seedCompleted("tr-1", "hello there");

		expect(
			await developerVideoCaptionTracks({ ...VIDEO, playbackId: null }),
		).toEqual([]);
	});

	it("leaves the video playing without captions when the lookup fails", async () => {
		const error = vi
			.spyOn(console, "error")
			.mockImplementation(() => undefined);
		const broken = { ...PLAYABLE };
		Object.defineProperty(broken, "appId", {
			get: () => {
				throw new Error("database down");
			},
		});

		expect(await developerVideoCaptionTracks(broken)).toEqual([]);
		expect(error).toHaveBeenCalled();
		error.mockRestore();
	});

	it("names a file by language and reads the language back", () => {
		expect(captionsFileName("en")).toBe("captions-en.vtt");
		expect(captionsFileName("PT_br")).toBe("captions-pt-br.vtt");
		expect(captionsFileName("../../x")).toBe("captions-und.vtt");
		expect(captionsFileLanguage("captions-en.vtt")).toBe("en");
		expect(captionsFileLanguage("captions-pt-br.vtt")).toBe("pt-br");
		expect(captionsFileLanguage("captions-und.vtt")).toBe("und");
		for (const file of [
			"captions-EN.vtt",
			"captions-.vtt",
			"en.vtt",
			"captions-en.m3u8",
			"master.m3u8",
			"video.mp4",
		]) {
			expect(captionsFileLanguage(file)).toBeNull();
		}
	});
});

describe("the caption file of a video", () => {
	const sync = (language: string | null = "en") =>
		syncVideoCaptions({ appId: "app-1", videoId: "video-1", language });

	it("is written as WebVTT from the transcript's word timings", async () => {
		seedVideo();
		seedCompleted("tr-1", "hello there");

		expect(await sync()).toEqual({ state: "written", transcriptId: "tr-1" });
		expect(context.objects.get(EN_KEY)).toBe(
			"WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nhello there\n",
		);
		expect(context.puts).toEqual([
			{ key: EN_KEY, contentType: "text/vtt; charset=utf-8" },
		]);
	});

	it("is replaced by a newer transcript for the same video and language", async () => {
		seedVideo();
		seedCompleted("tr-old", "older words");
		await sync();
		expect(context.objects.get(EN_KEY)).toContain("older words");

		seedCompleted("tr-new", "newer words");
		expect(await sync()).toEqual({ state: "written", transcriptId: "tr-new" });
		expect(context.objects.get(EN_KEY)).toContain("newer words");
		expect(context.objects.get(EN_KEY)).not.toContain("older words");
	});

	it("is not replaced by an older transcript that finishes late", async () => {
		seedVideo();
		const old = seedCompleted("tr-old", "older words", {
			status: "processing",
		});
		seedCompleted("tr-new", "newer words");
		await sync();
		old.status = "complete";

		expect(await sync()).toEqual({ state: "written", transcriptId: "tr-new" });
		expect(context.objects.get(EN_KEY)).toContain("newer words");
	});

	it("treats a stored code with a region as one language in the list and the file", async () => {
		seedVideo();
		seedCompleted("tr-old", "older words", { language: "en_us" });
		seedCompleted("tr-new", "newer words", { language: "en-US" });
		const key = "developer/app-1/video-1/captions/en-us.vtt";

		expect(await sync("en_us")).toEqual({
			state: "written",
			transcriptId: "tr-new",
		});
		expect(context.objects.get(key)).toContain("newer words");
		expect(await developerVideoCaptions(VIDEO)).toEqual([
			{ language: "en-us", label: "American English", key },
		]);

		await deleteTranscript("app-1", "tr-new");
		expect(context.objects.get(key)).toContain("older words");
		await deleteTranscript("app-1", "tr-old");
		expect(context.objects.has(key)).toBe(false);
	});

	it("writes a file for a transcript whose language was not reported", async () => {
		seedVideo();
		seedCompleted("tr-1", "hello there", { language: null });
		seedCompleted("tr-en", "english words");

		expect(await sync(null)).toEqual({
			state: "written",
			transcriptId: "tr-1",
		});
		expect(
			context.objects.get("developer/app-1/video-1/captions/und.vtt"),
		).toContain("hello there");
		expect(context.objects.has(EN_KEY)).toBe(false);
	});

	it("leaves another language's file alone", async () => {
		seedVideo();
		seedCompleted("tr-en", "hello there");
		seedCompleted("tr-de", "hallo zusammen", { language: "de" });
		await sync("en");
		await sync("de");

		expect(context.objects.get(EN_KEY)).toContain("hello there");
		expect(context.objects.get(DE_KEY)).toContain("hallo zusammen");
	});

	it("ends with the newest transcript when another one completes during the write", async () => {
		seedVideo();
		seedCompleted("tr-old", "older words");
		context.afterPut = () => {
			seedCompleted("tr-new", "newer words");
		};

		expect(await sync()).toEqual({ state: "written", transcriptId: "tr-new" });
		expect(context.objects.get(EN_KEY)).toContain("newer words");
	});

	it("is not written for a transcript with no speech", async () => {
		seedVideo();
		seedCompleted("tr-1", "", { wordCount: 0 });

		expect(await sync()).toEqual({ state: "removed" });
		expect(context.objects.has(EN_KEY)).toBe(false);
		expect(context.puts).toHaveLength(0);
	});

	it("is not written once the video is deleted", async () => {
		seedVideo({ deletedAt: new Date("2026-11-12T09:00:00.000Z") });
		seedCompleted("tr-1", "hello there");

		expect(await sync()).toEqual({ state: "removed" });
		expect(context.objects.has(EN_KEY)).toBe(false);
	});

	it("is removed when its transcript is deleted", async () => {
		seedVideo();
		seedCompleted("tr-1", "hello there");
		await sync();
		expect(context.objects.has(EN_KEY)).toBe(true);

		expect(await deleteTranscript("app-1", "tr-1")).toEqual({ ok: true });

		expect(context.objects.has(EN_KEY)).toBe(false);
		expect(await developerVideoCaptions(VIDEO)).toEqual([]);
	});

	it("falls back to the transcript before it when the newest one is deleted", async () => {
		seedVideo();
		seedCompleted("tr-old", "older words");
		seedCompleted("tr-new", "newer words");
		await sync();

		await deleteTranscript("app-1", "tr-new");

		expect(context.objects.get(EN_KEY)).toContain("older words");
		expect(await developerVideoCaptions(VIDEO)).toEqual([
			{ language: "en", label: "English", key: EN_KEY },
		]);
	});

	it("keeps the file when an older transcript of the same language is deleted", async () => {
		seedVideo();
		seedCompleted("tr-old", "older words");
		seedCompleted("tr-new", "newer words");
		await sync();

		await deleteTranscript("app-1", "tr-old");

		expect(context.objects.get(EN_KEY)).toContain("newer words");
	});

	it("never deletes the video's own file when a video transcript is deleted", async () => {
		seedVideo();
		context.objects.set(MP4_KEY, "mp4-bytes");
		const created = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
		});
		if (!created.ok) throw new Error("create failed");

		await deleteTranscript("app-1", created.transcript.id);

		expect(context.objects.get(MP4_KEY)).toBe("mp4-bytes");
	});

	it("keeps a file another transcript wrote while the last one was being removed", async () => {
		seedVideo();
		seedCompleted("tr-old", "older words");
		await sync();
		const old = transcripts().find((row) => row.id === "tr-old");
		if (old) old.deletedAt = new Date("2026-11-12T11:00:00.000Z");
		context.afterDelete = () => {
			seedCompleted("tr-new", "newer words");
			context.objects.set(EN_KEY, "WEBVTT\n\nwritten by the other run\n");
		};

		expect(await sync()).toEqual({ state: "written", transcriptId: "tr-new" });
		expect(context.objects.get(EN_KEY)).toContain("newer words");
	});

	it("fails when the file cannot be removed, so deleted words are never left behind silently", async () => {
		seedVideo();
		seedCompleted("tr-1", "hello there");
		await sync();
		context.stuckKeys.add(EN_KEY);

		await expect(deleteTranscript("app-1", "tr-1")).rejects.toThrow(
			"storage refused the delete",
		);
		context.stuckKeys.delete(EN_KEY);
		expect(await deleteTranscript("app-1", "tr-1")).toEqual({ ok: true });
		expect(context.objects.has(EN_KEY)).toBe(false);
	});

	it("finishes the caption cleanup when a failed delete is sent again", async () => {
		seedVideo();
		seedCompleted("tr-old", "older words");
		seedCompleted("tr-new", "newer words");
		await sync();
		context.failPuts = 1;

		await expect(deleteTranscript("app-1", "tr-new")).rejects.toThrow(
			"storage is unavailable",
		);
		expect(context.objects.get(EN_KEY)).toContain("newer words");

		expect(await deleteTranscript("app-1", "tr-new")).toEqual({ ok: true });
		expect(context.objects.get(EN_KEY)).toContain("older words");
		expect(context.objects.get(EN_KEY)).not.toContain("newer words");
	});

	it("answers not found without touching captions for a transcript that never existed", async () => {
		seedVideo();
		seedCompleted("tr-1", "hello there");
		await sync();
		context.puts = [];

		expect(await deleteTranscript("app-1", "tr-unknown")).toMatchObject({
			ok: false,
			status: 404,
		});
		expect(context.puts).toHaveLength(0);
		expect(context.objects.get(EN_KEY)).toContain("hello there");
	});

	it("updates the captions when a transcript is deleted outside the store, as the agent API does", async () => {
		seedVideo();
		seedCompleted("tr-old", "older words");
		const newest = seedCompleted("tr-new", "newer words");
		await sync();

		newest.deletedAt = new Date("2026-11-12T11:00:00.000Z");
		newest.text = null;
		await deleteTranscriptObjects("app-1", "tr-new");

		expect(context.objects.get(EN_KEY)).toContain("older words");

		const old = transcripts().find((row) => row.id === "tr-old");
		if (old) old.deletedAt = new Date("2026-11-12T11:05:00.000Z");
		await deleteTranscriptObjects("app-1", "tr-old");

		expect(context.objects.has(EN_KEY)).toBe(false);
	});

	it("removes the captions of a transcript that completed between the delete's read and its update", async () => {
		seedVideo();
		const row = seedCompleted("tr-1", "hello there", {
			status: "processing",
			language: null,
			wordCount: null,
			text: null,
		});
		const database = fake().db as {
			update: (table: object) => unknown;
		};
		const update = database.update;
		let completed = false;
		database.update = (table: object) => {
			if (!completed) {
				completed = true;
				row.status = "complete";
				row.language = "en";
				row.wordCount = 2;
				context.objects.set(EN_KEY, "WEBVTT\n\nwritten at completion\n");
			}
			return update(table);
		};

		try {
			expect(await deleteTranscript("app-1", "tr-1")).toEqual({ ok: true });
		} finally {
			database.update = update;
		}

		expect(completed).toBe(true);
		expect(context.objects.has(EN_KEY)).toBe(false);
		expect(await developerVideoCaptions(VIDEO)).toEqual([]);
	});

	it("is repaired by the hourly cleanup when a delete failed and was never sent again", async () => {
		seedVideo();
		seedCompleted("tr-old", "older words");
		seedCompleted("tr-new", "newer words");
		await sync();
		context.failPuts = 1;
		await expect(deleteTranscript("app-1", "tr-new")).rejects.toThrow();
		expect(context.objects.get(EN_KEY)).toContain("newer words");

		const deleted = transcripts().find((row) => row.id === "tr-new");
		expect(
			await reconcileDeletedVideoCaptions(deleted?.updatedAt as Date),
		).toEqual({ synced: 1, failed: 0, finished: true });
		expect(context.objects.get(EN_KEY)).toContain("older words");
	});

	it("only revisits video transcripts deleted in the last three hours", async () => {
		seedVideo();
		const now = new Date("2026-11-12T12:00:00.000Z");
		seedCompleted("tr-recent", "recent words", {
			deletedAt: new Date("2026-11-12T11:00:00.000Z"),
			updatedAt: new Date("2026-11-12T11:00:00.000Z"),
		});
		seedCompleted("tr-old", "old words", {
			language: "de",
			deletedAt: new Date("2026-11-12T08:00:00.000Z"),
			updatedAt: new Date("2026-11-12T08:00:00.000Z"),
		});
		seedCompleted("tr-live", "live words", {
			language: "fr",
			updatedAt: new Date("2026-11-12T11:30:00.000Z"),
		});
		seedCompleted("tr-not-video", "other words", {
			language: "es",
			videoId: null,
			deletedAt: new Date("2026-11-12T11:00:00.000Z"),
			updatedAt: new Date("2026-11-12T11:00:00.000Z"),
		});
		context.objects.set(EN_KEY, "WEBVTT\n\nstale\n");
		context.objects.set(DE_KEY, "WEBVTT\n\nstale\n");

		expect(await reconcileDeletedVideoCaptions(now)).toEqual({
			synced: 1,
			failed: 0,
			finished: true,
		});
		expect(context.objects.has(EN_KEY)).toBe(false);
		expect(context.objects.has(DE_KEY)).toBe(true);
	});

	it("keeps going when one video cannot be repaired", async () => {
		seedVideo();
		seedVideo({ id: "video-2" });
		seedCompleted("tr-1", "hello there", { deletedAt: new Date() });
		seedCompleted("tr-2", "other video", {
			videoId: "video-2",
			deletedAt: new Date(),
		});
		context.stuckKeys.add(EN_KEY);
		const latest = transcripts().find((row) => row.id === "tr-2");

		expect(
			await reconcileDeletedVideoCaptions(latest?.updatedAt as Date),
		).toEqual({ synced: 1, failed: 1, finished: true });
	});

	it("uses the transcript requested last, even when both were created in the same second", async () => {
		seedVideo();
		const second = new Date("2026-11-12T10:00:00.000Z");
		seedCompleted("tr-z-first", "first words", {
			createdAt: second,
			requestedAt: new Date("2026-11-12T10:00:00.100Z"),
		});
		seedCompleted("tr-a-second", "second words", {
			createdAt: second,
			requestedAt: new Date("2026-11-12T10:00:00.900Z"),
		});

		expect(await sync()).toEqual({
			state: "written",
			transcriptId: "tr-a-second",
		});
	});

	it("records when a video transcript was requested, to the millisecond", async () => {
		seedVideo();
		const before = Date.now();
		const created = await createTranscriptFromVideo("app-1", {
			videoId: "video-1",
		});
		if (!created.ok) throw new Error("create failed");
		const requestedAt = transcripts().find(
			(row) => row.id === created.transcript.id,
		)?.requestedAt as Date;

		expect(requestedAt).toBeInstanceOf(Date);
		expect(requestedAt.getTime()).toBeGreaterThanOrEqual(before);
		expect(requestedAt.getTime()).toBeLessThanOrEqual(Date.now());
	});

	it("walks past the first page and repairs every group deleted in the window", async () => {
		const base = Date.parse("2026-11-12T11:00:00.000Z");
		for (let index = 0; index < 450; index++) {
			seedVideo({ id: `video-${index}` });
			const resultKey = `developer/app-1/transcripts/tr-${index}/result.json`;
			context.objects.set(resultKey, resultFor("gone words"));
			fake().seed(developerTranscripts, {
				id: `tr-${index}`,
				appId: "app-1",
				status: "complete",
				sourceType: "video",
				videoId: `video-${index}`,
				language: "en",
				wordCount: 2,
				resultKey,
				deletedAt: new Date(base),
				updatedAt: new Date(base + Math.floor(index / 3) * 1000),
			});
			context.objects.set(
				`developer/app-1/video-${index}/captions/en.vtt`,
				"WEBVTT\n\nstale\n",
			);
		}

		expect(
			await reconcileDeletedVideoCaptions(new Date(base + 600_000)),
		).toEqual({ synced: 450, failed: 0, finished: true });
		expect(
			[...context.objects.keys()].filter((key) => key.endsWith(".vtt")),
		).toEqual([]);
	});

	it("repairs each video and language once per run however many of its transcripts were deleted", async () => {
		seedVideo();
		for (const id of ["tr-1", "tr-2", "tr-3"]) {
			seedCompleted(id, "gone words", { deletedAt: new Date() });
		}
		context.puts = [];
		const latest = transcripts().find((row) => row.id === "tr-3");

		expect(
			await reconcileDeletedVideoCaptions(latest?.updatedAt as Date),
		).toEqual({ synced: 1, failed: 0, finished: true });
	});

	it("stops at its time budget and says it did not finish", async () => {
		seedVideo();
		seedCompleted("tr-1", "gone words", { deletedAt: new Date() });
		const latest = transcripts().find((row) => row.id === "tr-1");

		expect(
			await reconcileDeletedVideoCaptions(latest?.updatedAt as Date, 0),
		).toEqual({ synced: 0, failed: 0, finished: false });
	});
});
