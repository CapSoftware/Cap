import { describe, expect, it } from "vitest";
import {
	isCompleteTranslation,
	joinTranslationChunks,
	readCachedTranslation,
	splitTranslationChunks,
	withSourceFingerprint,
} from "@/actions/videos/translation-vtt";

const source = `WEBVTT

1
00:00:00.000 --> 00:00:02.000
Hello there

2
00:00:02.000 --> 00:00:04.000
How are you?

3
00:00:04.000 --> 00:00:06.000
See you soon`;

describe("translation VTT completeness", () => {
	it("checks the complete timing line and all following arrows", () => {
		const cue = "WEBVTT\n\nID\n00:00.000 --> 00:02.000\nhello";
		expect(
			isCompleteTranslation(cue, cue.replace("hello", "hola\nmundo")),
		).toBe(true);
		expect(isCompleteTranslation(cue, cue.replace("02.000", "02.0000"))).toBe(
			false,
		);
		expect(isCompleteTranslation(cue, `${cue}\nextra --> line`)).toBe(false);
		expect(isCompleteTranslation(`${cue}\nx --> y`, `${cue}\nx --> z`)).toBe(
			false,
		);
	});

	it("rejects reordered valid chunks and changed metadata", () => {
		const a = "WEBVTT\n\n1\n00:01.000 --> 00:02.000\na";
		const b = "WEBVTT\n\n2\n00:02.000 --> 00:03.000\nb";
		expect(joinTranslationChunks(a + b.slice(6), [b, a], [b, a])).toBeNull();
		expect(isCompleteTranslation(`${a}\n\nNOTE x`, `${a}\n\nNOTE y`)).toBe(
			false,
		);
	});

	it("rejects a translated file that stops before the original", () => {
		const truncated = source.replace(/\n\n3\n[\s\S]*$/, "");
		expect(isCompleteTranslation(source, truncated)).toBe(false);
	});

	it("rejects changed cue timing and empty cue text", () => {
		expect(
			isCompleteTranslation(
				source,
				source.replace("00:00:04.000", "00:00:04.100"),
			),
		).toBe(false);
		expect(
			isCompleteTranslation(source, source.replace("How are you?", "")),
		).toBe(false);
		expect(
			isCompleteTranslation(source, source.replace("\n2\n", "\n9\n")),
		).toBe(false);
	});

	it("joins long translations without dropping the final cue", () => {
		const timestamp = (seconds: number) =>
			`00:${String(Math.floor(seconds / 60)).padStart(2, "0")}:${String(seconds % 60).padStart(2, "0")}.000`;
		const cues = Array.from({ length: 180 }, (_, index) => {
			return `${index + 1}\n${timestamp(index)} --> ${timestamp(index + 1)}\nCaption ${index + 1} with enough text to require multiple chunks`;
		});
		const longSource = `WEBVTT\n\n${cues.join("\n\n")}`;
		const chunks = splitTranslationChunks(longSource);
		expect(chunks?.length).toBeGreaterThan(1);
		if (!chunks) throw new Error("Expected chunks");

		const translations = chunks.map((chunk) =>
			chunk.replaceAll("Caption", "Translated caption"),
		);
		const result = joinTranslationChunks(longSource, chunks, translations);
		expect(result).not.toBeNull();
		expect(isCompleteTranslation(longSource, result ?? "")).toBe(true);
		expect(result).toContain("Translated caption 180");
	});

	it("rejects an incomplete chunk without returning a partial file", () => {
		const chunks = splitTranslationChunks(source);
		if (!chunks) throw new Error("Expected chunks");
		expect(joinTranslationChunks(source, chunks, ["WEBVTT"])).toBeNull();
	});

	it("translates a header-only transcript without any chunks", () => {
		const empty = "WEBVTT\n\n";
		const chunks = splitTranslationChunks(empty);
		expect(chunks).toEqual([]);
		expect(joinTranslationChunks(empty, [], [])).toBe("WEBVTT");
		expect(isCompleteTranslation(empty, "WEBVTT")).toBe(true);
	});

	it("reuses a cached translation only for the transcript it was made from", () => {
		const translated = source.replaceAll("Hello there", "Hola");
		const cached = withSourceFingerprint(source, translated);
		if (!cached) throw new Error("Expected cache body");

		expect(readCachedTranslation(source, cached)).toBe(translated);
		expect(
			readCachedTranslation(source.replace("See you soon", "Bye"), cached),
		).toBeNull();
		expect(readCachedTranslation(source, translated)).toBeNull();
	});
});
