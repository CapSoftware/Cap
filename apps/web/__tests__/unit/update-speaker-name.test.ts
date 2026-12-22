import { Option } from "effect";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { parseEditTranscript } from "@/lib/edit-transcript";
import {
	getEditTranscriptFingerprint,
	readTranscriptSpeakers,
} from "@/lib/edit-transcript-current";

const mocks = vi.hoisted(() => ({
	db: vi.fn(),
	getAccessForVideo: vi.fn(),
	getCurrentUser: vi.fn(),
	revalidatePath: vi.fn(),
}));

const schema = vi.hoisted(() => ({
	videos: {
		id: "videos.id",
		metadata: "videos.metadata",
		updatedAt: "videos.updatedAt",
	},
	videoEdits: {
		videoId: "videoEdits.videoId",
		editSpec: "videoEdits.editSpec",
	},
}));

vi.mock("@cap/database", () => ({ db: mocks.db }));
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: mocks.getCurrentUser,
}));
vi.mock("@cap/database/schema", () => schema);
vi.mock("@cap/web-backend", () => ({
	Storage: { getAccessForVideo: mocks.getAccessForVideo },
}));
vi.mock("drizzle-orm", () => ({
	eq: vi.fn((left: unknown, right: unknown) => ({ left, right })),
	sql: vi.fn((strings: TemplateStringsArray, ...values: unknown[]) => ({
		strings,
		values,
	})),
}));
vi.mock("next/cache", () => ({ revalidatePath: mocks.revalidatePath }));
vi.mock("@/lib/server", () => ({
	runPromise: (value: unknown) => value,
}));
vi.mock("@/lib/edit-transcript-storage", () => ({
	decryptEditTranscriptObject: (value: string) => value,
}));
vi.mock("@/lib/video-storage", () => ({
	decodeStorageVideo: (video: unknown) => video,
}));
vi.mock("server-only", () => ({}));

const transcript = JSON.stringify({
	version: 3,
	speechModelUsed: "universal-3-5-pro",
	durationMs: 2_000,
	languageCode: "en",
	words: [
		{
			id: "word-0",
			text: "Hi",
			startMs: 0,
			endMs: 400,
			confidence: 1,
			speaker: "A",
			channel: null,
		},
		{
			id: "word-1",
			text: "Hello",
			startMs: 500,
			endMs: 900,
			confidence: 1,
			speaker: "B",
			channel: null,
		},
	],
});

function pipeValue<T>(value: T) {
	return { pipe: (runner: (value: T) => unknown) => runner(value) };
}

function setup(metadata: Record<string, unknown> | null = null) {
	const video = {
		id: "video-1",
		ownerId: "owner-1",
		duration: 2,
		metadata,
	};
	const updates: unknown[] = [];

	const select = () => ({
		from: () => ({
			where: () => {
				const rows = Promise.resolve([video]);
				return Object.assign(rows, { for: async () => [video] });
			},
		}),
	});
	const tx = {
		select,
		update: () => ({
			set: (values: unknown) => {
				updates.push(values);
				return { where: async () => [{ affectedRows: 1 }] };
			},
		}),
	};
	mocks.db.mockReturnValue({
		select,
		transaction: async (callback: (value: typeof tx) => Promise<unknown>) =>
			callback(tx),
	});
	mocks.getAccessForVideo.mockReturnValue(
		pipeValue([
			{
				getObject: (key: string) =>
					pipeValue(
						key.endsWith("transcription.edit.v3.json")
							? Option.some(transcript)
							: Option.none(),
					),
			},
		]),
	);

	return { updates };
}

function storedNames(update: unknown) {
	const metadata = (update as { metadata: { values: unknown[] } }).metadata;
	const encoded = metadata.values.find(
		(value): value is string =>
			typeof value === "string" && value.startsWith("{"),
	);
	return encoded ? JSON.parse(encoded) : undefined;
}

function fingerprintOf(content: string) {
	const parsed = parseEditTranscript(content);
	if (!parsed) throw new Error("Invalid transcript fixture");
	return getEditTranscriptFingerprint(parsed);
}

const currentFingerprint = () => fingerprintOf(transcript);
const retranscribed = (() => {
	const parsed = JSON.parse(transcript) as {
		words: { speaker: string }[];
	};
	for (const word of parsed.words) {
		word.speaker = word.speaker === "A" ? "B" : "A";
	}
	return JSON.stringify(parsed);
})();

describe("updateSpeakerName", () => {
	beforeEach(() => {
		vi.clearAllMocks();
		mocks.getCurrentUser.mockResolvedValue({ id: "owner-1" });
	});

	it("stores the name in metadata, separate from the transcript", async () => {
		const { updates } = setup({
			speakerNames: { transcript: currentFingerprint(), names: { A: "Ada" } },
		});
		const { updateSpeakerName } = await import(
			"@/actions/videos/update-speaker-name"
		);

		const result = await updateSpeakerName(
			"video-1" as never,
			"B",
			"  Grace  Hopper ",
		);

		expect(result.success).toBe(true);
		expect(updates).toHaveLength(1);
		expect(storedNames(updates[0])).toEqual({
			transcript: currentFingerprint(),
			names: { A: "Ada", B: "Grace Hopper" },
		});
		expect(mocks.revalidatePath).toHaveBeenCalledWith("/s/video-1");
	});

	it("clears a name when it is saved empty", async () => {
		const { updates } = setup({
			speakerNames: {
				transcript: currentFingerprint(),
				names: { A: "Ada", B: "Grace" },
			},
		});
		const { updateSpeakerName } = await import(
			"@/actions/videos/update-speaker-name"
		);

		await updateSpeakerName("video-1" as never, "A", "   ");

		expect(storedNames(updates[0])).toEqual({
			transcript: currentFingerprint(),
			names: { B: "Grace" },
		});
	});

	it("rejects anyone but the owner", async () => {
		const { updates } = setup();
		mocks.getCurrentUser.mockResolvedValue({ id: "viewer-1" });
		const { updateSpeakerName } = await import(
			"@/actions/videos/update-speaker-name"
		);

		const result = await updateSpeakerName("video-1" as never, "A", "Ada");

		expect(result.success).toBe(false);
		expect(updates).toHaveLength(0);
	});

	it("rejects a speaker the transcript does not contain", async () => {
		const { updates } = setup();
		const { updateSpeakerName } = await import(
			"@/actions/videos/update-speaker-name"
		);

		const result = await updateSpeakerName("video-1" as never, "C", "Eve");

		expect(result).toEqual({ success: false, message: "Speaker not found" });
		expect(updates).toHaveLength(0);
	});

	it("rejects malformed speaker ids before reading anything", async () => {
		setup();
		const { updateSpeakerName } = await import(
			"@/actions/videos/update-speaker-name"
		);

		const result = await updateSpeakerName("video-1" as never, "$.x", "Eve");

		expect(result.success).toBe(false);
		expect(mocks.db).not.toHaveBeenCalled();
	});

	it("drops names made for a transcript that was replaced", async () => {
		const { updates } = setup({
			speakerNames: {
				transcript: fingerprintOf(retranscribed),
				names: { A: "Ada" },
			},
		});
		const { updateSpeakerName } = await import(
			"@/actions/videos/update-speaker-name"
		);

		await updateSpeakerName("video-1" as never, "B", "Grace");

		expect(storedNames(updates[0])).toEqual({
			transcript: currentFingerprint(),
			names: { B: "Grace" },
		});
	});
});

describe("readTranscriptSpeakers after a retranscription", () => {
	beforeEach(() => {
		vi.clearAllMocks();
	});

	it("keeps names only while the transcript they were made for is current", async () => {
		setup();
		const names = { transcript: currentFingerprint(), names: { A: "Ada" } };
		const video = {
			id: "video-1",
			ownerId: "owner-1",
			duration: 2,
			metadata: { speakerNames: names },
		} as unknown as Parameters<typeof readTranscriptSpeakers>[0];

		const before = await readTranscriptSpeakers(video, async () => transcript);
		expect(before?.names).toEqual({ A: "Ada" });

		const after = await readTranscriptSpeakers(
			video,
			async () => retranscribed,
		);
		expect(after?.speakers).toEqual(["B", "A"]);
		expect(after?.names).toEqual({});
	});
});
