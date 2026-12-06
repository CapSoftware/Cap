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

function hasCueText(block: string): boolean {
	const lines = block.split("\n");
	const timestampIndex = lines.findIndex((line) => line.includes("-->"));
	return (
		timestampIndex >= 0 &&
		lines.slice(timestampIndex + 1).some((line) => line.trim().length > 0)
	);
}

function cueIdentifier(block: string): string {
	const lines = block.split("\n");
	const timestampIndex = lines.findIndex((line) => line.includes("-->"));
	return lines.slice(0, timestampIndex).join("\n");
}

function cueTextLineIndexes(block: string): number[] {
	const lines = block.split("\n");
	const timestampIndex = lines.findIndex((line) => line.includes("-->"));
	if (timestampIndex < 0) return [];
	return lines.flatMap((line, index) =>
		index > timestampIndex && line.trim().length > 0 ? [index] : [],
	);
}

export function translationLines(chunk: string): string[] | null {
	const blocks = splitVtt(chunk);
	if (!blocks) return null;
	return blocks.slice(1).flatMap((block) => {
		const lines = block.split("\n");
		return cueTextLineIndexes(block).map((index) => lines[index] ?? "");
	});
}

export function formatTranslationLines(lines: string[]): string {
	return lines.map((line, index) => `${index + 1}: ${line}`).join("\n");
}

export function applyTranslatedLines(
	chunk: string,
	response: string,
): string | null {
	const blocks = splitVtt(chunk);
	if (!blocks) return null;

	const translated = new Map<number, string>();
	for (const line of response.replace(/\r\n?/g, "\n").split("\n")) {
		if (line.trim().length === 0) continue;
		const match = /^(\d+):\s?(.*)$/.exec(line.trim());
		if (match?.[1] === undefined) return null;
		const number = Number(match[1]);
		if (translated.has(number)) return null;
		translated.set(number, (match[2] ?? "").trim());
	}

	let lineNumber = 0;
	const result: string[] = [];
	for (const [blockIndex, block] of blocks.entries()) {
		if (blockIndex === 0) {
			result.push(block);
			continue;
		}
		const lines = block.split("\n");
		for (const index of cueTextLineIndexes(block)) {
			lineNumber++;
			const text = translated.get(lineNumber);
			if (!text) return null;
			lines[index] = text;
		}
		result.push(lines.join("\n"));
	}

	if (translated.size !== lineNumber) return null;
	const translation = result.join("\n\n");
	return isCompleteTranslation(chunk, translation) ? translation : null;
}

export function isCompleteTranslation(
	source: string,
	translation: string,
): boolean {
	const sourceBlocks = splitVtt(source);
	const translatedBlocks = splitVtt(translation);
	if (
		!sourceBlocks ||
		!translatedBlocks ||
		sourceBlocks.length !== translatedBlocks.length
	) {
		return false;
	}

	for (let index = 1; index < sourceBlocks.length; index++) {
		const original = sourceBlocks[index];
		const translated = translatedBlocks[index];
		if (!original || !translated) return false;

		const originalTimestamps = timestampLines(original);
		const translatedTimestamps = timestampLines(translated);
		if (
			originalTimestamps.length !== translatedTimestamps.length ||
			originalTimestamps.some(
				(line, timestampIndex) => line !== translatedTimestamps[timestampIndex],
			) ||
			(originalTimestamps.length > 0 &&
				cueIdentifier(original) !== cueIdentifier(translated)) ||
			(originalTimestamps.length === 0 && original !== translated) ||
			(originalTimestamps.length > 0 && !hasCueText(translated))
		) {
			return false;
		}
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

	const translatedBlocks: string[] = [];
	for (let index = 0; index < chunks.length; index++) {
		const chunk = chunks[index];
		const translation = translations[index];
		if (!chunk || !translation || !isCompleteTranslation(chunk, translation)) {
			return null;
		}
		const blocks = splitVtt(translation);
		if (!blocks) return null;
		translatedBlocks.push(...blocks.slice(1));
	}

	const result = [sourceBlocks[0], ...translatedBlocks].join("\n\n");
	return isCompleteTranslation(source, result) ? result : null;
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
	const translation = [blocks[0], ...blocks.slice(2)].join("\n\n");
	return isCompleteTranslation(source, translation) ? translation : null;
}
