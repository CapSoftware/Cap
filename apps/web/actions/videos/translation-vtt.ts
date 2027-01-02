import { createHash } from "node:crypto";

const MAX_CHUNK_LENGTH = 3_000;
const SOURCE_FINGERPRINT_PREFIX = "NOTE cap-source-sha256 ";

function splitVtt(content: string): string[] | null {
	const blocks = content
		.replace(/\r\n?/g, "\n")
		.trim()
		.split(/\n{2,}/);
	if (!blocks[0]?.startsWith("WEBVTT")) {
		return null;
	}
	return blocks;
}

function timestampLines(block: string): string[] {
	return block.split("\n").filter((line) => line.includes("-->"));
}

function matchesCue(original: string, translated: string) {
	const arrow = original.indexOf("-->");
	if (arrow < 0) return original === translated;
	const newline = original.indexOf("\n", arrow);
	const headerEnd = newline < 0 ? original.length : newline;
	if (
		translated[headerEnd] !== "\n" ||
		!translated.startsWith(original.slice(0, headerEnd)) ||
		!translated.slice(headerEnd + 1).trim()
	)
		return false;

	if (
		!original.includes("-->", headerEnd) &&
		!translated.includes("-->", headerEnd)
	)
		return true;
	const timestamps = timestampLines(original);
	const translatedTimestamps = timestampLines(translated);
	return (
		timestamps.length === translatedTimestamps.length &&
		timestamps.every((line, i) => line === translatedTimestamps[i])
	);
}

export function isCompleteTranslation(
	source: string,
	translation: string,
): boolean {
	return matchesBlocks(splitVtt(source), splitVtt(translation));
}

function matchesBlocks(
	sourceBlocks: string[] | null,
	translatedBlocks: string[] | null,
) {
	if (
		!sourceBlocks ||
		!translatedBlocks ||
		sourceBlocks.length !== translatedBlocks.length
	)
		return false;
	for (let i = 1; i < sourceBlocks.length; i++) {
		const original = sourceBlocks[i];
		const translated = translatedBlocks[i];
		if (!original || !translated || !matchesCue(original, translated))
			return false;
	}
	return true;
}

export function splitTranslationChunks(source: string): string[] | null {
	const blocks = splitVtt(source);
	if (!blocks) return null;

	const chunks: string[] = [];
	let current: string[] = [];
	let length = 0;

	for (const block of blocks.slice(1)) {
		if (current.length > 0 && length + block.length > MAX_CHUNK_LENGTH) {
			chunks.push(`WEBVTT\n\n${current.join("\n\n")}`);
			current = [];
			length = 0;
		}
		current.push(block);
		length += block.length + 2;
	}

	if (current.length > 0) {
		chunks.push(`WEBVTT\n\n${current.join("\n\n")}`);
	}

	return chunks;
}

export function joinTranslationChunks(
	source: string,
	chunks: string[],
	translations: string[],
): string | null {
	const sourceBlocks = splitVtt(source);
	if (!sourceBlocks || chunks.length !== translations.length) return null;

	const translatedBlocks = [sourceBlocks[0] ?? "WEBVTT"];
	for (let index = 0; index < chunks.length; index++) {
		const chunk = chunks[index];
		const translation = translations[index];
		if (!chunk || !translation) return null;
		const blocks = splitVtt(translation);
		if (!blocks || !matchesBlocks(splitVtt(chunk), blocks)) return null;
		translatedBlocks.push(...blocks.slice(1));
	}

	return matchesBlocks(sourceBlocks, translatedBlocks)
		? translatedBlocks.join("\n\n")
		: null;
}

export function sourceDigest(source: string): string {
	return createHash("sha256").update(source).digest("hex");
}

function sourceFingerprint(source: string): string {
	return `${SOURCE_FINGERPRINT_PREFIX}${sourceDigest(source)}`;
}

export function withSourceFingerprint(
	source: string,
	translation: string,
): string | null {
	const blocks = splitVtt(translation);
	if (!blocks) return null;
	const [header, ...cues] = blocks;
	return [header, sourceFingerprint(source), ...cues].join("\n\n");
}

export function readCachedTranslation(
	source: string,
	cached: string,
): string | null {
	const blocks = splitVtt(cached);
	if (!blocks || blocks[1] !== sourceFingerprint(source)) return null;
	blocks.splice(1, 1);
	return matchesBlocks(splitVtt(source), blocks) ? blocks.join("\n\n") : null;
}
