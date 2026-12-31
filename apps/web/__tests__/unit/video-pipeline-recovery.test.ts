import { beforeEach, describe, expect, it, vi } from "vitest";

const mockDb = vi.fn();
const mockStart = vi.fn();
const mockStartLoomImport = vi.fn();
const mockLoomImportRunState = vi.fn();
const mockTranscribeVideo = vi.fn();
const mockStartAiGeneration = vi.fn();

vi.mock("@cap/database", () => ({
	db: mockDb,
}));

vi.mock("@cap/database/schema", () => ({
	importedVideos: {
		id: "importedVideos.id",
		orgId: "importedVideos.orgId",
		source: "importedVideos.source",
		sourceId: "importedVideos.sourceId",
	},
	users: {
		id: "users.id",
		stripeSubscriptionStatus: "users.stripeSubscriptionStatus",
		thirdPartyStripeSubscriptionId: "users.thirdPartyStripeSubscriptionId",
	},
	videos: {
		id: "videos.id",
		ownerId: "videos.ownerId",
		orgId: "videos.orgId",
		bucket: "videos.bucket",
		source: "videos.source",
		metadata: "videos.metadata",
		transcriptionStatus: "videos.transcriptionStatus",
		isScreenshot: "videos.isScreenshot",
		createdAt: "videos.createdAt",
		updatedAt: "videos.updatedAt",
	},
	videoUploads: {
		videoId: "videoUploads.videoId",
		phase: "videoUploads.phase",
		processingMessage: "videoUploads.processingMessage",
		processingError: "videoUploads.processingError",
		processingProgress: "videoUploads.processingProgress",
		rawFileKey: "videoUploads.rawFileKey",
		startedAt: "videoUploads.startedAt",
		updatedAt: "videoUploads.updatedAt",
	},
}));

vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_IS_CAP: true },
}));

vi.mock("drizzle-orm", () => ({
	and: vi.fn((...conditions: unknown[]) => ({ and: conditions })),
	asc: vi.fn((value: unknown) => value),
	eq: vi.fn((left: unknown, right: unknown) => ({ left, right })),
	gte: vi.fn((left: unknown, right: unknown) => ({ left, right })),
	inArray: vi.fn((left: unknown, right: unknown) => ({ left, right })),
	isNotNull: vi.fn((value: unknown) => ({ isNotNull: value })),
	isNull: vi.fn((value: unknown) => ({ isNull: value })),
	lte: vi.fn((left: unknown, right: unknown) => ({ left, right })),
	or: vi.fn((...conditions: unknown[]) => ({ or: conditions })),
	sql: vi.fn((strings: TemplateStringsArray, ...values: unknown[]) => ({
		strings,
		values,
	})),
}));

vi.mock("workflow/api", () => ({
	start: mockStart,
}));

vi.mock("@/lib/loom-import-start", () => ({
	startLoomImportWorkflow: mockStartLoomImport,
	getLoomImportRunState: mockLoomImportRunState,
	LOOM_IMPORT_CONFIRMATION_MESSAGE: "Confirming Loom import",
	LoomImportStartError: class extends Error {
		constructor(readonly canRetry: boolean) {
			super("Loom startup failed");
		}
	},
}));

vi.mock("@/lib/transcribe", () => ({
	transcribeVideo: mockTranscribeVideo,
}));

vi.mock("@/lib/generate-ai", () => ({
	startAiGeneration: mockStartAiGeneration,
}));

vi.mock("@/workflows/process-video", () => ({
	processVideoWorkflow: vi.fn(),
}));

vi.mock("@/workflows/import-loom-video", () => ({
	importLoomVideoWorkflow: vi.fn(),
}));

vi.mock("@/workflows/finalize-desktop-recording", () => ({
	finalizeDesktopRecordingWorkflow: vi.fn(),
}));

function makeSelectChain(candidates: unknown[]) {
	const chain = {
		select: vi.fn(),
		from: vi.fn(),
		innerJoin: vi.fn(),
		leftJoin: vi.fn(),
		where: vi.fn(),
		orderBy: vi.fn(),
		limit: vi.fn(),
	};
	chain.select.mockReturnValue(chain);
	chain.from.mockReturnValue(chain);
	chain.innerJoin.mockReturnValue(chain);
	chain.leftJoin.mockReturnValue(chain);
	chain.where.mockReturnValue(chain);
	chain.orderBy.mockReturnValue(chain);
	chain.limit.mockResolvedValue(candidates);
	return chain;
}

function makeUpdateChain(affectedRows: number) {
	const chain = {
		update: vi.fn(),
		set: vi.fn(),
		where: vi.fn(),
	};
	chain.update.mockReturnValue(chain);
	chain.set.mockReturnValue(chain);
	chain.where.mockResolvedValue([{ affectedRows }]);
	return chain;
}

type Condition =
	| string
	| Condition[]
	| { [key: string]: Condition }
	| null
	| undefined;

function normalizeCondition(node: unknown): { and: Condition[] } & Condition {
	const visit = (value: unknown): Condition => {
		if (Array.isArray(value)) return value.map(visit);
		if (value && typeof value === "object") {
			if ("strings" in value)
				return `sql:${(value.strings as TemplateStringsArray).join("?")}`;
			return Object.fromEntries(
				Object.entries(value).map(([key, entry]) => [key, visit(entry)]),
			);
		}
		return value as Condition;
	};
	return visit(node) as { and: Condition[] } & Condition;
}

const now = new Date("2026-07-20T15:00:00.000Z");
const staleAt = new Date("2026-07-20T14:00:00.000Z");

beforeEach(() => {
	vi.clearAllMocks();
	mockStart.mockResolvedValue({ runId: "run-1" });
	mockStartLoomImport.mockReset().mockResolvedValue(undefined);
	mockLoomImportRunState.mockReset().mockResolvedValue("inactive");
	mockTranscribeVideo.mockResolvedValue({
		success: true,
		message: "Transcription workflow started",
	});
	mockStartAiGeneration.mockResolvedValue({
		success: true,
		message: "AI generation workflow started",
	});
});

describe("recoverStalledVideoPipeline", () => {
	it("atomically restarts recent stale media, transcription, and AI work", async () => {
		const mediaCandidate = {
			videoId: "video-media",
			userId: "user-1",
			bucketId: null,
			rawFileKey: "user-1/video-media/raw.mp4",
			loomVideoId: null,
			processingMessage: "Starting video processing...",
			sourceType: "webMP4",
			updatedAt: staleAt,
		};
		const transcriptionCandidate = {
			videoId: "video-transcription",
			userId: "user-1",
			transcriptionStatus: "PROCESSING",
			updatedAt: staleAt,
			stripeSubscriptionStatus: "active",
			thirdPartyStripeSubscriptionId: null,
		};
		const aiCandidate = {
			videoId: "video-ai",
			userId: "user-1",
			metadata: { aiGenerationStatus: "QUEUED" },
			updatedAt: staleAt,
			stripeSubscriptionStatus: "active",
			thirdPartyStripeSubscriptionId: null,
		};

		let dbCall = 0;
		mockDb.mockImplementation(() => {
			dbCall++;
			if (dbCall === 1) return makeSelectChain([mediaCandidate]);
			if (dbCall === 2) return makeSelectChain([transcriptionCandidate]);
			if (dbCall === 3) return makeSelectChain([aiCandidate]);
			return makeUpdateChain(1);
		});

		const { recoverStalledVideoPipeline } = await import(
			"@/lib/video-pipeline-recovery"
		);
		const result = await recoverStalledVideoPipeline({ now, concurrency: 1 });

		expect(mockStart).toHaveBeenCalledTimes(1);
		expect(mockTranscribeVideo).toHaveBeenCalledTimes(1);
		expect(mockStartAiGeneration).toHaveBeenCalledTimes(1);
		expect(result.media.statuses).toEqual({ started: 1 });
		expect(result.transcription.statuses).toEqual({ started: 1 });
		expect(result.ai.statuses).toEqual({ started: 1 });
	});

	it("does not start a duplicate media workflow after a lost claim", async () => {
		const mediaCandidate = {
			videoId: "video-media",
			userId: "user-1",
			bucketId: null,
			rawFileKey: "user-1/video-media/raw.mp4",
			loomVideoId: null,
			processingMessage: "Starting video processing...",
			sourceType: "webMP4",
			updatedAt: staleAt,
		};

		let dbCall = 0;
		mockDb.mockImplementation(() => {
			dbCall++;
			if (dbCall === 1) return makeSelectChain([mediaCandidate]);
			if (dbCall <= 3) return makeSelectChain([]);
			return makeUpdateChain(0);
		});

		const { recoverStalledVideoPipeline } = await import(
			"@/lib/video-pipeline-recovery"
		);
		const result = await recoverStalledVideoPipeline({ now, concurrency: 1 });

		expect(mockStart).not.toHaveBeenCalled();
		expect(result.media.statuses).toEqual({ "already-claimed": 1 });
	});

	it.each([
		"Downloading video...",
		"Queued for Loom import processing...",
		"Confirming Loom import",
	])(
		"restarts orphaned Loom jobs in the %s state through the bulk import workflow",
		async (processingMessage) => {
			const mediaCandidate = {
				videoId: "video-loom",
				userId: "user-1",
				bucketId: null,
				rawFileKey: "user-1/video-loom/raw.mp4",
				loomVideoId: "loom-video-1",
				metadata: {
					loomImportRun: {
						runId: "old-run",
						dispatch: "accepted",
						importPriority: "bulk",
					},
				},
				processingMessage,
				updatedAt: staleAt,
			};

			let dbCall = 0;
			mockDb.mockImplementation(() => {
				dbCall++;
				if (dbCall === 1) return makeSelectChain([mediaCandidate]);
				if (dbCall <= 3) return makeSelectChain([]);
				return makeUpdateChain(1);
			});

			const { recoverStalledVideoPipeline } = await import(
				"@/lib/video-pipeline-recovery"
			);
			const result = await recoverStalledVideoPipeline({ now, concurrency: 1 });
			const { inArray } = await import("drizzle-orm");

			expect(inArray).toHaveBeenCalledWith(
				"videoUploads.processingMessage",
				expect.arrayContaining([processingMessage]),
			);
			expect(mockStartLoomImport).toHaveBeenCalledWith(
				expect.objectContaining({
					videoId: "video-loom",
					loomVideoId: "loom-video-1",
					reuseExistingRawUpload: true,
					importPriority: "bulk",
				}),
			);
			expect(mockStart).not.toHaveBeenCalled();
			expect(result.media.statuses).toEqual({ started: 1 });
		},
	);

	it.each(["active", "pending", "unconfirmed", "legacy"])(
		"preserves a %s Loom attempt without starting a replacement",
		async (state) => {
			mockLoomImportRunState.mockResolvedValue(
				state === "legacy" ? "inactive" : state,
			);
			const mediaCandidate = {
				videoId: "video-loom",
				userId: "user-1",
				bucketId: null,
				rawFileKey: "user-1/video-loom/raw.mp4",
				loomVideoId: "loom-video-1",
				metadata:
					state === "legacy"
						? null
						: { loomImportRun: { runId: "old-run", dispatch: "accepted" } },
				processingMessage: "Downloading video...",
				updatedAt: staleAt,
			};
			const update = makeUpdateChain(1);
			let dbCall = 0;
			mockDb.mockImplementation(() => {
				dbCall++;
				if (dbCall === 1) return makeSelectChain([mediaCandidate]);
				if (dbCall <= 3) return makeSelectChain([]);
				return update;
			});
			const { recoverStalledVideoPipeline } = await import(
				"@/lib/video-pipeline-recovery"
			);
			const result = await recoverStalledVideoPipeline({ now, concurrency: 1 });
			expect(mockStartLoomImport).not.toHaveBeenCalled();
			expect(mockStart).not.toHaveBeenCalled();
			expect(result.media.statuses).toEqual({
				[state === "active" ? "already-claimed" : "reconciliation-required"]: 1,
			});
			if (state === "active") expect(update.set).not.toHaveBeenCalled();
		},
	);

	it.each([true, false])(
		"keeps the claimed Loom attempt safe after retryable=%s startup failure",
		async (canRetry) => {
			const { LoomImportStartError } = await import("@/lib/loom-import-start");
			mockStartLoomImport.mockRejectedValue(
				new LoomImportStartError(canRetry, new Error("startup")),
			);
			const mediaCandidate = {
				videoId: "video-loom",
				userId: "user-1",
				bucketId: null,
				rawFileKey: "user-1/video-loom/raw.mp4",
				loomVideoId: "loom-video-1",
				metadata: { loomImportRun: { runId: "old-run", dispatch: "accepted" } },
				processingMessage: "Downloading video...",
				updatedAt: staleAt,
			};
			const update = makeUpdateChain(1);
			let dbCall = 0;
			mockDb.mockImplementation(() => {
				dbCall++;
				if (dbCall === 1) return makeSelectChain([mediaCandidate]);
				if (dbCall <= 3) return makeSelectChain([]);
				return update;
			});
			const { recoverStalledVideoPipeline } = await import(
				"@/lib/video-pipeline-recovery"
			);
			const result = await recoverStalledVideoPipeline({ now, concurrency: 1 });
			expect(result.media.statuses).toEqual({
				[canRetry ? "retry-scheduled" : "reconciliation-required"]: 1,
			});
			expect(update.set).toHaveBeenLastCalledWith(
				expect.objectContaining({
					processingMessage: canRetry
						? "Processing recovery will retry automatically"
						: "Confirming Loom import",
				}),
			);
		},
	);

	it("starts eligible AI generation when legacy metadata is null", async () => {
		const aiCandidate = {
			videoId: "video-ai",
			userId: "user-1",
			metadata: null,
			updatedAt: staleAt,
			stripeSubscriptionStatus: "active",
			thirdPartyStripeSubscriptionId: null,
		};

		let dbCall = 0;
		mockDb.mockImplementation(() => {
			dbCall++;
			if (dbCall < 3) return makeSelectChain([]);
			return makeSelectChain([aiCandidate]);
		});

		const { recoverStalledVideoPipeline } = await import(
			"@/lib/video-pipeline-recovery"
		);
		const result = await recoverStalledVideoPipeline({ now, concurrency: 1 });

		expect(mockStartAiGeneration).toHaveBeenCalledWith("video-ai", "user-1");
		expect(result.ai.statuses).toEqual({ started: 1 });
	});

	it("hands pending replacements directly to the atomic claim, even for old imports", async () => {
		const chains = [
			makeSelectChain([]),
			makeSelectChain([
				{
					videoId: "replacement",
					userId: "owner",
					transcriptionStatus: null,
					adminReplacementId: "replacement",
					updatedAt: staleAt,
				},
			]),
			makeSelectChain([]),
		];
		let dbCall = 0;
		mockDb.mockImplementation(() => chains[dbCall++]);
		const { recoverStalledVideoPipeline } = await import(
			"@/lib/video-pipeline-recovery"
		);
		const result = await recoverStalledVideoPipeline({ now, concurrency: 1 });
		expect(result.transcription.statuses).toEqual({ started: 1 });
		expect(mockTranscribeVideo).toHaveBeenCalledWith(
			"replacement",
			"owner",
			expect.any(Boolean),
		);
		expect(dbCall).toBe(3);
	});

	it.each([0, 1])(
		"guards recovery of a replacement interrupted after claiming (%i affected rows)",
		async (affected) => {
			const claim = makeUpdateChain(affected);
			mockDb
				.mockReturnValueOnce(makeSelectChain([]))
				.mockReturnValueOnce(
					makeSelectChain([
						{
							videoId: "old-video",
							userId: "owner",
							adminReplacementId: "replacement",
							transcriptionStatus: "PROCESSING",
							updatedAt: staleAt,
						},
					]),
				)
				.mockReturnValueOnce(makeSelectChain([]))
				.mockReturnValueOnce(claim);
			const { recoverStalledVideoPipeline } = await import(
				"@/lib/video-pipeline-recovery"
			);
			await recoverStalledVideoPipeline({ now, concurrency: 1 });
			expect(claim.set).toHaveBeenCalledWith({
				transcriptionStatus: null,
				metadata: expect.objectContaining({
					strings: expect.arrayContaining([
						expect.stringContaining("replacementTranscriptionPending"),
						expect.stringContaining("$.adminReplacementId"),
					]),
					values: ["videos.metadata", expect.stringMatching(/^[a-f0-9-]{36}$/)],
				}),
			});
			expect(claim.where.mock.calls[0]?.[0].and).toContainEqual(
				expect.objectContaining({ values: ["videos.metadata", "replacement"] }),
			);
			expect(mockTranscribeVideo).toHaveBeenCalledTimes(affected);
		},
	);

	it("leaves an import alone while it can still be waiting its turn", async () => {
		const chains = [
			makeSelectChain([]),
			makeSelectChain([]),
			makeSelectChain([]),
		];
		let dbCall = 0;
		mockDb.mockImplementation(() => chains[dbCall++]);

		const { recoverStalledVideoPipeline } = await import(
			"@/lib/video-pipeline-recovery"
		);
		await recoverStalledVideoPipeline({ now, concurrency: 1 });

		const where = normalizeCondition(chains[1]?.where.mock.calls[0]?.[0]);
		expect(where.and).toContainEqual({
			or: [
				{
					and: [
						"sql:JSON_EXTRACT(?, '$.replacementTranscriptionPending') = true",
						{ isNull: "videos.transcriptionStatus" },
					],
				},
				{
					and: [
						{
							isNotNull:
								"sql:JSON_UNQUOTE(JSON_EXTRACT(?, '$.adminReplacementId'))",
						},
						{ left: "videos.transcriptionStatus", right: "PROCESSING" },
						{
							or: [
								"sql:JSON_EXTRACT(?, '$.transcribeOnView') IS NULL",
								{ left: "videos.updatedAt", right: {} },
							],
						},
					],
				},
				{
					and: [
						{ left: "videos.createdAt", right: {} },
						"sql:JSON_EXTRACT(?, '$.transcribeOnView') IS NULL",
						{
							or: [
								{ isNull: "videos.transcriptionStatus" },
								{ left: "videos.transcriptionStatus", right: "PROCESSING" },
							],
						},
					],
				},
				{
					and: [
						{ left: "videos.createdAt", right: {} },
						"sql:JSON_EXTRACT(?, '$.transcribeOnView') IS NOT NULL",
						{ left: "videos.transcriptionStatus", right: "PROCESSING" },
						{ left: "videos.updatedAt", right: {} },
					],
				},
			],
		});
		const { gte, lte } = await import("drizzle-orm");
		expect(lte).toHaveBeenCalledWith(
			"videos.updatedAt",
			new Date("2026-07-20T02:00:00.000Z"),
		);
		expect(gte).toHaveBeenCalledWith(
			"videos.createdAt",
			new Date("2026-07-18T03:00:00.000Z"),
		);
	});

	it("filters AI candidates by entitlement and the transcribe-on-view rule inside the query", async () => {
		const chains = [
			makeSelectChain([]),
			makeSelectChain([]),
			makeSelectChain([]),
		];
		let dbCall = 0;
		mockDb.mockImplementation(() => chains[dbCall++]);

		const { recoverStalledVideoPipeline, STALLED_AI_RECOVERY_BATCH_SIZE } =
			await import("@/lib/video-pipeline-recovery");
		await recoverStalledVideoPipeline({ now, concurrency: 1 });

		expect(chains[2]?.limit).toHaveBeenCalledWith(
			STALLED_AI_RECOVERY_BATCH_SIZE,
		);
		const aiWhere = normalizeCondition(chains[2]?.where.mock.calls[0]?.[0]);
		expect(aiWhere.and).toContainEqual({
			or: [
				{
					and: [
						{ isNull: "sql:JSON_EXTRACT(?, '$.aiGenerationStatus')" },
						"sql:JSON_EXTRACT(?, '$.transcribeOnView') IS NULL",
					],
				},
				{
					left: "sql:JSON_UNQUOTE(JSON_EXTRACT(?, '$.aiGenerationStatus'))",
					right: ["QUEUED", "PROCESSING"],
				},
			],
		});
		expect(aiWhere.and).toContainEqual({
			or: [
				"sql:COALESCE(?, '') <> ''",
				{
					left: "users.stripeSubscriptionStatus",
					right: ["active", "trialing", "complete", "paid", "past_due"],
				},
			],
		});
	});

	it("still drops ineligible rows if the database returns them", async () => {
		const freeCandidate = {
			videoId: "video-free",
			userId: "user-free",
			metadata: null,
			updatedAt: staleAt,
			stripeSubscriptionStatus: "canceled",
			thirdPartyStripeSubscriptionId: "",
		};

		let dbCall = 0;
		mockDb.mockImplementation(() => {
			dbCall++;
			if (dbCall < 3) return makeSelectChain([]);
			return makeSelectChain([freeCandidate]);
		});

		const { recoverStalledVideoPipeline } = await import(
			"@/lib/video-pipeline-recovery"
		);
		const result = await recoverStalledVideoPipeline({ now, concurrency: 1 });

		expect(mockStartAiGeneration).not.toHaveBeenCalled();
		expect(result.ai.statuses).toEqual({});
	});
});
