import { Effect } from "effect";
import { beforeEach, describe, expect, it, vi } from "vitest";

const tables = vi.hoisted(() => ({
	videos: { id: "videos.id" },
	videoUploads: { videoId: "videoUploads.videoId" },
	videoEdits: { videoId: "videoEdits.videoId" },
}));

const state = vi.hoisted(() => ({
	rows: new Map<unknown, unknown[]>(),
}));

const headObjectMock = vi.fn();
const copyObjectMock = vi.fn();
const clearPendingEditMock = vi.fn();
const startMock = vi.fn();

function selectFromRows() {
	return {
		from: (table: unknown) => ({
			where: () => {
				const rows = state.rows.get(table) ?? [];
				return Object.assign(Promise.resolve(rows), {
					for: () => Promise.resolve(rows),
				});
			},
		}),
	};
}

vi.mock("@cap/database", () => ({
	db: () => ({
		select: selectFromRows,
		transaction: async (run: (tx: Record<string, unknown>) => Promise<void>) =>
			run({
				select: selectFromRows,
				insert: () => ({ values: async () => undefined }),
				update: () => ({
					set: () => ({ where: async () => undefined }),
				}),
				delete: () => ({ where: async () => undefined }),
			}),
	}),
}));

vi.mock("@cap/database/schema", () => tables);

vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => ({ id: "user-1", isPro: true }),
}));

vi.mock("@cap/env", () => ({ serverEnv: () => ({}) }));

vi.mock("@cap/utils", () => ({
	userIsPro: (user?: { isPro?: boolean } | null) => Boolean(user?.isPro),
}));

vi.mock("@cap/web-backend", () => ({
	Storage: {
		getAccessForVideo: () =>
			Effect.succeed([
				{
					bucketName: "cap-bucket",
					headObject: headObjectMock,
					copyObject: copyObjectMock,
				},
			]),
	},
}));

vi.mock("drizzle-orm", () => ({ eq: () => undefined }));
vi.mock("next/cache", () => ({ revalidatePath: vi.fn() }));
vi.mock("workflow/api", () => ({ start: startMock }));
vi.mock("server-only", () => ({}));
vi.mock("@/lib/server", () => ({ runPromise: Effect.runPromise }));
vi.mock("@/lib/video-storage", () => ({ decodeStorageVideo: vi.fn() }));
vi.mock("@/lib/legacy-video-edit-recovery", () => ({
	assertLegacyEditsQuiescent: vi.fn(),
}));
vi.mock("@/lib/video-edit-operation", () => ({
	clearPendingEdit: clearPendingEditMock,
}));
vi.mock("@/utils/flags", () => ({ isAiGenerationEnabled: async () => false }));
vi.mock("@/workflows/edit-video", () => ({ editVideoWorkflow: {} }));

const sourceKey = "user-1/video-1/source/original.mp4";

function storageError(cause: unknown) {
	return { _tag: "StorageError", cause: { _tag: "S3Error", cause } };
}

function s3Error(name: string, httpStatusCode: number) {
	return Object.assign(new Error(name), {
		name,
		$metadata: { httpStatusCode },
	});
}

function setUpVideo({ edited }: { edited: boolean }) {
	const video = {
		id: "video-1",
		ownerId: "user-1",
		duration: edited ? 120 : 600,
		source: { type: "webMP4" },
		bucket: null,
		storageIntegrationId: null,
		isScreenshot: false,
		metadata: null,
	};
	state.rows.set(tables.videos, [video]);
	state.rows.set(tables.videoUploads, []);
	state.rows.set(
		tables.videoEdits,
		edited
			? [
					{
						videoId: "video-1",
						sourceKey,
						editSpec: {
							version: 1,
							sourceDuration: 600,
							keepRanges: [{ start: 0, end: 120 }],
						},
					},
				]
			: [],
	);
}

async function saveTrim(end: number) {
	const { saveVideoEdits } = await import("@/actions/videos/save-edits");
	return saveVideoEdits("video-1" as never, {
		version: 1,
		sourceDuration: 600,
		keepRanges: [{ start: 0, end }],
	});
}

describe("saveVideoEdits original source copy", () => {
	beforeEach(() => {
		vi.clearAllMocks();
		state.rows.clear();
		copyObjectMock.mockReturnValue(Effect.succeed({}));
	});

	it("keeps the preserved original when its HEAD request fails transiently", async () => {
		setUpVideo({ edited: true });
		headObjectMock.mockReturnValue(
			Effect.fail(storageError(s3Error("SlowDown", 503))),
		);

		await expect(saveTrim(60)).rejects.toBeDefined();

		expect(copyObjectMock).not.toHaveBeenCalled();
		expect(startMock).not.toHaveBeenCalled();
		expect(clearPendingEditMock).toHaveBeenCalledOnce();
	});

	it("keeps the preserved original when the HEAD request hits a network error", async () => {
		setUpVideo({ edited: true });
		headObjectMock.mockReturnValue(
			Effect.fail(storageError(new Error("socket hang up"))),
		);

		await expect(saveTrim(60)).rejects.toBeDefined();

		expect(copyObjectMock).not.toHaveBeenCalled();
	});

	it("preserves the current result as the original on the first edit", async () => {
		setUpVideo({ edited: false });
		headObjectMock.mockReturnValue(
			Effect.fail(storageError(s3Error("NotFound", 404))),
		);

		await expect(saveTrim(300)).resolves.toEqual({ success: true });

		expect(copyObjectMock).toHaveBeenCalledWith(
			"cap-bucket/user-1/video-1/result.mp4",
			sourceKey,
		);
		expect(startMock).toHaveBeenCalledOnce();
	});

	it("treats a Google Drive 404 as a missing original", async () => {
		setUpVideo({ edited: false });
		headObjectMock.mockReturnValue(
			Effect.fail(
				storageError(
					Object.assign(new Error("Storage object not found"), {
						name: "GoogleDriveRequestError",
						status: 404,
					}),
				),
			),
		);

		await expect(saveTrim(300)).resolves.toEqual({ success: true });

		expect(copyObjectMock).toHaveBeenCalledOnce();
	});

	type Head = {
		ContentLength?: number;
		ETag?: string;
		RecordingContentSHA256?: string;
	};
	const film = (ContentLength: number, ETag: string): Head => ({
		ContentLength,
		ETag,
	});
	const heads = (files: Record<string, Head>) =>
		headObjectMock.mockImplementation((key: string) => {
			const head = files[key.slice("user-1/video-1/".length)];
			return head
				? Effect.succeed(head)
				: Effect.fail(storageError(s3Error("NotFound", 404)));
		});
	const startedFrom = () => startMock.mock.calls[0]?.[1][0].sourceKey as string;
	const shownFilmKey = /^user-1\/video-1\/source\/film-[0-9a-f]{32}\.mp4$/;

	it.each<[string, Head, Head]>([
		["another size", film(900, '"a"'), film(300, '"b"')],
		["the same size but other content", film(300, '"a"'), film(300, '"b"')],
		["no ETag to compare", { ContentLength: 300 }, { ContentLength: 300 }],
		[
			"other content on Google Drive",
			{ ...film(300, '"x:1"'), RecordingContentSHA256: "aa" },
			{ ...film(300, '"y:1"'), RecordingContentSHA256: "bb" },
		],
	])(
		"starts from the film that is shown when the preserved original has %s",
		async (_name, kept, shown) => {
			setUpVideo({ edited: false });
			heads({ "source/original.mp4": kept, "result.mp4": shown });

			await expect(saveTrim(300)).resolves.toEqual({ success: true });

			expect(startedFrom()).toMatch(shownFilmKey);
			expect(copyObjectMock).toHaveBeenCalledExactlyOnceWith(
				"cap-bucket/user-1/video-1/result.mp4",
				startedFrom(),
			);
		},
	);

	it.each<[string, Head, Head]>([
		["on S3", film(300, '"a"'), film(300, '"a"')],
		[
			"on Google Drive",
			{ ...film(300, '"x:1"'), RecordingContentSHA256: "aa" },
			{ ...film(300, '"y:1"'), RecordingContentSHA256: "aa" },
		],
	])(
		"uses the preserved original again when it is the film that is shown %s",
		async (_name, kept, shown) => {
			setUpVideo({ edited: false });
			heads({ "source/original.mp4": kept, "result.mp4": shown });

			await expect(saveTrim(300)).resolves.toEqual({ success: true });

			expect(copyObjectMock).not.toHaveBeenCalled();
			expect(startedFrom()).toBe(sourceKey);
		},
	);

	it("keeps one copy of the shown film when an edit is tried again, and another for another film", async () => {
		const files: Record<string, Head> = {
			"source/original.mp4": film(900, '"a"'),
			"result.mp4": film(300, '"b"'),
		};
		copyObjectMock.mockImplementation((_source: string, key: string) => {
			files[key.slice("user-1/video-1/".length)] = { ContentLength: 300 };
			return Effect.succeed({});
		});
		const started: string[] = [];
		for (const shown of ['"b"', '"b"', '"c"']) {
			files["result.mp4"] = film(300, shown);
			setUpVideo({ edited: false });
			heads(files);
			startMock.mockClear();
			await saveTrim(300);
			started.push(startedFrom());
		}

		expect(started[1]).toBe(started[0]);
		expect(started[2]).not.toBe(started[0]);
		expect(copyObjectMock).toHaveBeenCalledTimes(2);
	});

	it("reads and copies nothing but the original that a saved edit names", async () => {
		setUpVideo({ edited: true });
		heads({
			"source/original.mp4": film(900, '"a"'),
			"result.mp4": film(300, '"b"'),
		});

		await expect(saveTrim(60)).resolves.toEqual({ success: true });

		expect(headObjectMock.mock.calls).toEqual([[sourceKey]]);
		expect(copyObjectMock).not.toHaveBeenCalled();
		expect(startedFrom()).toBe(sourceKey);
	});

	it("does not start an edit when the shown film cannot be read", async () => {
		setUpVideo({ edited: false });
		headObjectMock.mockImplementation((key: string) =>
			key.endsWith("result.mp4")
				? Effect.fail(storageError(s3Error("SlowDown", 503)))
				: Effect.succeed({ ContentLength: 900 }),
		);

		await expect(saveTrim(300)).rejects.toBeDefined();

		expect(copyObjectMock).not.toHaveBeenCalled();
		expect(startMock).not.toHaveBeenCalled();
	});

	it("does not copy when the preserved original exists", async () => {
		setUpVideo({ edited: true });
		headObjectMock.mockReturnValue(Effect.succeed({ ContentLength: 1 }));

		await expect(saveTrim(60)).resolves.toEqual({ success: true });

		expect(copyObjectMock).not.toHaveBeenCalled();
	});
});
