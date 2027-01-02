import type { VideoEditSpec } from "@cap/database/types";
import { Effect, Option } from "effect";
import { describe, expect, it, vi } from "vitest";
import { parseTranscriptVTT } from "@/app/s/[videoId]/_components/utils/parse-transcript-vtt";
import {
	createEditTranscript,
	editTranscriptWordsToCaptionVtt,
	getEditTranscriptObjectKey,
	parseEditTranscript,
	remapEditTranscriptThroughSpec,
	serializeEditTranscript,
} from "@/lib/edit-transcript";
import { updateVttEntryText } from "@/lib/transcript-vtt";

vi.mock("@cap/env", () => ({
	serverEnv: () => ({
		NEXTAUTH_SECRET: "test-secret-with-enough-entropy",
	}),
}));

vi.mock("server-only", () => ({}));

describe("edit transcript storage", () => {
	it("encrypts and authenticates transcript objects for one video", async () => {
		const { decryptEditTranscriptObject, encryptEditTranscriptObject } =
			await import("@/lib/edit-transcript-storage");
		const plaintext = JSON.stringify({
			words: [{ text: "private deleted phrase" }],
		});

		const encrypted = encryptEditTranscriptObject(
			plaintext,
			"owner-1",
			"video-1",
		);

		expect(encrypted).not.toContain("private deleted phrase");
		expect(decryptEditTranscriptObject(encrypted, "owner-1", "video-1")).toBe(
			plaintext,
		);
		expect(
			decryptEditTranscriptObject(encrypted, "owner-1", "video-2"),
		).toBeNull();
	});

	it("keeps corrected captions when an edit rebuilds them from the words", async () => {
		const {
			decryptEditTranscriptObject,
			encryptEditTranscriptObject,
			saveCorrectedCaptions,
		} = await import("@/lib/edit-transcript-storage");
		const video = { ownerId: "owner-1", id: "video-1" };
		const spoken = "Please meat um Jon today. Then trie the new york office.";
		const transcript = createEditTranscript(
			{
				words: spoken.split(" ").map((text, index) => ({
					text,
					start: index * 200,
					end: index * 200 + 180,
				})),
			},
			3000,
		);
		const uncut: VideoEditSpec = {
			version: 1,
			sourceDuration: 3,
			keepRanges: [{ start: 0, end: 3 }],
		};
		const trimmed: VideoEditSpec = {
			version: 1,
			sourceDuration: 3,
			keepRanges: [{ start: 0.19, end: 3 }],
		};
		const captions = (stored: string, editSpec: VideoEditSpec) => {
			const words = parseEditTranscript(
				decryptEditTranscriptObject(stored, video.ownerId, video.id) ?? "",
			);
			if (!words) throw new Error("Unreadable words");
			return editTranscriptWordsToCaptionVtt(
				remapEditTranscriptThroughSpec(words, editSpec).words,
			);
		};
		const lines = (vtt: string) =>
			parseTranscriptVTT(vtt).map((cue) => cue.text);
		const wordsKey = getEditTranscriptObjectKey(video.ownerId, video.id);
		const vttKey = "owner-1/video-1/transcription.vtt";
		const objects = new Map([
			[
				wordsKey,
				encryptEditTranscriptObject(
					serializeEditTranscript(transcript),
					video.ownerId,
					video.id,
				),
			],
		]);
		let failingKey = "";
		const bucket = {
			getObject: (key: string) =>
				Effect.sync(() => Option.fromNullable(objects.get(key))),
			putObject: (key: string, body: string) =>
				Effect.suspend(() => {
					objects.set(key, body);
					if (key !== failingKey) return Effect.void;
					failingKey = "";
					return Effect.fail("storage unavailable");
				}),
		};
		const words = () => objects.get(wordsKey) ?? "";
		const correct = (editSpec: VideoEditSpec, cue: string, text: string) => {
			const vtt = captions(words(), editSpec);
			const { content, updated } = updateVttEntryText(
				vtt,
				lines(vtt).indexOf(cue) + 1,
				text,
			);
			expect(updated).toBe(true);
			return Effect.runPromise(
				saveCorrectedCaptions(bucket, video, editSpec, vtt, content),
			);
		};

		expect(lines(captions(words(), uncut))).toEqual([
			"Please meat Jon today.",
			"Then trie the new york office.",
		]);
		await correct(
			uncut,
			"Please meat Jon today.",
			"Please go and meet John today.",
		);
		await correct(
			trimmed,
			"Then trie the new york office.",
			"Try the NY office.",
		);
		await correct(
			trimmed,
			"Try the NY office.",
			"Try the NY office < 5 first.",
		);
		expect(lines(objects.get(vttKey) ?? "")).toEqual([
			"go and meet John today.",
			"Try the NY office < 5 first.",
		]);
		expect(lines(captions(words(), uncut))).toEqual([
			"Please go and meet John today.",
			"Try the NY office < 5 first.",
		]);
		expect(lines(captions(words(), trimmed))).toEqual([
			"go and meet John today.",
			"Try the NY office < 5 first.",
		]);

		const savedWords = words();
		for (const key of [wordsKey, vttKey]) {
			failingKey = key;
			await expect(
				correct(uncut, "Please go and meet John today.", "Not saved."),
			).rejects.toThrow("storage unavailable");
			expect(words()).toBe(savedWords);
			expect(objects.get(vttKey)).toBe(captions(savedWords, uncut));
		}
	});

	it("rejects modified and plaintext objects", async () => {
		const { decryptEditTranscriptObject, encryptEditTranscriptObject } =
			await import("@/lib/edit-transcript-storage");
		const encrypted = encryptEditTranscriptObject(
			'{"words":[]}',
			"owner-1",
			"video-1",
		);
		const parts = encrypted.split(".");
		const ciphertext = parts[3] ?? "";
		parts[3] = `${ciphertext.startsWith("A") ? "B" : "A"}${ciphertext.slice(1)}`;
		const tampered = parts.join(".");

		expect(
			decryptEditTranscriptObject(tampered, "owner-1", "video-1"),
		).toBeNull();
		expect(
			decryptEditTranscriptObject(
				'{"words":[{"text":"plaintext"}]}',
				"owner-1",
				"video-1",
			),
		).toBeNull();
	});
});
