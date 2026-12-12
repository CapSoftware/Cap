import { describe, expect, it } from "vitest";
import {
	applyTranslatedLines,
	formatTranslationLines,
	isCompleteTranslation,
	joinTranslationChunks,
	readCachedTranslation,
	splitTranslationChunks,
	translationLines,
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

describe("translation lines", () => {
	it("sends cue text only and rebuilds the file with the source timings", () => {
		const lines = translationLines(source);
		expect(lines).toEqual(["Hello there", "How are you?", "See you soon"]);
		expect(formatTranslationLines(lines ?? [])).toBe(
			"1: Hello there\n2: How are you?\n3: See you soon",
		);
		expect(
			applyTranslatedLines(source, "1: Hola\n2: ¿Cómo estás?\n3: Hasta pronto"),
		).toBe(
			source
				.replace("Hello there", "Hola")
				.replace("How are you?", "¿Cómo estás?")
				.replace("See you soon", "Hasta pronto"),
		);
	});

	it("rejects a reply that drops, empties or adds a line", () => {
		expect(applyTranslatedLines(source, "1: Hola\n3: Hasta pronto")).toBeNull();
		expect(
			applyTranslatedLines(source, "1: Hola\n2: \n3: Hasta pronto"),
		).toBeNull();
		expect(
			applyTranslatedLines(
				source,
				"1: Hola\n2: ¿Qué tal?\n3: Hasta\n4: pronto",
			),
		).toBeNull();
	});

	it("rejects a reply that repeats a number or adds an unnumbered line", () => {
		expect(
			applyTranslatedLines(
				source,
				"1: Hola\n2: ¿Qué\n2: tal?\n3: Hasta pronto",
			),
		).toBeNull();
		expect(
			applyTranslatedLines(source, "1: Hola\n2: ¿Qué\ntal?\n3: Hasta pronto"),
		).toBeNull();
	});
});
